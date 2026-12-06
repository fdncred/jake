//! Stages: the commands of a pipeline between its pipes, and Probes that
//! run them again one at a time, on a copy of the Session, to show what each
//! one passes on.
//!
//! Running a Stage again repeats whatever it does, so only Stages made of
//! commands that read and compute run without asking; see
//! [`command_is_safe`].

use std::io::Read as _;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use nu_engine::eval_block_with_early_return;
use nu_parser::{FlatShape, flatten_block, parse};
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::{Command, CommandType, EngineState, Stack, StateWorkingSet};
use nu_protocol::{
    ByteStreamType, Category, PipelineData, PipelineMetadata, ShellError, Signals, Type, Value,
};
use thiserror::Error;

use crate::engine::{self, Snapshot};

/// The most items a Probe keeps from a Stage's list.
pub const ROW_LIMIT: usize = 10_000;
/// The most bytes a Probe keeps from a Stage's byte stream.
const BYTE_LIMIT: u64 = 1024 * 1024;
/// The longest label a Stage shows before it is cut short.
const LABEL_CHARS: usize = 32;

/// Commands outside the computing categories that only read, or that only
/// change the Probe's own copy of the Session.
const ALLOWED: &[&str] = &[
    // Reading files, processes and the machine.
    "ls",
    "glob",
    "open",
    "du",
    "ps",
    "sys",
    "sys cpu",
    "sys disks",
    "sys host",
    "sys mem",
    "sys net",
    "sys temp",
    "sys users",
    "uname",
    "which",
    "whoami",
    "is-admin",
    "history",
    "term size",
    // Describing and showing values.
    "describe",
    "echo",
    "error",
    "error make",
    "ignore",
    "metadata",
    "metadata access",
    "table",
    "grid",
    "ansi",
    "ansi strip",
    "ansi gradient",
    "ansi link",
    "version",
    "help",
    "help commands",
    "help aliases",
    "help modules",
    "help externs",
    "help operators",
    "help escapes",
    "help pipe-and-redirect",
    "scope",
    "scope aliases",
    "scope commands",
    "scope engine-stats",
    "scope externs",
    "scope modules",
    "scope variables",
    "overlay list",
    "hide-env",
    "with-env",
    "do",
    // Keywords that bind names or steer control flow.
    "alias",
    "break",
    "collect",
    "const",
    "continue",
    "def",
    "extern",
    "for",
    "hide",
    "if",
    "let",
    "loop",
    "match",
    "module",
    "mut",
    "return",
    "try",
    "while",
];

/// Commands in the computing categories that still reach outside the
/// Probe: they write, print to the Transcript, or load code.
const DENIED: &[&str] = &[
    "print",
    "into sqlite",
    "run",
    "use",
    "source",
    "source-env",
    "overlay use",
    "plugin use",
    "export use",
    "export-env",
];

/// The categories whose built-in commands only compute.
fn computes(category: &Category) -> bool {
    matches!(
        category,
        Category::Bits
            | Category::Bytes
            | Category::Chart
            | Category::Conversions
            | Category::Date
            | Category::Filters
            | Category::Formats
            | Category::Generators
            | Category::Hash
            | Category::Math
            | Category::Path
            | Category::Random
            | Category::Strings
    )
}

/// Whether running `command` again can only read and compute, so a Probe may
/// run it without asking. Custom commands, aliases, plugins and externals
/// never may: what they do is not known here.
pub fn command_is_safe(command: &dyn Command) -> bool {
    match command.command_type() {
        CommandType::Custom | CommandType::External | CommandType::Alias | CommandType::Plugin => {
            false
        }
        CommandType::Builtin | CommandType::Keyword => {
            let name = command.name();
            !DENIED.contains(&name)
                && (ALLOWED.contains(&name) || computes(&command.signature().category))
        }
    }
}

/// Errors from splitting or probing a pipeline.
#[derive(Debug, Error)]
pub enum StageError {
    /// The source did not parse.
    #[error("{0}")]
    Parse(String),
    /// A Stage failed or was stopped.
    #[error(transparent)]
    Shell(#[from] ShellError),
}

/// What stops a pipeline's preview, as the person typing it is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldKind {
    /// A command defined with `def`, which may do anything.
    Custom,
    /// An alias, whose expansion is not checked.
    Alias,
    /// A plugin's command.
    Plugin,
    /// An external program.
    External,
    /// A built-in that writes, prints, loads code, reaches the network or
    /// waits.
    Effects,
    /// A closure kept in a variable, whose code is not in the source.
    Closure,
    /// A redirection, which writes a file.
    Redirection,
}

