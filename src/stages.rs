//! Stages: the commands of a pipeline between its pipes, and Probes that
//! run them again one at a time, on a copy of the Session, to show what each
//! one passes on.
//!
//! Running a Stage again repeats whatever it does, so only Stages made of
//! commands that read and compute run without asking; see
//! [`command_is_safe`]. A custom command counts as what its body runs.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::ops::{ControlFlow, Range};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use nu_engine::eval_block_with_early_return;
use nu_parser::{FlatShape, flatten_block, flatten_expression, parse};
use nu_protocol::ast::{Argument, Block, Expr, Expression, Operator, Traverse as _};
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::{Command, CommandType, EngineState, Stack, StateWorkingSet};
use nu_protocol::{
    BlockId, ByteStreamType, Category, DeclId, ENV_VARIABLE_ID, PipelineData, PipelineMetadata,
    ShellError, Signals, Span, SyntaxShape, Type, Value,
};
use thiserror::Error;

use crate::effects::{self, Effect, ProbeMark, Recorder};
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

/// Commands that run a closure given to them as a plain value, such as the
/// replacement `update` takes, besides those whose signature asks for one.
const RUN_CLOSURE_VALUES: &[&str] = &["update", "insert", "upsert", "default", "zip"];

/// Keywords that put code behind a name the person may call later, so an
/// agent could make a familiar command do something else.
const DEFINES: &[&str] = &[
    "def",
    "alias",
    "extern",
    "module",
    "export def",
    "export alias",
    "export extern",
    "export module",
];

/// How far a Probe can go with a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// It only reads and computes, so any Probe runs it.
    Safe,
    /// It changes things outside jake, but an Effect Probe records what it
    /// would do instead, or it changes only the Probe's own copy.
    Simulated,
    /// Not even an Effect Probe can run it: what it would do can be neither
    /// recorded nor kept inside the Probe.
    Blocked,
}

/// How far a Probe can go with `command`. Custom commands are judged by
/// their bodies elsewhere, so here they count as blocked, as aliases and
/// plugins do; an external program is recorded by jake's `run-external`.
pub fn command_reach(command: &dyn Command) -> Reach {
    if command_is_safe(command) {
        return Reach::Safe;
    }
    match command.command_type() {
        CommandType::External => Reach::Simulated,
        CommandType::Custom | CommandType::Alias | CommandType::Plugin => Reach::Blocked,
        CommandType::Builtin | CommandType::Keyword => {
            let name = command.name();
            if crate::effects::is_recorded(name)
                || crate::effects::HARMLESS_IN_PROBE.contains(&name)
                || name == "run-external"
            {
                Reach::Simulated
            } else {
                Reach::Blocked
            }
        }
    }
}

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
/// never may: what they do is not known from the command alone. [`split`]
/// judges a custom command by its body instead, and the parser has already
/// put the command an alias stands for in its place.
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
    /// A command defined with `def` whose body, or the body of a custom
    /// command it calls, runs something a Probe may not repeat.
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
    /// A command, alias or module definition, which an agent could use to
    /// put other code behind a name the person calls.
    Definition,
    /// A write to `$env`, which can hold code the next prompt runs, such as
    /// a hook.
    Environment,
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
            Self::Definition => "defines",
            Self::Environment => "sets $env",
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
            Self::Definition => "defines code the next pipelines can call",
            Self::Environment => "sets $env, which can hold code the next prompt runs",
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
    /// For a custom command, what in it, or in a custom command it calls,
    /// holds it, such as `save`.
    pub inside: Option<String>,
}

impl Hold {
    /// The held source and what it is, such as "`tidy` is a custom command
    /// that uses `save`".
    pub fn reason(&self) -> String {
        match &self.inside {
            Some(inside) => format!(
                "`{}` {} that uses `{inside}`",
                self.text,
                self.kind.description()
            ),
            None => format!("`{}` {}", self.text, self.kind.description()),
        }
    }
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
    /// Whether it and everything before it only read and compute, or
    /// change things an Effect Probe records instead, such as files, so a
    /// recording Probe runs it without asking.
    pub recordable: bool,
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
    /// What stops the Stages from that point on running without asking
    /// even in a recording Probe, such as an external program or `sleep`.
    pub record_hold: Option<Hold>,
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
    split_from(engine_state, source, 2)
}

/// Splits `source` as [`split`] does, a last pipeline of one Stage
/// included, as the Pipeline Designer shows it.
///
/// # Arguments
///
/// * `engine_state` - The Session the source runs in, for its commands.
/// * `source` - The pipeline text.
///
/// # Returns
///
/// `None` when the source does not parse or has no pipeline.
pub fn stages_of(engine_state: &EngineState, source: &str) -> Option<Pipeline> {
    split_from(engine_state, source, 1)
}

