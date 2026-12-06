//! The hidden console a Windows release build attaches to. In a file of its
//! own, so the test runs in its own process: it gives up the console it was
//! started with, as a GUI program starts with none.
#![cfg(windows)]

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

/// The processes attached to this process's console.
fn console_processes() -> Vec<u32> {
    let mut pids = vec![0; 64];
    // SAFETY: the buffer holds as many pids as the count says.
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 64) };
    pids.truncate(usize::try_from(count).unwrap_or(0).min(64));
    pids
}

#[test]
fn programs_started_after_attaching_share_the_hidden_console() {
    // SAFETY: `FreeConsole` has no preconditions.
    unsafe { FreeConsole() };

    let attached = jake::console::attach_hidden();

    assert!(attached, "a process without a console should attach");
    let mut ping = Command::new("ping.exe")
        .args(["-n", "5", "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .expect("ping starts");
    let deadline = Instant::now() + Duration::from_secs(3);
    let shared = loop {
        if console_processes().contains(&ping.id()) {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let _ = ping.kill();
    let _ = ping.wait();
    assert!(
        shared,
        "a console program should join jake's console, not open its own"
    );
}
