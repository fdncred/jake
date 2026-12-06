//! End-to-end tests that run real programs in a Unix pseudo-terminal.
#![cfg(unix)]

mod common;

use std::io::Cursor;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::{LIMIT, command, output, run, snapshot_when, within};
use jake_term::{Color, Command, Session, Size, Span, Stdin, Style, plain_text};

fn sh(script: &str) -> Command {
    command("sh", &["-c", script])
}

#[test]
fn session_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Session>();
}

#[test]
fn sgr_colors_become_styled_spans() {
    within(LIMIT, || {
        let (code, snapshot) = run(command("printf", &["\x1b[31mred\x1b[0m plain"]));

        assert_eq!(code, 0);
        assert_eq!(
            snapshot.lines[0].spans,
            vec![
                Span {
                    text: "red".to_owned(),
                    style: Style {
                        fg: Color::Ansi(1),
                        ..Style::default()
                    },
                },
                Span {
                    text: " plain".to_owned(),
                    style: Style {
                        fg: Color::Default,
                        ..Style::default()
                    },
                },
            ]
        );
    });
}

#[test]
fn all_output_is_drained_before_wait_returns() {
    within(Duration::from_secs(120), || {
        for _ in 0..20 {
            let (code, snapshot) = run(command("seq", &["1", "20000"]));
            let text = plain_text(&snapshot);

            assert_eq!(code, 0);
            assert_eq!(text.lines().last(), Some("20000"));
            assert_eq!(text.lines().count(), 20000);
        }
    });
}

#[test]
fn scrollback_keeps_the_first_of_50000_lines() {
    within(Duration::from_secs(60), || {
        let text = output(command("seq", &["1", "50000"]));

        assert_eq!(text.lines().next(), Some("1"));
        assert_eq!(text.lines().count(), 50000);
    });
}

#[test]
fn soft_wrapped_line_copies_as_one_line() {
    within(LIMIT, || {
        let long_line: String = (0..500u32)
            .map(|index| char::from(b'a' + u8::try_from(index % 26).expect("below 26")))
            .collect();
        let cmd = command("printf", &["%s\n", &long_line]).size(Size { cols: 80, rows: 24 });

        let (_, snapshot) = run(cmd);

        assert!(snapshot.lines[0].wrapped);
        assert_eq!(plain_text(&snapshot), long_line);
    });
}

#[test]
fn interrupt_stops_a_sleeping_program() {
    within(LIMIT, || {
        let session = Session::spawn(command("sleep", &["30"]), || {}).expect("spawn");
        let started = Instant::now();

        session.interrupt();
        let code = session.wait().expect("wait");

        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        // SIGINT is signal 2.
        assert_eq!(code, 130);
    });
}

#[test]
fn interrupt_kills_a_program_that_ignores_ctrl_c() {
    within(LIMIT, || {
        let session = Session::spawn(sh("trap '' INT; sleep 30"), || {}).expect("spawn");
        // Let the shell install its trap before ctrl-c arrives.
        thread::sleep(Duration::from_millis(200));
        let started = Instant::now();

        session.interrupt();
        let code = session.wait().expect("wait");

        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        // SIGKILL is signal 9.
        assert_eq!(code, 137);
    });
}

#[test]
fn exit_codes_are_reported() {
    within(LIMIT, || {
        assert_eq!(run(command("false", &[])).0, 1);
        assert_eq!(run(sh("exit 7")).0, 7);
    });
}

#[test]
fn wait_timeout_returns_none_while_running_and_the_code_after() {
    within(LIMIT, || {
        let session = Session::spawn(sh("sleep 0.3; exit 3"), || {}).expect("spawn");

        let early = session.wait_timeout(Duration::from_millis(20));
        let late = session.wait_timeout(Duration::from_secs(5));

        assert!(early.is_none());
        assert_eq!(late.map(Result::ok), Some(Some(3)));
    });
}

#[test]
fn piped_stdin_reaches_the_program() {
    within(LIMIT, || {
        let stdin = Stdin::Pipe(Box::new(Cursor::new(b"hello\n".to_vec())));

        assert_eq!(output(command("cat", &[]).stdin(stdin)), "hello");
    });
}

#[test]
fn output_is_a_terminal_and_dev_tty_works() {
    within(LIMIT, || {
        let empty_pipe = || Stdin::Pipe(Box::new(Cursor::new(Vec::new())));

        assert_eq!(output(sh("test -t 1 && echo tty")), "tty");
        assert_eq!(output(sh("echo hi > /dev/tty")), "hi");
        assert_eq!(
            output(sh("test -t 1 && echo tty").stdin(empty_pipe())),
            "tty"
        );
        assert_eq!(output(sh("echo hi > /dev/tty").stdin(empty_pipe())), "hi");
    });
}

#[test]
fn resize_reaches_the_program() {
    within(LIMIT, || {
        let cmd = sh("sleep 0.3; stty size").size(Size { cols: 80, rows: 24 });
        let session = Session::spawn(cmd, || {}).expect("spawn");

        session.resize(Size {
            cols: 100,
            rows: 30,
        });
        session.wait().expect("wait");
        let snapshot = session.snapshot();

        assert_eq!(plain_text(&snapshot), "30 100");
        assert_eq!(
            snapshot.size,
            Size {
                cols: 100,
                rows: 30
            }
        );
    });
}