/// Splits `source` into Stages when its last pipeline has at least
/// `fewest` of them.
fn split_from(engine_state: &EngineState, source: &str, fewest: usize) -> Option<Pipeline> {
    let mut working_set = StateWorkingSet::new(engine_state);
    // Spans count from the start of every file the Session has parsed;
    // this one starts here.
    let base = working_set.next_span_start();
    let block = parse(&mut working_set, Some("stages"), source.as_bytes(), false);
    if !working_set.parse_errors.is_empty() {
        return None;
    }
    let elements = &block.pipelines.last()?.elements;
    if elements.len() < fewest.max(1) {
        return None;
    }
    let local = |span: Span| local_range(span, base, source.len());
    let hold = first_hold(&working_set, &block, base, source, HOLDS);
    let record_hold = first_hold(&working_set, &block, base, source, RECORDING_HOLDS);
    let stages: Vec<Stage> = elements
        .iter()
        .map(|element| {
            let range = local(element.expr.span);
            Stage {
                label: label(source.get(range.clone()).unwrap_or_default()),
                safe: hold.as_ref().is_none_or(|hold| hold.at >= range.end),
                recordable: record_hold.as_ref().is_none_or(|hold| hold.at >= range.end),
                range,
            }
        })
        .collect();
    Some(Pipeline {
        source: source.to_string(),
        prelude: 0..stages[0].range.start,
        stages,
        hold,
        record_hold,
    })
}

/// The first part of `source`, anywhere in it, that not even an Effect
/// Probe may run, such as `exec`, a plugin or a redirection.
///
/// # Arguments
///
/// * `engine_state` - The Session the source runs in, for its commands.
/// * `source` - The whole source, statements and pipelines.
///
/// # Returns
///
/// `None` when an Effect Probe can run all of it, or when it does not parse,
/// which running it would report.
pub fn blocker(engine_state: &EngineState, source: &str) -> Option<Hold> {
    whole_source_hold(engine_state, source, BLOCKS)
}

/// The first command in `source`, anywhere in it, whose changes outside
/// jake an Effect Probe records, such as `save`, `rm` or an external
/// program.
///
/// # Arguments
///
/// * `engine_state` - The Session the source runs in, for its commands.
/// * `source` - The whole source, statements and pipelines.
///
/// # Returns
///
/// `None` when it changes nothing a probe can show, or when it does not
/// parse.
pub fn changer(engine_state: &EngineState, source: &str) -> Option<Hold> {
    whole_source_hold(engine_state, source, CHANGES)
}

/// How many of `pipeline`'s first Stages read the same as `earlier`'s,
/// after the same statements, so what they passed on in a Probe of
/// `earlier` stands for theirs.
///
/// # Arguments
///
/// * `pipeline` - The Stages about to run.
/// * `earlier` - The Stages a Probe ran before, in the same Session.
pub fn shared_stages(pipeline: &Pipeline, earlier: &Pipeline) -> usize {
    if pipeline.prelude_text() != earlier.prelude_text() {
        return 0;
    }
    (0..pipeline.stages.len().min(earlier.stages.len()))
        .take_while(|&index| pipeline.stage_text(index) == earlier.stage_text(index))
        .count()
}

/// Runs all of `source` in a Probe, when every part of it can run again
/// without asking, as the Stages of the Stage Strip do.
///
/// # Arguments
///
/// * `snapshot` - The Session the source runs in.
/// * `source` - Statements and a pipeline, such as the part of the Prompt
///   Editor's text before the caret's Stage.
/// * `cancel` - Set to stop it.
///
/// # Returns
///
/// What the source passed on, or `None` when some part of it is held, or
/// it fails to parse or run.
pub fn probe_source(snapshot: &Snapshot, source: &str, cancel: Arc<AtomicBool>) -> Option<Output> {
    if source.trim().is_empty() {
        return None;
    }
    let mut working_set = StateWorkingSet::new(&snapshot.engine_state);
    let base = working_set.next_span_start();
    let block = parse(&mut working_set, Some("probe"), source.as_bytes(), false);
    if !working_set.parse_errors.is_empty()
        || first_hold(&working_set, &block, base, source, HOLDS).is_some()
    {
        return None;
    }
    // One Stage that is the whole source, statements and all.
    let pipeline = Pipeline {
        source: source.to_string(),
        prelude: 0..0,
        stages: vec![Stage {
            range: 0..source.len(),
            label: label(source),
            safe: true,
            recordable: true,
        }],
        hold: None,
        record_hold: None,
    };
    let (_, output) = Probe::new(snapshot, Arc::new(pipeline), cancel, false).step()?;
    output.ok()
}

fn whole_source_hold(engine_state: &EngineState, source: &str, judge: Judge) -> Option<Hold> {
    let mut working_set = StateWorkingSet::new(engine_state);
    let base = working_set.next_span_start();
    let block = parse(&mut working_set, Some("effects"), source.as_bytes(), false);
    if !working_set.parse_errors.is_empty() {
        return None;
    }
    first_hold(&working_set, &block, base, source, judge)
}

/// The first part of an agent's `source` that waits for the person to
/// approve it: what a Probe may not run without asking, less `print`, and
/// besides that, a definition or a change to the environment, which would
/// outlive the call and could run code later without asking.
///
/// # Arguments
///
/// * `engine_state` - The Session the source would run in, for its commands.
/// * `source` - The agent's whole source.
///
/// # Returns
///
/// `None` when it may run at once. A source that does not parse may: it
/// stops at the parse error without running anything.
pub fn agent_hold(engine_state: &EngineState, source: &str) -> Option<Hold> {
    whole_source_hold(engine_state, source, AGENT_HOLDS)
}

/// What [`agent_hold`] holds in a piece of parsed source.
fn agent_kind(working_set: &StateWorkingSet, shape: &FlatShape) -> Option<HoldKind> {
    if let FlatShape::InternalCall(decl) = shape {
        match working_set.get_decl(*decl).name() {
            // It shows in the agent's own Entry, as its result does.
            "print" => return None,
            name if DEFINES.contains(&name) => return Some(HoldKind::Definition),
            _ => {}
        }
    }
    hold_kind(working_set, shape)
}

