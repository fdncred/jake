//! Helpers shared by the end-to-end tests of every platform.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use jake_term::{Command, Session, Snapshot, plain_text};

/// Run `body` on its own thread and fail the test if it takes longer than `limit`, so a hang
/// fails instead of blocking the test run forever.
pub fn within<T: Send + 'static>(limit: Duration, body: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || {
        let result = body();
        let _ = done.send(());
        result
    });
    match finished.recv_timeout(limit) {
        // A disconnect means `body` panicked; `join` hands its panic over below.
        Ok(()) | Err(RecvTimeoutError::Disconnected) => match worker.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        },
        Err(RecvTimeoutError::Timeout) => panic!("test did not finish within {limit:?}"),
    }
}

/// `program args...` with the test's own environment, so `PATH` lookups work.
pub fn command(program: &str, args: &[&str]) -> Command {
    Command::new(program).args(args).envs(std::env::vars_os())
}

/// Spawn `cmd`, wait for it to finish, and return its exit code and final screen.
pub fn run(cmd: Command) -> (i32, Snapshot) {
    let session = Session::spawn(cmd, || {}).expect("spawn");
    let code = session.wait().expect("wait");
    assert_eq!(session.exit_code(), Some(code));
    (code, session.snapshot())
}

pub fn output(cmd: Command) -> String {
    plain_text(&run(cmd).1)
}

/// Poll snapshots until `condition` holds, failing after `limit`.
pub fn snapshot_when(
    session: &Session,
    limit: Duration,
    condition: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let deadline = Instant::now() + limit;
    loop {
        let snapshot = session.snapshot();
        if condition(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "condition never held: {snapshot:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

pub const LIMIT: Duration = Duration::from_secs(20);
