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
use std::sync::{Mutex, OnceLock};

/// Where collected output goes.
type Sink = Box<dyn Fn(String) + Send>;

static SINK: OnceLock<Mutex<Option<Sink>>> = OnceLock::new();

/// Sends collected output to `sink`, replacing any earlier one.
///
/// # Arguments
///
/// * `sink` - Called with each chunk of text written to stdout or stderr.
pub fn set_sink(sink: impl Fn(String) + Send + 'static) {
    let slot = SINK.get_or_init(|| Mutex::new(None));
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(Box::new(sink));
    }
}

fn deliver(text: String) {
    let Some(slot) = SINK.get() else {
        return;
    };
    if let Ok(slot) = slot.lock()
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
    use std::os::fd::{FromRawFd, OwnedFd};

    let null = File::options()
        .read(true)
        .write(true)
        .open("/dev/null")
        .ok()?;
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for the two descriptors `pipe` writes.
    if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `pipe` succeeded, so both are open descriptors that nothing
    // else owns; `OwnedFd` closes them when dropped.
    let (reader, writer) =
        unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    // SAFETY: duplicating descriptor 2 has no preconditions; the result is
    // checked before it is owned.
    let original = unsafe { libc::dup(libc::STDERR_FILENO) };
    if original < 0 {
        return None;
    }
    // SAFETY: `original` is a fresh descriptor nothing else owns.
    let original = unsafe { File::from_raw_fd(original) };

    use std::os::fd::AsRawFd;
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
        .spawn(move || pump(File::from(reader), tee))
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
        let input = tempfile_with(b"one\ntw");

        pump(input, None);

        let received: Vec<String> = receiver.try_iter().collect();
        assert_eq!(received, vec!["one\n".to_string(), "tw".to_string()]);
    }

    fn tempfile_with(bytes: &[u8]) -> File {
        let path = std::env::temp_dir().join(format!("jake-stdio-test-{}", std::process::id()));
        std::fs::write(&path, bytes).expect("write temp file");
        let file = File::open(&path).expect("open temp file");
        let _ = std::fs::remove_file(&path);
        file
    }
}
