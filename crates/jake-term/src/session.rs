//! A running program: its terminal, the threads that service it, and the state they share.
//!
//! Four threads serve each session (five with a stdin pipe):
//!
//! * the reader hands the program's output to the emulator thread;
//! * the emulator owns the terminal emulator: it parses that output, answers snapshot requests,
//!   times out synchronized updates and calls `notify` (see the `emulator` module);
//! * the waiter blocks until the child exits and records its exit code;
//! * the writer forwards keyboard input and emulator replies to the terminal, so neither the UI
//!   nor the emulator ever blocks on a full input queue;
//! * the stdin feeder, for [`Stdin::Pipe`](crate::Stdin::Pipe), copies the reader into the pipe.
//!
//! How the terminal is made and how the reader and waiter work differ by platform; see the
//! `sys` module. [`Session::interrupt`] adds a short-lived timer thread.

use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crate::emulator::{self, Request};
use crate::screen::{Modes, Snapshot};
use crate::sys::{self, Spawned};
use crate::{Command, Size, TermError};

/// How long [`Session::interrupt`] gives the program to exit before killing it.
const INTERRUPT_GRACE: Duration = Duration::from_secs(1);
/// ETX, the byte ctrl-c sends. The terminal turns it into an interrupt: SIGINT on Unix,
/// CTRL_C_EVENT on Windows.
const CTRL_C: u8 = 0x03;

/// A program running (or finished) in a pseudo-terminal.
///
/// `Session` is `Send + Sync`: share it between the UI and worker threads behind an `Arc`.
/// Dropping the last handle while the program still runs ends it, as closing a terminal
/// window does: SIGHUP on Unix, and the end of its process tree on Windows.
pub struct Session {
    shared: Arc<Shared>,
}

/// State shared by the [`Session`] handle and its threads.
pub(crate) struct Shared {
    /// Work for the emulator thread, which ends once every sender is gone.
    emulator: SyncSender<Request>,
    state: Arc<State>,
    /// Bytes for the writer thread to send to the terminal.
    input: Sender<Vec<u8>>,
    /// The program and its terminal, as the platform keeps them.
    process: sys::Process,
}

/// What the emulator thread publishes. It shares this, and not [`Shared`], so that no thread
/// holds a sender to its own queue and the emulator thread ends with the session.
#[derive(Default)]
pub(crate) struct State {
    /// Bumped whenever the snapshot would change.
    pub(crate) generation: AtomicU64,
    /// The program's [`Modes`], as [`Modes::to_bits`] packs them.
    pub(crate) modes: AtomicU8,
    pub(crate) status: Mutex<Status>,
    /// Signalled when `status` changes.
    pub(crate) status_changed: Condvar,
}

#[derive(Default)]
pub(crate) struct Status {
    /// Set by the waiter once the child is reaped.
    exit: Option<Result<i32, Arc<io::Error>>>,
    /// Set by the emulator once the child exited *and* all its output is in the emulator.
    pub(crate) finished: bool,
}

