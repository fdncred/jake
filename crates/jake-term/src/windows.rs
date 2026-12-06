//! The Windows terminal: a pseudo console (ConPTY) written and read through two pipes, a child
//! started inside it, and a job object that holds the child and everything it starts, the way a
//! Unix process group does.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::io::{self, ErrorKind, PipeReader, PipeWriter, Read};
use std::iter;
use std::mem;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, S_OK, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::command::{Arg, Stdin, StdinFeed};
use crate::session::{Shared, lock};
use crate::{Command, Size, TermError};

/// Largest read from the console's output; also bounds how long one read holds the emulator
/// lock.
const READ_CHUNK: usize = 64 * 1024;
/// The exit code a killed program reports.
const KILLED: u32 = 1;
/// UTF-16 code units the command lines are built from.
const BACKSLASH: u16 = b'\\' as u16;
const QUOTE: u16 = b'"' as u16;
const SPACE: u16 = b' ' as u16;

/// The running program, its pseudo console and the job that holds its process tree.
pub(crate) struct Process {
    console: Mutex<Console>,
    /// Closing it ends every process left in the job, as closing a terminal window does.
    job: OwnedHandle,
    pid: u32,
}

/// The pseudo console and the size it should have.
struct Console {
    /// `None` once closed, which ends the console's output after ConPTY has flushed it.
    handle: Option<PseudoConsole>,
    /// The size last asked for. ConPTY drops a resize that arrives before its console host is
    /// up, so the reader sends it again once the first output shows the host is running.
    size: Size,
    /// The size the console was created with. Resending that one would make ConPTY repaint
    /// with a blank first row, so only a different size is sent again.
    created: Size,
}

impl Process {
    /// The program's process id.
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Tell the pseudo console its new size, which console programs then read.
    pub(crate) fn resize(&self, size: Size) {
        let mut console = lock(&self.console);
        console.size = size;
        if let Some(handle) = &console.handle {
            handle.resize(size);
        }
    }

    /// Send the size last asked for again, now that the console host is running, if it differs
    /// from the size the console was created with.
    fn resend_size(&self) {
        let console = lock(&self.console);
        if let Some(handle) = &console.handle
            && console.size != console.created
        {
            handle.resize(console.size);
        }
    }

    /// End the program and every process it started.
    pub(crate) fn kill(&self) {
        // SAFETY: `job` is a job object handle this struct owns for its whole life. A failure
        // means the job is already empty, which needs no handling.
        unsafe { TerminateJobObject(self.job.as_raw_handle(), KILLED) };
    }

    /// End the program as closing its window would: Windows has no hang-up signal, so this
    /// ends its process tree.
    pub(crate) fn hang_up(&self) {
        self.kill();
    }

    /// Close the pseudo console. ConPTY then flushes the program's last output and ends the
    /// output pipe, which ends the reader. On Windows 10 the close blocks until that output is
    /// read, so the reader must be running.
    fn close_console(&self) {
        // Taken out first so the lock is released before the close blocks.
        let handle = lock(&self.console).handle.take();
        drop(handle);
    }
}

/// A freshly started program, before its threads run.
pub(crate) struct Spawned {
    /// Kept by the session for its whole life.
    pub(crate) process: Process,
    /// Where the writer thread sends keys: the console's input pipe.
    pub(crate) writer: PipeWriter,
    /// The reader's and waiter's parts.
    pub(crate) io: Io,
    /// The stdin feeder, for [`Stdin::Pipe`].
    pub(crate) stdin_feed: Option<StdinFeed>,
}

/// What the reader and waiter threads take with them.
pub(crate) struct Io {
    child: OwnedHandle,
    output: PipeReader,
}