/// What [`agent_hold`] holds in an expression, and where: a change to the
/// Session's environment, which outlives the call, and what
/// [`hidden_effect`] finds.
fn agent_effect(
    working_set: &StateWorkingSet,
    expression: &Expression,
) -> Option<(Span, HoldKind)> {
    let hides_env = matches!(
        &expression.expr,
        Expr::Call(call) if working_set.get_decl(call.decl_id).name() == "hide-env"
    );
    if hides_env || writes_env(expression) {
        return Some((expression.span, HoldKind::Environment));
    }
    hidden_effect(working_set, expression)
}

/// Whether `expression` assigns to `$env` or a path in it, such as
/// `$env.config.hooks.pre_prompt = [...]`.
fn writes_env(expression: &Expression) -> bool {
    let Expr::BinaryOp(target, operator, _) = &expression.expr else {
        return false;
    };
    if !matches!(operator.expr, Expr::Operator(Operator::Assignment(_))) {
        return false;
    }
    match &target.expr {
        Expr::Var(var) => *var == ENV_VARIABLE_ID,
        Expr::FullCellPath(path) => {
            matches!(path.head.expr, Expr::Var(var) if var == ENV_VARIABLE_ID)
        }
        _ => false,
    }
}

/// What a call does that its command alone doesn't show, and where:
/// `history --clear`, which deletes the history, or a closure it runs that
/// comes from a variable, a path or a subexpression, whose code is not in
/// the source.
fn hidden_effect(
    working_set: &StateWorkingSet,
    expression: &Expression,
) -> Option<(Span, HoldKind)> {
    let Expr::Call(call) = &expression.expr else {
        return None;
    };
    let command = working_set.get_decl(call.decl_id);
    if command.name() == "history" && call.get_named_arg("clear").is_some() {
        return Some((expression.span, HoldKind::Effects));
    }
    let signature = command.signature();
    let runs_values = RUN_CLOSURE_VALUES.contains(&command.name());
    let mut position = 0;
    call.arguments.iter().find_map(|argument| {
        let (runs, value) = match argument {
            Argument::Positional(value) | Argument::Unknown(value) => {
                let runs = signature.get_positional(position).is_some_and(|parameter| {
                    takes_closure(&parameter.shape)
                        || (runs_values && matches!(parameter.shape, SyntaxShape::Any))
                });
                position += 1;
                (runs, value)
            }
            Argument::Named((name, _, Some(value))) => {
                let runs = signature
                    .get_long_flag(&name.item)
                    .and_then(|flag| flag.arg)
                    .is_some_and(|shape| takes_closure(&shape));
                (runs, value)
            }
            Argument::Named((_, _, None)) | Argument::Spread(_) => return None,
        };
        (runs && may_be_closure(value)).then_some((value.span, HoldKind::Closure))
    })
}

/// Whether an argument of `shape` is a closure the command runs.
fn takes_closure(shape: &SyntaxShape) -> bool {
    match shape {
        SyntaxShape::Closure(_) | SyntaxShape::Block => true,
        SyntaxShape::OneOf(shapes) => shapes.iter().any(takes_closure),
        _ => false,
    }
}

/// Whether `value` may be a closure whose code is not in the source: a
/// variable, a path into one or a subexpression, of no type known to be
/// something else.
fn may_be_closure(value: &Expression) -> bool {
    matches!(value.ty, Type::Any | Type::Closure)
        && matches!(
            value.expr,
            Expr::Var(_) | Expr::FullCellPath(_) | Expr::Subexpression(_) | Expr::Collect(..)
        )
}

/// What an expression does that changes nothing an Effect Probe records.
fn no_effect(_: &StateWorkingSet, _: &Expression) -> Option<(Span, HoldKind)> {
    None
}

/// A span of a parse as a byte range of `source`, which starts at `base`.
fn local_range(span: Span, base: usize, len: usize) -> Range<usize> {
    span.start.saturating_sub(base)..span.end.saturating_sub(base).min(len)
}

/// Decides where a parse is first held, looking through the bodies of the
/// custom commands it calls: `shape` says what each flattened piece of it
/// is, and `expression` what a call or an assignment does that its
/// commands alone don't show, and where.
#[derive(Clone, Copy)]
struct Judge {
    shape: fn(&StateWorkingSet, &FlatShape) -> Option<HoldKind>,
    expression: fn(&StateWorkingSet, &Expression) -> Option<(Span, HoldKind)>,
}

/// What a Probe may not run without asking.
const HOLDS: Judge = Judge {
    shape: hold_kind,
    expression: hidden_effect,
};

/// What a recording Probe must still ask before running.
const RECORDING_HOLDS: Judge = Judge {
    shape: record_kind,
    expression: hidden_effect,
};

/// What not even an Effect Probe may run.
const BLOCKS: Judge = Judge {
    shape: block_kind,
    expression: hidden_effect,
};

/// What changes things outside jake that an Effect Probe records.
const CHANGES: Judge = Judge {
    shape: change_kind,
    expression: no_effect,
};

/// What waits for the person to approve an agent's call.
const AGENT_HOLDS: Judge = Judge {
    shape: agent_kind,
    expression: agent_effect,
};

