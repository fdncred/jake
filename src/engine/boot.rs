//! Starting a session the way `nu` starts its REPL: the standard library,
//! then plugins, default env and config, and the user's `env.nu`, `config.nu`
//! and autoload files. `nu -n` skips everything after the standard library,
//! and `--no-std-lib` skips the standard library.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use nu_cli::{StartupFileKind, eval_config_contents_with_kind, gather_parent_env_vars};
use nu_config::{CliOverrides, ConfigFileKind, SystemEnv, resolve_paths};
use nu_engine::convert_env_values;
use nu_parser::parse;
use nu_protocol::engine::{EngineState, Stack, StateWorkingSet};
use nu_protocol::{
    Config, IntoValue, PipelineData, Record, Signals, Span, Type, UseAnsiColoring, Value,
    report_shell_error,
};

use super::Bridge;
use super::commands;

/// What a session loads when it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootOptions {
    /// Load registered plugins, the default prompts, `default_env.nu`,
    /// `env.nu`, `default_config.nu`, `config.nu` and autoload files, as `nu`
    /// does without `-n`. Off in tests, which must not depend on a user's
    /// setup.
    pub load_user_config: bool,
    /// Load the standard library, as `nu` does without `--no-std-lib`.
    pub load_std_lib: bool,
    /// Read and append to the history file `nu` uses. Off in tests and
    /// snapshot runs, which must not write to a user's history.
    pub use_history: bool,
}

impl Default for BootOptions {
    fn default() -> Self {
        Self {
            load_user_config: true,
            load_std_lib: true,
            use_history: true,
        }
    }
}

impl BootOptions {
    /// The flags `nu` takes to start a session the same way.
    ///
    /// # Returns
    ///
    /// `-n`, `--no-std-lib` or both, or `None` when every startup file loads.
    pub fn nu_flags(&self) -> Option<&'static str> {
        match (self.load_user_config, self.load_std_lib) {
            (true, true) => None,
            (false, true) => Some("-n"),
            (true, false) => Some("--no-std-lib"),
            (false, false) => Some("-n --no-std-lib"),
        }
    }
}

/// The Nushell version jake is built against, as its plugin registry records
/// it.
pub(crate) fn nu_version() -> String {
    nu_protocol::PluginRegistryFile::new().nushell_version
}

/// Builds the engine: every command `nu` has, jake's replacements for the
/// terminal-bound ones, and the startup files `options` asks for.
///
/// # Errors
///
/// Fails when the working directory or the standard library cannot be read,
/// or jake's commands cannot be added.
pub(crate) fn boot(
    options: &BootOptions,
    interrupt: Arc<AtomicBool>,
    bridge: Arc<Bridge>,
    stack: &mut Stack,
) -> Result<EngineState> {
    let mut engine_state = nu_cmd_lang::create_default_context();
    engine_state = nu_command::add_shell_command_context(engine_state);
    engine_state = nu_cmd_extra::add_extra_command_context(engine_state);
    engine_state = nu_cmd_plugin::add_plugin_command_context(engine_state);
    engine_state = nu_cli::add_cli_context(engine_state);
    commands::add_jake_commands(&mut engine_state, bridge)?;

    engine_state.set_signals(Signals::new(interrupt));
    engine_state.is_interactive = true;
    engine_state.history_enabled = options.use_history;

    // `nu` seeds these before anything else runs, `-n` or not, so startup
    // files and Entries can assign into `$env.config.*` and
    // `$env.ENV_CONVERSIONS.*`.
    engine_state.add_env_var(
        "config".into(),
        Config::default().into_value(Span::unknown()),
    );
    engine_state.add_env_var(
        "ENV_CONVERSIONS".into(),
        Value::record(Record::new(), Span::unknown()),
    );
    let cwd = std::env::current_dir().context("read the working directory")?;
    let cwd = start_directory(&cwd);
    gather_parent_env_vars(&mut engine_state, &cwd);
    engine_state.add_env_var(
        "NU_VERSION".into(),
        Value::string(nu_version(), Span::unknown()),
    );
    // Output belongs in the transcript, where it stays as text to scroll
    // and copy, so programs print instead of opening a pager. Windows has no
    // `cat`, but git reads a pager of `cat` as none.
    let pagers: &[&str] = if cfg!(windows) {
        &["GIT_PAGER"]
    } else {
        &["PAGER", "GIT_PAGER"]
    };
    for name in pagers {
        if engine_state.get_env_var(name).is_none() {
            engine_state.add_env_var((*name).into(), Value::string("cat", Span::unknown()));
        }
    }

    if let Ok((dirs, _warnings)) = resolve_paths(&SystemEnv, &CliOverrides::default()) {
        engine_state.config_dirs = dirs;
    }
    engine_state.generate_nu_constant();
    if options.load_std_lib {
        nu_std::load_standard_library(&mut engine_state)
            .map_err(|err| anyhow::anyhow!("load the standard library: {err}"))?;
    }

    if let Err(err) = convert_env_values(&mut engine_state, stack) {
        report_shell_error(Some(stack), &engine_state, &err);
    }
    seed_lib_dirs(&mut engine_state)?;

    // `nu -n` skips all of this, the default files and prompts included.
    if options.load_user_config {
        nu_cli::read_plugin_file(&mut engine_state, None);
        // `$env.config.prompt`'s default closures, which the config files may
        // then change.
        nu_cli::eval_default_prompts(&mut engine_state, stack);
        eval_default(&mut engine_state, stack, ConfigFileKind::Env);
        eval_user_file(&mut engine_state, stack, ConfigFileKind::Env);
        eval_default(&mut engine_state, stack, ConfigFileKind::Config);
        eval_user_file(&mut engine_state, stack, ConfigFileKind::Config);
        eval_autoload_files(&mut engine_state, stack);
    }
    if let Err(err) = engine_state.merge_env(stack) {
        report_shell_error(Some(stack), &engine_state, &err);
    }
    force_color(&mut engine_state);
    // `nu` seeds these before its first prompt; prompt closures and hooks
    // in users' configs read them.
    stack.add_env_var(
        "CMD_DURATION_MS".into(),
        Value::string("0823", Span::unknown()),
    );
    stack.set_last_exit_code(0, Span::unknown());
    engine_state.generate_nu_constant();
    Ok(engine_state)
}

