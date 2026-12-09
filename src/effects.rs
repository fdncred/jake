//! Effect Probes: a pipeline run on a copy of the Session where the commands
//! that change things outside jake, such as `save`, `rm` and the `http`
//! writes, only record what they would do.
//!
//! jake wraps each such command when the Session boots, before the standard
//! library, plugins and `config.nu` load, so every custom command, closure
//! and module calls the wrapper. A wrapper asks whether the engine it runs in
//! belongs to a Probe. That is known from the engine's config, which a Probe
//! gives an identity of its own: every copy of the engine shares it, even the
//! ones `par-each` hands to other threads, where a thread-local flag would be
//! unset.
//!
//! Anything an Effect Probe can neither run harmlessly nor record, such as
//! `exec` or a plugin, stops it before it starts; see
//! [`crate::stages::blocker`].

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

use nu_engine::command_prelude::*;
use nu_engine::{eval_block_with_early_return, eval_ir_call, glob_from};
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::StateWorkingSet;
use nu_protocol::shell_error::generic::GenericError;
use nu_protocol::{ByteStreamType, Config, DeprecationEntry, NuGlob, OutDest, Signals, ir};

use crate::diff::{self, Comparison, Side};
use crate::engine::{self, Snapshot};
use crate::format::Formatter;
use crate::model::Body;
use crate::stages::{self, Hold};

/// The most paths one effect lists.
const PATH_LIMIT: usize = 10_000;
/// The most bytes of a file a write's comparison reads, before and after.
const COMPARE_BYTES: u64 = 1024 * 1024;

/// The commands an Effect Probe records instead of running, besides
/// `run-external`, which jake already wraps.
pub(crate) const RECORDED: &[&str] = &[
    "save",
    "rm",
    "mv",
    "cp",
    "mkdir",
    "touch",
    "http post",
    "http put",
    "http patch",
    "http delete",
    "stor create",
    "stor insert",
    "stor update",
    "stor delete",
    "stor reset",
    "stor import",
    "stor export",
    "into sqlite",
];

/// Commands an Effect Probe runs as they are, since what they change is the
/// Probe's own copy of the Session or nothing at all: `print` reaches no
/// Transcript from a Probe, and the `http` reads only read.
pub(crate) const HARMLESS_IN_PROBE: &[&str] = &[
    "cd",
    "print",
    "clear",
    "sleep",
    "load-env",
    "hide-env",
    "http get",
    "http head",
    "http options",
];

/// What an effect does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    /// Writes a file, replacing what it held.
    Write,
    /// Adds to the end of a file.
    Append,
    /// Deletes files or directories.
    Delete,
    /// Moves files or directories to the Trash.
    Trash,
    /// Moves or renames.
    Move,
    /// Copies.
    Copy,
    /// Makes directories.
    MakeDir,
    /// Creates files or updates their times.
    Touch,
    /// Sends a request that changes something on a server.
    Send,
    /// Changes the in-memory `stor` database.
    Store,
    /// Runs an external program.
    Run,
}

impl EffectKind {
    /// What it does, as a verb, such as `delete`.
    pub fn verb(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Append => "append to",
            Self::Delete => "delete",
            Self::Trash => "trash",
            Self::Move => "move",
            Self::Copy => "copy",
            Self::MakeDir => "make directory",
            Self::Touch => "touch",
            Self::Send => "send",
            Self::Store => "change stor",
            Self::Run => "run",
        }
    }
}

/// What a write would put in its file.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Text, at most [`COMPARE_BYTES`] of it.
    Text(String),
    /// Binary data this many bytes long.
    Binary(usize),
    /// Not known, such as a database `into sqlite` would fill.
    Unknown,
}

/// A file a write would change.
#[derive(Clone, Debug)]
pub struct PlannedWrite {
    /// The file.
    pub path: PathBuf,
    /// Whether it exists now.
    pub existed: bool,
    /// The value saved, when it was a table or record, for comparing as a
    /// table with what the file holds now.
    pub value: Option<Value>,
    /// What would be written.
    pub content: Content,
}

/// One thing a pipeline would do outside jake.
#[derive(Clone, Debug)]
pub struct Effect {
    /// What kind of thing.
    pub kind: EffectKind,
    /// The call that would do it, such as `save -f data.csv`.
    pub call: String,
    /// What it acts on: paths, a URL, a `stor` table or a command line.
    pub targets: Vec<String>,
    /// More about it, such as `replaces it` or `3 files, 1 directory`.
    pub detail: String,
    /// For a write, the file and what would be in it.
    pub write: Option<Arc<PlannedWrite>>,
}