/// Create a pseudo console of `size` and start `cmd` in it.
///
/// # Errors
///
/// `TermError::Pipe` if a pipe can't be created, `TermError::Pty` if the pseudo console or the
/// job can't be, and `TermError::Spawn` if the program can't be started.
pub(crate) fn spawn(cmd: Command, size: Size) -> Result<Spawned, TermError> {
    let (console_input, writer) = io::pipe().map_err(TermError::Pipe)?;
    let (output, console_output) = io::pipe().map_err(TermError::Pipe)?;
    let console =
        PseudoConsole::new(size, &console_input, &console_output).map_err(TermError::Pty)?;
    // The pseudo console holds its own copies of its ends.
    drop((console_input, console_output));
    let job = new_job().map_err(TermError::Pty)?;
    let (stdin, stdin_feed) = match cmd.stdin {
        Stdin::Terminal => (None, None),
        Stdin::Pipe(source) => {
            let (reader, pipe) = io::pipe().map_err(TermError::Pipe)?;
            (Some(reader), Some(StdinFeed::new(source, pipe)))
        }
    };
    let launch = Launch {
        program: &cmd.program,
        args: &cmd.args,
        cwd: cmd.cwd.as_deref(),
        env: &cmd.env,
    };
    let (child, pid) = launch
        .start(&console, stdin.as_ref(), &job)
        .map_err(|source| TermError::Spawn {
            program: cmd.program.clone(),
            source,
        })?;
    // The child holds its own copy of the stdin pipe; ours would keep it from seeing the end.
    drop(stdin);
    Ok(Spawned {
        process: Process {
            console: Mutex::new(Console {
                handle: Some(console),
                size,
                created: size,
            }),
            job,
            pid,
        },
        writer,
        io: Io { child, output },
        stdin_feed,
    })
}

impl Io {
    /// Start the reader and waiter threads, the reader first: closing the console at the exit
    /// blocks until the reader has drained it.
    ///
    /// # Errors
    ///
    /// `TermError::Thread` if one can't start; the program is killed.
    pub(crate) fn start(
        self,
        shared: &Arc<Shared>,
        notify: impl Fn() + Send + 'static,
    ) -> Result<(), TermError> {
        let Io { child, output } = self;
        let reader = Arc::clone(shared);
        shared.start_thread("jake-term reader", move || {
            read_output(&reader, output, &notify);
        })?;
        let waiter = Arc::clone(shared);
        let started = shared.start_thread("jake-term waiter", move || reap(&waiter, &child));
        if started.is_err() {
            // Nothing will record the exit; end the reader's wait for output at least.
            shared.process().close_console();
        }
        started
    }
}

/// Waiter thread: wait for the program to exit, record its exit code, then close the console
/// so the reader sees the end of its output.
fn reap(shared: &Shared, child: &OwnedHandle) {
    let exited = wait(child);
    shared.record_exit(|| exited.and_then(|()| exit_code(child)));
    shared.process().close_console();
}

/// Reader thread: feed the console's output to the emulator until the console is closed, then
/// mark the session finished.
///
/// The read blocks, so unlike on Unix a synchronized update the program never ends is only
/// drawn when more output arrives or the program exits.
fn read_output(shared: &Shared, mut output: PipeReader, notify: &dyn Fn()) {
    // `vec![0; n]` allocates the buffer on the heap once, instead of 64 KiB of stack.
    let mut buffer = vec![0; READ_CHUNK];
    let mut host_running = false;
    loop {
        match output.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                if !std::mem::replace(&mut host_running, true) {
                    shared.process().resend_size();
                }
                shared.feed(&buffer[..count]);
                notify();
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // A broken pipe: the console is closed. This is the usual end.
            Err(_) => break,
        }
    }
    shared.wait_for_exit();
    shared.finish();
    notify();
}

/// A pseudo console, closed when dropped.
struct PseudoConsole(HPCON);

impl PseudoConsole {
    /// Create one that reads keys from `input` and writes its screen to `output`.
    fn new(size: Size, input: &PipeReader, output: &PipeWriter) -> io::Result<Self> {
        let mut console: HPCON = 0;
        // SAFETY: both handles are open pipe ends for the whole call, and ConPTY duplicates
        // them. `console` is valid for writes.
        let result = unsafe {
            CreatePseudoConsole(
                coord(size),
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut console,
            )
        };
        if result != S_OK {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Self(console))
    }