impl HoldKind {
    /// A word or two for the Stage it stops, such as `custom`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Alias => "alias",
            Self::Plugin => "plugin",
            Self::External => "external",
            Self::Effects => "has effects",
            Self::Closure => "closure",
            Self::Redirection => "redirect",
        }
    }

    /// What the held part of the source is, to follow its text: `ls` "is a
    /// custom command".
    pub fn description(self) -> &'static str {
        match self {
            Self::Custom => "is a custom command",
            Self::Alias => "is an alias",
            Self::Plugin => "is a plugin command",
            Self::External => "runs an external program",
            Self::Effects => "can change things outside jake, such as files",
            Self::Closure => "is a closure, whose code isn't in the pipeline",
            Self::Redirection => "writes to a file",
        }
    }
}

/// The first part of a source a Probe may not run again without asking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    /// Where it starts in the source, in bytes.
    pub at: usize,
    /// Its source, such as a command's name, cut short when long.
    pub text: String,
    /// What it is.
    pub kind: HoldKind,
}

/// One Stage: a command between pipes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    /// Where the Stage sits in the source, in bytes.
    pub range: Range<usize>,
    /// Its source on one line, cut short when long.
    pub label: String,
    /// Whether it and everything before it can run again without asking.
    pub safe: bool,
}

/// A source split into the Stages of its last pipeline, which makes the
/// Entry's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pipeline {
    /// The source.
    pub source: String,
    /// The statements before the last pipeline, such as `let x = 1;`.
    pub prelude: Range<usize>,
    /// The Stages, in order.
    pub stages: Vec<Stage>,
    /// What stops the Stages from that point on running without asking.
    pub hold: Option<Hold>,
}

impl Pipeline {
    /// The source text of Stage `index`.
    pub fn stage_text(&self, index: usize) -> &str {
        self.stages
            .get(index)
            .and_then(|stage| self.source.get(stage.range.clone()))
            .unwrap_or_default()
    }

    /// The statements before the last pipeline.
    pub fn prelude_text(&self) -> &str {
        self.source.get(self.prelude.clone()).unwrap_or_default()
    }
}

/// Splits `source` into the Stages of its last pipeline, and marks which can
/// run again without asking.
///
/// # Arguments
///
/// * `engine_state` - The Session the source runs in, for its commands.
/// * `source` - The pipeline text.
///
/// # Returns
///
/// `None` when the source does not parse or its last pipeline has one Stage.
pub fn split(engine_state: &EngineState, source: &str) -> Option<Pipeline> {
    let mut working_set = StateWorkingSet::new(engine_state);
    // Spans count from the start of every file the Session has parsed;
    // this one starts here.
    let base = working_set.next_span_start();
    let block = parse(&mut working_set, Some("stages"), source.as_bytes(), false);
    if !working_set.parse_errors.is_empty() {
        return None;
    }
    let elements = &block.pipelines.last()?.elements;
    if elements.len() < 2 {
        return None;
    }
    let local = |span: nu_protocol::Span| {
        span.start.saturating_sub(base)..span.end.saturating_sub(base).min(source.len())
    };
    let hold = flatten_block(&working_set, &block)
        .into_iter()
        .filter_map(|(span, shape)| hold_kind(&working_set, &shape).map(|kind| (span, kind)))
        .min_by_key(|(span, _)| span.start)
        .map(|(span, kind)| {
            let range = local(span);
            Hold {
                at: range.start,
                text: label(source.get(range).unwrap_or_default()),
                kind,
            }
        });
    let stages: Vec<Stage> = elements
        .iter()
        .map(|element| {
            let range = local(element.expr.span);
            Stage {
                label: label(source.get(range.clone()).unwrap_or_default()),
                safe: hold.as_ref().is_none_or(|hold| hold.at >= range.end),
                range,
            }
        })
        .collect();
    Some(Pipeline {
        source: source.to_string(),
        prelude: 0..stages[0].range.start,
        stages,
        hold,
    })
}

