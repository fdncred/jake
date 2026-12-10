//! The process's own standard streams.
//!
//! A GUI app has no terminal: started from Finder or Explorer its output
//! goes nowhere, and started from a shell, a nushell command that reads
//! stdin would wait on that shell's terminal forever. So stdin reads from
//! the null device (`/dev/null`, `NUL`), and whatever is written to stdout
//! or stderr (nushell warnings, plugin messages) is collected and shown in
//! the transcript, and also copied to the original stderr for whoever
//! launched jake.

use std::fs::File;
use std::io::{Read, Write};
use std::sync::Mutex;

/// Where collected output goes.
type Sink = Box<dyn Fn(String) + Send>;

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Sends collected output to `sink`, replacing any earlier one.
///
/// # Arguments
///
/// * `sink` - Called with each chunk of text written to stdout or stderr.
pub fn set_sink(sink: impl Fn(String) + Send + 'static) {
    if let Ok(mut slot) = SINK.lock() {
        *slot = Some(Box::new(sink));
    }
}

fn deliver(text: String) {
    if let Ok(slot) = SINK.lock()
        && let Some(sink) = slot.as_ref()
    {
        sink(text);
    }
}

/// Points stdin at `/dev/null` and collects stdout and stderr.
///
/// # Returns
///
/// A handle on the original stderr, for logging, or `None` when the streams
/// could not be redirected and were left alone.
#[cfg(unix)]
pub fn redirect() -> Option<File> {
    use std::os::fd::{AsFd, AsRawFd};

    let null = File::options()
        .read(true)
        .write(true)
        .open("/dev/null")
        .ok()?;
    let (reader, writer) = std::io::pipe().ok()?;
    let original = File::from(std::io::stderr().as_fd().try_clone_to_owned().ok()?);
    // SAFETY: `dup2` atomically replaces the standard descriptors with
    // valid open ones; the sources stay owned by `null` and `writer`.
    let redirected = unsafe {
        libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) >= 0
            && libc::dup2(writer.as_raw_fd(), libc::STDOUT_FILENO) >= 0
            && libc::dup2(writer.as_raw_fd(), libc::STDERR_FILENO) >= 0
    };
    if !redirected {
        return None;
    }
    let tee = original.try_clone().ok();
    std::thread::Builder::new()
        .name("jake-stdio".into())
        .spawn(move || pump(reader, tee))
        .ok()?;
    Some(original)
}

/// Points stdin at `NUL` and collects stdout and stderr.
///
/// # Returns
///
/// A handle on the original stderr, for logging, or on `NUL` when there was
/// none; `None` when the streams could not be redirected and were left
/// alone.
#[cfg(windows)]
pub fn redirect() -> Option<File> {
    use std::os::windows::io::{FromRawHandle, IntoRawHandle};

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };

    let null = File::options().read(true).write(true).open("NUL").ok()?;
    let (reader, writer) = std::io::pipe().ok()?;
    // SAFETY: `GetStdHandle` has no preconditions.
    let original = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    // `into_raw_handle` gives up ownership: the handles now belong to the
    // process's standard handle table and must stay open for its whole life.
    let writer = writer.into_raw_handle();
    // SAFETY: both handles are open, and nothing ever closes them.
    let redirected = unsafe {
        SetStdHandle(STD_INPUT_HANDLE, null.into_raw_handle()) != 0
            && SetStdHandle(STD_OUTPUT_HANDLE, writer) != 0
            && SetStdHandle(STD_ERROR_HANDLE, writer) != 0
    };
    if !redirected {
        return None;
    }
    let original = if original.is_null() || original == INVALID_HANDLE_VALUE {
        // Started from Explorer: there is nobody to copy output to.
        File::options().write(true).open("NUL").ok()?
    } else {
        // SAFETY: the standard handle table no longer refers to `original`,
        // so this `File` is its only owner.
        unsafe { File::from_raw_handle(original) }
    };
    let tee = original.try_clone().ok();
    std::thread::Builder::new()
        .name("jake-stdio".into())
        .spawn(move || pump(reader, tee))
        .ok()?;
    Some(original)
}

/// Reads the pipe until every writer is gone, passing text on.
fn pump(mut reader: impl Read, mut tee: Option<File>) {
    let mut buffer = vec![0; 8192];
    let mut pending = Vec::new();
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let chunk = &buffer[..read];
        if let Some(tee) = tee.as_mut() {
            let _ = tee.write_all(chunk);
        }
        pending.extend_from_slice(chunk);
        // Hand on whole lines; keep a partial line, and any split UTF-8
        // character, for the next read.
        if let Some(end) = pending.iter().rposition(|byte| *byte == b'\n') {
            let rest = pending.split_off(end + 1);
            let text = String::from_utf8_lossy(&pending).into_owned();
            pending = rest;
            deliver(text);
        }
    }
    if !pending.is_empty() {
        deliver(String::from_utf8_lossy(&pending).into_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pump_hands_on_whole_lines_and_the_tail() {
        let (sender, receiver) = std::sync::mpsc::channel();
        set_sink(move |text| {
            let _ = sender.send(text);
        });

        pump(&b"one\ntw"[..], None);

        let received: Vec<String> = receiver.try_iter().collect();
        assert_eq!(received, vec!["one\n".to_string(), "tw".to_string()]);
    }
}