    fn resize(&self, size: Size) {
        // SAFETY: `self.0` is an open pseudo console until `drop`. A failure (the program is
        // gone) needs no handling.
        unsafe { ResizePseudoConsole(self.0, coord(size)) };
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an open pseudo console, closed exactly once, here.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

fn coord(size: Size) -> COORD {
    COORD {
        X: i16::try_from(size.cols).unwrap_or(i16::MAX),
        Y: i16::try_from(size.rows).unwrap_or(i16::MAX),
    }
}

/// A job object that ends every process in it when its last handle closes.
fn new_job() -> io::Result<OwnedHandle> {
    // SAFETY: null attributes and name ask for a default, unnamed job.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `job` is a fresh handle nothing else owns; `OwnedHandle` closes it when dropped.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is valid: no limits set.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the pointer and length describe `limits`, which outlives the call.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast::<c_void>(),
            u32::try_from(mem::size_of_val(&limits)).unwrap_or(u32::MAX),
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// What to start, borrowed from a [`Command`].
struct Launch<'a> {
    program: &'a Path,
    args: &'a [Arg],
    cwd: Option<&'a Path>,
    env: &'a [(OsString, OsString)],
}

impl Launch<'_> {
    /// Start the program suspended in `console`, put it in `job`, then let it run, so nothing
    /// it starts can escape the job.
    ///
    /// # Returns
    ///
    /// The program's process handle and id.
    fn start(
        &self,
        console: &PseudoConsole,
        stdin: Option<&PipeReader>,
        job: &OwnedHandle,
    ) -> io::Result<(OwnedHandle, u32)> {
        let program = find_program(self.program, self.env);
        // Windows runs a batch file through `cmd.exe`, which parses the command line by rules
        // of its own; std's `Command` quotes for them, and so does this.
        let (program, mut command_line) = if is_batch_file(&program) {
            let cmd = system_directory()
                .ok_or_else(io::Error::last_os_error)?
                .join("cmd.exe");
            (cmd, batch_command_line(&program, self.args)?)
        } else {
            let line = command_line(self.program, self.args)?;
            (program, line)
        };
        let application = wide(program.as_os_str())?;
        let environment = environment_block(self.env)?;
        let cwd = self.cwd.map(|cwd| wide(cwd.as_os_str())).transpose()?;
        let mut attributes = Attributes::new(console, stdin)?;

        // SAFETY: an all-zero STARTUPINFOEXW is valid: every field unset.
        let mut startup: STARTUPINFOEXW = unsafe { mem::zeroed() };
        startup.StartupInfo.cb = u32::try_from(mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0);
        // Given handles, null unless stdin is a pipe: the child must not inherit jake's own
        // redirected stdio. Null ones become the console's.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        if let Some(stdin) = stdin {
            startup.StartupInfo.hStdInput = stdin.as_raw_handle();
        }
        startup.lpAttributeList = attributes.as_mut_ptr();
        // SAFETY: an all-zero PROCESS_INFORMATION is valid; CreateProcessW fills it in.
        let mut info: PROCESS_INFORMATION = unsafe { mem::zeroed() };
        // A full path goes in as the application, so no search can pick another program.
        let application = if program.is_absolute() {
            application.as_ptr()
        } else {
            ptr::null()
        };
        // SAFETY: every string is NUL-terminated UTF-16 that outlives the call, the command
        // line is mutable as CreateProcessW requires, `startup` describes a STARTUPINFOEXW whose
        // attribute list stays initialized until `attributes` drops after the call, and `info`
        // is valid for writes. Handles are inherited only with a stdin pipe, and then only that
        // one, through the attribute list's handle list.
        let created = unsafe {
            CreateProcessW(
                application,
                command_line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                i32::from(stdin.is_some()),
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
                environment.as_ptr().cast::<c_void>(),
                cwd.as_ref().map_or(ptr::null(), |cwd| cwd.as_ptr()),
                (&raw const startup).cast::<STARTUPINFOW>(),
                &mut info,
            )
        };
        if created == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateProcessW returned fresh process and thread handles that nothing else
        // owns; `OwnedHandle` closes them when dropped.
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        };
        // SAFETY: both handles are open. The thread was created suspended, so the program has
        // run no code yet when it joins the job.
        let joined =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) };
        // SAFETY: `thread` is the program's suspended main thread.
        if joined == 0 || unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            let error = io::Error::last_os_error();
            // SAFETY: `process` is open; ending a program that never ran needs no cleanup.
            unsafe { TerminateProcess(process.as_raw_handle(), KILLED) };
            return Err(error);
        }
        Ok((process, info.dwProcessId))
    }
}