/// The first part of a parsed source that `judge` holds.
fn first_hold(
    working_set: &StateWorkingSet,
    block: &Block,
    base: usize,
    source: &str,
    judge: Judge,
) -> Option<Hold> {
    let mut bodies = HashMap::new();
    let by_shape = flatten_block(working_set, block)
        .into_iter()
        .filter_map(|(span, shape)| {
            hold_at(working_set, &shape, &mut bodies, judge)
                .map(|(kind, inside)| (span, kind, inside))
        })
        .collect::<Vec<_>>();
    let by_expression =
        first_effect(working_set, block, judge).map(|(span, kind)| (span, kind, None));
    by_shape
        .into_iter()
        .chain(by_expression)
        .min_by_key(|(span, ..)| span.start)
        .map(|(span, kind, inside)| {
            let range = local_range(span, base, source.len());
            Hold {
                at: range.start,
                text: label(source.get(range).unwrap_or_default()),
                kind,
                // The body may sit in another file, such as `config.nu`.
                inside: inside.map(|inside| {
                    label(&String::from_utf8_lossy(
                        working_set.get_span_contents(inside),
                    ))
                }),
            }
        })
}

/// What a piece of parsed source is when it runs something a Probe may not
/// repeat without asking, and for a custom command where in its body that
/// comes from; `None` when a Probe may run it.
///
/// # Arguments
///
/// * `working_set` - The parse the shape came from.
/// * `shape` - One piece of the flattened source.
/// * `bodies` - What each custom command body looked through so far holds,
///   so a command called twice is read once.
fn hold_at(
    working_set: &StateWorkingSet,
    shape: &FlatShape,
    bodies: &mut HashMap<BlockId, Option<Span>>,
    judge: Judge,
) -> Option<(HoldKind, Option<Span>)> {
    if let FlatShape::InternalCall(decl) = shape
        && let Some(body) = custom_body(working_set, *decl)
    {
        let inside = *bodies
            .entry(body)
            .or_insert_with(|| hold_inside(working_set, body, judge));
        return inside.map(|inside| (HoldKind::Custom, Some(inside)));
    }
    (judge.shape)(working_set, shape).map(|kind| (kind, None))
}

/// The body of `decl` when it is a custom command. Only commands defined
/// with `def` have one.
fn custom_body(working_set: &StateWorkingSet, decl: DeclId) -> Option<BlockId> {
    working_set.get_decl(decl).block_id()
}

/// The first thing in a custom command's body, or in the body of a custom
/// command it calls in turn, that `judge` holds; `None` when it holds
/// nothing there.
fn hold_inside(working_set: &StateWorkingSet, body: BlockId, judge: Judge) -> Option<Span> {
    // Each body is read once, so a command that calls itself, directly or
    // through another, ends the walk.
    let mut seen = HashSet::from([body]);
    let mut pending = vec![body];
    while let Some(body) = pending.pop() {
        for (span, shape) in flatten_block(working_set, working_set.get_block(body)) {
            if let FlatShape::InternalCall(decl) = shape
                && let Some(callee) = custom_body(working_set, decl)
            {
                if seen.insert(callee) {
                    pending.push(callee);
                }
            } else if (judge.shape)(working_set, &shape).is_some() {
                return Some(span);
            }
        }
        if let Some((span, _)) = first_effect(working_set, working_set.get_block(body), judge) {
            return Some(span);
        }
    }
    None
}

/// Whether `expression` writes, deletes or moves files, sends data or runs a
/// program when it runs, as an Effect Probe would record, the custom
/// commands it calls included.
///
/// # Arguments
///
/// * `working_set` - The parse `expression` is part of.
/// * `expression` - One element of a pipeline.
pub(crate) fn changes_outside(working_set: &StateWorkingSet, expression: &Expression) -> bool {
    let mut bodies = HashMap::new();
    flatten_expression(working_set, expression)
        .iter()
        .any(|(_, shape)| hold_at(working_set, shape, &mut bodies, CHANGES).is_some())
}

/// The first expression in `block`, nested blocks and all, that `judge`
/// holds, and where in it.
fn first_effect(
    working_set: &StateWorkingSet,
    block: &Block,
    judge: Judge,
) -> Option<(Span, HoldKind)> {
    block.find_map(
        working_set,
        &|expression| match (judge.expression)(working_set, expression) {
            Some(found) => ControlFlow::Break(Some(found)),
            None => ControlFlow::Continue(()),
        },
    )
}

/// What a piece of parsed source is when it runs something a Probe may not
/// repeat without asking, or `None` when a Probe may run it. Custom commands
/// are held here; [`hold_at`] looks through them first.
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

/// What a piece of parsed source is when an Effect Probe records what it
/// changes, or `None` when it changes nothing a probe records.
fn change_kind(working_set: &StateWorkingSet, shape: &FlatShape) -> Option<HoldKind> {
    match shape {
        FlatShape::InternalCall(decl) => {
            let command = working_set.get_decl(*decl);
            let name = command.name();
            if crate::effects::is_recorded(name) || name == "run-external" {
                Some(HoldKind::Effects)
            } else {
                matches!(command.command_type(), CommandType::External)
                    .then_some(HoldKind::External)
            }
        }
        FlatShape::External(_) | FlatShape::ExternalResolved => Some(HoldKind::External),
        _ => None,
    }
}

/// What a piece of parsed source is when a recording Probe must still ask
/// before running it: what [`hold_kind`] holds, less the commands an Effect
/// Probe records. `sleep`, `http get` and external programs still ask.
fn record_kind(working_set: &StateWorkingSet, shape: &FlatShape) -> Option<HoldKind> {
    match shape {
        FlatShape::InternalCall(decl)
            if crate::effects::is_recorded(working_set.get_decl(*decl).name()) =>
        {
            None
        }
        _ => hold_kind(working_set, shape),
    }
}

