//! Safe wrappers over the libc calls that create and drive a pseudo-terminal.
//!
//! Every `unsafe` block in the crate that talks to the OS lives here, next to its SAFETY note.

use std::fs::File;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::time::Duration;

use crate::Size;

/// Signals the child must start with at their default action. Handlers are reset by `exec`
/// anyway, but an *ignored* signal stays ignored across `exec`, and a host app (a shell, a GUI
/// toolkit) may ignore the job-control signals. A child that ignores SIGINT can't be stopped
/// with ctrl-c.
const DEFAULT_SIGNALS: [libc::c_int; 10] = [
    libc::SIGCHLD,
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGALRM,
    libc::SIGPIPE,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
];

/// The two ends of a freshly opened pseudo-terminal.
pub(crate) struct Pty {
    /// The side the emulator reads output from and writes keystrokes to.
    pub master: File,
    /// The side the child uses as its terminal.
    pub slave: OwnedFd,
}

/// Open a pseudo-terminal of `size` with close-on-exec set on both ends, so the descriptors only
/// reach the child through the explicit stdio set up in [`crate::Command`].
///
/// Opening and spawning must happen under one process-wide lock (see `unix::SPAWN_LOCK`):
/// `openpty` cannot set close-on-exec atomically, and a fork from another thread in between would
/// leak the slave into an unrelated process, which keeps the master from ever seeing EOF.
pub(crate) fn open(size: Size) -> io::Result<Pty> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;
    let mut window = window_size(size);
    // SAFETY: the out-pointers are valid for writes. A null name means "don't report the device
    // path" and a null termios means "default settings"; both are allowed by openpty(3).
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            ptr::null_mut(),
            ptr::null_mut(),
            // A raw pointer, since macOS declares this argument `*mut` and Linux `*const`.
            &raw mut window,
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty succeeded, so both descriptors are open and nothing else owns them.
    // `OwnedFd` closes them when dropped, like a Python file object used in a `with` block.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    set_cloexec(master.as_fd())?;
    set_cloexec(slave.as_fd())?;
    enable_utf8_input(slave.as_fd())?;
    Ok(Pty {
        master: File::from(master),
        slave,
    })
}

fn window_size(size: Size) -> libc::winsize {
    libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn set_cloexec(fd: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: F_SETFD only changes the descriptor flags of a descriptor we hold open.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Tell the line discipline that input is UTF-8, so backspace in cooked mode (e.g. `cat`
/// reading a line) erases a whole multibyte character instead of its last byte.
fn enable_utf8_input(slave: BorrowedFd<'_>) -> io::Result<()> {
    let mut settings = MaybeUninit::<libc::termios>::uninit();
    // SAFETY: tcgetattr fully initializes `settings` when it returns 0, and only then is it read.
    unsafe {
        if libc::tcgetattr(slave.as_raw_fd(), settings.as_mut_ptr()) == -1 {
            return Err(io::Error::last_os_error());
        }
        let mut settings = settings.assume_init();
        settings.c_iflag |= libc::IUTF8;
        if libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &settings) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Tell the kernel the terminal is now `size`. The kernel sends SIGWINCH to the foreground
/// process group, which is how full-screen programs learn to redraw.
///
/// # Errors
///
/// Returns the OS error if the ioctl fails.
pub(crate) fn set_window_size(master: &File, size: Size) -> io::Result<()> {
    let window = window_size(size);
    // SAFETY: TIOCSWINSZ reads one `winsize` through the pointer, which is valid for the call.
    // `as _` adapts the request constant to the platform's ioctl request type.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &window) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Make the forked child a session leader whose controlling terminal is the PTY slave, with
/// default signal handling. Runs in the child between `fork` and `exec`.
///
/// # Arguments
///
/// * `slave` - Raw descriptor of the PTY slave, inherited from the parent across `fork`.
///
/// # Errors
///
/// Returns the OS error from `setsid` or `ioctl(TIOCSCTTY)`; the parent's `spawn` reports it.
pub(crate) fn become_terminal_session_leader(slave: RawFd) -> io::Result<()> {
    // SAFETY: setsid, ioctl, sigemptyset, sigprocmask and signal are all async-signal-safe and
    // touch nothing but the stack-local signal set, so they are sound to call in a forked child
    // of a multithreaded parent. `io::Error::last_os_error` only reads errno and allocates
    // nothing.
    unsafe {
        // A new session detaches the child from the app's terminal (if any) and makes it the
        // leader of a new process group whose id is its pid.
        if libc::setsid() == -1 {
            return Err(io::Error::last_os_error());
        }
        // Without a controlling terminal, /dev/tty fails and ctrl-c on the master sends no
        // SIGINT.
        if libc::ioctl(slave, libc::TIOCSCTTY as _, 0) == -1 {
            return Err(io::Error::last_os_error());
        }
        // The signal mask survives `exec` and std leaves it as the spawning thread had it.
        let mut unblocked = MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigemptyset(unblocked.as_mut_ptr());
        libc::sigprocmask(libc::SIG_SETMASK, unblocked.as_ptr(), ptr::null_mut());
        for signal in DEFAULT_SIGNALS {
            libc::signal(signal, libc::SIG_DFL);
        }
    }
    Ok(())
}

/// Wait until one of `fds` is readable or `timeout` passes (`None` waits forever).
///
/// # Arguments
///
/// * `fds` - Descriptors to watch for input; `revents` is filled in on return.
/// * `timeout` - How long to wait at most, rounded up to whole milliseconds.
///
/// # Returns
///
/// The number of descriptors with events; 0 means the timeout passed.
///
/// # Errors
///
/// Returns the OS error from poll(2), including `ErrorKind::Interrupted` for EINTR.
pub(crate) fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<usize> {
    let timeout_ms = timeout.map_or(-1, |timeout| {
        libc::c_int::try_from(timeout.as_micros().div_ceil(1000)).unwrap_or(libc::c_int::MAX)
    });
    let count = libc::nfds_t::try_from(fds.len()).unwrap_or(libc::nfds_t::MAX);
    // SAFETY: `fds` is an exclusively borrowed slice of `count` pollfd structs for the whole call.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), count, timeout_ms) };
    // A negative result means failure; `try_from` turns exactly that case into the errno error.
    usize::try_from(ready).map_err(|_| io::Error::last_os_error())
}

/// A pollfd entry that asks for "readable" on `fd`.
pub(crate) fn readable(fd: &impl AsRawFd) -> libc::pollfd {
    libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    }
}

/// Block until child `pid` has exited, *without* reaping it. The zombie keeps its pid (and
/// process group id) reserved, so a signal sent before the real reap can't hit a recycled pid.
///
/// # Errors
///
/// Returns the OS error from waitid(2), e.g. ECHILD if something else already reaped the child.
pub(crate) fn wait_for_exit_without_reaping(pid: u32) -> io::Result<()> {
    loop {
        let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: `info` is valid for writes of one siginfo_t; WNOWAIT leaves the child waitable.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                libc::id_t::from(pid),
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Send `signal` to process group `pid`, which `setsid` made the child's own group.
/// The caller must know the child has not been reaped yet.
pub(crate) fn signal_process_group(pid: u32, signal: libc::c_int) {
    let Ok(group) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: killpg only sends a signal. The group can't be a recycled one because the caller
    // checked, under the status lock, that the child (the group's leader) is not reaped yet.
    // A failure (ESRCH: the group is already gone) needs no handling.
    unsafe { libc::killpg(group, signal) };
}