/// A GUI app started from Finder, a desktop launcher or the Start menu
/// begins in the file-system root or, on Windows, the system directory.
/// Start in the home directory then, as a new terminal window would.
fn start_directory(cwd: &Path) -> std::path::PathBuf {
    let system = cfg!(windows)
        && std::env::var_os("SystemRoot").is_some_and(|root| {
            let system = Path::new(&root).join("System32");
            system.as_os_str().eq_ignore_ascii_case(cwd.as_os_str())
        });
    if (cwd.parent().is_none() || system)
        && let Some(home) = dirs::home_dir()
    {
        let _ = std::env::set_current_dir(&home);
        return home;
    }
    cwd.to_path_buf()
}

/// `default_env.nu` or `default_config.nu`, which every session evaluates
/// before the user's own file.
fn eval_default(engine_state: &mut EngineState, stack: &mut Stack, kind: ConfigFileKind) {
    eval_snippet(engine_state, stack, kind.default(), kind.default_path());
    if let Err(err) = engine_state.merge_env(stack) {
        report_shell_error(Some(stack), engine_state, &err);
    }
}

/// The user's `env.nu` or `config.nu`, when it exists.
fn eval_user_file(engine_state: &mut EngineState, stack: &mut Stack, kind: ConfigFileKind) {
    let resolved = match kind {
        ConfigFileKind::Config => &engine_state.config_dirs.config_file,
        ConfigFileKind::Env => &engine_state.config_dirs.env_file,
    };
    let mut path = resolved.to_path_buf();
    if path.as_os_str().is_empty() {
        path = engine_state.config_dirs.config_home.join(kind.path());
    }
    let startup_kind = match kind {
        ConfigFileKind::Config => StartupFileKind::Config,
        ConfigFileKind::Env => StartupFileKind::Env,
    };
    eval_config_contents_with_kind(path, engine_state, stack, false, startup_kind);
}

/// Vendor then user autoload directories, each file in name order, as `nu`
/// reads them after `config.nu`.
fn eval_autoload_files(engine_state: &mut EngineState, stack: &mut Stack) {
    let dirs: Vec<_> = engine_state
        .config_dirs
        .vendor_autoload_dirs
        .iter()
        .chain(engine_state.config_dirs.user_autoload_dirs.iter())
        .filter(|dir| dir.is_absolute())
        .cloned()
        .collect();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".nu"))
            .collect();
        names.sort();
        for name in names {
            eval_config_contents_with_kind(
                dir.join(name),
                engine_state,
                stack,
                false,
                StartupFileKind::Autoload,
            );
        }
    }
}