impl Effect {
    /// One line for it, such as `delete 14 files` or `write data.csv`.
    pub fn summary(&self) -> String {
        let target = match self.targets.as_slice() {
            [] => String::new(),
            [one] => one.clone(),
            [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        };
        let line = format!("{} {target}", self.kind.verb());
        match self.detail.is_empty() {
            true => line.trim_end().to_string(),
            false => format!("{} ({})", line.trim_end(), self.detail),
        }
    }
}

/// What an Effect Probe's commands recorded, shared by every thread its
/// pipeline runs on.
#[derive(Debug, Default)]
pub struct Recorder {
    effects: Mutex<Vec<Effect>>,
    stop: Mutex<Option<String>>,
}

impl Recorder {
    fn push(&self, effect: Effect) {
        self.effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(effect);
    }

    /// Takes the effects recorded since the last call.
    pub fn take(&self) -> Vec<Effect> {
        std::mem::take(&mut *self.effects.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Why the pipeline stopped early, when a command it can't see past,
    /// such as an external program, ended it.
    pub fn stopped(&self) -> Option<String> {
        self.stop
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_stop(&self, reason: String) {
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
    }
}

/// The engines that belong to a Probe, by the address of their config, and
/// the recorder of each one that records.
type Probes = Vec<(usize, Option<Arc<Recorder>>)>;

static PROBES: Mutex<Probes> = Mutex::new(Vec::new());

/// Marks an engine as a Probe's for as long as it lives.
#[derive(Debug)]
pub struct ProbeMark(usize);

impl ProbeMark {
    /// Gives the marked Probe a recorder, or with `None` takes it away, so
    /// what runs from now on changes things for real.
    pub fn set_recorder(&self, recorder: Option<Arc<Recorder>>) {
        if let Some(entry) = PROBES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter_mut()
            .find(|(key, _)| *key == self.0)
        {
            entry.1 = recorder;
        }
    }
}

impl Drop for ProbeMark {
    fn drop(&mut self) {
        PROBES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(key, _)| *key != self.0);
    }
}

fn key(engine_state: &EngineState) -> usize {
    Arc::as_ptr(engine_state.get_config()) as usize
}

/// Marks `engine_state`, a Probe's own copy of the Session, so jake's
/// commands know they run in a Probe: nothing they show reaches the
/// Transcript, and with a `recorder`, the commands in [`RECORDED`] and
/// external programs only record what they would do.
///
/// # Arguments
///
/// * `engine_state` - The Probe's copy, which gets a config of its own.
/// * `recorder` - Where effects go, or `None` to run them.
///
/// # Returns
///
/// The mark, which must live as long as the copy runs anything.
pub fn mark(engine_state: &mut EngineState, recorder: Option<Arc<Recorder>>) -> ProbeMark {
    engine_state.set_config(Arc::new(Config::clone(engine_state.get_config())));
    let key = key(engine_state);
    PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((key, recorder));
    ProbeMark(key)
}

/// Whether `engine_state` is a Probe's copy of the Session, or a copy made
/// from it, such as the one each `par-each` closure runs on.
pub fn in_probe(engine_state: &EngineState) -> bool {
    let key = key(engine_state);
    PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|(probe, _)| *probe == key)
}

/// The recorder of the Effect Probe `engine_state` belongs to, if any.
pub fn recorder(engine_state: &EngineState) -> Option<Arc<Recorder>> {
    let key = key(engine_state);
    PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(probe, _)| *probe == key)
        .and_then(|(_, recorder)| recorder.clone())
}

/// Whether an Effect Probe records `name` rather than running it.
pub fn is_recorded(name: &str) -> bool {
    RECORDED.contains(&name)
}

/// Wraps each command in [`RECORDED`] that the engine has, so an Effect
/// Probe can record it.
///
/// # Errors
///
/// Fails when the wrapped commands cannot be merged into the engine.
pub(crate) fn wrap_commands(engine_state: &mut EngineState) -> Result<(), ShellError> {
    let wrapped: Vec<Box<dyn Command>> = RECORDED
        .iter()
        .filter_map(|name| engine_state.find_decl(name.as_bytes(), &[]))
        .map(|id| {
            Box::new(Recorded {
                inner: engine_state.get_decl(id).clone_box(),
            }) as Box<dyn Command>
        })
        .collect();
    let mut working_set = StateWorkingSet::new(engine_state);
    for command in wrapped {
        working_set.add_decl(command);
    }
    let delta = working_set.render();
    engine_state.merge_delta(delta)
}

/// A command that changes things outside jake, which in an Effect Probe
/// records what it would do instead.
#[derive(Clone)]
struct Recorded {
    inner: Box<dyn Command>,
}

impl Command for Recorded {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn signature(&self) -> Signature {
        self.inner.signature()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn extra_description(&self) -> &str {
        self.inner.extra_description()
    }

    fn search_terms(&self) -> Vec<&str> {
        self.inner.search_terms()
    }

    fn examples(&self) -> Vec<Example<'_>> {
        self.inner.examples()
    }

    fn pipe_redirection(&self) -> (Option<OutDest>, Option<OutDest>) {
        self.inner.pipe_redirection()
    }

    fn attributes(&self) -> Vec<(String, Value)> {
        self.inner.attributes()
    }

