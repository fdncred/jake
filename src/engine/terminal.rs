//! External programs whose output would reach the screen run in a
//! pseudo-terminal: they see a real terminal (colors, progress bars,
//! full-screen programs such as `vim` and `htop`), and the UI paints that
//! terminal's screen into the transcript. Output headed for a pipe, a
//! variable or a file runs the way `nu` runs it.

use std::borrow::Cow;
use std::io::{Cursor, Read};
use std::num::NonZeroI32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use jake_term::{Session, Size, Stdin, TermError};
use nu_engine::command_prelude::*;
use nu_protocol::shell_error::generic::GenericError;
use nu_protocol::{OutDest, UseAnsiColoring, ir};

use super::{Bridge, EngineEvent};
use crate::model::{Block, Body, LiveTerminal, terminal_text};

/// How often the engine thread looks for Stop while a program runs.
const STOP_POLL: Duration = Duration::from_millis(50);

/// Whether output in this context reaches the screen rather than a pipe,
/// a variable or a file.
///
/// # Arguments
///
/// * `engine_state` - The engine, to rule out background jobs.
/// * `stack` - The stack, whose output destinations say where output goes.
///
/// # Returns
///
/// `true` when both stdout and stderr would be shown.
pub(crate) fn to_screen(engine_state: &EngineState, stack: &Stack) -> bool {
    let shown = |dest: &OutDest| matches!(dest, OutDest::Print | OutDest::Inherit);
    shown(stack.stdout()) && shown(stack.stderr()) && !engine_state.is_background_job()
}

/// Runs the external command `call` names in a pseudo-terminal and waits
/// for it, sending its screen to the UI as a terminal block.
///
/// # Arguments
///
/// * `bridge` - Where blocks and screen updates go.
/// * `engine_state` - The engine.
/// * `stack` - The caller's stack; `$env.LAST_EXIT_CODE` is set on it.
/// * `call` - The `run-external` call.
/// * `input` - Pipeline input, which becomes the program's stdin.
///
/// # Returns
///
/// Empty pipeline data: the output was shown, not returned.
///
/// # Errors
///
/// Returns nushell's own error when the command is not found, `Interrupted`
/// when Stop ended it, and `NonZeroExitCode` when it failed.
pub(crate) fn run(
    bridge: &Arc<Bridge>,
    engine_state: &EngineState,
    stack: &mut Stack,
    call: &Call,
    input: PipelineData,
) -> Result<PipelineData, ShellError> {
    let span = call.head;
    let command = resolve(engine_state, stack, call)?;
    let stdin = stdin(engine_state, stack, input, span)?;
    let (cols, rows) = bridge.grid();
    let entry = bridge.entry();
    let block = bridge.block_id();

    let changed = Arc::new(AtomicBool::new(false));
    let notify = {
        let changed = changed.clone();
        // `Weak` so an abandoned program does not keep the bridge alive.
        let bridge = Arc::downgrade(bridge);
        move || {
            if !changed.swap(true, Ordering::AcqRel)
                && let Some(bridge) = bridge.upgrade()
            {
                bridge.send(EngineEvent::TerminalChanged { entry, block });
            }
        }
    };
    let command = command.stdin(stdin).size(Size { cols, rows });
    let session = Session::spawn(command, notify).map_err(|err| term_error(&err, span))?;
    let terminal = Arc::new(LiveTerminal::new(session, changed));
    bridge.emit(
        Block {
            id: block,
            body: Body::Terminal(terminal.clone()),
            value: None,
        },
        false,
    );

    let waited = wait(terminal.session(), engine_state, span);
    let lines = terminal_text(&terminal.session().snapshot().lines);
    bridge.send(EngineEvent::TerminalExited {
        entry,
        block,
        lines,
    });
    let (code, stopped) = waited?;
    stack.set_last_exit_code(code, span);
    if stopped {
        return Err(ShellError::Interrupted { span });
    }
    match NonZeroI32::new(code) {
        None => Ok(PipelineData::empty()),
        Some(exit_code) => Err(ShellError::NonZeroExitCode { exit_code, span }),
    }
}