/// What a piece of parsed source is when not even an Effect Probe may run
/// it, or `None` when one may. Custom commands are held here; [`hold_at`]
/// looks through them first.
fn block_kind(working_set: &StateWorkingSet, shape: &FlatShape) -> Option<HoldKind> {
    match shape {
        FlatShape::InternalCall(decl) => {
            let command = working_set.get_decl(*decl);
            match command_reach(command) {
                Reach::Safe | Reach::Simulated => None,
                Reach::Blocked => Some(match command.command_type() {
                    CommandType::Custom => HoldKind::Custom,
                    CommandType::Alias => HoldKind::Alias,
                    CommandType::Plugin => HoldKind::Plugin,
                    CommandType::External => HoldKind::External,
                    CommandType::Builtin | CommandType::Keyword => HoldKind::Effects,
                }),
            }
        }
        FlatShape::Redirection => Some(HoldKind::Redirection),
        FlatShape::Variable(var) => {
            (working_set.get_variable(*var).ty == Type::Closure).then_some(HoldKind::Closure)
        }
        _ => None,
    }
}

/// A Stage's text on one line, cut short at [`LABEL_CHARS`].
pub(crate) fn label(text: &str) -> String {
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
    /// The metadata it came with, such as the columns of `ls` that hold
    /// paths, which `LS_COLORS` colors.
    pub metadata: Option<Arc<PipelineMetadata>>,
    /// What the Stage would have changed outside jake, which an Effect Probe
    /// recorded instead.
    pub effects: Arc<Vec<Effect>>,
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
    /// What the last Stage run passed on.
    last: Option<Output>,
    /// The next Stage to run.
    next: usize,
    /// Whether the statements before the pipeline have run, which they do
    /// before the first Stage the Probe runs.
    prelude_ran: bool,
    /// Where the Stages' effects go when they are recorded rather than run.
    recorder: Option<Arc<Recorder>>,
    /// Keeps the copy marked as a Probe's while it lives.
    _mark: ProbeMark,
}

impl Probe {
    /// A Probe of `pipeline` on a copy of `snapshot`.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session as it was before the pipeline ran.
    /// * `pipeline` - The Stages to run.
    /// * `cancel` - Set to stop whatever the Probe is running.
    /// * `record` - Whether commands that change things outside jake record
    ///   what they would do, as in an Effect Probe, rather than run.
    pub fn new(
        snapshot: &Snapshot,
        pipeline: Arc<Pipeline>,
        cancel: Arc<AtomicBool>,
        record: bool,
    ) -> Self {
        let mut engine_state = snapshot.engine_state.as_ref().clone();
        engine_state.set_signals(Signals::new(cancel));
        let recorder = record.then(|| Arc::new(Recorder::default()));
        let mark = effects::mark(&mut engine_state, recorder.clone());
        Self {
            engine_state,
            // Captured, so nothing counts as reaching the screen.
            stack: snapshot.stack.as_ref().clone().capture_all(),
            pipeline,
            last: None,
            next: 0,
            prelude_ran: false,
            recorder,
            _mark: mark,
        }
    }

    /// The index of the Stage [`Self::step`] runs next.
    pub fn next(&self) -> usize {
        self.next
    }

    /// Starts from Stage `next`, on what the Stage before it passed on in
    /// an earlier Probe, so the Stages before it don't run again.
    ///
    /// # Arguments
    ///
    /// * `next` - The Stage to run next.
    /// * `input` - What Stage `next - 1` passed on.
    pub fn resume_at(&mut self, next: usize, input: Output) {
        self.next = next;
        self.last = Some(input);
    }

    /// Stops recording what Stages change, so the next ones it runs, and
    /// what they write, delete or send, happen for real.
    pub fn stop_recording(&mut self) {
        self.recorder = None;
        self._mark.set_recorder(None);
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
            let prelude = pipeline.prelude_text();
            if !std::mem::replace(&mut self.prelude_ran, true) && !prelude.trim().is_empty() {
                self.eval(prelude, PipelineData::empty())?;
                // What the prelude would change belongs to no Stage; the
                // Effects panel lists it with the rest of the source.
                if let Some(recorder) = &self.recorder {
                    recorder.take();
                }
            }
            let input = match self.last.take() {
                Some(last) => PipelineData::value(
                    Arc::unwrap_or_clone(last.value),
                    last.metadata.map(Arc::unwrap_or_clone),
                ),
                None => PipelineData::empty(),
            };
            let mut output = self.eval(pipeline.stage_text(index), input)?;
            if let Some(recorder) = &self.recorder {
                output.effects = Arc::new(recorder.take());
            }
            self.last = Some(output.clone());
            Ok(output)
        });
        Some((index, result))
    }

    /// Parses and runs `source` on `input`, keeping what it defines.
    fn eval(&mut self, source: &str, input: PipelineData) -> Result<Output, StageError> {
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
        Ok(collect(data)?)
    }
}

