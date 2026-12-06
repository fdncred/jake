//! End-to-end tests that run real programs in a Windows pseudo console.
#![cfg(windows)]

mod common;

use std::io::Cursor;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use common::{LIMIT, command, output, run, snapshot_when, within};
use jake_term::{Command, Session, Size, Stdin, TermError, plain_text};

/// `cmd.exe` running `script`, which goes in as written: cmd parses its own command line.
fn cmd(script: &str) -> Command {
    command("cmd.exe", &["/d", "/c"]).raw_arg(script)
}

/// A fresh, empty directory for one test's files.
fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jake-term-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create a scratch directory");
    dir
}

#[test]
fn output_reaches_the_screen_from_a_redirected_parent() {
    within(LIMIT, || {
        let text = output(cmd("echo hello from the console"));

        assert!(text.contains("hello from the console"), "{text:?}");
    });
}

#[test]
fn output_starts_on_the_first_row() {
    within(LIMIT, || {
        let text = output(cmd("echo first"));

        assert_eq!(text.lines().next(), Some("first"), "{text:?}");
    });
}

#[test]
fn exit_codes_are_reported() {
    within(LIMIT, || {
        assert_eq!(run(cmd("exit 3")).0, 3);
        assert_eq!(run(cmd("exit 0")).0, 0);
    });
}

#[test]
fn all_output_is_drained_before_wait_returns() {
    within(LIMIT, || {
        let text = output(cmd("for /l %i in (1,1,300) do @echo line %i"));

        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        assert!(lines.contains(&"line 1"), "{text:?}");
        assert!(lines.contains(&"line 300"), "{text:?}");
    });
}

#[test]
fn terminal_variables_are_set() {
    within(LIMIT, || {
        let text = output(cmd("echo %TERM% %COLORTERM%"));

        assert!(text.contains("xterm-256color truecolor"), "{text:?}");
    });
}

#[test]
fn quoted_arguments_and_piped_stdin_reach_the_program() {
    within(LIMIT, || {
        let input = Cursor::new(b"x two words y\r\nnope\r\n".to_vec());
        let findstr = command("findstr.exe", &["/c:two words"]).stdin(Stdin::Pipe(Box::new(input)));

        let (code, snapshot) = run(findstr);

        let text = plain_text(&snapshot);
        assert_eq!(code, 0, "{text:?}");
        assert!(text.contains("x two words y"), "{text:?}");
        assert!(!text.contains("nope"), "{text:?}");
    });
}

#[test]
fn keyboard_input_reaches_the_program() {
    within(LIMIT, || {
        let session = Session::spawn(
            command("cmd.exe", &["/v:on", "/d", "/c"])
                .raw_arg("set /p name=Name? & echo hello !name!"),
            || {},
        )
        .expect("spawn");
        snapshot_when(&session, LIMIT, |screen| {
            plain_text(screen).contains("Name?")
        });

        session.write_input(b"jake\r").expect("input");

        assert_eq!(session.wait().expect("wait"), 0);
        assert!(plain_text(&session.snapshot()).contains("hello jake"));
    });
}

#[test]
fn resize_reaches_the_program() {
    within(LIMIT, || {
        let session = Session::spawn(
            cmd("ping -n 2 127.0.0.1 >nul & mode con").size(Size { cols: 80, rows: 24 }),
            || {},
        )
        .expect("spawn");

        session.resize(Size {
            cols: 100,
            rows: 30,
        });

        session.wait().expect("wait");
        let text = plain_text(&session.snapshot());
        assert!(
            text.lines()
                .any(|line| line.contains("Columns:") && line.contains("100")),
            "{text:?}"
        );
    });
}

#[test]
fn interrupt_stops_a_program() {
    within(LIMIT, || {
        let session =
            Session::spawn(command("ping.exe", &["-n", "30", "127.0.0.1"]), || {}).expect("spawn");
        snapshot_when(&session, LIMIT, |screen| {
            plain_text(screen).contains("127.0.0.1")
        });
        let started = Instant::now();

        session.interrupt();

        session.wait().expect("wait");
        assert!(started.elapsed() < Duration::from_secs(5));
    });
}

#[test]
fn kill_ends_the_program_and_what_it_started() {
    within(LIMIT, || {
        let dir = scratch("kill");
        let marker = dir.join("survived");
        // A grandchild that leaves a file behind if it outlives the kill.
        let script = format!(
            r#"cmd /d /c "ping -n 3 127.0.0.1 >nul & echo alive> {}""#,
            marker.display()
        );
        let session = Session::spawn(cmd(&script), || {}).expect("spawn");
        thread::sleep(Duration::from_millis(500));
        let started = Instant::now();

        session.kill();

        assert_eq!(session.wait().expect("wait"), 1);
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_secs(4));
        assert!(!marker.exists(), "the grandchild outlived the kill");
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn batch_files_get_their_arguments_intact() {
    within(LIMIT, || {
        let dir = scratch("batch");
        let script = dir.join("args.cmd");
        std::fs::write(&script, "@echo [%1] [%2] [%3]\r\n").expect("write the script");
        let program = script.to_str().expect("a UTF-8 temp path");

        let text = output(command(program, &["two words", "a&ver", "100%PATH%"]));

        assert!(
            text.contains(r#"["two words"] ["a&ver"] ["100%PATH%"]"#),
            "{text:?}"
        );
        assert!(!text.contains("Microsoft Windows"), "`ver` ran: {text:?}");
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn missing_program_is_a_spawn_error() {
    let missing = Command::new(r"C:\no\such\program.exe").envs(std::env::vars_os());

    let error = Session::spawn(missing, || {}).expect_err("no such program");

    assert!(matches!(error, TermError::Spawn { .. }), "{error:?}");
}