/// A process-thread attribute list naming the pseudo console and, with a stdin pipe, the one
/// handle the child may inherit.
struct Attributes {
    /// The list itself; `usize` elements keep it pointer-aligned.
    buffer: Vec<usize>,
    /// Read by Windows through the list until it is deleted, so it lives here.
    handles: Vec<HANDLE>,
}

impl Attributes {
    fn new(console: &PseudoConsole, stdin: Option<&PipeReader>) -> io::Result<Self> {
        let count = if stdin.is_some() { 2 } else { 1 };
        let mut size = 0;
        // SAFETY: a null list asks only for the size it needs, which is written to `size`. The
        // call reports failure by design here.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size) };
        let mut list = Self {
            buffer: vec![0; size.div_ceil(mem::size_of::<usize>())],
            handles: stdin.map(AsRawHandle::as_raw_handle).into_iter().collect(),
        };
        // SAFETY: the buffer holds at least `size` bytes, as the call above asked.
        if unsafe { InitializeProcThreadAttributeList(list.as_mut_ptr(), count, 0, &mut size) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the pseudo console attribute takes the HPCON itself as its value, and the
        // console outlives the process creation this list is for.
        let console_set = unsafe {
            UpdateProcThreadAttribute(
                list.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as *const c_void,
                mem::size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if console_set == 0 {
            return Err(io::Error::last_os_error());
        }
        if let Some(&handle) = list.handles.first() {
            // SAFETY: `handle` is the open stdin pipe end; making it inheritable lets the handle
            // list pass it on, and nothing else is inherited.
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `handles` lives as long as the list and holds the one handle described.
            let handles_set = unsafe {
                UpdateProcThreadAttribute(
                    list.as_mut_ptr(),
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    list.handles.as_ptr().cast::<c_void>(),
                    mem::size_of::<HANDLE>(),
                    ptr::null_mut(),
                    ptr::null(),
                )
            };
            if handles_set == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(list)
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.buffer.as_mut_ptr().cast::<c_void>()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the list was initialized in `new`, which only returns it initialized.
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

/// Block until the program has exited.
fn wait(child: &OwnedHandle) -> io::Result<()> {
    // SAFETY: `child` is an open process handle.
    if unsafe { WaitForSingleObject(child.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The exit code of a program that has exited, as `nu` reports it: the 32 bits as signed.
fn exit_code(child: &OwnedHandle) -> io::Result<i32> {
    let mut code = 0u32;
    // SAFETY: `child` is an open process handle and `code` is valid for writes.
    if unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(i32::from_ne_bytes(code.to_ne_bytes()))
}

/// Where `program` is, found the way `std::process::Command` finds it: a bare name is looked
/// up in the child's `PATH`, then in the system directory, but never in the current directory,
/// where anyone could have left a `cmd.exe`. A program that names a directory stays as given,
/// as does one that isn't found.
fn find_program(program: &Path, env: &[(OsString, OsString)]) -> PathBuf {
    if program
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        return program.to_path_buf();
    }
    let name = if program.extension().is_some() {
        program.to_path_buf()
    } else {
        program.with_extension("exe")
    };
    // The last `PATH` wins, as it does in the environment block.
    let path = env
        .iter()
        .rev()
        .find(|(variable, _)| variable.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value);
    path.into_iter()
        .flat_map(std::env::split_paths)
        .chain(system_directory())
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| program.to_path_buf())
}

/// The system directory, `C:\\Windows\\System32` on most machines.
fn system_directory() -> Option<PathBuf> {
    // MAX_PATH, which the system directory never exceeds.
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is valid for as many writes as its length says.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    let length = usize::try_from(length).ok()?;
    (length > 0 && length < buffer.len())
        .then(|| PathBuf::from(OsString::from_wide(&buffer[..length])))
}

/// Whether Windows would run `program` as a batch file. The name is first made absolute the
/// way Windows does it, which drops trailing dots and spaces, so `x.bat.` and `x.bat ` count.
fn is_batch_file(program: &Path) -> bool {
    std::path::absolute(program).is_ok_and(|program| {
        program.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("bat") || extension.eq_ignore_ascii_case("cmd")
        })
    })
}

/// The command line std's `Command` builds for a batch file: `cmd.exe` running the quoted
/// script inside one more pair of quotes, with every argument quoted and its `%` disarmed so
/// CMD can neither expand a variable in it nor run anything it holds.
fn batch_command_line(script: &Path, args: &[Arg]) -> io::Result<Vec<u16>> {
    let script = wide(script.as_os_str())?;
    let script = &script[..script.len() - 1];
    if script.contains(&QUOTE) || script.last() == Some(&BACKSLASH) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "a batch file's name may not hold `\"` or end with `\\`",
        ));
    }
    let mut line: Vec<u16> = "cmd.exe /e:ON /v:OFF /d /c \"\"".encode_utf16().collect();
    line.extend_from_slice(script);
    line.push(QUOTE);
    for arg in args {
        line.push(SPACE);
        match arg {
            Arg::Plain(arg) => push_batch_argument(&mut line, arg)?,
            Arg::Raw(arg) => line.extend(wide(arg)?.iter().take_while(|&&unit| unit != 0)),
        }
    }
    line.push(QUOTE);
    line.push(0);
    Ok(line)
}

/// Append `arg` for a batch file, as std does: quoted unless it holds only letters, digits and
/// a few harmless symbols, quotes doubled, and each `%` preceded by `%%cd:~,`, an empty
/// substring of `%cd%` that keeps CMD from reading a `%name%` in the argument.
fn push_batch_argument(line: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    let units = wide(arg)?;
    let units = &units[..units.len() - 1];
    if units
        .iter()
        .any(|&unit| unit == u16::from(b'\r') || unit == u16::from(b'\n'))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "a batch file's arguments may not hold line breaks",
        ));
    }
    // Lone surrogates decode to errors and are skipped, as std skips them.
    let needs_quotes = |character: char| {
        let harmless = character.is_ascii_alphanumeric() || r"#$*+-./:?@\_".contains(character);
        (character.is_ascii() && !harmless) || character.is_control()
    };
    let quoted = units.is_empty()
        || units.last() == Some(&BACKSLASH)
        || char::decode_utf16(units.iter().copied())
            .filter_map(Result::ok)
            .any(needs_quotes);
    if quoted {
        line.push(QUOTE);
    }
    let mut backslashes = 0;
    for &unit in units {
        if unit == BACKSLASH {
            backslashes += 1;
        } else {
            if unit == QUOTE {
                line.extend(iter::repeat_n(BACKSLASH, backslashes));
                line.push(QUOTE);
            } else if unit == u16::from(b'%') {
                line.extend("%%cd:~,".encode_utf16());
            }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quoted {
        line.extend(iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
    Ok(())
}

/// `text` as NUL-terminated UTF-16.
///
/// # Errors
///
/// `InvalidInput` if `text` holds a NUL, which would cut it short.
fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "a program, argument, directory or variable holds a NUL character",
        ));
    }
    wide.push(0);
    Ok(wide)
}