/// What a piece of parsed source is when it runs something a Probe may not
/// repeat without asking, or `None` when a Probe may run it.
fn hold_kind(working_set: &StateWorkingSet, shape: &FlatShape) -> Option<HoldKind> {
    match shape {
        FlatShape::InternalCall(decl) => {
            let command = working_set.get_decl(*decl);
            if command_is_safe(command) {
                return None;
            }
            Some(match command.command_type() {
                CommandType::Custom => HoldKind::Custom,
                CommandType::Alias => HoldKind::Alias,
                CommandType::Plugin => HoldKind::Plugin,
                CommandType::External => HoldKind::External,
                CommandType::Builtin | CommandType::Keyword => HoldKind::Effects,
            })
        }
        FlatShape::Custom(_) => Some(HoldKind::Custom),
        FlatShape::External(_) | FlatShape::ExternalArg | FlatShape::ExternalResolved => {
            Some(HoldKind::External)
        }
        FlatShape::Redirection => Some(HoldKind::Redirection),
        FlatShape::Variable(var) => {
            (working_set.get_variable(*var).ty == Type::Closure).then_some(HoldKind::Closure)
        }
        _ => None,
    }
}

/// A Stage's text on one line, cut short at [`LABEL_CHARS`].
fn label(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(LABEL_CHARS) {
        Some((cut, _)) => format!("{}...", &flat[..cut]),
        None => flat,
    }
}

/// What one Stage passed on.
#[derive(Clone, Debug)]
pub struct Output {
    /// The value, at most [`ROW_LIMIT`] items of a list.
    pub value: Arc<Value>,
    /// Whether a list had more items than were kept.
    pub truncated: bool,
}

impl Output {
    /// A few words for what the Stage passed on, such as `120 rows`.
    pub fn summary(&self) -> String {
        summarize(&self.value, self.truncated)
    }
}

/// A few words for a value: its size for lists, records, text and binary,
/// else the value itself when short.
///
/// # Arguments
///
/// * `value` - What a Stage passed on.
/// * `truncated` - Whether a list was cut short, so its count is a minimum.
pub fn summarize(value: &Value, truncated: bool) -> String {
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count}{} {}", if truncated { "+" } else { "" }, {
            if count == 1 { one } else { many }
        })
    };
    match value {
        Value::List { vals, .. } => plural(vals.len(), "row", "rows"),
        Value::Record { val, .. } => plural(val.len(), "field", "fields"),
        Value::String { val, .. } => {
            let lines = val.lines().count();
            if lines > 1 {
                format!("{lines} lines")
            } else {
                format!("{} chars", val.chars().count())
            }
        }
        Value::Binary { val, .. } => plural(val.len(), "byte", "bytes"),
        Value::Nothing { .. } => "nothing".to_string(),
        Value::Error { .. } => "error".to_string(),
        Value::Closure { .. } => "closure".to_string(),
        other => {
            let text = other.to_abbreviated_string(&nu_protocol::Config::default());
            if text.chars().count() <= 16 {
                text
            } else {
                other.get_type().to_string()
            }
        }
    }
}

/// A copy of the Session that runs a pipeline's Stages one at a time, each
/// on what the one before passed on. Nothing it runs reaches the Transcript,
/// history or `$ans`, and it stops when `cancel` is set.
pub struct Probe {
    engine_state: EngineState,
    stack: Stack,
    pipeline: Arc<Pipeline>,
    /// What the last Stage run passed on, and its metadata.
    last: Option<(Value, Option<PipelineMetadata>)>,
    /// The next Stage to run.
    next: usize,
}

impl Probe {
    /// A Probe of `pipeline` on a copy of `snapshot`.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session as it was before the pipeline ran.
    /// * `pipeline` - The Stages to run.
    /// * `cancel` - Set to stop whatever the Probe is running.
    pub fn new(snapshot: &Snapshot, pipeline: Arc<Pipeline>, cancel: Arc<AtomicBool>) -> Self {
        let mut engine_state = snapshot.engine_state.as_ref().clone();
        engine_state.set_signals(Signals::new(cancel));
        Self {
            engine_state,
            // Captured, so nothing counts as reaching the screen.
            stack: snapshot.stack.as_ref().clone().capture_all(),
            pipeline,
            last: None,
            next: 0,
        }
    }