/// Parses and runs startup code, reporting errors as `nu` does.
fn eval_snippet(engine_state: &mut EngineState, stack: &mut Stack, source: &str, name: &str) {
    let (block, delta) = {
        let mut working_set = StateWorkingSet::new(engine_state);
        let block = parse(&mut working_set, Some(name), source.as_bytes(), false);
        if let Some(err) = working_set.parse_errors.first() {
            nu_protocol::report_parse_error(Some(stack), &working_set, err);
            return;
        }
        (block, working_set.render())
    };
    if let Err(err) = engine_state.merge_delta(delta) {
        report_shell_error(Some(stack), engine_state, &err);
        return;
    }
    let result = nu_engine::eval_block::<nu_protocol::debugger::WithoutDebug>(
        engine_state,
        stack,
        &block,
        PipelineData::empty(),
    )
    .and_then(|data| data.body.drain());
    if let Err(err) = result {
        report_shell_error(Some(stack), engine_state, &err);
    }
}

/// Publishes `$NU_LIB_DIRS` before the user's files run, as `nu` does, so a
/// parse-time `source` in `env.nu` resolves through the scripts directory.
fn seed_lib_dirs(engine_state: &mut EngineState) -> Result<()> {
    let dirs = &engine_state.config_dirs;
    let paths = [
        dirs.config_home.join("scripts"),
        dirs.config_home.clone(),
        dirs.data_home.join("completions"),
    ];
    let list = Value::list(
        paths
            .iter()
            .map(|path| Value::string(path.display().to_string(), Span::unknown()))
            .collect(),
        Span::unknown(),
    );
    engine_state.add_env_var("NU_LIB_DIRS".into(), list.clone());
    let mut working_set = StateWorkingSet::new(engine_state);
    let var_id = working_set.add_variable(
        b"$NU_LIB_DIRS".into(),
        Span::unknown(),
        Type::List(Box::new(Type::String)),
        false,
    );
    working_set.set_variable_const_val(var_id, list);
    let delta = working_set.render();
    engine_state
        .merge_delta(delta)
        .context("publish $NU_LIB_DIRS")
}

/// jake draws colors itself, so `use_ansi_coloring: auto` must mean on even
/// though no output is a terminal. An explicit `false` stays off.
///
/// Assigning any `$env.config` key, as prompt hooks often do, rebuilds the
/// config from the `$env.config` record, so the record says `true` too.
/// Call again after merging a Stack, since `$env.config = {...}` can bring
/// `auto` back.
pub(crate) fn force_color(engine_state: &mut EngineState) {
    let config = engine_state.get_config();
    if !matches!(config.use_ansi_coloring, UseAnsiColoring::Auto) {
        return;
    }
    let mut config = config.as_ref().clone();
    config.use_ansi_coloring = UseAnsiColoring::True;
    engine_state.set_config(config);
    if let Some(Value::Record {
        val, internal_span, ..
    }) = engine_state.get_env_var("config")
    {
        let span = *internal_span;
        // `into_owned` copies the shared record, leaving other holders intact.
        let mut record = val.clone().into_owned();
        record.insert("use_ansi_coloring", Value::bool(true, span));
        engine_state.add_env_var("config".into(), Value::record(record, span));
    }
}

/// Sets `rm.always_trash`, in the config `rm` reads and in the `$env.config`
/// record, which rebuilds the config when any key of it is assigned.
pub(crate) fn set_always_trash(engine_state: &mut EngineState, on: bool) {
    let mut config = engine_state.get_config().as_ref().clone();
    config.rm.always_trash = on;
    engine_state.set_config(config);
    if let Some(Value::Record {
        val, internal_span, ..
    }) = engine_state.get_env_var("config")
    {
        let span = *internal_span;
        // `into_owned` copies the shared record, leaving other holders intact.
        let mut record = val.clone().into_owned();
        let mut rm = match record.get("rm") {
            Some(Value::Record { val, .. }) => val.clone().into_owned(),
            _ => Record::new(),
        };
        rm.insert("always_trash", Value::bool(on, span));
        record.insert("rm", Value::record(rm, span));
        engine_state.add_env_var("config".into(), Value::record(record, span));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nu_flags_name_what_a_session_skips() {
        let options = |load_user_config, load_std_lib| BootOptions {
            load_user_config,
            load_std_lib,
            use_history: false,
        };

        assert_eq!(options(true, true).nu_flags(), None);
        assert_eq!(options(false, true).nu_flags(), Some("-n"));
        assert_eq!(options(true, false).nu_flags(), Some("--no-std-lib"));
        assert_eq!(options(false, false).nu_flags(), Some("-n --no-std-lib"));
    }
}