/// The command line CreateProcessW parses: the program, then each argument quoted the way the
/// Microsoft C runtime splits them, as Rust's own `std::process::Command` does. Raw arguments go
/// in as given.
fn command_line(program: &Path, args: &[Arg]) -> io::Result<Vec<u16>> {
    let mut line = Vec::new();
    push_quoted(&mut line, program.as_os_str(), true)?;
    for arg in args {
        line.push(SPACE);
        match arg {
            Arg::Plain(arg) => push_quoted(&mut line, arg, false)?,
            Arg::Raw(arg) => line.extend(wide(arg)?.iter().take_while(|&&unit| unit != 0)),
        }
    }
    line.push(0);
    Ok(line)
}

/// Append `arg`, in quotes when it is empty or holds a space or tab (or `always`), doubling the
/// backslashes before any quote so the C runtime reads them back as written.
fn push_quoted(line: &mut Vec<u16>, arg: &OsStr, always: bool) -> io::Result<()> {
    let units = wide(arg)?;
    let units = &units[..units.len() - 1];
    let quoted = always
        || units.is_empty()
        || units
            .iter()
            .any(|&unit| unit == SPACE || unit == u16::from(b'\t'));
    if quoted {
        line.push(QUOTE);
    }
    let mut backslashes = 0;
    for &unit in units {
        if unit == BACKSLASH {
            backslashes += 1;
        } else {
            if unit == QUOTE {
                line.extend(iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quoted {
        line.extend(iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
    Ok(())
}

/// The environment block CreateProcessW takes: `name=value` strings, sorted by name without
/// regard to case and ended by an empty string. A later value for a name wins, and the terminal
/// variables win over all.
fn environment_block(env: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
    let terminal = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
    let vars: BTreeMap<OsString, (&OsStr, &OsStr)> = env
        .iter()
        .chain(&terminal)
        .map(|(name, value)| {
            (
                name.to_ascii_uppercase(),
                (name.as_os_str(), value.as_os_str()),
            )
        })
        .collect();
    let mut block = Vec::new();
    for (name, value) in vars.into_values() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        let mut value = wide(value)?;
        block.append(&mut value);
    }
    // One NUL ends the last string and one ends the block; an empty block still needs both.
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(units: &[u16]) -> String {
        String::from_utf16_lossy(units.strip_suffix(&[0]).unwrap_or(units))
    }

    #[test]
    fn arguments_are_quoted_as_the_c_runtime_reads_them() {
        let args = ["plain", "two words", "", r#"say "hi""#, r"dir\", r"dir \"]
            .map(|arg| Arg::Plain(arg.into()));

        let line =
            command_line(Path::new(r"C:\Program Files\app.exe"), &args).expect("no NUL characters");

        assert_eq!(
            text(&line),
            r#""C:\Program Files\app.exe" plain "two words" "" "say \"hi\"" dir\ "dir \\""#
        );
    }

    #[test]
    fn raw_arguments_go_in_as_given() {
        let args = [Arg::Plain("/C".into()), Arg::Raw(r#""a b" ^& c"#.into())];

        let line = command_line(Path::new("cmd.exe"), &args).expect("no NUL characters");

        assert_eq!(text(&line), r#""cmd.exe" /C "a b" ^& c"#);
    }

    #[test]
    fn the_environment_is_sorted_deduplicated_and_terminal_aware() {
        let env = [
            ("path", "a"),
            ("Path", "b"),
            ("TERM", "dumb"),
            ("Alpha", "1"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));

        let block = environment_block(&env).expect("no NUL characters");

        let vars: Vec<String> = String::from_utf16_lossy(&block)
            .split('\0')
            .filter(|var| !var.is_empty())
            .map(str::to_owned)
            .collect();
        assert_eq!(
            vars,
            [
                "Alpha=1",
                "COLORTERM=truecolor",
                "Path=b",
                "TERM=xterm-256color"
            ]
        );
    }

    #[test]
    fn bare_names_are_found_on_the_path_or_in_the_system_directory() {
        let env = [(OsString::from("Path"), OsString::from(r"C:\no\such\dir"))];

        let found = find_program(Path::new("cmd"), &env);
        let given = find_program(Path::new(r".\cmd.exe"), &env);

        let found = found.to_string_lossy().to_ascii_lowercase();
        assert!(found.ends_with(r"\system32\cmd.exe"), "{found}");
        assert_eq!(given, Path::new(r".\cmd.exe"));
    }

    #[test]
    fn batch_arguments_are_quoted_and_disarmed_as_std_does() {
        let args = ["plain", "two words", "a&b", "100%", r#"say "hi""#, r"dir\"]
            .map(|arg| Arg::Plain(arg.into()));

        let line =
            batch_command_line(Path::new(r"C:\tools\npm.cmd"), &args).expect("no line breaks");

        assert_eq!(
            text(&line),
            r#"cmd.exe /e:ON /v:OFF /d /c ""C:\tools\npm.cmd" plain "two words" "a&b" "100%%cd:~,%" "say ""hi""" "dir\\"""#
        );
    }

    #[test]
    fn batch_files_are_known_by_their_normalized_extension() {
        let names = ["x.bat", "X.CMD", "x.bat.", "x.bat ", "x.exe", "x.bat.exe"];

        let batch: Vec<bool> = names
            .iter()
            .map(|name| is_batch_file(Path::new(name)))
            .collect();

        assert_eq!(batch, [true, true, true, true, false, false]);
    }

    #[test]
    fn a_line_break_in_a_batch_argument_is_refused() {
        let args = [Arg::Plain("a\nb".into())];

        let error =
            batch_command_line(Path::new("x.bat"), &args).expect_err("a line break is refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn a_nul_in_an_argument_is_refused() {
        let args = [Arg::Plain("a\0b".into())];

        let error = command_line(Path::new("x.exe"), &args).expect_err("a NUL is refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}