/// Finds the executable and evaluates the arguments as `run-external` does,
/// including its Windows rules: CMD's own commands and scripts run through a
/// file association go through `cmd.exe`, and PowerShell scripts through
/// `powershell.exe`.
///
/// # Returns
///
/// The command, with its working directory and environment set.
fn resolve(
    engine_state: &EngineState,
    stack: &mut Stack,
    call: &Call,
) -> Result<jake_term::Command, ShellError> {
    let cwd = engine_state.cwd(Some(stack))?;
    let rest = call.rest::<Value>(engine_state, stack, 0)?;
    let Some((name, call_args)) = rest.split_first() else {
        return Err(ShellError::MissingParameter {
            param_name: "no command given".into(),
            span: call.head,
        });
    };
    let mut call_args = call_args.to_vec();
    // `Cow` holds either a borrowed `&str` or an owned `String`, so the
    // common case of a plain name copies nothing.
    let name_text: Cow<str> = match name {
        Value::Glob { val, .. } | Value::String { val, .. } => Cow::Borrowed(val.as_str()),
        Value::List { vals, .. } => {
            let Some((first, args)) = vals.split_first() else {
                return Err(ShellError::MissingParameter {
                    param_name: "external command given as list empty".into(),
                    span: call.head,
                });
            };
            call_args.splice(..0, args.iter().cloned());
            first.coerce_str()?
        }
        other => Cow::Owned(other.clone().coerce_into_string()?),
    };
    let expanded = match name {
        Value::Glob {
            no_expand: false, ..
        } => nu_path::dots::expand_ndots_safe(nu_path::expand_tilde(&*name_text)),
        _ => PathBuf::from(&*name_text),
    };
    let paths = nu_engine::env::path_str(engine_state, stack, call.head).unwrap_or_default();
    let cwd_path: &Path = cwd.as_ref();
    let found = nu_command::which(&expanded, &paths, cwd_path);
    let env = nu_engine::env_to_strings(engine_state, stack)?;
    let args = nu_command::eval_external_arguments(engine_state, stack, call_args)?;

    #[cfg(windows)]
    let command = windows::command(&name_text, &expanded, found, args)?;
    #[cfg(not(windows))]
    let command = found.map(|executable| {
        jake_term::Command::new(executable).args(args.into_iter().map(|arg| arg.item))
    });
    let Some(command) = command else {
        return Err(nu_command::command_not_found(
            &name_text,
            call.head,
            engine_state,
            stack,
            &cwd,
        ));
    };
    Ok(command.cwd(cwd.into_std_path_buf()).envs(env))
}

/// `run-external`'s Windows rules for which program runs and how its
/// arguments are passed.
#[cfg(windows)]
mod windows {
    use std::borrow::Cow;
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    use nu_protocol::{ShellError, Spanned};

    /// The command that runs `name`, which `which` found at `found`, with
    /// `args`.
    ///
    /// # Returns
    ///
    /// `None` when there is nothing to run: not a CMD command and not found.
    ///
    /// # Errors
    ///
    /// An argument CMD cannot be given safely.
    pub(super) fn command(
        name: &str,
        expanded: &Path,
        found: Option<PathBuf>,
        args: Vec<Spanned<OsString>>,
    ) -> Result<Option<jake_term::Command>, ShellError> {
        let extension = found
            .as_deref()
            .map(|path| path.extension().unwrap_or_default().to_ascii_uppercase());
        // A script run through `assoc` and `ftype`, which only CMD knows
        // how to start. Windows starts the other extensions itself.
        let associated = extension.as_deref().is_some_and(|extension| {
            !["COM", "EXE", "BAT", "CMD", "PS1"]
                .iter()
                .any(|known| extension == OsStr::new(known))
        });
        let internal = is_cmd_internal_command(name);
        if internal || associated {
            // CMD reads `/` as a switch, so a typed `./sub/script.nu` must
            // become `.\sub\script.nu`. Only the typed name reaches CMD,
            // never the directory it was found in.
            let target: PathBuf = if internal {
                expanded.to_path_buf()
            } else {
                expanded.components().collect()
            };
            // `/D` skips the registry's AutoRun commands; `/C` runs one
            // command and exits.
            let mut command = jake_term::Command::new("cmd.exe").args([
                OsStr::new("/D"),
                OsStr::new("/C"),
                target.as_os_str(),
            ]);
            for arg in &args {
                command = command.raw_arg(escape_cmd_argument(arg)?);
            }
            return Ok(Some(command));
        }
        let Some(found) = found else {
            return Ok(None);
        };
        let items = args.into_iter().map(|arg| arg.item);
        Ok(Some(
            if extension.is_some_and(|extension| extension == "PS1") {
                jake_term::Command::new("powershell.exe")
                    .args([OsString::from("-File"), found.into_os_string()])
                    .args(items)
            } else {
                jake_term::Command::new(found).args(items)
            },
        ))
    }