    fn deprecation_info(&self) -> Vec<DeprecationEntry> {
        self.inner.deprecation_info()
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let Some(recorder) = recorder(engine_state) else {
            return self.inner.run(engine_state, stack, call, input);
        };
        let effect = plan(self.inner.name(), engine_state, stack, call, input)?;
        recorder.push(effect);
        Ok(PipelineData::empty())
    }
}

/// Records an external program an Effect Probe would run, and stops the
/// Probe there: what the program does, and what it passes on, can't be
/// known without running it.
///
/// # Returns
///
/// The error that ends the Probe's pipeline.
pub(crate) fn stop_at_external(
    recorder: &Recorder,
    engine_state: &EngineState,
    stack: &mut Stack,
    call: &Call,
) -> ShellError {
    let words: Vec<String> = call
        .rest::<Value>(engine_state, stack, 0)
        .unwrap_or_default()
        .iter()
        .map(|word| word.to_expanded_string(" ", &Config::default()))
        .collect();
    let line = words.join(" ");
    recorder.push(Effect {
        kind: EffectKind::Run,
        call: source_of(engine_state, call),
        targets: vec![line.clone()],
        detail: String::new(),
        write: None,
    });
    let reason = format!(
        "`{line}` is an external program; jake can't tell what it would do or pass on without \
         running it"
    );
    recorder.set_stop(reason.clone());
    ShellError::Generic(GenericError::new(
        "stopped at an external program",
        reason,
        call.head,
    ))
}

/// The source text of a call.
fn source_of(engine_state: &EngineState, call: &Call) -> String {
    String::from_utf8_lossy(engine_state.get_span_contents(call.span()))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Works out what the command `name` would do with these arguments.
fn plan(
    name: &str,
    engine_state: &EngineState,
    stack: &mut Stack,
    call: &Call,
    input: PipelineData,
) -> Result<Effect, ShellError> {
    let cwd = engine_state.cwd(Some(stack))?.into_std_path_buf();
    let signals = engine_state.signals().clone();
    let effect = |kind, targets, detail: String, write| Effect {
        kind,
        call: source_of(engine_state, call),
        targets,
        detail,
        write,
    };
    let show = |path: &Path| shown_path(path, &cwd);
    Ok(match name {
        "save" => {
            let append = call.has_flag(engine_state, stack, "append")?;
            let force = call.has_flag(engine_state, stack, "force")?;
            let raw = call.has_flag(engine_state, stack, "raw")?;
            let path: Spanned<PathBuf> = call.req(engine_state, stack, 0)?;
            let file = nu_path::expand_path_with(&path.item, &cwd, true);
            let existed = file.exists();
            if existed && !force && !append {
                return Err(ShellError::Generic(GenericError::new(
                    "Destination file already exists",
                    format!(
                        "`save` would fail: {} exists; --force would replace it",
                        show(&file)
                    ),
                    path.span,
                )));
            }
            let (value, content) = content_of(engine_state, stack, input, &file, raw, call.head)?;
            let detail = match (existed, append) {
                (true, true) => "adds to it",
                (true, false) => "replaces it",
                (false, _) => "new file",
            };
            effect(
                if append {
                    EffectKind::Append
                } else {
                    EffectKind::Write
                },
                vec![show(&file)],
                detail.to_string(),
                Some(Arc::new(PlannedWrite {
                    path: file,
                    existed,
                    value,
                    content,
                })),
            )
        }
        "rm" => {
            let patterns: Vec<Spanned<NuGlob>> = call.rest(engine_state, stack, 0)?;
            let force = call.has_flag(engine_state, stack, "force")?;
            let recursive = call.has_flag(engine_state, stack, "recursive")?;
            // As `rm` decides: `--trash`, or the config's `always_trash`
            // unless `--permanent` overrides it.
            let trash = call.has_flag(engine_state, stack, "trash")?
                || (stack.get_config(engine_state).rm.always_trash
                    && !call.has_flag(engine_state, stack, "permanent")?);
            let (paths, unmatched) = expand(&patterns, &cwd, &signals);
            // `rm` fails at the same places, so the probe stops where the
            // run would.
            if let Some(span) = unmatched.filter(|_| !force) {
                return Err(not_found(span));
            }
            if !recursive && let Some(full) = paths.iter().find(|path| has_entries(path)) {
                return Err(ShellError::Generic(GenericError::new(
                    format!("Cannot remove {}. try --recursive", full.display()),
                    "cannot remove non-empty directory",
                    call.head,
                )));
            }
            let detail = count_kinds(&paths);
            effect(
                match trash {
                    true => EffectKind::Trash,
                    false => EffectKind::Delete,
                },
                paths.iter().map(|path| show(path)).collect(),
                detail,
                None,
            )
        }
        "mv" | "cp" => {
            let mut patterns: Vec<Spanned<NuGlob>> = call.rest(engine_state, stack, 0)?;
            let destination = patterns
                .pop()
                .map(|to| nu_path::expand_path_with(to.item.as_ref(), &cwd, true));
            let (sources, unmatched) = expand(&patterns, &cwd, &signals);
            if let Some(span) = unmatched {
                return Err(not_found(span));
            }
            let detail = match &destination {
                Some(to) => format!("to {}", show(to)),
                None => String::new(),
            };
            effect(
                if name == "mv" {
                    EffectKind::Move
                } else {
                    EffectKind::Copy
                },
                sources.iter().map(|path| show(path)).collect(),
                detail,
                None,
            )
        }
        "mkdir" | "touch" => {
            let patterns: Vec<Spanned<NuGlob>> = call.rest(engine_state, stack, 0)?;
            let paths: Vec<PathBuf> = patterns
                .iter()
                .map(|pattern| nu_path::expand_path_with(pattern.item.as_ref(), &cwd, true))
                .collect();
            let existing = paths.iter().filter(|path| path.exists()).count();
            let detail = match (existing, name) {
                (0, _) => String::new(),
                (count, "mkdir") => format!("{count} already there"),
                (count, _) => format!("{count} already there, whose times change"),
            };
            effect(
                if name == "mkdir" {
                    EffectKind::MakeDir
                } else {
                    EffectKind::Touch
                },
                paths.iter().map(|path| show(path)).collect(),
                detail,
                None,
            )
        }
        "stor export" | "into sqlite" => {
            let file: String = match name {
                "into sqlite" => call.req(engine_state, stack, 0)?,
                _ => call
                    .get_flag(engine_state, stack, "file-name")?
                    .unwrap_or_default(),
            };
            let file = nu_path::expand_path_with(file, &cwd, true);
            let existed = file.exists();
            effect(
                EffectKind::Write,
                vec![show(&file)],
                match existed {
                    true => "a SQLite database, added to".to_string(),
                    false => "a new SQLite database".to_string(),
                },
                Some(Arc::new(PlannedWrite {
                    path: file,
                    existed,
                    value: None,
                    content: Content::Unknown,
                })),
            )
        }
        _ if name.starts_with("http ") => {
            let url: Value = call.req(engine_state, stack, 0)?;
            let method = name.trim_start_matches("http ").to_uppercase();
            effect(
                EffectKind::Send,
                vec![url.coerce_string().unwrap_or_default()],
                method,
                None,
            )
        }
        _ => {
            let table: Option<String> = call
                .get_flag(engine_state, stack, "table-name")
                .ok()
                .flatten();
            effect(
                EffectKind::Store,
                table.into_iter().collect(),
                name.trim_start_matches("stor ").to_string(),
                None,
            )
        }
    })
}

/// A path as the person reading the effects would write it: relative to
/// the working directory when inside it.
fn shown_path(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// The paths `patterns` match from `cwd`, at most [`PATH_LIMIT`], and the
/// span of the first pattern that matches nothing, which stands for itself
/// in the list.
fn expand(
    patterns: &[Spanned<NuGlob>],
    cwd: &Path,
    signals: &Signals,
) -> (Vec<PathBuf>, Option<Span>) {
    let mut paths = Vec::new();
    let mut unmatched = None;
    for pattern in patterns {
        let matched: Vec<PathBuf> =
            match glob_from(pattern, cwd, pattern.span, None, signals.clone()) {
                Ok((_, found)) => found
                    .filter_map(Result::ok)
                    .take(PATH_LIMIT - paths.len().min(PATH_LIMIT))
                    .collect(),
                Err(_) => Vec::new(),
            };
        if matched.is_empty() {
            unmatched = unmatched.or(Some(pattern.span));
            paths.push(nu_path::expand_path_with(pattern.item.as_ref(), cwd, true));
        }
        paths.extend(matched);
    }
    (paths, unmatched)
}

/// The error `rm`, `mv` and `cp` give for a path that matches nothing.
fn not_found(span: Span) -> ShellError {
    ShellError::Generic(GenericError::new(
        "File(s) not found",
        "File(s) not found",
        span,
    ))
}

/// Whether `path` is a directory with something in it.
fn has_entries(path: &Path) -> bool {
    path.read_dir()
        .is_ok_and(|mut entries| entries.next().is_some())
}

/// How many of `paths` are files and how many directories, such as
/// `3 files, 1 directory`.
fn count_kinds(paths: &[PathBuf]) -> String {
    let directories = paths.iter().filter(|path| path.is_dir()).count();
    let missing = paths.iter().filter(|path| !path.exists()).count();
    let files = paths.len() - directories - missing;
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    [
        (files, "file", "files"),
        (directories, "directory", "directories"),
        (missing, "not there", "not there"),
    ]
    .into_iter()
    .filter(|(count, ..)| *count > 0)
    .map(|(count, one, many)| plural(count, one, many))
    .collect::<Vec<_>>()
    .join(", ")
}

/// What `save` would write to `file`: the value it was given, when that is
/// a table or record, and the text or bytes it would become, converted as
/// `save` converts it, by the file's extension.
fn content_of(
    engine_state: &EngineState,
    stack: &mut Stack,
    input: PipelineData,
    file: &Path,
    raw: bool,
    span: Span,
) -> Result<(Option<Value>, Content), ShellError> {
    if let PipelineData::ByteStream(stream, _) = input {
        let binary = stream.type_() == ByteStreamType::Binary;
        let mut bytes = Vec::new();
        if let Some(reader) = stream.reader() {
            reader
                .take(COMPARE_BYTES)
                .read_to_end(&mut bytes)
                .map_err(|err| ShellError::Io(IoError::new(err, span, None)))?;
        }
        return Ok((None, text_or_binary(bytes, binary)));
    }
    let value = stages::collect(input)?.value;
    let value = Arc::unwrap_or_clone(value);
    let structured = matches!(value, Value::List { .. } | Value::Record { .. });
    // As `save` does, text is written as it is, whatever the extension.
    let converter = (!raw && !matches!(value, Value::String { .. }))
        .then(|| file.extension()?.to_str())
        .flatten()
        .and_then(|extension| {
            engine_state.find_decl(format!("to {}", extension.to_lowercase()).as_bytes(), &[])
        })
        .filter(|id| engine_state.get_decl(*id).as_alias().is_none());
    let converted = match converter {
        Some(id) => eval_ir_call(
            engine_state,
            stack,
            ir::Call::build(id, span),
            PipelineData::value(value.clone(), None),
        )?
        .into_value(span)?,
        None => value.clone(),
    };
    let content = match converted {
        Value::Binary { val, .. } => Content::Binary(val.len()),
        Value::String { val, .. } => Content::Text(val),
        Value::List { vals, .. } => Content::Text(
            vals.iter()
                .map(|item| item.to_expanded_string(" ", &Config::default()))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        other => Content::Text(other.to_expanded_string(" ", &Config::default())),
    };
    Ok((structured.then_some(value), content))
}

fn text_or_binary(bytes: Vec<u8>, binary: bool) -> Content {
    match (binary, String::from_utf8(bytes)) {
        (false, Ok(text)) => Content::Text(text),
        (_, Ok(text)) => Content::Binary(text.len()),
        (_, Err(err)) => Content::Binary(err.into_bytes().len()),
    }
}

/// How an Effect Probe ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The pipeline ran to its end.
    Finished,
    /// An external program stopped it; the reason says which.
    Stopped(String),
    /// Nothing ran: the source uses something an Effect Probe can't
    /// record, such as `exec` or a plugin.
    Held(Hold),
    /// The pipeline failed; any effects before the failure are listed.
    Failed(String),
}

/// A write and how the file would change.
#[derive(Clone, Debug)]
pub struct WriteComparison {
    /// The effect's place among the Report's effects.
    pub effect: usize,
    /// What would differ.
    pub comparison: Comparison,
}

/// What an Effect Probe found.
#[derive(Clone, Debug)]
pub struct Report {
    /// Everything the pipeline would do outside jake, in order.
    pub effects: Vec<Effect>,
    /// How it ended.
    pub outcome: Outcome,
    /// How each file it would write differs from the file on disk now.
    pub comparisons: Vec<WriteComparison>,
}

impl Report {
    /// One line saying what was found, such as `would write 1 file and
    /// delete 14 files`.
    pub fn summary(&self) -> String {
        if let Outcome::Held(hold) = &self.outcome {
            return format!("Can't preview the effects: {}", hold.reason());
        }
        let mut parts: Vec<String> = Vec::new();
        for kind in [
            EffectKind::Write,
            EffectKind::Append,
            EffectKind::Delete,
            EffectKind::Trash,
            EffectKind::Move,
            EffectKind::Copy,
            EffectKind::MakeDir,
            EffectKind::Touch,
            EffectKind::Send,
            EffectKind::Store,
            EffectKind::Run,
        ] {
            let of_kind: Vec<&Effect> = self
                .effects
                .iter()
                .filter(|effect| effect.kind == kind)
                .collect();
            if of_kind.is_empty() {
                continue;
            }
            let targets: usize = of_kind.iter().map(|effect| effect.targets.len()).sum();
            let noun = match kind {
                EffectKind::Send => ("request", "requests"),
                EffectKind::Store => ("change", "changes"),
                EffectKind::Run => ("program", "programs"),
                EffectKind::MakeDir => ("", ""),
                _ => ("path", "paths"),
            };
            parts.push(match (kind, noun) {
                (EffectKind::MakeDir, _) => format!(
                    "make {targets} {}",
                    plural(targets, "directory", "directories")
                ),
                (EffectKind::Write | EffectKind::Append, _) => {
                    format!(
                        "{} {targets} {}",
                        kind.verb(),
                        plural(targets, "file", "files")
                    )
                }
                (_, (one, many)) => {
                    format!("{} {targets} {}", kind.verb(), plural(targets, one, many))
                }
            });
        }
        let found = match parts.as_slice() {
            [] => "Changes nothing outside jake".to_string(),
            [only] => format!("Would {only}"),
            [rest @ .., last] => format!("Would {} and {last}", rest.join(", ")),
        };
        match &self.outcome {
            Outcome::Finished | Outcome::Held(_) => found,
            Outcome::Stopped(reason) => format!("{found}; stopped there: {reason}"),
            Outcome::Failed(error) => format!("{found}; then it fails: {error}"),
        }
    }
}

fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

/// Runs `source` as an Effect Probe on a copy of the Session: every Stage
/// and statement runs, except that commands that change things outside jake
/// record what they would do. Nothing reaches the Transcript or history.
///
/// # Arguments
///
/// * `snapshot` - The Session to copy.
/// * `source` - The pipeline, all of it, not only its last Stages.
/// * `cancel` - Set to stop it.
///
/// # Returns
///
/// The effects, how it ended, and how each file it would write differs
/// from the file on disk now.
pub fn probe(snapshot: &Snapshot, source: &str, cancel: Arc<AtomicBool>) -> Report {
    if let Some(hold) = stages::blocker(&snapshot.engine_state, source) {
        return Report {
            effects: Vec::new(),
            outcome: Outcome::Held(hold),
            comparisons: Vec::new(),
        };
    }
    let mut engine_state = snapshot.engine_state.as_ref().clone();
    engine_state.set_signals(Signals::new(cancel));
    let recorder = Arc::new(Recorder::default());
    let _mark = mark(&mut engine_state, Some(recorder.clone()));
    // Captured, so nothing counts as reaching the screen.
    let mut stack = snapshot.stack.as_ref().clone().capture_all();
    let ran = engine::muted(|| -> Result<(), ShellError> {
        let (block, delta) = {
            let mut working_set = StateWorkingSet::new(&engine_state);
            let block =
                nu_parser::parse(&mut working_set, Some("effects"), source.as_bytes(), false);
            if let Some(error) = working_set.parse_errors.first() {
                return Err(ShellError::Generic(GenericError::new_internal(
                    error.to_string(),
                    String::new(),
                )));
            }
            (block, working_set.render())
        };
        engine_state.merge_delta(delta)?;
        let data = eval_block_with_early_return::<WithoutDebug>(
            &engine_state,
            &mut stack,
            &block,
            PipelineData::empty(),
        )?
        .body;
        // A stream runs only as it is read, so it is read to its end.
        stages::collect(data).map(|_| ())
    });
    let outcome = match (ran, recorder.stopped()) {
        (Ok(()), _) => Outcome::Finished,
        (Err(_), Some(reason)) => Outcome::Stopped(reason),
        (Err(ShellError::Interrupted { .. }), None) => {
            Outcome::Failed("stopped: it ran too long".to_string())
        }
        (Err(err), None) => Outcome::Failed(err.to_string()),
    };
    let effects = recorder.take();
    let comparisons = effects
        .iter()
        .enumerate()
        .filter_map(|(index, effect)| {
            let write = effect.write.as_deref()?;
            compare_write(&engine_state, &stack, write).map(|comparison| WriteComparison {
                effect: index,
                comparison,
            })
        })
        .collect();
    Report {
        effects,
        outcome,
        comparisons,
    }
}

/// How a planned write would change its file: as tables when it saves a
/// table over a file `open` reads as one, else line by line. `None` for a
/// new file, binary data or content nobody knows.
fn compare_write(
    engine_state: &EngineState,
    stack: &Stack,
    write: &PlannedWrite,
) -> Option<Comparison> {
    if !write.existed {
        return None;
    }
    let formatter = Formatter::new(engine_state, stack, None);
    let table = |value: &Value| match formatter.body(value) {
        Some(Body::Table(table)) => Some(table),
        _ => None,
    };
    if let Some(new) = write.value.as_ref().and_then(table)
        && let Some(old) = open_file(engine_state, stack, &write.path)
            .as_ref()
            .and_then(table)
    {
        return Some(diff::compare(&Side::Table(old), &Side::Table(new)));
    }
    let Content::Text(new) = &write.content else {
        return None;
    };
    let mut old = Vec::new();
    std::fs::File::open(&write.path)
        .ok()?
        .take(COMPARE_BYTES)
        .read_to_end(&mut old)
        .ok()?;
    let old = String::from_utf8(old).ok()?;
    Some(diff::compare(&Side::Text(old), &Side::Text(new.clone())))
}

/// What `open` makes of a file, run on a copy of the Probe's Session.
fn open_file(engine_state: &EngineState, stack: &Stack, path: &Path) -> Option<Value> {
    let mut engine_state = engine_state.clone();
    let mut stack = stack.clone();
    let source = format!("open {}", crate::refine::nu_quote(path));
    let block = {
        let mut working_set = StateWorkingSet::new(&engine_state);
        let block = nu_parser::parse(&mut working_set, None, source.as_bytes(), false);
        if !working_set.parse_errors.is_empty() {
            return None;
        }
        let delta = working_set.render();
        engine_state.merge_delta(delta).ok()?;
        block
    };
    let data = eval_block_with_early_return::<WithoutDebug>(
        &engine_state,
        &mut stack,
        &block,
        PipelineData::empty(),
    )
    .ok()?
    .body;
    stages::collect(data)
        .ok()
        .map(|output| Arc::unwrap_or_clone(output.value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;
    use crate::refine::nu_quote;

    /// A fresh directory for one test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("jake-effects-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch directory");
            Self(dir)
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, text).expect("scratch file");
            path
        }

        fn quoted(&self, name: &str) -> String {
            nu_quote(&self.0.join(name))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run(source: &str) -> Report {
        probe(&test_snapshot(), source, Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn rm_on_other_threads_only_records() {
        let scratch = Scratch::new("par-each");
        let one = scratch.file("one.tmp", "1");
        let two = scratch.file("two.tmp", "2");
        let source = format!(
            "glob ({} | path join '*.tmp') | par-each {{|file| rm $file }}",
            crate::refine::nu_string(&scratch.0.to_string_lossy())
        );

        let report = run(&source);

        assert!(one.exists() && two.exists(), "{report:?}");
        assert_eq!(report.outcome, Outcome::Finished);
        let mut deleted: Vec<String> = report
            .effects
            .iter()
            .filter(|effect| effect.kind == EffectKind::Delete)
            .flat_map(|effect| effect.targets.clone())
            .collect();
        deleted.sort();
        assert_eq!(deleted.len(), 2, "{deleted:?}");
        assert!(deleted[0].ends_with("one.tmp") && deleted[1].ends_with("two.tmp"));
    }

    #[test]
    fn wrapped_commands_describe_themselves_as_nushell_does() {
        let original = nu_command::add_shell_command_context(nu_cmd_lang::create_default_context());
        let wrapped = test_snapshot().engine_state;

        for name in RECORDED {
            let find = |engine_state: &EngineState| {
                let id = engine_state
                    .find_decl(name.as_bytes(), &[])
                    .unwrap_or_else(|| panic!("{name} is a command"));
                engine_state.get_decl(id).clone_box()
            };
            let (before, after) = (find(&original), find(&wrapped));

            assert_eq!(before.signature(), after.signature(), "{name}");
            assert_eq!(before.description(), after.description(), "{name}");
            assert_eq!(before.search_terms(), after.search_terms(), "{name}");
            assert_eq!(before.examples().len(), after.examples().len(), "{name}");
            assert_eq!(before.command_type(), after.command_type(), "{name}");
            assert_eq!(
                format!("{:?}", before.pipe_redirection()),
                format!("{:?}", after.pipe_redirection()),
                "{name}"
            );
        }
    }

    #[test]
    fn rm_fails_in_a_probe_where_it_would_fail_for_real() {
        let scratch = Scratch::new("rm-fails");
        std::fs::create_dir_all(scratch.0.join("full")).expect("scratch directory");
        scratch.file("full/kept.txt", "1");

        let missing = run(&format!("rm {}", scratch.quoted("missing.txt")));
        let forced = run(&format!("rm -f {}", scratch.quoted("missing.txt")));
        let directory = run(&format!("rm {}", scratch.quoted("full")));
        let recursive = run(&format!("rm -r {}", scratch.quoted("full")));

        assert!(
            matches!(&missing.outcome, Outcome::Failed(error) if error.contains("not found")),
            "{missing:?}"
        );
        assert_eq!(forced.outcome, Outcome::Finished);
        assert!(
            matches!(&directory.outcome, Outcome::Failed(error) if error.contains("--recursive")),
            "{directory:?}"
        );
        assert_eq!(recursive.outcome, Outcome::Finished);
        assert!(scratch.0.join("full/kept.txt").exists());
    }

    #[test]
    fn a_save_over_a_table_is_compared_with_the_file() {
        let scratch = Scratch::new("save");
        let csv = scratch.file("data.csv", "name,price\na,1\nb,2\n");
        let source = format!(
            "open {path} | update price {{|row| ($row.price | into int) * 10 }} | save -f {path}",
            path = scratch.quoted("data.csv")
        );

        let report = run(&source);

        assert_eq!(
            std::fs::read_to_string(&csv).expect("still there"),
            "name,price\na,1\nb,2\n"
        );
        assert_eq!(report.outcome, Outcome::Finished);
        let write = &report.effects[0];
        assert_eq!(write.kind, EffectKind::Write);
        assert_eq!(write.detail, "replaces it");
        let compared = &report.comparisons[0];
        assert_eq!(compared.effect, 0);
        let Comparison::Tables(tables) = &compared.comparison else {
            panic!("a table comparison: {:?}", compared.comparison);
        };
        assert_eq!(tables.counts.changed, 2);
    }

    #[test]
    fn a_new_file_is_written_as_text_without_a_comparison() {
        let scratch = Scratch::new("new");
        let source = format!("[[a]; [1]] | to json | save {}", scratch.quoted("out.json"));

        let report = run(&source);

        assert!(!scratch.0.join("out.json").exists());
        let write = report.effects[0].write.as_deref().expect("a write");
        assert!(!write.existed);
        assert!(matches!(&write.content, Content::Text(text) if text.contains("\"a\": 1")));
        assert!(report.comparisons.is_empty());
        assert_eq!(report.summary(), "Would write 1 file");
    }

    #[test]
    fn saving_over_a_file_without_force_fails_as_save_would() {
        let scratch = Scratch::new("no-force");
        scratch.file("kept.txt", "old");
        let source = format!("'new' | save {}", scratch.quoted("kept.txt"));

        let report = run(&source);

        assert!(matches!(&report.outcome, Outcome::Failed(error) if error.contains("exists")));
        assert!(report.effects.is_empty());
    }

    #[test]
    fn an_external_program_is_recorded_and_stops_the_probe() {
        let scratch = Scratch::new("external");
        let source = format!(
            "^git push | lines | each {{|line| rm {} }}",
            scratch.quoted("x")
        );

        let report = run(&source);

        assert!(matches!(report.outcome, Outcome::Stopped(_)), "{report:?}");
        assert_eq!(report.effects.len(), 1);
        assert_eq!(report.effects[0].kind, EffectKind::Run);
        assert_eq!(report.effects[0].targets, ["git push"]);
    }

    #[test]
    fn what_no_probe_can_record_stops_it_before_it_starts() {
        let snapshot = test_snapshot();
        let held = |source: &str| match probe(&snapshot, source, Arc::new(AtomicBool::new(false)))
            .outcome
        {
            Outcome::Held(hold) => Some(hold.kind),
            _ => None,
        };

        let (defined, _) =
            crate::engine::test_snapshots_after(&["def launch [] { if true { exec ls } }"]);
        let in_a_body = probe(
            &defined,
            "[1] | each { launch }",
            Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(held("exec ls"), Some(crate::stages::HoldKind::Effects));
        assert!(
            matches!(&in_a_body.outcome, Outcome::Held(hold) if hold.kind == crate::stages::HoldKind::Custom
                && hold.inside.as_deref() == Some("exec")),
            "{in_a_body:?}"
        );
        assert_eq!(
            held("let launch = {|| exec ls }; do $launch"),
            Some(crate::stages::HoldKind::Effects)
        );
        assert_eq!(
            held("[1] | save x.txt o> y.txt"),
            Some(crate::stages::HoldKind::Redirection)
        );
        assert_eq!(held("ls | save -f x.json"), None);
    }

    #[test]
    fn printing_from_other_threads_reaches_no_transcript() {
        let (snapshot, events) = crate::engine::test_snapshot_with_events();

        let report = probe(
            &snapshot,
            "[1 2 3] | par-each {|x| print $x; $x } | length",
            Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(report.outcome, Outcome::Finished);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn the_summary_counts_each_kind() {
        let effect = |kind, targets: &[&str]| Effect {
            kind,
            call: String::new(),
            targets: targets.iter().map(|target| target.to_string()).collect(),
            detail: String::new(),
            write: None,
        };
        let report = Report {
            effects: vec![
                effect(EffectKind::Write, &["a.csv"]),
                effect(EffectKind::Delete, &["x", "y", "z"]),
                effect(EffectKind::MakeDir, &["out"]),
            ],
            outcome: Outcome::Finished,
            comparisons: Vec::new(),
        };

        assert_eq!(
            report.summary(),
            "Would write 1 file, delete 3 paths and make 1 directory"
        );
        assert_eq!(
            effect(EffectKind::Delete, &["x", "y"]).summary(),
            "delete x and 1 more"
        );
    }

    #[test]
    fn rm_trashes_when_asked_or_configured_and_deletes_when_permanent() {
        let scratch = Scratch::new("trash");
        let file = nu_quote(&scratch.file("old.log", "1"));
        let kind = |source: String| {
            let report = run(&source);
            assert_eq!(report.outcome, Outcome::Finished, "{report:?}");
            report.effects.first().map(|effect| effect.kind)
        };
        let trashing = "$env.config.rm.always_trash = true;";

        let asked = kind(format!("rm --trash {file}"));
        let configured = kind(format!("{trashing} rm {file}"));
        let permanent = kind(format!("{trashing} rm --permanent {file}"));
        let plain = kind(format!("rm {file}"));

        assert_eq!(asked, Some(EffectKind::Trash));
        assert_eq!(configured, Some(EffectKind::Trash));
        assert_eq!(permanent, Some(EffectKind::Delete));
        assert_eq!(plain, Some(EffectKind::Delete));
    }
}
