//! The Unix terminal: a pseudo-terminal from `openpty`, a child that makes it its controlling
//! terminal, a reader that polls the master, and a waiter that reaps the child.

use std::fs::File;
use std::io::{self, ErrorKind, PipeReader, PipeWriter, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{self, Child, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::command::{Arg, Stdin, StdinFeed};
use crate::session::{Shared, lock};
use crate::{Command, Size, TermError, pty};

/// Largest read from the master; also bounds how long one read holds the emulator lock.
const READ_CHUNK: usize = 64 * 1024;
/// After the child exits, output stops counting as pending once the master has been quiet this
/// long. EOF normally ends the drain at once; this only matters when a background grandchild
/// still holds the terminal open.
const DRAIN_IDLE: Duration = Duration::from_millis(100);

/// Serializes PTY creation and process spawning. `openpty` and std's pipe creation on macOS
/// can't set close-on-exec atomically; without this lock a concurrent spawn could fork in that
/// window and leak the descriptors into an unrelated child, which then keeps the master from
/// ever reaching EOF.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// The running program and the master side of its terminal.
pub(crate) struct Process {
    master: File,
    pid: u32,
}

impl Process {
    /// The program's pid, which `setsid` also made its process group id.
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Tell the kernel the terminal's new size; the program receives SIGWINCH.
    pub(crate) fn resize(&self, size: Size) {
        let _ = pty::set_window_size(&self.master, size);
    }

    /// SIGKILL the program's process group. The caller must know it is not reaped yet.
    pub(crate) fn kill(&self) {
        pty::signal_process_group(self.pid, libc::SIGKILL);
    }

    /// SIGHUP the program's process group, as closing a terminal does. The caller must know it
    /// is not reaped yet.
    pub(crate) fn hang_up(&self) {
        pty::signal_process_group(self.pid, libc::SIGHUP);
    }
}

/// A freshly started program, before its threads run.
pub(crate) struct Spawned {
    /// Kept by the session for its whole life.
    pub(crate) process: Process,
    /// Where the writer thread sends keys: a second handle on the master.
    pub(crate) writer: File,
    /// The reader's and waiter's parts.
    pub(crate) io: Io,
    /// The stdin feeder, for [`Stdin::Pipe`].
    pub(crate) stdin_feed: Option<StdinFeed>,
}

/// What the reader and waiter threads take with them.
pub(crate) struct Io {
    child: Child,
    /// The parent's copy of the slave, which the reader holds until the child exits; see
    /// [`read_output`].
    slave: OwnedFd,
    /// Closed by the waiter once the exit is recorded, which wakes the reader.
    exit_signal: PipeWriter,
    exit_signal_reader: PipeReader,
}

/// Open a pseudo-terminal of `size` and start `cmd` in it.
///
/// # Errors
///
/// `TermError::Pty`, `TermError::Pipe` or `TermError::Spawn`, as [`crate::Session::spawn`]
/// describes.
pub(crate) fn spawn(cmd: Command, size: Size) -> Result<Spawned, TermError> {
    let spawning = lock(&SPAWN_LOCK);
    let pty = pty::open(size).map_err(TermError::Pty)?;
    let writer = pty.master.try_clone().map_err(TermError::Pty)?;
    let (exit_signal_reader, exit_signal) = io::pipe().map_err(TermError::Pipe)?;
    let (child, stdin_feed) = spawn_on(cmd, &pty.slave)?;
    drop(spawning);
    Ok(Spawned {
        process: Process {
            master: pty.master,
            pid: child.id(),
        },
        writer,
        io: Io {
            child,
            slave: pty.slave,
            exit_signal,
            exit_signal_reader,
        },
        stdin_feed,
    })
}

impl Io {
    /// Start the waiter and reader threads.
    ///
    /// # Errors
    ///
    /// `TermError::Thread` if one can't start; the program is killed.
    pub(crate) fn start(
        self,
        shared: &Arc<Shared>,
        notify: impl Fn() + Send + 'static,
    ) -> Result<(), TermError> {
        let Io {
            child,
            slave,
            exit_signal,
            exit_signal_reader,
        } = self;
        // `Arc::clone` gives each thread its own reference-counted handle to the same state.
        let waiter = Arc::clone(shared);
        shared.start_thread("jake-term waiter", move || {
            reap(&waiter, child, exit_signal);
        })?;
        let reader = Arc::clone(shared);
        shared.start_thread("jake-term reader", move || {
            read_output(&reader, slave, &exit_signal_reader, &notify);
        })
    }
}

/// Fork and exec the program with the PTY `slave` as its controlling terminal, stdout and
/// stderr, and as stdin unless a pipe was asked for.
///
/// Must run under [`SPAWN_LOCK`], because the stdin pipe is created here.
///
/// # Returns
///
/// The child, plus the stdin feeder to run on its own thread when stdin is a pipe.
///
/// # Errors
///
/// `TermError::Pty` if the slave can't be duplicated, `TermError::Pipe` if the stdin pipe
/// can't be created, `TermError::Spawn` if the program can't be started.
fn spawn_on(cmd: Command, slave: &OwnedFd) -> Result<(Child, Option<StdinFeed>), TermError> {
    let mut command = process::Command::new(&cmd.program);
    command
        .args(cmd.args.iter().map(|arg| match arg {
            Arg::Plain(arg) | Arg::Raw(arg) => arg,
        }))
        .env_clear()
        .envs(cmd.env)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .stdout(slave.try_clone().map_err(TermError::Pty)?)
        .stderr(slave.try_clone().map_err(TermError::Pty)?);
    if let Some(cwd) = &cmd.cwd {
        command.current_dir(cwd);
    }
    let feed = match cmd.stdin {
        Stdin::Terminal => {
            command.stdin(slave.try_clone().map_err(TermError::Pty)?);
            None
        }
        Stdin::Pipe(source) => {
            let (reader, pipe) = io::pipe().map_err(TermError::Pipe)?;
            command.stdin(reader);
            Some(StdinFeed::new(source, pipe))
        }
    };
    let slave_fd = slave.as_raw_fd();
    // SAFETY: the closure runs in the forked child before exec, where only async-signal-safe
    // calls are allowed. It captures nothing but an integer and makes only async-signal-safe
    // libc calls (setsid, ioctl, sigemptyset, sigprocmask, signal); it never allocates or takes
    // a lock. `slave_fd` is open in the child because the parent keeps `slave` open until
    // `spawn` returns, and close-on-exec only closes it at exec.
    unsafe {
        command.pre_exec(move || pty::become_terminal_session_leader(slave_fd));
    }
    let child = command.spawn().map_err(|source| TermError::Spawn {
        program: cmd.program,
        source,
    })?;
    // `command` is dropped on return, closing its copies of the slave and of the pipe's read
    // end. Stray copies would keep the master from ever reporting EOF and the program from
    // seeing the end of its stdin; the one deliberate copy of the slave is the reader's.
    Ok((child, feed))
}

/// Waiter thread: wait for the child to exit, record its exit code, then close `exit_signal`
/// to wake the reader.
fn reap(shared: &Shared, mut child: Child, exit_signal: PipeWriter) {
    let exited = pty::wait_for_exit_without_reaping(child.id());
    shared.record_exit(|| exited.and_then(|()| child.wait()).map(exit_code));
    drop(exit_signal);
}

/// Reader thread: feed the program's output to the emulator until the program has exited and
/// its output is drained, then mark the session finished.
///
/// `slave` is the parent's copy of the PTY slave, held until the child has exited. On macOS,
/// an explicit close of the last slave descriptor throws away output the master hasn't read
/// yet. If the parent closed its copy right after spawning while a fast program had already
/// printed and begun exiting, that close would be the last one and the output would vanish.
/// While the copy is open, the child, as the terminal's session leader, can't finish exiting
/// until its output has been read. So once the exit is signalled, everything it wrote is in
/// the emulator, and the copy is closed so the master can reach EOF.
fn read_output(shared: &Shared, slave: OwnedFd, exit_signal: &PipeReader, notify: &dyn Fn()) {
    let master = &shared.process().master;
    // `vec![0; n]` allocates the buffer on the heap once, instead of 64 KiB of stack.
    let mut buffer = vec![0; READ_CHUNK];
    let mut sync_deadline = None;
    // `Option` lets the descriptor be closed mid-loop by taking it out (`take` + `drop`).
    let mut slave = Some(slave);
    let mut exited = false;
    loop {
        // Before the exit, wait for output, the exit signal, or the end of a synchronized
        // update. After it, only for output, and only while it keeps coming.
        let timeout = if exited {
            Some(DRAIN_IDLE)
        } else {
            sync_deadline
                .map(|deadline: Instant| deadline.saturating_duration_since(Instant::now()))
        };
        let mut fds = [pty::readable(master), pty::readable(exit_signal)];
        let watched = if exited { 1 } else { 2 };
        let ready = match pty::poll(&mut fds[..watched], timeout) {
            Ok(ready) => ready,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if ready == 0 {
            if exited {
                // Quiet since the exit: a background grandchild holds the terminal open.
                break;
            }
            // A program began a synchronized update (mode 2026) and never ended it.
            sync_deadline = shared.end_sync_update();
            notify();
            continue;
        }
        if watched == 2 && fds[1].revents != 0 {
            exited = true;
            drop(slave.take());
        }
        if fds[0].revents == 0 {
            continue;
        }
        // `master` reads through a shared reference: `Read` is implemented for `&File`.
        match (&*master).read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                sync_deadline = shared.feed(&buffer[..count]);
                notify();
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // EIO: every descriptor of the slave is closed. This is Linux's EOF.
            Err(_) => break,
        }
    }
    if !exited {
        // Output ended (or polling failed) before the exit signal arrived. The waiter closes
        // the pipe after recording the exit, which ends this read.
        let _ = (&*exit_signal).read_to_end(&mut Vec::new());
    }
    shared.finish();
    notify();
}

/// The shell convention: the exit code, or 128 + the signal number for a killed program.
fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .expect("a reaped process either exited or was killed by a signal")
}