/// Lock `mutex` even if a thread panicked while holding it. A poisoned lock only means a panic
/// happened mid-update; the screen state is still the best picture available.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Session {
    /// Start `cmd` in a new pseudo-terminal.
    ///
    /// # Arguments
    ///
    /// * `cmd` - What to run and how.
    /// * `notify` - Called from the emulator thread whenever the screen changed or the program
    ///   finished, so the UI can schedule a repaint. Calls can come in fast bursts; coalesce
    ///   them. The emulator waits for each call, so it must not call into this `Session`: a
    ///   snapshot taken inside it would wait forever. `impl Fn() + Send + Sync + 'static` means
    ///   any closure that can be called repeatedly, from another thread, and doesn't borrow
    ///   short-lived data.
    ///
    /// # Returns
    ///
    /// The session, with the program already running.
    ///
    /// # Errors
    ///
    /// * `TermError::Pty` - the pseudo-terminal could not be opened or configured, or the
    ///   terminal emulator could not be created.
    /// * `TermError::Pipe` - an internal pipe could not be created.
    /// * `TermError::Spawn` - the program could not be started.
    /// * `TermError::Thread` - a background thread could not be started (the program is killed).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use jake_term::{Command, Session, plain_text};
    ///
    /// let cmd = Command::new("ls").envs(std::env::vars_os());
    /// let session = Session::spawn(cmd, || {})?;
    /// let code = session.wait()?;
    /// println!("{} (exit {code})", plain_text(&session.snapshot()));
    /// # Ok::<(), jake_term::TermError>(())
    /// ```
    pub fn spawn(
        cmd: Command,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<Session, TermError> {
        let size = cmd.clamped_size();
        let (input, input_queue) = mpsc::channel();
        let state = Arc::new(State::default());
        // The emulator starts first, so a program never runs without one.
        let emulator = emulator::start(size, input.clone(), Arc::clone(&state), notify)?;

        // A struct pattern takes the value apart into its fields, like tuple unpacking.
        let Spawned {
            process,
            writer,
            io,
            stdin_feed,
        } = sys::spawn(cmd, size)?;
        let shared = Arc::new(Shared {
            emulator,
            state,
            input,
            process,
        });

        // `move` closures take ownership of what they capture, like a Python closure that
        // holds the only reference.
        shared.start_thread("jake-term writer", move || {
            forward_input(writer, &input_queue);
        })?;
        io.start(&shared)?;
        if let Some(feed) = stdin_feed {
            shared.start_thread("jake-term stdin", move || feed.run())?;
        }
        Ok(Session { shared })
    }

    /// Send keyboard or paste bytes to the program, as if typed into its terminal.
    ///
    /// # Arguments
    ///
    /// * `bytes` - Raw bytes, e.g. from [`crate::keys::encode`] or [`crate::keys::encode_paste`].
    ///
    /// # Errors
    ///
    /// Returns `TermError::Exited` if the program has exited.
    pub fn write_input(&self, bytes: &[u8]) -> Result<(), TermError> {
        if lock(&self.shared.state.status).exit.is_some() {
            return Err(TermError::Exited);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        self.shared
            .input
            .send(bytes.to_vec())
            .map_err(|_| TermError::Exited)
    }

    /// Change the terminal size: the emulator reflows and the program learns the new size
    /// (SIGWINCH on Unix).
    ///
    /// # Arguments
    ///
    /// * `size` - New size; clamped to at least 2x1.
    pub fn resize(&self, size: Size) {
        let size = size.clamped();
        // Queued before the program learns the size, so output drawn for the new size is parsed
        // at the new size. Telling the terminal only fails once the program is gone, when the
        // size no longer matters.
        let _ = self.shared.emulator.send(Request::Resize(size));
        self.shared.process.resize(size);
    }

    /// Stop the program the way ctrl-c does: send ETX (0x03), which the terminal turns into an
    /// interrupt. Programs that read raw keys (vim, less) don't stop on it, so if the program
    /// hasn't exited one second later, it is killed with everything it started.
    pub fn interrupt(&self) {
        if self.write_input(&[CTRL_C]).is_err() {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let timer = thread::Builder::new()
            .name("jake-term interrupt".to_owned())
            .spawn(move || shared.kill_unless_exited_within(INTERRUPT_GRACE));
        if timer.is_err() {
            self.kill();
        }
    }

    /// Kill the program and everything it started: its process group with SIGKILL on Unix, its
    /// job object on Windows. Does nothing once the program has exited.
    pub fn kill(&self) {
        self.shared.kill();
    }

    /// Block until the program has exited and all of its output is in the emulator.
    ///
    /// # Returns
    ///
    /// The exit code, or 128 + the signal number if a signal killed the program.
    ///
    /// # Errors
    ///
    /// Returns `TermError::Wait` if the OS could not report the program's exit status.
    pub fn wait(&self) -> Result<i32, TermError> {
        let status = self
            .shared
            .state
            .status_changed
            .wait_while(lock(&self.shared.state.status), |status| !status.finished)
            .unwrap_or_else(PoisonError::into_inner);
        // `finished` is only set after the waiter recorded `exit`.
        match &status.exit {
            Some(Ok(code)) => Ok(*code),
            Some(Err(error)) => Err(TermError::Wait(Arc::clone(error))),
            None => Err(TermError::Wait(Arc::new(io::Error::other(
                "the program finished without an exit status",
            )))),
        }
    }

    /// Like [`Self::wait`], but gives up after `timeout`, so a caller can also watch for
    /// something else, such as a request to stop.
    ///
    /// # Arguments
    ///
    /// * `timeout` - The longest to block.
    ///
    /// # Returns
    ///
    /// `None` if the program is still running (or its output is still being processed) when
    /// `timeout` passes, otherwise what [`Self::wait`] returns.
    ///
    /// # Errors
    ///
    /// Returns `TermError::Wait` if the OS could not report the program's exit status.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<i32, TermError>> {
        let (status, _timeout) = self
            .shared
            .state
            .status_changed
            .wait_timeout_while(lock(&self.shared.state.status), timeout, |status| {
                !status.finished
            })
            .unwrap_or_else(PoisonError::into_inner);
        if !status.finished {
            return None;
        }
        drop(status);
        Some(self.wait())
    }

    /// The exit code, once the program has exited and all of its output is in the emulator.
    ///
    /// # Returns
    ///
    /// `None` while the program runs (or its output is still being processed), and also if
    /// waiting for it failed; [`Self::wait`] reports that error.
    pub fn exit_code(&self) -> Option<i32> {
        let status = lock(&self.shared.state.status);
        match &status.exit {
            Some(Ok(code)) if status.finished => Some(*code),
            Some(_) | None => None,
        }
    }

    /// Take a picture of the screen for painting.
    ///
    /// # Returns
    ///
    /// The current screen; during a synchronized update (mode 2026), the screen as it was
    /// before the update began. History rows are read from the emulator once, so a snapshot
    /// costs a copy of the scrollback plus a read of the visible rows; check
    /// [`Self::generation`] first to skip work when nothing changed.
    pub fn snapshot(&self) -> Snapshot {
        let (answer, answered) = mpsc::channel();
        if self.shared.emulator.send(Request::Snapshot(answer)).is_ok()
            && let Ok(snapshot) = answered.recv()
        {
            return snapshot;
        }
        // The emulator thread outlives every handle unless it panicked.
        Snapshot::empty(self.generation())
    }

    /// The current change counter.
    ///
    /// # Returns
    ///
    /// A number that grows whenever the screen changes. A snapshot taken now has this
    /// generation, or an older one while a synchronized update holds the screen back.
    pub fn generation(&self) -> u64 {
        self.shared.state.generation.load(Ordering::Acquire)
    }

    /// The terminal modes the program has switched on.
    ///
    /// # Returns
    ///
    /// The modes [`crate::keys::encode`] and [`crate::keys::encode_paste`] need.
    pub fn modes(&self) -> Modes {
        Modes::from_bits(self.shared.state.modes.load(Ordering::Acquire))
    }

    /// The program's process id. On Unix it is also its process group id.
    ///
    /// # Returns
    ///
    /// The pid.
    pub fn pid(&self) -> u32 {
        self.shared.process.pid()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.hang_up();
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Session")
            .field("pid", &self.pid())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The program and its terminal.
    pub(crate) fn process(&self) -> &sys::Process {
        &self.process
    }

    /// Start a detached background thread. If the OS refuses, kill the program, which would
    /// otherwise run unsupervised.
    pub(crate) fn start_thread(
        &self,
        name: &str,
        body: impl FnOnce() + Send + 'static,
    ) -> Result<(), TermError> {
        match thread::Builder::new().name(name.to_owned()).spawn(body) {
            Ok(_detached) => Ok(()),
            Err(error) => {
                self.kill();
                Err(TermError::Thread(error))
            }
        }
    }

    /// Kill the program unless it was already reaped (after which its pid could belong to an
    /// unrelated process).
    fn kill(&self) {
        let status = lock(&self.state.status);
        if status.exit.is_none() {
            self.process.kill();
        }
    }

    /// End the program as closing its terminal would, unless it was already reaped.
    fn hang_up(&self) {
        let status = lock(&self.state.status);
        if status.exit.is_none() {
            self.process.hang_up();
        }
    }

    fn kill_unless_exited_within(&self, grace: Duration) {
        let status = lock(&self.state.status);
        let (status, _timeout) = self
            .state
            .status_changed
            .wait_timeout_while(status, grace, |status| status.exit.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        if status.exit.is_none() {
            self.process.kill();
        }
    }

    /// Record the program's exit. `outcome` runs under the status lock, so a kill never races
    /// the reap that frees the program's pid.
    ///
    /// # Arguments
    ///
    /// * `outcome` - Reaps the program and returns its exit code.
    pub(crate) fn record_exit(&self, outcome: impl FnOnce() -> io::Result<i32>) {
        let mut status = lock(&self.state.status);
        status.exit = Some(outcome().map_err(Arc::new));
        self.state.status_changed.notify_all();
    }

    /// Block until the waiter has recorded the program's exit.
    #[cfg(windows)]
    pub(crate) fn wait_for_exit(&self) {
        let _status = self
            .state
            .status_changed
            .wait_while(lock(&self.state.status), |status| status.exit.is_none())
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// Hand program output to the emulator thread. Blocks while the emulator is a full queue
    /// behind, which in turn holds the program back.
    pub(crate) fn feed(&self, bytes: &[u8]) {
        // Sending fails only once the emulator thread is gone, and then nothing shows output.
        let _ = self.emulator.send(Request::Output(bytes.to_vec()));
    }

    /// Tell the emulator thread that the program has exited and all of its output was fed, so
    /// it marks the session finished. The exit must already be recorded.
    pub(crate) fn finish(&self) {
        let _ = self.emulator.send(Request::Finish);
    }
}

/// Writer thread: send queued input to the terminal until the session is dropped or the
/// terminal is gone.
fn forward_input(mut terminal: impl Write, input: &Receiver<Vec<u8>>) {
    for bytes in input {
        if terminal.write_all(&bytes).is_err() {
            break;
        }
    }
}