#[test]
fn emulator_answers_cursor_position_requests() {
    within(LIMIT, || {
        let script = r#"stty raw -echo; printf "\033[6n"; dd bs=1 count=6 2>/dev/null | od -An -c"#;

        let text = output(sh(script));
        let words: Vec<&str> = text.split_whitespace().collect();

        // The reply is ESC [ 1 ; 1 R: the cursor is still at the top left.
        assert!(
            words
                .windows(6)
                .any(|window| window == ["033", "[", "1", ";", "1", "R"]),
            "{text:?}"
        );
    });
}

#[test]
fn alternate_screen_is_reported_while_active() {
    within(LIMIT, || {
        let cmd = sh(r#"printf "\033[?1049h hello"; sleep 1; printf "\033[?1049l""#)
            .size(Size { cols: 80, rows: 24 });
        let session = Session::spawn(cmd, || {}).expect("spawn");

        let running = snapshot_when(&session, Duration::from_secs(5), |snapshot| {
            snapshot.alt_screen && plain_text(snapshot).contains("hello")
        });
        session.wait().expect("wait");
        let done = session.snapshot();

        assert_eq!(running.lines.len(), 24);
        assert!(running.cursor.is_some());
        assert!(!done.alt_screen);
        assert!(!session.modes().alt_screen);
        assert_eq!(done.cursor, None);
    });
}

#[test]
fn keyboard_input_reaches_the_program() {
    within(LIMIT, || {
        let session = Session::spawn(command("head", &["-n", "1"]), || {}).expect("spawn");

        session.write_input(b"typed\r").expect("write");
        let code = session.wait().expect("wait");

        assert_eq!(code, 0);
        // The terminal echoes the typed line, then `head` prints it.
        assert_eq!(plain_text(&session.snapshot()), "typed\ntyped");
        assert!(matches!(
            session.write_input(b"late"),
            Err(jake_term::TermError::Exited)
        ));
    });
}

#[test]
fn notify_and_generation_track_changes() {
    within(LIMIT, || {
        let (changed, notifications) = mpsc::channel();
        let notify = move || {
            let _ = changed.send(());
        };
        let session = Session::spawn(command("echo", &["hi"]), notify).expect("spawn");

        session.wait().expect("wait");

        assert!(notifications.try_iter().count() >= 1);
        assert!(session.generation() >= 1);
        assert_eq!(session.snapshot().generation, session.generation());
    });
}

#[test]
fn dropping_a_running_session_ends_its_threads() {
    within(LIMIT, || {
        let (changed, notifications) = mpsc::channel();
        let notify = move || {
            let _ = changed.send(());
        };
        let session = Session::spawn(sh("echo ready; exec cat"), notify).expect("spawn");
        snapshot_when(&session, LIMIT, |snapshot| {
            plain_text(snapshot).contains("ready")
        });

        drop(session);

        // The emulator thread owns `notify` and its sender: the channel disconnects only once
        // that thread, and the reader that feeds it, have ended.
        while notifications.recv().is_ok() {}
    });
}

#[test]
fn missing_program_is_a_spawn_error() {
    within(LIMIT, || {
        let result = Session::spawn(command("/nonexistent/jake-term-test", &[]), || {});

        assert!(matches!(result, Err(jake_term::TermError::Spawn { .. })));
    });
}

#[test]
fn terminal_variables_override_the_caller_and_cwd_applies() {
    within(LIMIT, || {
        let cmd = sh("echo $TERM $COLORTERM; pwd")
            .envs([("TERM", "dumb"), ("COLORTERM", "no")])
            .cwd("/");

        assert_eq!(output(cmd), "xterm-256color truecolor\n/");
    });
}

#[test]
fn kill_ends_the_program() {
    within(LIMIT, || {
        let session = Session::spawn(command("sleep", &["30"]), || {}).expect("spawn");

        session.kill();

        assert_eq!(session.wait().expect("wait"), 137);
    });
}

#[test]
fn background_grandchild_does_not_block_completion() {
    within(LIMIT, || {
        // The background `sleep` keeps the terminal open as its stdout and ignores the hangup
        // sent when the shell exits, so EOF only comes when it ends.
        let started = Instant::now();
        let (code, snapshot) = run(sh("(trap '' HUP; exec sleep 5) & echo started"));

        assert_eq!(code, 0);
        assert_eq!(plain_text(&snapshot), "started");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    });
}

#[test]
fn short_output_survives_concurrent_spawns() {
    within(Duration::from_secs(60), || {
        // Many programs that print and exit at once, started in parallel: none may lose its
        // output or hang, whatever the interleaving of spawns, exits and drains.
        let workers: Vec<_> = (0..16)
            .map(|_| {
                thread::spawn(|| {
                    (0..10)
                        .map(|_| output(command("printf", &["hi"])))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for worker in workers {
            for text in worker.join().expect("worker") {
                assert_eq!(text, "hi");
            }
        }
    });
}