    /// The index of the Stage [`Self::step`] runs next.
    pub fn next(&self) -> usize {
        self.next
    }

    /// Runs the next Stage, first running the statements before the
    /// pipeline when it is the first.
    ///
    /// # Returns
    ///
    /// The Stage's index and what it passed on, or `None` when every Stage
    /// has run.
    ///
    /// # Errors
    ///
    /// Returns an error when the Stage fails to parse or run, or is stopped.
    pub fn step(&mut self) -> Option<(usize, Result<Output, StageError>)> {
        let index = self.next;
        if index >= self.pipeline.stages.len() {
            return None;
        }
        self.next += 1;
        let pipeline = self.pipeline.clone();
        let result = engine::muted(|| {
            if index == 0 && !pipeline.prelude_text().trim().is_empty() {
                self.eval(pipeline.prelude_text(), PipelineData::empty())?;
            }
            let input = match self.last.take() {
                Some((value, metadata)) => PipelineData::value(value, metadata),
                None => PipelineData::empty(),
            };
            let (output, metadata) = self.eval(pipeline.stage_text(index), input)?;
            self.last = Some((Value::clone(&output.value), metadata));
            Ok(output)
        });
        Some((index, result))
    }

    /// Parses and runs `source` on `input`, keeping what it defines.
    fn eval(
        &mut self,
        source: &str,
        input: PipelineData,
    ) -> Result<(Output, Option<PipelineMetadata>), StageError> {
        let (block, delta) = {
            let mut working_set = StateWorkingSet::new(&self.engine_state);
            let block = parse(&mut working_set, Some("stage"), source.as_bytes(), false);
            if let Some(error) = working_set.parse_errors.first() {
                return Err(StageError::Parse(error.to_string()));
            }
            (block, working_set.render())
        };
        self.engine_state.merge_delta(delta)?;
        let data = eval_block_with_early_return::<WithoutDebug>(
            &self.engine_state,
            &mut self.stack,
            &block,
            input,
        )?
        .body;
        let metadata = data.metadata_ref().cloned();
        Ok((collect(data)?, metadata))
    }
}

