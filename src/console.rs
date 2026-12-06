//! A hidden console for jake itself, on Windows.
//!
//! A GUI program has no console, so every console program it starts (a
//! piped external, a plugin) would get a console window of its own, which
//! pops up on screen and, for a plugin, stays there. Instead jake keeps a
//! console nobody sees: an idle `cmd.exe` holds a pseudo console open, jake
//! attaches to it, and the programs jake starts share it.

use std::time::Duration;

use jake_term::{Command, Session};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
use windows_sys::Win32::System::Console::{AttachConsole, GetConsoleWindow};

/// How long to keep trying to attach while the helper starts up.
const ATTACH_TRIES: u32 = 100;
const ATTACH_RETRY: Duration = Duration::from_millis(10);

/// Attaches jake to a hidden console, unless it already has a console of
/// its own (a debug build started from a terminal, or a console without a
/// window).
///
/// Call it before [`crate::stdio::redirect`], which then points the standard
/// handles away from the console.
///
/// # Returns
///
/// Whether jake is now attached to a hidden console.
pub fn attach_hidden() -> bool {
    // SAFETY: `GetConsoleWindow` has no preconditions.
    if !unsafe { GetConsoleWindow() }.is_null() {
        return false;
    }
    // `/k` keeps the shell waiting for input that never comes; `/d` skips
    // the registry's AutoRun commands.
    let helper = Command::new("cmd.exe")
        .args(["/d", "/k"])
        .envs(std::env::vars_os());
    let Ok(helper) = Session::spawn(helper, || {}) else {
        return false;
    };
    for _ in 0..ATTACH_TRIES {
        // SAFETY: `AttachConsole` has no preconditions; it fails until the
        // helper's console is ready.
        if unsafe { AttachConsole(helper.pid()) } != 0 {
            // The session must outlive every program attached to its
            // console, jake included: closing it ends them all. `forget`
            // keeps it for the rest of the process's life, and the session's
            // job object ends the helper when jake exits.
            std::mem::forget(helper);
            return true;
        }
        // SAFETY: `GetLastError` has no preconditions.
        if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
            // Already attached to a console, one without a window.
            return false;
        }
        std::thread::sleep(ATTACH_RETRY);
    }
    false
}