    /// Whether `name` is one of CMD's own commands worth running, as
    /// `run-external` decides it.
    fn is_cmd_internal_command(name: &str) -> bool {
        const COMMANDS: [&str; 9] = [
            "ASSOC", "CLS", "ECHO", "FTYPE", "MKLINK", "PAUSE", "START", "VER", "VOL",
        ];
        COMMANDS
            .iter()
            .any(|command| command.eq_ignore_ascii_case(name))
    }

    /// `arg` as CMD's command line may hold it, quoted when it has a space
    /// or one of CMD's operators. Line breaks and `%` can't be passed
    /// safely, nor can a quote inside an argument.
    fn escape_cmd_argument(arg: &Spanned<OsString>) -> Result<Cow<'_, OsStr>, ShellError> {
        let Spanned { item: arg, span } = arg;
        let bytes = arg.as_encoded_bytes();
        let refuse = |label: &str, help: &str| ShellError::ExternalCommand {
            label: label.into(),
            help: help.into(),
            span: *span,
        };
        if bytes
            .iter()
            .any(|byte| matches!(byte, b'\r' | b'\n' | b'%'))
        {
            return Err(refuse(
                "Arguments to CMD internal commands cannot contain new lines or percent signs '%'",
                "some characters currently cannot be securely escaped",
            ));
        }
        if bytes.contains(&b'"') {
            let quotes = bytes.iter().filter(|byte| **byte == b'"').count();
            return if quotes == 2 && bytes.starts_with(b"\"") && bytes.ends_with(b"\"") {
                Ok(Cow::Borrowed(arg))
            } else {
                Err(refuse(
                    "Arguments to CMD internal commands cannot contain embedded double quotes",
                    "this case currently cannot be securely handled",
                ))
            };
        }
        let special = |byte: &u8| matches!(byte, b' ' | b'<' | b'>' | b'&' | b'|' | b'^');
        if bytes.iter().any(special) {
            let mut quoted = OsString::with_capacity(arg.len() + 2);
            quoted.push("\"");
            quoted.push(arg);
            quoted.push("\"");
            return Ok(Cow::Owned(quoted));
        }
        Ok(Cow::Borrowed(arg))
    }

    #[cfg(test)]
    mod tests {
        use nu_protocol::Span;

        use super::*;

        fn spanned(text: &str) -> Spanned<OsString> {
            Spanned {
                item: text.into(),
                span: Span::unknown(),
            }
        }

        #[test]
        fn cmd_arguments_are_quoted_or_refused() {
            let cases = ["plain", "two words", "a&b", r#""quoted""#];

            let escaped: Vec<String> = cases
                .iter()
                .map(|case| {
                    let arg = spanned(case);
                    let escaped = escape_cmd_argument(&arg).expect("escapable");
                    escaped.to_string_lossy().into_owned()
                })
                .collect();

            assert_eq!(
                escaped,
                ["plain", r#""two words""#, r#""a&b""#, r#""quoted""#]
            );
            for refused in ["100%", "a\nb", r#"say "hi""#] {
                assert!(escape_cmd_argument(&spanned(refused)).is_err(), "{refused}");
            }
        }

        #[test]
        fn cmd_builtins_and_associated_scripts_go_through_cmd() {
            let script = PathBuf::from(r"C:\scripts\tool.nu");

            let echo = command("echo", Path::new("echo"), None, vec![spanned("hi")]);
            let associated = command("./tool.nu", Path::new("./tool.nu"), Some(script), vec![]);
            let missing = command("nope", Path::new("nope"), None, vec![]);

            let debug = |command: Option<jake_term::Command>| format!("{command:?}");
            let echo = debug(echo.expect("escapable"));
            assert!(
                echo.contains("cmd.exe") && echo.contains("Raw(\"hi\")"),
                "{echo}"
            );
            let associated = debug(associated.expect("escapable"));
            assert!(associated.contains(r#"".\\tool.nu""#), "{associated}");
            assert!(missing.expect("escapable").is_none());
        }
    }
}

/// The program's stdin: the terminal itself, or the pipeline's input as
/// `run-external` writes it, with structured values drawn by `table`.
fn stdin(
    engine_state: &EngineState,
    stack: &mut Stack,
    input: PipelineData,
    span: Span,
) -> Result<Stdin, ShellError> {
    let reader: Box<dyn Read + Send> = match input {
        PipelineData::Empty => return Ok(Stdin::Terminal),
        PipelineData::ByteStream(stream, _) => match stream.reader() {
            Some(reader) => Box::new(reader),
            None => Box::new(std::io::empty()),
        },
        PipelineData::Value(Value::Binary { val, .. }, _) => Box::new(Cursor::new(val)),
        data => {
            let mut engine_state = engine_state.clone();
            let mut config = engine_state.get_config().as_ref().clone();
            config.use_ansi_coloring = UseAnsiColoring::False;
            engine_state.set_config(config);
            let output = match engine_state.table_decl_id {
                Some(decl_id) => {
                    let call = ir::Call::build(decl_id, span);
                    let mut stack = stack.start_collect_value();
                    nu_engine::eval_ir_call(&engine_state, &mut stack, call, data)?
                }
                None => data,
            };
            if let PipelineData::ByteStream(stream, _) = output {
                match stream.reader() {
                    Some(reader) => Box::new(reader),
                    None => Box::new(std::io::empty()),
                }
            } else {
                let mut bytes = Vec::new();
                for value in output {
                    bytes.extend(value.coerce_into_binary()?);
                }
                Box::new(Cursor::new(bytes))
            }
        }
    };
    Ok(Stdin::Pipe(reader))
}

/// Waits for the program, sending it ctrl-c once if Stop is pressed.
///
/// Returns the exit code and whether Stop was pressed.
fn wait(
    session: &Session,
    engine_state: &EngineState,
    span: Span,
) -> Result<(i32, bool), ShellError> {
    let mut stopped = false;
    loop {
        if let Some(result) = session.wait_timeout(STOP_POLL) {
            return result
                .map(|code| (code, stopped))
                .map_err(|err| term_error(&err, span));
        }
        if !stopped && engine_state.signals().interrupted() {
            session.interrupt();
            stopped = true;
        }
    }
}

fn term_error(err: &TermError, span: Span) -> ShellError {
    match err {
        TermError::Spawn { program, source } => ShellError::ExternalCommand {
            label: format!("`{}` could not be started", program.display()),
            help: source.to_string(),
            span,
        },
        TermError::Pty(_)
        | TermError::Pipe(_)
        | TermError::Thread(_)
        | TermError::Exited
        | TermError::Wait(_) => {
            let reason = std::error::Error::source(err)
                .map_or_else(|| err.to_string(), |source| format!("{err}: {source}"));
            ShellError::Generic(GenericError::new(
                "Could not run the program in a terminal",
                reason,
                span,
            ))
        }
    }
}