/// Collects what a Stage passed on, keeping at most [`ROW_LIMIT`] items of a
/// list and [`BYTE_LIMIT`] bytes of a stream.
fn collect(data: PipelineData) -> Result<Output, ShellError> {
    let whole = |value: Value| Output {
        value: Arc::new(value),
        truncated: false,
    };
    match data {
        PipelineData::Empty => Ok(whole(Value::nothing(nu_protocol::Span::unknown()))),
        PipelineData::Value(Value::Error { error, .. }, _) => Err(*error),
        PipelineData::Value(value, _) => Ok(whole(value)),
        PipelineData::ListStream(stream, _) => {
            let span = stream.span();
            let mut values = Vec::new();
            let mut truncated = false;
            for value in stream {
                if let Value::Error { error, .. } = value {
                    return Err(*error);
                }
                if values.len() == ROW_LIMIT {
                    truncated = true;
                    break;
                }
                values.push(value);
            }
            Ok(Output {
                value: Arc::new(Value::list(values, span)),
                truncated,
            })
        }
        PipelineData::ByteStream(stream, _) => {
            let span = stream.span();
            let binary = stream.type_() == ByteStreamType::Binary;
            let mut bytes = Vec::new();
            if let Some(reader) = stream.reader() {
                reader
                    .take(BYTE_LIMIT)
                    .read_to_end(&mut bytes)
                    .map_err(|err| {
                        ShellError::Io(nu_protocol::shell_error::io::IoError::new(err, span, None))
                    })?;
            }
            let value = if binary {
                Value::binary(bytes, span)
            } else {
                Value::string(String::from_utf8_lossy(&bytes), span)
            };
            Ok(whole(value))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot {
        crate::engine::test_snapshot()
    }

    fn texts(pipeline: &Pipeline) -> Vec<&str> {
        (0..pipeline.stages.len())
            .map(|index| pipeline.stage_text(index))
            .collect()
    }

    fn run_all(snapshot: &Snapshot, pipeline: Pipeline) -> Vec<Result<String, String>> {
        let mut probe = Probe::new(
            snapshot,
            Arc::new(pipeline),
            Arc::new(AtomicBool::new(false)),
        );
        std::iter::from_fn(|| probe.step())
            .map(|(_, result)| {
                result
                    .map(|output| output.summary())
                    .map_err(|err| err.to_string())
            })
            .collect()
    }

    #[test]
    fn the_last_pipeline_splits_at_its_pipes_after_a_prelude() {
        let snapshot = snapshot();
        let source = "let x = [3 1 2]\n$x\n| sort\n| first 2";

        let pipeline = split(&snapshot.engine_state, source).expect("three stages");

        assert_eq!(texts(&pipeline), ["$x", "sort", "first 2"]);
        assert_eq!(pipeline.prelude_text().trim(), "let x = [3 1 2]");
        assert!(pipeline.stages.iter().all(|stage| stage.safe));
    }

    #[test]
    fn one_command_has_no_stages() {
        let snapshot = snapshot();

        assert!(split(&snapshot.engine_state, "[1 2 3]").is_none());
        assert!(split(&snapshot.engine_state, "[1 2").is_none());
    }

    #[test]
    fn stages_from_the_first_unsafe_command_on_need_asking() {
        let snapshot = snapshot();

        let pipeline = split(
            &snapshot.engine_state,
            "[1 2] | to json | save -f x.json | ignore",
        )
        .expect("four stages");

        let safe: Vec<bool> = pipeline.stages.iter().map(|stage| stage.safe).collect();
        assert_eq!(safe, [true, true, false, false]);
    }

    #[test]
    fn an_unsafe_prelude_makes_every_stage_wait_for_a_click() {
        let snapshot = snapshot();

        let pipeline =
            split(&snapshot.engine_state, "rm gone.txt; [1 2] | length").expect("two stages");

        assert!(pipeline.stages.iter().all(|stage| !stage.safe));
    }

    #[test]
    fn the_hold_names_what_stops_the_preview_and_where() {
        let snapshot = snapshot();
        let hold = |source: &str| {
            split(&snapshot.engine_state, source)
                .and_then(|pipeline| pipeline.hold)
                .map(|hold| (hold.kind, hold.text))
        };

        let custom = hold("def tidy [] { $in }; [1] | tidy | length");
        let external = hold("^echo hi | lines | length");
        let effects = hold("[1 2] | to json | save -f x.json | ignore");
        let in_a_closure = hold("[1 2] | each {|x| $x | save -f x.txt } | length");
        let none = hold("[3 1 2] | sort | first 2");

        assert_eq!(custom, Some((HoldKind::Custom, "tidy".to_string())));
        assert!(
            external
                .is_some_and(|(kind, text)| kind == HoldKind::External && text.contains("echo"))
        );
        assert_eq!(effects, Some((HoldKind::Effects, "save".to_string())));
        assert_eq!(in_a_closure, Some((HoldKind::Effects, "save".to_string())));
        assert_eq!(none, None);
    }

    #[test]
    fn a_hold_in_the_prelude_comes_before_every_stage() {
        let snapshot = snapshot();

        let pipeline =
            split(&snapshot.engine_state, "rm gone.txt; [1 2] | length").expect("two stages");

        let hold = pipeline.hold.expect("held by rm");
        assert_eq!(hold.text, "rm");
        assert!(hold.at < pipeline.stages[0].range.start);
    }

    #[test]
    fn closures_are_checked_too() {
        let snapshot = snapshot();

        let pipeline = split(
            &snapshot.engine_state,
            "[1 2] | each {|x| $x | save -f x.txt } | length",
        )
        .expect("three stages");

        assert!(pipeline.stages[0].safe);
        assert!(!pipeline.stages[1].safe);
    }

    #[test]
    fn commands_that_write_load_or_wait_are_never_safe() {
        let snapshot = snapshot();
        let engine_state = &snapshot.engine_state;
        let refused = [
            "save",
            "rm",
            "mv",
            "cp",
            "mkdir",
            "touch",
            "cd",
            "into sqlite",
            "stor create",
            "stor insert",
            "http get",
            "http post",
            "start",
            "source",
            "use",
            "input",
            "input list",
            "sleep",
            "kill",
            "exit",
            "exec",
            "run-external",
            "print",
            "clear",
            "plugin add",
            "plugin use",
            "job spawn",
            "config nu",
            "clip copy",
            "explore",
        ];

        let accepted: Vec<&str> = refused
            .into_iter()
            .filter(|name| {
                engine_state
                    .find_decl(name.as_bytes(), &[])
                    .is_some_and(|id| command_is_safe(engine_state.get_decl(id)))
            })
            .collect();

        assert!(accepted.is_empty(), "accepted: {accepted:?}");
    }

    #[test]
    fn reading_and_computing_commands_are_safe() {
        let snapshot = snapshot();
        let engine_state = &snapshot.engine_state;

        let refused: Vec<&str> = [
            "ls",
            "open",
            "where",
            "each",
            "sort-by",
            "first",
            "get",
            "to json",
            "from csv",
            "str upcase",
            "math sum",
            "let",
            "if",
            "table",
            "describe",
            "group-by",
            "length",
        ]
        .into_iter()
        .filter(|name| {
            !engine_state
                .find_decl(name.as_bytes(), &[])
                .is_some_and(|id| command_is_safe(engine_state.get_decl(id)))
        })
        .collect();

        assert!(refused.is_empty(), "refused: {refused:?}");
    }

    #[test]
    fn custom_commands_and_externals_need_asking() {
        let snapshot = snapshot();

        let custom = split(
            &snapshot.engine_state,
            "def tidy [] { $in }; [1] | tidy | length",
        )
        .expect("three stages");
        let external =
            split(&snapshot.engine_state, "^echo hi | lines | length").expect("three stages");

        assert!(!custom.stages[1].safe);
        assert!(!external.stages[0].safe);
    }

    #[test]
    fn a_probe_runs_each_stage_on_the_one_before() {
        let snapshot = snapshot();
        let pipeline = split(
            &snapshot.engine_state,
            "let n = 3; 1..10 | where $it > $n | first 2",
        )
        .expect("three stages");

        let summaries = run_all(&snapshot, pipeline);

        assert_eq!(
            summaries,
            [
                Ok("1..10".to_string()),
                Ok("7 rows".to_string()),
                Ok("2 rows".to_string())
            ]
        );
    }

    #[test]
    fn a_failing_stage_reports_its_error() {
        let snapshot = snapshot();
        let pipeline =
            split(&snapshot.engine_state, "[a b] | into int | length").expect("three stages");

        let summaries = run_all(&snapshot, pipeline);

        assert!(summaries[0].is_ok());
        assert!(summaries[1].is_err());
    }

    #[test]
    fn printing_in_a_probe_reaches_no_transcript() {
        let (snapshot, events) = crate::engine::test_snapshot_with_events();
        let pipeline = split(
            &snapshot.engine_state,
            "[1 2] | each {|x| print $x; $x } | length",
        )
        .expect("three stages");

        run_all(&snapshot, pipeline);

        assert!(events.try_recv().is_err());
    }

    #[test]
    fn long_lists_are_cut_short_and_say_so() {
        let snapshot = snapshot();
        let pipeline =
            split(&snapshot.engine_state, "1.. | each {|x| $x } | length").expect("three stages");
        let mut probe = Probe::new(
            &snapshot,
            Arc::new(pipeline),
            Arc::new(AtomicBool::new(false)),
        );

        let (_, range) = probe.step().expect("a first stage");
        let (_, each) = probe.step().expect("a second stage");

        assert_eq!(range.expect("a range").summary(), "1..");
        let each = each.expect("the stream collects");
        assert!(each.truncated);
        assert_eq!(each.summary(), format!("{ROW_LIMIT}+ rows"));
    }

    #[test]
    fn summaries_read_as_sizes_or_short_values() {
        let span = nu_protocol::Span::test_data();

        assert_eq!(summarize(&Value::test_int(42), false), "42");
        assert_eq!(summarize(&Value::test_string("a\nb"), false), "2 lines");
        assert_eq!(summarize(&Value::test_string("hello"), false), "5 chars");
        assert_eq!(summarize(&Value::nothing(span), false), "nothing");
        assert_eq!(
            summarize(&Value::test_list(vec![Value::test_int(1)]), false),
            "1 row"
        );
    }

    #[test]
    fn labels_are_one_line_and_short() {
        assert_eq!(label("where\n    size > 1kb"), "where size > 1kb");
        assert_eq!(
            label("each {|row| $row | update name { str upcase } }"),
            "each {|row| $row | update name {..."
        );
    }
}