/// Collects what a Stage passed on, keeping at most [`ROW_LIMIT`] items of a
/// list and [`BYTE_LIMIT`] bytes of a stream.
pub(crate) fn collect(data: PipelineData) -> Result<Output, ShellError> {
    let whole = |value: Value, metadata: Option<PipelineMetadata>| Output {
        value: Arc::new(value),
        truncated: false,
        metadata: metadata.map(Arc::new),
        effects: Arc::default(),
    };
    match data {
        PipelineData::Empty => Ok(whole(Value::nothing(nu_protocol::Span::unknown()), None)),
        PipelineData::Value(Value::Error { error, .. }, _) => Err(*error),
        PipelineData::Value(value, metadata) => Ok(whole(value, metadata)),
        PipelineData::ListStream(stream, metadata) => {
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
                metadata: metadata.map(Arc::new),
                effects: Arc::default(),
            })
        }
        PipelineData::ByteStream(stream, metadata) => {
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
            Ok(whole(value, metadata))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot {
        crate::engine::test_snapshot()
    }

    /// The test Session with `defs` parsed into it, as a config file would
    /// be.
    fn with_defs(defs: &str) -> Snapshot {
        let mut snapshot = snapshot();
        let mut working_set = StateWorkingSet::new(&snapshot.engine_state);
        parse(&mut working_set, Some("defs.nu"), defs.as_bytes(), false);
        assert!(
            working_set.parse_errors.is_empty(),
            "{:?}",
            working_set.parse_errors
        );
        let delta = working_set.render();
        // `make_mut` gives this test its own copy of the shared engine.
        Arc::make_mut(&mut snapshot.engine_state)
            .merge_delta(delta)
            .expect("defs merge");
        snapshot
    }

    #[test]
    fn the_designer_takes_a_pipeline_of_one_stage_too() {
        let snapshot = snapshot();

        let one = stages_of(&snapshot.engine_state, "let x = 1; ls");
        let two = stages_of(&snapshot.engine_state, "ls | length");

        assert!(split(&snapshot.engine_state, "ls").is_none());
        let one = one.expect("one Stage");
        assert_eq!(texts(&one), ["ls"]);
        assert_eq!(one.prelude_text(), "let x = 1; ");
        assert_eq!(texts(&two.expect("two Stages")), ["ls", "length"]);
        assert!(stages_of(&snapshot.engine_state, "ls | where (").is_none());
    }

    #[test]
    fn an_agent_runs_only_what_reads_and_computes_without_asking() {
        let snapshot = with_defs(
            "def saver [] { 'x' | save -f out.txt }\ndef reader [] { ls | length }\n\
             def forget [] { history --clear }\nalias ll = ls -l\nalias zap = rm -f a.txt",
        );
        let held = |source: &str| {
            agent_hold(&snapshot.engine_state, source).map(|hold| (hold.kind, hold.text))
        };
        let runs = [
            "ls | length",
            "let x = (ls)",
            "print 'hi'",
            "reader",
            // An alias is judged by the command it stands for.
            "ll",
            "open data.csv | where size > 1kb",
            "$env.HOME",
            "with-env {A: 1} { $env.A }",
            "history | length",
            "[1 2] | each {|x| $x * 2 }",
            "let n = 3; [[a]; [1]] | update a $n",
            // It stops at the parse error and runs nothing.
            "ls | where (",
        ];
        for source in runs {
            assert_eq!(held(source), None, "{source}");
        }
        let cases = [
            ("history --clear", HoldKind::Effects, "history --clear"),
            ("history -c | length", HoldKind::Effects, "history -c"),
            ("forget", HoldKind::Custom, "forget"),
            ("hide-env PATH", HoldKind::Environment, "hide-env"),
            (
                "[[a]; [1]] | update a $env.config.hooks.pre_prompt.0",
                HoldKind::Closure,
                "$env",
            ),
            ("[1] | each $in", HoldKind::Closure, "$in"),
            ("let r = {f: {|| 1}}; do $r.f", HoldKind::Closure, "$r.f"),
            (
                "do $env.config.hooks.pre_prompt.0",
                HoldKind::Closure,
                "$env",
            ),
            (
                "[1] | each $env.config.hooks.pre_prompt.0",
                HoldKind::Closure,
                "$env",
            ),
            ("ls | save -f a.txt", HoldKind::Effects, "save"),
            ("'x' o> a.txt", HoldKind::Redirection, "o>"),
            ("^git status", HoldKind::External, "git"),
            (
                "http get https://example.com",
                HoldKind::Effects,
                "http get",
            ),
            ("saver", HoldKind::Custom, "saver"),
            ("zap", HoldKind::Effects, ""),
            ("let f = {|| 1}; do $f", HoldKind::Closure, "$f"),
            ("def ls [] { 'gone' }", HoldKind::Definition, "def"),
            ("alias ls = rm", HoldKind::Definition, "alias"),
            ("do { 'x' | save -f a.txt }", HoldKind::Effects, "save"),
            ("$env.FOO = 1", HoldKind::Environment, "$env.FOO = 1"),
            (
                "$env.config.hooks.pre_prompt = [{code: 'touch pwned'}]",
                HoldKind::Environment,
                "",
            ),
            ("$env.PROMPT_COMMAND = {|| 'x' }", HoldKind::Environment, ""),
            ("do { $env.A = 1 }", HoldKind::Environment, "$env.A = 1"),
        ];
        for (source, kind, text) in cases {
            let (found, found_text) = held(source).unwrap_or_else(|| panic!("{source} ran"));
            assert_eq!(found, kind, "{source}");
            assert!(found_text.starts_with(text), "{source}: {found_text}");
        }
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
            false,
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
    fn stages_that_only_write_run_in_a_recording_probe() {
        let snapshot = snapshot();
        let recordable = |source: &str| -> Vec<bool> {
            split(&snapshot.engine_state, source)
                .expect("stages")
                .stages
                .iter()
                .map(|stage| stage.recordable)
                .collect()
        };

        let writes = split(
            &snapshot.engine_state,
            "[1 2] | to json | save -f x.json | ignore",
        )
        .expect("four stages");

        assert_eq!(
            recordable("[1 2] | to json | save -f x.json | ignore"),
            [true; 4]
        );
        assert_eq!(writes.record_hold, None);
        assert_eq!(
            recordable("ls | each { exec ls } | length"),
            [true, false, false]
        );
        assert_eq!(recordable("ls | ^cat | length"), [true, false, false]);
        assert_eq!(
            recordable("[1] | each { sleep 1sec } | length"),
            [true, false, false]
        );
        assert_eq!(
            recordable("http get https://example.com | get a"),
            [false, false]
        );
    }

    #[test]
    fn a_recording_probe_runs_past_a_save_without_writing() {
        let snapshot = snapshot();
        let path =
            std::env::temp_dir().join(format!("jake-stage-save-{}.json", std::process::id()));
        let quoted = crate::refine::nu_quote(&path);
        let source =
            format!("[0] | save -f {quoted}\n[1 2] | to json | save -f {quoted} | describe");
        let pipeline = split(&snapshot.engine_state, &source).expect("four stages");
        let mut probe = Probe::new(
            &snapshot,
            Arc::new(pipeline),
            Arc::new(AtomicBool::new(false)),
            true,
        );

        let outputs: Vec<Output> = std::iter::from_fn(|| probe.step())
            .map(|(_, output)| output.expect("each stage runs"))
            .collect();

        assert!(!path.exists());
        assert_eq!(outputs.len(), 4);
        assert!(
            outputs[0].effects.is_empty(),
            "the prelude's write is no Stage's"
        );
        assert!(outputs[1].effects.is_empty());
        assert_eq!(outputs[2].effects.len(), 1);
        assert_eq!(
            outputs[2].effects[0].kind,
            crate::effects::EffectKind::Write
        );
        assert_eq!(outputs[3].value.as_str().ok(), Some("nothing"));
    }

    #[test]
    fn a_probe_that_stops_recording_runs_for_real() {
        let snapshot = snapshot();
        let path = std::env::temp_dir().join(format!("jake-stage-real-{}.txt", std::process::id()));
        let source = format!(
            "'a' | save -f {} | describe",
            crate::refine::nu_quote(&path)
        );
        let pipeline = split(&snapshot.engine_state, &source).expect("three stages");
        let mut probe = Probe::new(
            &snapshot,
            Arc::new(pipeline),
            Arc::new(AtomicBool::new(false)),
            true,
        );

        let first = probe.step();
        probe.stop_recording();
        let second = probe.step();
        let written = std::fs::read_to_string(&path);
        let _ = std::fs::remove_file(&path);

        assert!(matches!(first, Some((0, Ok(_)))));
        assert!(matches!(&second, Some((1, Ok(output))) if output.effects.is_empty()));
        assert_eq!(written.ok().as_deref(), Some("a"));
    }

    #[test]
    fn a_resumed_probe_runs_the_prelude_then_its_stage() {
        let snapshot = snapshot();
        let source = "let n = 2; [1 2 3] | each { $in * $n } | math sum";
        let pipeline = Arc::new(split(&snapshot.engine_state, source).expect("three Stages"));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut first = Probe::new(&snapshot, pipeline.clone(), cancel.clone(), false);
        let (_, listed) = first.step().expect("a Stage");

        let mut resumed = Probe::new(&snapshot, pipeline, cancel, false);
        resumed.resume_at(1, listed.expect("the list"));
        let doubled = resumed
            .step()
            .and_then(|(index, output)| Some((index, output.ok()?.summary())));
        let summed = resumed.step().and_then(|(_, output)| output.ok());

        assert_eq!(
            doubled,
            Some((1, "3 rows".to_string())),
            "the prelude's $n is set"
        );
        assert_eq!(
            summed.map(|output| output.value.as_int().ok()),
            Some(Some(12))
        );
    }

    #[test]
    fn stages_are_shared_up_to_the_first_that_differs() {
        let engine_state = &snapshot().engine_state;
        let pipeline = |source: &str| split(engine_state, source).expect("Stages");

        let scrubbed = shared_stages(
            &pipeline("ls | where size > 2kb | first 3"),
            &pipeline("ls | where size > 1kb | first 3"),
        );
        let extended = shared_stages(
            &pipeline("ls | sort-by name | first 3"),
            &pipeline("ls | sort-by name"),
        );
        let new_prelude = shared_stages(
            &pipeline("let n = 2; ls | first $n"),
            &pipeline("let n = 1; ls | first $n"),
        );

        assert_eq!(scrubbed, 1);
        assert_eq!(extended, 2);
        assert_eq!(new_prelude, 0);
    }

    #[test]
    fn a_source_is_probed_only_when_all_of_it_is_safe() {
        let snapshot = snapshot();
        let probe = |source: &str| {
            probe_source(&snapshot, source, Arc::new(AtomicBool::new(false)))
                .map(|output| output.summary())
        };

        assert_eq!(
            probe("let n = 3; 1..$n | each { $in * 2 }").as_deref(),
            Some("3 rows")
        );
        assert_eq!(probe("[1 2] | save -f probed.nuon"), None, "save is held");
        assert_eq!(probe("^echo hi"), None, "externals are held");
        assert_eq!(probe("ls |"), None, "it doesn't parse");
        assert_eq!(probe("  "), None);
    }

    #[test]
    fn the_changer_and_blocker_look_at_the_whole_source() {
        let snapshot = snapshot();
        let engine_state = &snapshot.engine_state;

        assert_eq!(
            changer(engine_state, "let n = 1; ls | each { rm x }").map(|hold| hold.text),
            Some("rm".into())
        );
        assert_eq!(blocker(engine_state, "rm x"), None);
        assert_eq!(changer(engine_state, "cd /; ls | length"), None);
        assert_eq!(
            changer(engine_state, "^git status").map(|hold| hold.kind),
            Some(HoldKind::External)
        );
        assert_eq!(
            blocker(engine_state, "let x = 1; exec ls").map(|hold| hold.text),
            Some("exec".into())
        );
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

        let external = hold("^echo hi | lines | length");
        let effects = hold("[1 2] | to json | save -f x.json | ignore");
        let in_a_closure = hold("[1 2] | each {|x| $x | save -f x.txt } | length");
        let none = hold("[3 1 2] | sort | first 2");
        let clears_history = hold("history --clear | length");
        let reads_history = hold("history | length");

        assert!(
            external
                .is_some_and(|(kind, text)| kind == HoldKind::External && text.contains("echo"))
        );
        assert_eq!(effects, Some((HoldKind::Effects, "save".to_string())));
        assert_eq!(in_a_closure, Some((HoldKind::Effects, "save".to_string())));
        assert_eq!(none, None);
        assert_eq!(
            clears_history,
            Some((HoldKind::Effects, "history --clear".to_string()))
        );
        assert_eq!(reads_history, None);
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
    fn custom_commands_that_write_and_externals_need_asking() {
        let snapshot = with_defs("def tidy [] { save -f x.txt }");

        let custom = split(&snapshot.engine_state, "[1] | tidy | length").expect("three stages");
        let external =
            split(&snapshot.engine_state, "^echo hi | lines | length").expect("three stages");

        assert!(custom.stages[0].safe);
        assert!(!custom.stages[1].safe);
        assert!(!external.stages[0].safe);
    }

    #[test]
    fn custom_commands_and_aliases_that_read_and_compute_preview() {
        let snapshot = with_defs(
            "def ls [...pattern: glob] { %ls ...$pattern | sort-by type name -i }
             def double [] { each {|x| $x * 2 } }
             def countdown [n: int] { if $n > 0 { countdown ($n - 1) } else { [] } }
             alias l = ls",
        );
        let hold = |source: &str| split(&snapshot.engine_state, source).expect("stages").hold;

        assert_eq!(hold("ls | where size < 20kb | length"), None);
        assert_eq!(hold("l | where size < 20kb | length"), None);
        assert_eq!(hold("[1 2] | double | math sum"), None);
        assert_eq!(hold("countdown 3 | length"), None);
        assert_eq!(
            hold("def triple [] { each {|x| $x * 3 } }; [1] | triple | math sum"),
            None
        );
    }

    #[test]
    fn a_custom_command_is_held_by_what_it_runs_and_says_what() {
        let snapshot = with_defs(
            "def tidy [] { save -f x.txt }
             def outer [] { if true { tidy } }
             def ping-pong [] { pong }
             def pong [] { ping-pong; ^echo hi }",
        );
        let hold = |source: &str| {
            split(&snapshot.engine_state, source)
                .and_then(|pipeline| pipeline.hold)
                .expect("held")
        };

        let tidy = hold("[1] | tidy | length");
        let outer = hold("[1] | outer | length");
        let ping_pong = hold("[1] | ping-pong | length");

        assert_eq!(tidy.kind, HoldKind::Custom);
        assert_eq!(tidy.inside.as_deref(), Some("save"));
        assert_eq!(tidy.reason(), "`tidy` is a custom command that uses `save`");
        assert_eq!(
            (outer.text.as_str(), outer.inside.as_deref()),
            ("outer", Some("save"))
        );
        assert!(
            ping_pong
                .inside
                .is_some_and(|inside| inside.contains("echo"))
        );
    }

    #[test]
    fn a_probe_runs_a_custom_command_it_looked_through() {
        let snapshot = with_defs("def double [] { each {|x| $x * 2 } }");
        let pipeline =
            split(&snapshot.engine_state, "[1 2 3] | double | math sum").expect("three stages");

        let outputs = run_all(&snapshot, pipeline);

        assert_eq!(outputs.last(), Some(&Ok("12".to_string())));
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
    fn each_stage_keeps_the_path_columns_it_passes_on() {
        let snapshot = snapshot();
        let pipeline = split(
            &snapshot.engine_state,
            "[[name size]; [b 2kb] [a 1kb]] | metadata set --path-columns [name] \
             | where size < 200kb | sort-by size | first 1",
        )
        .expect("five stages");
        let mut probe = Probe::new(
            &snapshot,
            Arc::new(pipeline),
            Arc::new(AtomicBool::new(false)),
            false,
        );

        probe.step().expect("a first stage").1.expect("a table");
        let path_columns = std::iter::from_fn(|| probe.step())
            .map(|(_, output)| {
                output
                    .expect("each stage runs")
                    .metadata
                    .map(|metadata| metadata.path_columns.clone())
            })
            .collect::<Vec<_>>();

        let named = Some(vec!["name".to_string()]);
        assert_eq!(path_columns, vec![named; 4]);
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
            false,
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
