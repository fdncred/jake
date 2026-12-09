//! Script debugging: a Nushell script's pipelines as a graph of cards, and a
//! run of the script that can stop between any two elements of a pipeline.
//!
//! [`outline`] parses a script and finds its pipelines, in `def` bodies,
//! closures and the bodies of `if`, `for` and the like as well as at the
//! top. [`start`] parses it again on a copy of the Session and puts a tap
//! between the elements of each pipeline, in the parse itself, so every
//! block runs as written with the taps in it. Then it runs the script as
//! `nu` runs one. A tap passes on what it is given, keeps a copy of the
//! first [`RECORD_LIMIT`] rows of it, and waits when the [`Controller`]
//! says to.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use nu_engine::CallExt as _;
use nu_parser::parse_fresh;
use nu_protocol::ast::{
    self, Argument, Block, Expr, Expression, ExternalArgument, PipelineElement, Traverse as _,
};
use nu_protocol::engine::{
    Call, Command, CommandType, EngineState, Stack, StateDelta, StateWorkingSet,
};
use nu_protocol::shell_error::io::IoError;
use nu_protocol::{
    BlockId, ByteStream, ByteStreamSource, ByteStreamType, Category, DeclId, ListStream,
    PipelineData, PipelineMetadata, ShellError, Signals, Signature, Span, SyntaxShape, Type, Value,
    VarId, format_cli_error,
};

use crate::engine::{self, Bridge, Detached, Ending, EngineEvent, Snapshot};
use crate::stages::{self, Output};

/// Rows of a list a tap keeps a copy of for the diagram. The rest flow on
/// without one.
pub const RECORD_LIMIT: usize = 1_000;
/// Bytes of a byte stream a tap keeps a copy of.
const BYTE_LIMIT: usize = 1024 * 1024;
/// The tap command's name, which nobody types: the taps are put in the
/// parse directly.
const TAP: &str = "jake-debugger-tap";
/// `let` and the like, whose value is a block of its own that the diagram
/// draws after the name, as in `let files = ls | where size > 1kb`.
const BINDS: &[&str] = &["let", "mut", "const", "export const"];
/// Commands that only declare, at parse time, so that nothing of them runs
/// to step through, though the bodies they hold may be.
const DECLARES: &[&str] = &[
    "alias",
    "export alias",
    "extern",
    "export extern",
    "use",
    "export use",
    "hide",
    "module",
    "export module",
    "overlay use",
    "overlay hide",
    "overlay new",
    "source",
    "source-env",
    "plugin use",
];

/// What an element of a pipeline runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A command of nushell's or a plugin's, or a keyword.
    Command,
    /// A command a `def` defines.
    Custom,
    /// A program outside nushell.
    External,
    /// A value or an expression, such as `$files` or `$x * 2`.
    Expression,
}

/// One setting of an element: an argument or a flag.
#[derive(Clone, Debug, PartialEq)]
pub struct Property {
    /// What the command calls it, such as `--top` or `condition`.
    pub name: String,
    /// Its text as the script has it.
    pub value: String,
    /// Where `value` is in the script, when it can be changed there.
    pub range: Option<Range<usize>>,
}

impl Element {
    /// The lines of `source`, the script, that the element's text covers,
    /// counted from 0: just its first when where its text ends isn't known.
    pub fn lines(&self, source: &str) -> Range<usize> {
        let first = self.line.saturating_sub(1);
        let more = self
            .range
            .as_ref()
            .and_then(|range| source.get(range.clone()))
            .map_or(0, |text| text.matches('\n').count());
        first..first + more + 1
    }
}

/// One element of a script's pipeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// Its text on one line, cut short.
    pub label: String,
    /// The line it starts on, from 1.
    pub line: usize,
    /// Whether it writes files, sends data or runs a program when it runs.
    pub changes: bool,
    /// What it runs.
    pub kind: Kind,
    /// The command's name as the script calls it, or an expression's text.
    pub name: String,
    /// The rest of its text, after the command's name.
    pub detail: String,
    /// Its arguments and flags, in order.
    pub properties: Vec<Property>,
    /// Where its whole text is in the script, when it can be changed there.
    pub range: Option<Range<usize>>,
    /// The script's variables it reads, by id, as [`Binding::var`] has them.
    pub reads: Vec<usize>,
    /// The command it calls, when a `def` of the script's defines it, by id,
    /// as [`Frame::defines`] has it.
    pub calls: Option<usize>,
}

/// One pipeline of a script.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptPipeline {
    /// Its elements, in order.
    pub elements: Vec<Element>,
    /// Which junctions have a tap: `[0]` the one before the first element,
    /// `[k]` the one after element `k - 1`. A junction where a tap would
    /// change what the script does has none.
    pub tapped: Vec<bool>,
}

/// Where a tap sits: before a pipeline's first element, at position 0, or
/// after element `position - 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Point {
    /// Which of the script's pipelines.
    pub pipeline: usize,
    /// Which junction of it.
    pub position: usize,
}

/// A variable a statement gives a value to, as `let files = ls` does.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    /// How the script declares it, such as `let files`.
    pub text: String,
    /// Its name, without `$`.
    pub name: String,
    /// Its id.
    pub var: usize,
}

/// A body of the script: what a `def`, a branch of an `if`, a loop or a
/// closure runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// What heads it, such as `def size-of [ext: string]`, `else` or
    /// `each |f|`.
    pub title: String,
    /// The command whose body it is, for a `def`'s, by id.
    pub defines: Option<usize>,
    /// What it holds, in the order the script reads.
    pub items: Vec<Item>,
}

/// Part of a script's graph, in the order the script reads.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A pipeline's elements, joined from left to right.
    Flow {
        /// Which of the script's pipelines.
        pipeline: usize,
        /// The variable its result goes to.
        binds: Option<Binding>,
        /// The bodies its elements hold, such as an `each`'s closure, with
        /// the position of the element holding each.
        inner: Vec<(usize, Frame)>,
    },
    /// One body a statement holds, such as `def main []`'s, or an `if`'s
    /// and then its `else`'s.
    Frame(Frame),
    /// A variable whose value comes from the bodies before it rather than
    /// a pipeline, as with `let x = if ...`.
    Variable(Binding),
    /// A declaration with nothing to step through, such as `use std/log`.
    Note(String),
}

/// A script's pipelines and how to draw them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Script {
    /// Its pipelines, in the order they appear.
    pub pipelines: Vec<ScriptPipeline>,
    /// Its graph, from the top.
    pub items: Vec<Item>,
    /// Whether it defines `main`, which runs after the rest, as `nu` runs
    /// a script.
    pub has_main: bool,
    /// The `main` command it defines, by id, as [`Frame::defines`] has it.
    pub main: Option<usize>,
}

impl Script {
    /// The junction the script's result passes last: the end of `main`'s
    /// last pipeline, or of the script's own when it has no `main`.
    ///
    /// # Returns
    ///
    /// `None` when that body ends in something other than a pipeline, such
    /// as an `if`, whose result no one junction carries, and when the
    /// script has only subcommands of `main`, where the arguments pick the
    /// body that runs last.
    pub fn final_point(&self) -> Option<Point> {
        let items = match (self.main, self.has_main) {
            (Some(main), _) => self.items.iter().find_map(|item| match item {
                Item::Frame(frame) if frame.defines == Some(main) => Some(&frame.items),
                Item::Frame(_) | Item::Flow { .. } | Item::Variable(_) | Item::Note(_) => None,
            })?,
            (None, true) => return None,
            (None, false) => &self.items,
        };
        match items.last()? {
            Item::Flow { pipeline, .. } => Some(Point {
                pipeline: *pipeline,
                position: self.pipelines.get(*pipeline)?.elements.len(),
            }),
            Item::Frame(_) | Item::Variable(_) | Item::Note(_) => None,
        }
    }

    /// The element a run waiting at `point` is about to run, or, at the end
    /// of its pipeline, the one it just ran.
    pub fn element_at(&self, point: Point) -> Option<&Element> {
        let elements = &self.pipelines.get(point.pipeline)?.elements;
        elements
            .get(point.position)
            .or_else(|| elements.get(point.position.checked_sub(1)?))
    }
}

/// Parses `source`, the script at `path`, into the pipelines a diagram
/// draws.
///
/// # Arguments
///
/// * `engine_state` - The Session the script would run in, for its
///   commands.
/// * `path` - Where the script is, for `use` and `source` of files beside
///   it.
/// * `source` - The script.
///
/// # Errors
///
/// Returns the parse error as `nu` reports it when the script doesn't
/// parse.
pub fn outline(engine_state: &EngineState, path: &Path, source: &str) -> Result<Script, String> {
    let mut working_set = StateWorkingSet::new(engine_state);
    parse_script(&mut working_set, path, source).map(|(_, walked)| walked.script)
}

/// What [`parse_script`] found walking a parse.
struct Walked {
    script: Script,
    /// Where in the parse each of the script's pipelines is.
    sites: Vec<Site>,
    /// The taps the junctions call for, in the order the sites are.
    taps: Vec<TapSite>,
    /// Variables from this one on are the script's own.
    first_var: usize,
    /// Where the script is among the parse's spans.
    bounds: Span,
}

/// Where one of the script's pipelines is in the parse.
#[derive(Clone, Copy, Debug)]
struct Site {
    /// The block holding it; `None` for the script's top block.
    block: Option<BlockId>,
    /// Which of the block's pipelines it is.
    index: usize,
    /// Which of the script's pipelines it is.
    pipeline: usize,
}

/// One tap: where it sits, and whether it is its pipeline's first, where
/// a breakpoint waits.
#[derive(Clone, Copy, Debug)]
struct TapSite {
    point: Point,
    first: bool,
}

/// Parses the script and walks the parse.
fn parse_script(
    working_set: &mut StateWorkingSet,
    path: &Path,
    source: &str,
) -> Result<(Arc<Block>, Walked), String> {
    let first_block = working_set.num_blocks();
    let first_decl = working_set.num_decls();
    let first_var = working_set.num_vars();
    let start = working_set.next_span_start();
    let name = path.to_string_lossy();
    // On the stack of files being parsed, so that `use ./helpers.nu` finds
    // the file beside the script wherever jake's directory is.
    let pushed = working_set.files.push(path.to_path_buf(), Span::unknown());
    // Fresh, so that no cached block of an earlier parse stands in for one
    // this parse owns and may change.
    let block = parse_fresh(working_set, Some(&name), source.as_bytes(), false);
    if pushed.is_ok() {
        working_set.files.pop();
    }
    let error: Option<&dyn miette::Diagnostic> = working_set
        .parse_errors
        .first()
        .map(|error| error as &dyn miette::Diagnostic)
        .or_else(|| {
            working_set
                .compile_errors
                .first()
                .map(|error| error as &dyn miette::Diagnostic)
        });
    if let Some(error) = error {
        return Err(format_cli_error(None, working_set, error, None));
    }
    // `nu` runs `main` when the script has it or a subcommand of it, such
    // as `def "main build"`.
    let has_main = (first_decl..working_set.num_decls()).any(|decl| {
        let name = working_set.get_decl(DeclId::new(decl)).name();
        name == "main" || name.starts_with("main ")
    });
    let main = (first_decl..working_set.num_decls())
        .find(|decl| working_set.get_decl(DeclId::new(*decl)).name() == "main");
    let bodies = (first_decl..working_set.num_decls())
        .filter_map(|decl| {
            let body = working_set.get_decl(DeclId::new(decl)).block_id()?;
            Some((body, decl))
        })
        .collect();
    let mut walker = Walker {
        working_set,
        source,
        first_block,
        bodies,
        lines: std::iter::once(0)
            .chain(source.match_indices('\n').map(|(at, _)| at + 1))
            .collect(),
        walked: Walked {
            script: Script {
                has_main,
                main,
                ..Script::default()
            },
            sites: Vec::new(),
            taps: Vec::new(),
            first_var,
            bounds: Span::new(start, start + source.len()),
        },
    };
    walker.walked.script.items = walker.walk(&block, None);
    Ok((block, walker.walked))
}

/// How a pipeline of a block shows in the diagram.
enum Statement {
    /// `let x = ...`: the variable, then the value's pipeline.
    Binding { binding: Binding, value: BlockId },
    /// A statement that holds blocks, such as `for` or `def`, with the
    /// text before the first.
    Holder {
        text: String,
        children: Vec<BlockId>,
    },
    /// A declaration with nothing to step through.
    Note(String),
    /// A pipeline to step through.
    Steps,
}

/// Where `pipeline`'s first element starts among the parse's spans.
fn element_start(pipeline: &ast::Pipeline) -> usize {
    pipeline
        .elements
        .first()
        .map_or(0, |element| element.expr.span.start)
}

/// Walks a parse, in the order the script reads, building its graph.
struct Walker<'a, 'b> {
    working_set: &'a StateWorkingSet<'b>,
    source: &'a str,
    /// Blocks from this one on are this parse's.
    first_block: usize,
    /// The commands the parse defines, by the block of each one's body.
    bodies: HashMap<BlockId, usize>,
    /// The byte offset each line of the script starts at.
    lines: Vec<usize>,
    walked: Walked,
}

impl Walker<'_, '_> {
    /// Walks `block`, `id` in the parse, into the graph's items.
    fn walk(&mut self, block: &Block, id: Option<BlockId>) -> Vec<Item> {
        let mut items = Vec::new();
        for (index, pipeline) in block.pipelines.iter().enumerate() {
            if pipeline.elements.is_empty() {
                continue;
            }
            match self.statement(pipeline) {
                Statement::Binding { binding, value } => {
                    let mut value = self.walk_child(value);
                    // The value is what the value's last pipeline gives.
                    match value.last_mut() {
                        Some(Item::Flow { binds, .. }) => *binds = Some(binding),
                        _ => value.push(Item::Variable(binding)),
                    }
                    items.extend(value);
                }
                Statement::Holder { text, children } => {
                    items.extend(self.frames(text, element_start(pipeline), children));
                }
                Statement::Note(text) => items.push(Item::Note(text)),
                Statement::Steps => {
                    let site = Site {
                        block: id,
                        index,
                        pipeline: self.walked.script.pipelines.len(),
                    };
                    self.steps(pipeline, site);
                    let mut inner = Vec::new();
                    for (position, element) in pipeline.elements.iter().enumerate() {
                        let children = self.children(&element.expr, true);
                        let frames = self.frames(String::new(), element.expr.span.start, children);
                        inner.extend(frames.into_iter().filter_map(|item| match item {
                            Item::Frame(frame) => Some((position, frame)),
                            _ => None,
                        }));
                    }
                    items.push(Item::Flow {
                        pipeline: site.pipeline,
                        binds: None,
                        inner,
                    });
                }
            }
        }
        items
    }

    fn walk_child(&mut self, id: BlockId) -> Vec<Item> {
        let block = self.working_set.get_block(id).clone();
        self.walk(&block, Some(id))
    }

    /// A frame for each of `children`, the blocks a statement or an element
    /// starting at `start` holds. Each is titled by the words before it,
    /// such as `else`, and the first by `title` when it has one; a closure
    /// adds its parameters, as in `each |f|`.
    fn frames(&mut self, title: String, start: usize, children: Vec<BlockId>) -> Vec<Item> {
        let mut title = title;
        let mut after = start;
        let mut items = Vec::with_capacity(children.len());
        for child in children {
            if let Some(words) = self.between(after, child) {
                title = words;
            }
            let block = self.working_set.get_block(child);
            let parameters = block
                .span
                .zip(
                    block
                        .pipelines
                        .iter()
                        .find_map(|pipeline| pipeline.elements.first()),
                )
                .map(|(span, first)| self.text(Span::new(span.start, first.expr.span.start)))
                .map(|text| text.trim_start_matches('{').trim().to_string())
                .unwrap_or_default();
            after = block.span.map_or(after, |span| span.end);
            let defines = self.bodies.get(&child).copied();
            items.push(Item::Frame(Frame {
                title: match parameters.is_empty() {
                    true => title.clone(),
                    false => stages::label(&format!("{title} {parameters}")),
                },
                defines,
                items: self.walk_child(child),
            }));
        }
        items
    }

    /// Adds `pipeline` as one of the script's, with its taps.
    fn steps(&mut self, pipeline: &ast::Pipeline, site: Site) {
        let elements = pipeline
            .elements
            .iter()
            .map(|element| self.element(element))
            .collect();
        let tapped = self.junctions(&pipeline.elements);
        let first = tapped.iter().position(|tapped| *tapped);
        for (position, tapped) in tapped.iter().enumerate() {
            if *tapped {
                self.walked.taps.push(TapSite {
                    point: Point {
                        pipeline: site.pipeline,
                        position,
                    },
                    first: first == Some(position),
                });
            }
        }
        self.walked
            .script
            .pipelines
            .push(ScriptPipeline { elements, tapped });
        self.walked.sites.push(site);
    }

    fn element(&self, element: &PipelineElement) -> Element {
        let expression = &element.expr;
        let range = self.range(expression.span);
        let (kind, head, properties, calls) = match &expression.expr {
            Expr::Call(call) => {
                let command = self.working_set.get_decl(call.decl_id);
                let kind = match command.command_type() {
                    CommandType::Custom => Kind::Custom,
                    CommandType::External => Kind::External,
                    _ => Kind::Command,
                };
                let calls = command.block_id().and_then(|body| self.bodies.get(&body));
                let properties = self.arguments(call, &command.signature(), expression.span);
                (kind, Some(call.head), properties, calls.copied())
            }
            Expr::ExternalCall(head, arguments) => {
                let properties = arguments
                    .iter()
                    .enumerate()
                    .map(|(index, argument)| {
                        let (ExternalArgument::Regular(value) | ExternalArgument::Spread(value)) =
                            argument;
                        let name = format!("argument {}", index + 1);
                        self.property(name, value.span, expression.span)
                    })
                    .collect();
                (Kind::External, Some(head.span), properties, None)
            }
            _ => (Kind::Expression, None, Vec::new(), None),
        };
        let (name, detail) = match head {
            Some(head) => (
                stages::label(self.text(head)),
                stages::label(self.text(Span::new(head.end, expression.span.end.max(head.end)))),
            ),
            None => (stages::label(self.text(expression.span)), String::new()),
        };
        Element {
            line: self.lines.partition_point(|start| *start <= range.start),
            label: stages::label(self.source.get(range).unwrap_or_default()),
            changes: stages::changes_outside(self.working_set, expression),
            kind,
            name,
            detail,
            properties,
            range: self.editable(expression.span, expression.span),
            reads: self.reads(expression),
            calls,
        }
    }

    /// A call's arguments and flags, named as its command's signature names
    /// them, for the element at `within`.
    fn arguments(&self, call: &ast::Call, signature: &Signature, within: Span) -> Vec<Property> {
        let mut positional = signature
            .required_positional
            .iter()
            .chain(&signature.optional_positional)
            .map(|argument| argument.name.as_str());
        let rest = signature.rest_positional.as_ref();
        call.arguments
            .iter()
            .map(|argument| match argument {
                Argument::Positional(value) | Argument::Unknown(value) => {
                    let name = positional
                        .next()
                        .or(rest.map(|rest| rest.name.as_str()))
                        .unwrap_or("argument");
                    self.property(name.to_string(), value.span, within)
                }
                Argument::Named((long, short, value)) => {
                    let name = match short {
                        Some(short) if long.item.is_empty() => format!("-{}", short.item),
                        _ => format!("--{}", long.item),
                    };
                    match value {
                        Some(value) => self.property(name, value.span, within),
                        None => Property {
                            name,
                            value: "on".into(),
                            range: None,
                        },
                    }
                }
                Argument::Spread(value) => self.property("...".into(), value.span, within),
            })
            .collect()
    }

    /// The property `name` whose text is at `span`, of the element at
    /// `within`: all of it when it can be changed there, or its label when
    /// it can't.
    fn property(&self, name: String, span: Span, within: Span) -> Property {
        let range = self.editable(span, within);
        let value = match &range {
            Some(range) => self.source[range.clone()].to_string(),
            None => stages::label(self.text(span)),
        };
        Property { name, value, range }
    }

    /// Where `span` is in the script, when it is all there and inside the
    /// element at `within`. A span the parser made up, or one in an alias's
    /// definition rather than at the call of the alias, gets no range to
    /// change.
    fn editable(&self, span: Span, within: Span) -> Option<Range<usize>> {
        let range = self.range(span);
        let whole = self.walked.bounds.contains_span(within)
            && within.contains_span(span)
            && !range.is_empty();
        (whole && self.source.get(range.clone()).is_some()).then_some(range)
    }

    /// The script's variables `expression` reads, not counting those the
    /// bodies it holds read: their own elements read those.
    fn reads(&self, expression: &Expression) -> Vec<usize> {
        let found = RefCell::new(Vec::new());
        expression.find_map::<(), _>(self.working_set, &|inner: &Expression| {
            match &inner.expr {
                Expr::Var(id) if id.get() >= self.walked.first_var => {
                    found.borrow_mut().push(id.get());
                }
                Expr::Block(_) | Expr::Closure(_) => return ControlFlow::Break(None),
                Expr::Subexpression(id) if !self.is_value(*id) => {
                    return ControlFlow::Break(None);
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        let mut reads = found.into_inner();
        reads.sort_unstable();
        reads.dedup();
        reads
    }

    /// Which junctions of `elements` get a tap. None goes after a program,
    /// whose output goes to the screen or into a pipe by what follows it,
    /// nor after an element that redirects its output, nor before a command
    /// such as `complete` that says where the output before it goes.
    fn junctions(&self, elements: &[PipelineElement]) -> Vec<bool> {
        (0..=elements.len())
            .map(|position| {
                let before = position.checked_sub(1).map(|index| &elements[index]);
                let after = elements.get(position).filter(|_| position > 0);
                let blocked_before = before.is_some_and(|element| {
                    element.redirection.is_some() || self.runs_program(&element.expr)
                });
                let blocked_after = after.is_some_and(|element| self.directs_output(element));
                !(blocked_before || blocked_after)
            })
            .collect()
    }

    fn runs_program(&self, expression: &Expression) -> bool {
        match &expression.expr {
            Expr::ExternalCall(..) => true,
            Expr::Call(call) => {
                self.working_set.get_decl(call.decl_id).command_type() == CommandType::External
            }
            _ => false,
        }
    }

    fn directs_output(&self, element: &PipelineElement) -> bool {
        let Expr::Call(call) = &element.expr.expr else {
            return false;
        };
        let (out, err) = self.working_set.get_decl(call.decl_id).pipe_redirection();
        out.is_some() || err.is_some()
    }

    fn statement(&self, pipeline: &ast::Pipeline) -> Statement {
        let [element] = pipeline.elements.as_slice() else {
            return Statement::Steps;
        };
        let Expr::Call(call) = &element.expr.expr else {
            return Statement::Steps;
        };
        let command = self.working_set.get_decl(call.decl_id);
        let name = command.name();
        let start = element.expr.span.start;
        if BINDS.contains(&name)
            && let Some(value) = call
                .positional_iter()
                .find_map(|argument| match argument.expr {
                    Expr::Block(id) => Some(id),
                    _ => None,
                })
            && let Some((var, declared)) =
                call.positional_iter()
                    .find_map(|argument| match argument.expr {
                        Expr::VarDecl(id) => Some((id.get(), argument.span)),
                        _ => None,
                    })
            && self.owns(value)
            && let Some(span) = self.block_span(value)
        {
            let text = self.text(Span::new(start, span.start.max(start)));
            return Statement::Binding {
                binding: Binding {
                    text: stages::label(text.trim_end_matches('=').trim_end()),
                    name: self
                        .text(declared)
                        .split(':')
                        .next()
                        .unwrap_or_default()
                        .into(),
                    var,
                },
                value,
            };
        }
        let children = self.children(&element.expr, false);
        if let Some(first) = children.first()
            && command.command_type() == CommandType::Keyword
            && let Some(span) = self.block_span(*first)
        {
            return Statement::Holder {
                text: stages::label(self.text(Span::new(start, span.start.max(start)))),
                children,
            };
        }
        if DECLARES.contains(&name) {
            return Statement::Note(stages::label(self.text(element.expr.span)));
        }
        Statement::Steps
    }

    /// The blocks right inside `expression`, not counting those inside
    /// them, that hold pipelines of the script's: a closure or a block, and
    /// with `subexpressions`, a subexpression that is a pipeline rather
    /// than a value in parentheses, such as `($a + 1)`. A `where` condition
    /// is part of its `where`; the condition of an `if` runs untapped.
    fn children(&self, expression: &Expression, subexpressions: bool) -> Vec<BlockId> {
        // `find_map` takes a `Fn`, so the blocks it finds go in a `RefCell`:
        // a value a shared reference may change at run time.
        let found = RefCell::new(Vec::new());
        expression.find_map::<(), _>(self.working_set, &|inner: &Expression| {
            match &inner.expr {
                Expr::Block(id) | Expr::Closure(id) => found.borrow_mut().push(*id),
                Expr::Subexpression(id) if subexpressions && !self.is_value(*id) => {
                    found.borrow_mut().push(*id);
                }
                Expr::Subexpression(_) | Expr::RowCondition(_) => {}
                _ => return ControlFlow::Continue(()),
            }
            // Not inside it: its own walk finds what it holds.
            ControlFlow::Break(None)
        });
        found
            .into_inner()
            .into_iter()
            .filter(|id| self.owns(*id))
            .collect()
    }

    /// Whether block `id` is one value, such as `$a + 1`, rather than a
    /// pipeline with a command in it.
    fn is_value(&self, id: BlockId) -> bool {
        match self.working_set.get_block(id).pipelines.as_slice() {
            [pipeline] => match pipeline.elements.as_slice() {
                [element] => !matches!(element.expr.expr, Expr::Call(_) | Expr::ExternalCall(..)),
                _ => false,
            },
            _ => false,
        }
    }

    /// Whether block `id` is this parse's and in the script itself, not in
    /// a file it uses.
    fn owns(&self, id: BlockId) -> bool {
        id.get() >= self.first_block
            && self
                .block_span(id)
                .is_some_and(|span| self.walked.bounds.contains_span(span))
    }

    fn block_span(&self, id: BlockId) -> Option<Span> {
        self.working_set.get_block(id).span
    }

    /// The words between where one block ends and block `next` starts,
    /// such as `else`, if there are any.
    fn between(&self, end: usize, next: BlockId) -> Option<String> {
        let next = self.block_span(next)?;
        let text = self.text(Span::new(end, next.start.max(end))).trim();
        (!text.is_empty()).then(|| stages::label(text))
    }

    fn range(&self, span: Span) -> Range<usize> {
        let offset = self.walked.bounds.start;
        let start = span.start.saturating_sub(offset).min(self.source.len());
        let end = span
            .end
            .saturating_sub(offset)
            .clamp(start, self.source.len());
        start..end
    }

    fn text(&self, span: Span) -> &str {
        self.source.get(self.range(span)).unwrap_or_default().trim()
    }
}

/// A script parsed with its taps, ready to merge into the copy of the
/// Session that runs it.
struct Prepared {
    block: Arc<Block>,
    delta: StateDelta,
    script: Script,
}

/// Parses the script with a tap at each junction [`Walker::junctions`]
/// allows, made by `tap` from the taps' sites and the script's first
/// variable.
fn prepare(
    engine_state: &EngineState,
    path: &Path,
    source: &str,
    tap: impl FnOnce(Arc<[TapSite]>, usize) -> Tap,
) -> Result<Prepared, String> {
    let first_block = engine_state.num_blocks();
    let mut working_set = StateWorkingSet::new(engine_state);
    let (block, mut walked) = parse_script(&mut working_set, path, source)?;
    let decl = working_set.add_decl(Box::new(tap(
        Arc::from(std::mem::take(&mut walked.taps)),
        walked.first_var,
    )));
    let mut top = Arc::unwrap_or_clone(block);
    instrument(&mut working_set, &mut top, &walked, decl);
    // Every block of the script with IR of its own compiles again, with its
    // taps. A block that no longer compiles keeps the IR it had, and runs
    // without them.
    for id in (first_block..working_set.num_blocks()).map(BlockId::new) {
        let block = working_set.get_block(id);
        if block.ir_block.is_some()
            && block
                .span
                .is_some_and(|span| walked.bounds.contains_span(span))
            && let Ok(ir) = nu_engine::compile(&working_set, block)
        {
            working_set.get_block_mut(id).ir_block = Some(ir);
        }
    }
    if let Ok(ir) = nu_engine::compile(&working_set, &top) {
        top.ir_block = Some(ir);
    }
    Ok(Prepared {
        block: Arc::new(top),
        delta: working_set.render(),
        script: walked.script,
    })
}

/// Puts the taps in the parse: before each pipeline's first element and
/// after each of its elements, at the junctions its [`ScriptPipeline`]
/// says are tapped. A tap's index is its place among all the taps, in the
/// order of the sites.
fn instrument(working_set: &mut StateWorkingSet, top: &mut Block, walked: &Walked, decl: DeclId) {
    let mut next_tap: i64 = 0;
    for site in &walked.sites {
        let pipelines = match site.block {
            Some(id) => &working_set.get_block(id).pipelines,
            None => &top.pipelines,
        };
        let elements = pipelines[site.index].elements.clone();
        let tapped = &walked.script.pipelines[site.pipeline].tapped;
        let mut joined = Vec::with_capacity(elements.len() * 2 + 1);
        for (position, tapped) in tapped.iter().enumerate() {
            if *tapped {
                // Errors a tap raises point at the element it follows.
                let near = elements[position.saturating_sub(1)].expr.span;
                joined.push(tap_element(working_set, decl, next_tap, near));
                next_tap += 1;
            }
            if let Some(element) = elements.get(position) {
                joined.push(element.clone());
            }
        }
        for (index, element) in joined.iter_mut().enumerate() {
            element.pipe = (index > 0).then(|| element.pipe.unwrap_or(element.expr.span));
        }
        let pipelines = match site.block {
            Some(id) => &mut working_set.get_block_mut(id).pipelines,
            None => &mut top.pipelines,
        };
        pipelines[site.index].elements = joined;
    }
}

/// A call of the tap command with its index.
fn tap_element(
    working_set: &mut StateWorkingSet,
    decl: DeclId,
    index: i64,
    span: Span,
) -> PipelineElement {
    let index = Expression::new(working_set, Expr::Int(index), span, Type::Int);
    let call = ast::Call {
        decl_id: decl,
        head: span,
        arguments: vec![Argument::Positional(index)],
        parser_info: HashMap::new(),
    };
    PipelineElement {
        pipe: None,
        expr: Expression::new(working_set, Expr::Call(Box::new(call)), span, Type::Any),
        redirection: None,
    }
}

/// What the user asks of a run of a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Wait at the next junction reached, a closure's or a custom
    /// command's included.
    Step,
    /// Wait at the next junction reached that is not inside a command or a
    /// closure that this one's next element calls.
    StepOver,
    /// Wait at the next junction reached outside the command or closure
    /// this one is in.
    StepOut,
    /// Run to the next breakpoint.
    Continue,
    /// End the run.
    Stop,
}

/// Where a run of a script is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// It is running.
    Running,
    /// It waits at a junction.
    Paused(Point),
    /// It ended.
    Finished(Ending),
}

/// What passed a junction, the last time anything did.
#[derive(Clone, Debug)]
pub struct Recording {
    /// The data, as much of it as a tap keeps.
    pub output: Output,
    /// How many times data passed.
    pub hits: usize,
}

/// When a run waits, by the call depth it last waited at: a closure or a
/// custom command adds one to the depth of the code that calls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// At the next junction.
    Step,
    /// At the next junction no deeper than this.
    Within(u64),
    /// Only at breakpoints.
    Run,
    /// Never again: the run ends.
    Stop,
}

/// What a [`Controller`] guards.
#[derive(Debug)]
struct State {
    mode: Mode,
    status: Status,
    /// The call depth of the junction it waits at.
    depth: u64,
    /// Counts the waits, so a tap knows that the wait now is another's.
    waits: u64,
    breakpoints: HashSet<usize>,
    recordings: HashMap<Point, Recording>,
    /// The script's variables where it waits, by name.
    variables: Vec<(String, Value)>,
}

impl State {
    /// Whether the mode or a breakpoint says to wait at `arrival`.
    fn waits_at(&self, arrival: Arrival) -> bool {
        let breakpoint = arrival.first && self.breakpoints.contains(&arrival.point.pipeline);
        breakpoint
            || match self.mode {
                Mode::Step => true,
                Mode::Within(depth) => arrival.depth <= depth,
                Mode::Run | Mode::Stop => false,
            }
    }
}

/// Runs and steps a script's taps from the UI. The run's thread waits in
/// a tap until the UI says what to do; the UI reads what the taps
/// recorded.
#[derive(Debug)]
pub struct Controller {
    state: Mutex<State>,
    wake: Condvar,
    interrupt: Arc<AtomicBool>,
    /// Whether anything changed since the UI last looked.
    changed: AtomicBool,
}

impl Controller {
    /// A controller whose run waits at the first junction it reaches.
    ///
    /// # Arguments
    ///
    /// * `interrupt` - The run's interrupt, which Stop sets.
    pub fn new(interrupt: Arc<AtomicBool>) -> Self {
        Self {
            state: Mutex::new(State {
                mode: Mode::Step,
                status: Status::Running,
                depth: 0,
                waits: 0,
                breakpoints: HashSet::new(),
                recordings: HashMap::new(),
                variables: Vec::new(),
            }),
            wake: Condvar::new(),
            interrupt,
            changed: AtomicBool::new(true),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while the lock was held leaves the state as it was, which
        // is still usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does what the user asked. Steps only do anything while it waits.
    pub fn act(&self, action: Action) {
        let mut state = self.lock();
        let paused = matches!(state.status, Status::Paused(_));
        state.mode = match action {
            Action::Stop => {
                self.interrupt.store(true, Ordering::Relaxed);
                Mode::Stop
            }
            _ if !paused => return,
            Action::Step => Mode::Step,
            Action::StepOver => Mode::Within(state.depth),
            Action::StepOut => match state.depth.checked_sub(1) {
                Some(depth) => Mode::Within(depth),
                None => Mode::Run,
            },
            Action::Continue => Mode::Run,
        };
        if paused {
            state.status = Status::Running;
        }
        self.changed.store(true, Ordering::Release);
        self.wake.notify_all();
    }

    /// Sets or clears a breakpoint on a pipeline, where the run waits each
    /// time the pipeline starts.
    pub fn toggle_breakpoint(&self, pipeline: usize) {
        let mut state = self.lock();
        if !state.breakpoints.remove(&pipeline) {
            state.breakpoints.insert(pipeline);
        }
        self.changed.store(true, Ordering::Release);
    }

    /// Where the run is.
    pub fn status(&self) -> Status {
        self.lock().status
    }

    /// What last passed `point`, if anything has.
    pub fn recording(&self, point: Point) -> Option<Recording> {
        self.lock().recordings.get(&point).cloned()
    }

    /// A few words for what last passed each junction anything has
    /// passed, such as `3 rows`, with how many times when more than once.
    pub fn summaries(&self) -> HashMap<Point, String> {
        self.lock()
            .recordings
            .iter()
            .map(|(point, recording)| {
                let summary = recording.output.summary();
                let summary = match recording.hits {
                    1 => summary,
                    hits => format!("{summary} ({hits} times)"),
                };
                (*point, summary)
            })
            .collect()
    }

    /// The script's variables where the run waits, by name.
    pub fn variables(&self) -> Vec<(String, Value)> {
        self.lock().variables.clone()
    }

    /// Whether anything changed since this was last asked.
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    /// Puts what a junction's copy of a stream ended up holding in place
    /// of what it held when the stream started.
    fn update(&self, point: Point, output: Output) {
        if let Some(recording) = self.lock().recordings.get_mut(&point) {
            recording.output = output;
            self.changed.store(true, Ordering::Release);
        }
    }

    /// The state, once no other tap waits: a closure of `par-each` on
    /// another thread may be waiting, and this tap waits its turn.
    ///
    /// # Errors
    ///
    /// `Interrupted` when Stop ended the run.
    fn turn(&self, arrival: Arrival) -> Result<MutexGuard<'_, State>, ShellError> {
        let mut state = self.lock();
        while matches!(state.status, Status::Paused(_)) && state.mode != Mode::Stop {
            state = self.wait(state);
        }
        if state.mode == Mode::Stop {
            return Err(ShellError::Interrupted { span: arrival.span });
        }
        Ok(state)
    }

    fn finish(&self, ending: Ending) {
        let mut state = self.lock();
        state.status = Status::Finished(ending);
        state.variables.clear();
        self.changed.store(true, Ordering::Release);
    }

    /// Records what passed a junction, and waits there if the mode or a
    /// breakpoint says to.
    ///
    /// # Arguments
    ///
    /// * `arrival` - Where the tap is and how deep the call.
    /// * `output` - What passed.
    /// * `variables` - Reads the script's variables, should it wait.
    ///
    /// # Errors
    ///
    /// `Interrupted` when Stop ended the run.
    fn arrive(
        &self,
        arrival: Arrival,
        output: Output,
        variables: impl FnOnce() -> Vec<(String, Value)>,
    ) -> Result<(), ShellError> {
        let mut state = self.turn(arrival)?;
        let recording = state
            .recordings
            .entry(arrival.point)
            .or_insert_with(|| Recording {
                output: output.clone(),
                hits: 0,
            });
        recording.output = output;
        recording.hits += 1;
        self.changed.store(true, Ordering::Release);
        if !state.waits_at(arrival) {
            return Ok(());
        }
        state.variables = variables();
        state.status = Status::Paused(arrival.point);
        state.depth = arrival.depth;
        state.waits += 1;
        let this_wait = state.waits;
        while state.waits == this_wait
            && matches!(state.status, Status::Paused(_))
            && state.mode != Mode::Stop
        {
            state = self.wait(state);
        }
        if state.mode == Mode::Stop {
            return Err(ShellError::Interrupted { span: arrival.span });
        }
        Ok(())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.wake
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// A tap reached.
#[derive(Clone, Copy, Debug)]
struct Arrival {
    point: Point,
    /// Whether it is the first tap of its pipeline, where a breakpoint
    /// waits.
    first: bool,
    depth: u64,
    span: Span,
}

/// The command at each junction of a script being debugged: it passes on
/// its input, keeping a copy of the start of it.
#[derive(Clone)]
struct Tap {
    controller: Arc<Controller>,
    bridge: Arc<Bridge>,
    sites: Arc<[TapSite]>,
    /// Variables from this one on are the script's own.
    first_var: usize,
}

impl Command for Tap {
    fn name(&self) -> &str {
        TAP
    }

    fn signature(&self) -> Signature {
        Signature::build(TAP)
            .required("index", SyntaxShape::Int, "Which junction it is at.")
            .input_output_types(vec![(Type::Any, Type::Any)])
            .category(Category::Debug)
    }

    fn description(&self) -> &str {
        "Passes on its input, keeping a copy for jake's script debugger."
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let site = self.sites[call.req::<usize>(engine_state, stack, 0)?];
        let arrival = Arrival {
            point: site.point,
            first: site.first,
            depth: stack.recursion_count,
            span: call.head,
        };
        // What the run shows where it waits has to be read now, once it is
        // this tap's turn. Where it doesn't wait, the copy is made as the
        // data flows, so a closure before the tap runs only as often as the
        // script asks.
        let waits = self.controller.turn(arrival)?.waits_at(arrival);
        let copy = Copy {
            span: call.head,
            signals: engine_state.signals().clone(),
            publish: (!waits).then(|| Publish {
                controller: self.controller.clone(),
                point: site.point,
            }),
        };
        let (output, data) = match input {
            // A program's output that would have gone to the screen, had
            // this tap not taken it, goes to the screen.
            PipelineData::ByteStream(stream, metadata)
                if matches!(stream.source(), ByteStreamSource::Child(_))
                    && engine::to_screen(engine_state, stack) =>
            {
                (
                    self.print(engine_state, stack, stream, metadata)?,
                    PipelineData::empty(),
                )
            }
            input => copy.record(input)?,
        };
        self.controller.arrive(arrival, output, || {
            variables(engine_state, stack, self.first_var)
        })?;
        Ok(data)
    }
}

impl Tap {
    /// Shows a program's output where the script shows what it prints.
    fn print(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        stream: ByteStream,
        metadata: Option<PipelineMetadata>,
    ) -> Result<Output, ShellError> {
        let value = stream.into_value()?;
        engine::show_values(
            &self.bridge,
            engine_state,
            stack,
            metadata.as_ref(),
            vec![value.clone()],
        )?;
        Ok(output(value, false, metadata))
    }
}

fn output(value: Value, truncated: bool, metadata: Option<PipelineMetadata>) -> Output {
    Output {
        value: Arc::new(value),
        truncated,
        metadata: metadata.map(Arc::new),
        effects: Arc::default(),
    }
}

/// How a tap copies what passes it.
struct Copy {
    span: Span,
    signals: Signals,
    /// Where to record a stream's copy once it is made, for a copy made as
    /// the stream flows; `None` reads the copy at once.
    publish: Option<Publish>,
}

impl Copy {
    /// Keeps a copy of the start of `input` and gives back the same data:
    /// the first [`RECORD_LIMIT`] rows of a list or [`BYTE_LIMIT`] bytes of
    /// a stream, followed by the rest as it comes. A program's output
    /// passes untouched, since reading it here would lose the program's
    /// exit code, and a list's errors pass as values.
    ///
    /// # Errors
    ///
    /// Fails when reading a byte stream at once fails.
    fn record(self, input: PipelineData) -> Result<(Output, PipelineData), ShellError> {
        let span = self.span;
        Ok(match input {
            PipelineData::Empty => (output(Value::nothing(span), false, None), input),
            PipelineData::Value(value, metadata) => {
                let (copy, truncated) = capped(&value);
                (
                    output(copy, truncated, metadata.clone()),
                    PipelineData::Value(value, metadata),
                )
            }
            PipelineData::ListStream(stream, metadata) => self.list(stream, metadata),
            PipelineData::ByteStream(stream, metadata)
                if matches!(stream.source(), ByteStreamSource::Child(_)) =>
            {
                (
                    output(Value::nothing(span), false, metadata.clone()),
                    PipelineData::byte_stream(stream, metadata),
                )
            }
            PipelineData::ByteStream(stream, metadata) => self.bytes(stream, metadata)?,
        })
    }

    fn list(
        self,
        stream: ListStream,
        metadata: Option<PipelineMetadata>,
    ) -> (Output, PipelineData) {
        let span = stream.span();
        let mut rest = stream.into_iter();
        let (copy, truncated, items): (_, _, Box<dyn Iterator<Item = Value> + Send>) =
            match self.publish {
                Some(publish) => (
                    Vec::new(),
                    true,
                    Box::new(FlowingList {
                        rest,
                        kept: Vec::new(),
                        publish: Some((publish, span, metadata.clone())),
                    }),
                ),
                None => {
                    let head: Vec<Value> = rest.by_ref().take(RECORD_LIMIT).collect();
                    let next = rest.next();
                    let truncated = next.is_some();
                    (
                        head.clone(),
                        truncated,
                        Box::new(head.into_iter().chain(next).chain(rest)),
                    )
                }
            };
        (
            output(Value::list(copy, span), truncated, metadata.clone()),
            PipelineData::list_stream(ListStream::new(items, span, self.signals), metadata),
        )
    }

    fn bytes(
        self,
        stream: ByteStream,
        metadata: Option<PipelineMetadata>,
    ) -> Result<(Output, PipelineData), ShellError> {
        let span = stream.span();
        let kind = stream.type_();
        let mut reader = stream
            .reader()
            .expect("only a program's output can lack a reader, and it never comes here");
        let (copy, truncated, rest): (_, _, Box<dyn Read + Send>) = match self.publish {
            Some(publish) => (
                Vec::new(),
                true,
                Box::new(FlowingBytes {
                    rest: reader,
                    kept: Vec::new(),
                    kind,
                    publish: Some((publish, span, metadata.clone())),
                }),
            ),
            None => {
                let mut head = Vec::new();
                (&mut reader)
                    .take(BYTE_LIMIT as u64 + 1)
                    .read_to_end(&mut head)
                    .map_err(|err| ShellError::Io(IoError::new(err, span, None)))?;
                let truncated = head.len() > BYTE_LIMIT;
                let copy = head[..head.len().min(BYTE_LIMIT)].to_vec();
                (copy, truncated, Box::new(Cursor::new(head).chain(reader)))
            }
        };
        Ok((
            output(bytes_value(&copy, kind, span), truncated, metadata.clone()),
            PipelineData::byte_stream(ByteStream::read(rest, span, self.signals, kind), metadata),
        ))
    }
}

/// Where a copy made as a stream flows goes once made.
struct Publish {
    controller: Arc<Controller>,
    point: Point,
}

/// A list that keeps a copy of its first [`RECORD_LIMIT`] items as they
/// pass, and records it when it has them, when the list ends, or when
/// nothing wants more of it, as after `first 3`.
struct FlowingList<I> {
    rest: I,
    kept: Vec<Value>,
    publish: Option<(Publish, Span, Option<PipelineMetadata>)>,
}

impl<I> FlowingList<I> {
    fn send(&mut self, truncated: bool) {
        if let Some((publish, span, metadata)) = self.publish.take() {
            let copy = Value::list(std::mem::take(&mut self.kept), span);
            publish
                .controller
                .update(publish.point, output(copy, truncated, metadata));
        }
    }
}

impl<I: Iterator<Item = Value>> Iterator for FlowingList<I> {
    type Item = Value;

    fn next(&mut self) -> Option<Value> {
        let item = self.rest.next();
        if self.publish.is_some() {
            match &item {
                Some(value) if self.kept.len() < RECORD_LIMIT => self.kept.push(value.clone()),
                Some(_) => self.send(true),
                None => self.send(false),
            }
        }
        item
    }
}

impl<I> Drop for FlowingList<I> {
    fn drop(&mut self) {
        self.send(true);
    }
}

/// Bytes that keep a copy of their first [`BYTE_LIMIT`] as they pass, and
/// record it as [`FlowingList`] does.
struct FlowingBytes<R> {
    rest: R,
    kept: Vec<u8>,
    kind: ByteStreamType,
    publish: Option<(Publish, Span, Option<PipelineMetadata>)>,
}

impl<R> FlowingBytes<R> {
    fn send(&mut self, truncated: bool) {
        if let Some((publish, span, metadata)) = self.publish.take() {
            let copy = bytes_value(&self.kept, self.kind, span);
            publish
                .controller
                .update(publish.point, output(copy, truncated, metadata));
        }
    }
}

impl<R: Read> Read for FlowingBytes<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.rest.read(buffer)?;
        if self.publish.is_some() {
            let room = BYTE_LIMIT - self.kept.len();
            self.kept.extend_from_slice(&buffer[..read.min(room)]);
            if read == 0 || read > room {
                self.send(read > room);
            }
        }
        Ok(read)
    }
}

impl<R> Drop for FlowingBytes<R> {
    fn drop(&mut self) {
        self.send(true);
    }
}

/// Bytes as the value they read as: text or binary.
fn bytes_value(bytes: &[u8], kind: ByteStreamType, span: Span) -> Value {
    match kind {
        ByteStreamType::String => Value::string(String::from_utf8_lossy(bytes), span),
        ByteStreamType::Binary => Value::binary(bytes, span),
        ByteStreamType::Unknown => match std::str::from_utf8(bytes) {
            Ok(text) => Value::string(text, span),
            Err(_) => Value::binary(bytes, span),
        },
    }
}

/// A copy of `value` with at most [`RECORD_LIMIT`] items of a list.
///
/// # Returns
///
/// The copy, and whether the list had more items.
fn capped(value: &Value) -> (Value, bool) {
    match value {
        Value::List { vals, .. } if vals.len() > RECORD_LIMIT => (
            Value::list(vals[..RECORD_LIMIT].to_vec(), value.span()),
            true,
        ),
        _ => (value.clone(), false),
    }
}

/// The script's variables on `stack`, by the name it declares them with,
/// the latest of each name, in the order the script declares them.
fn variables(engine_state: &EngineState, stack: &Stack, first_var: usize) -> Vec<(String, Value)> {
    let mut seen = HashSet::new();
    let mut found: Vec<(VarId, String, Value)> = stack
        .vars
        .iter()
        .rev()
        .filter(|(id, _)| id.get() >= first_var)
        .filter_map(|(id, value)| {
            let name = var_name(engine_state, *id)?;
            seen.insert(name.clone())
                .then(|| (*id, name, capped(value).0))
        })
        .collect();
    found.sort_by_key(|(id, ..)| id.get());
    found
        .into_iter()
        .map(|(_, name, value)| (name, value))
        .collect()
}

/// The name a variable is declared with, without `$`, `--` or its type;
/// `None` for a variable nushell makes itself, such as the one `$in`
/// collects into.
fn var_name(engine_state: &EngineState, id: VarId) -> Option<String> {
    let span = engine_state.get_var(id).declaration_span;
    let text = std::str::from_utf8(engine_state.get_span_contents(span)).ok()?;
    let name = text
        .trim_start_matches(['$', '.'])
        .split([':', ' ', '\t', '\n', '\r', '(', '='])
        .next()?
        .trim_start_matches('-');
    let valid = !name.is_empty()
        && name != "in"
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    valid.then(|| name.to_string())
}

/// A script running under the debugger.
pub struct Run {
    /// Its pipelines, as this run's parse found them.
    pub script: Script,
    /// Steps and stops it, and holds what its taps recorded.
    pub controller: Arc<Controller>,
    /// What the script shows, its errors and result, as Blocks.
    pub events: async_channel::Receiver<EngineEvent>,
}

/// Starts the script on a thread of its own, on a copy of the Session, as
/// `nu` runs a script: the script, then its `main` with the arguments. It
/// waits at the first junction it reaches.
///
/// # Arguments
///
/// * `snapshot` - The Session to run it on a copy of.
/// * `path` - Where the script is.
/// * `source` - The script.
/// * `arguments` - What follows `main` when the script has one, as on
///   `nu`'s command line.
///
/// # Errors
///
/// Returns the error as `nu` reports it when the script doesn't parse,
/// and a message when the thread can't start.
pub fn start(
    snapshot: &Snapshot,
    path: &Path,
    source: &str,
    arguments: &str,
) -> Result<Run, String> {
    let interrupt = Arc::new(AtomicBool::new(false));
    let (events_tx, events) = async_channel::unbounded();
    let mut detached = Detached::new(snapshot, interrupt.clone(), events_tx);
    let controller = Arc::new(Controller::new(interrupt));
    let bridge = detached.bridge();
    let prepared = prepare(
        detached.engine_state_mut(),
        path,
        source,
        |sites, first_var| Tap {
            controller: controller.clone(),
            bridge,
            sites,
            first_var,
        },
    )?;
    set_file(&mut detached, path);
    detached
        .engine_state_mut()
        .merge_delta(prepared.delta)
        .map_err(|err| err.to_string())?;
    let main = prepared
        .script
        .has_main
        .then(|| format!("main {arguments}"));
    let block = prepared.block;
    let run_controller = controller.clone();
    std::thread::Builder::new()
        .name("jake script".into())
        .stack_size(engine::ENGINE_STACK_BYTES)
        .spawn(move || {
            let mut ending = detached.run_block(&block);
            if let (Ending::Done, Some(main)) = (ending, main) {
                ending = detached.run_source(&main);
            }
            run_controller.finish(ending);
        })
        .map_err(|err| format!("could not start the script: {err}"))?;
    Ok(Run {
        script: prepared.script,
        controller,
        events,
    })
}

/// Tells the copy of the Session which script it runs, as `nu` does: the
/// script's directory and path in `$env`, and the file `path self` gives.
fn set_file(detached: &mut Detached, path: &Path) {
    let directory = path.parent().unwrap_or(path);
    detached.engine_state_mut().file = Some(PathBuf::from(path));
    let stack = detached.stack_mut();
    let text = |path: &Path| Value::string(path.to_string_lossy(), Span::unknown());
    stack.add_env_var("FILE_PWD".into(), text(directory));
    stack.add_env_var("CURRENT_FILE".into(), text(path));
    stack.add_env_var("PROCESS_PATH".into(), text(path));
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::model::Body;

    /// The longest a test waits for a run to pause or end.
    const PATIENCE: Duration = Duration::from_secs(30);

    fn path() -> PathBuf {
        std::env::temp_dir().join("jake-script-test.nu")
    }

    fn start_script(source: &str) -> Run {
        let snapshot = crate::engine::test_snapshot();
        start(&snapshot, &path(), source, "").expect("the script parses")
    }

    /// Waits for the run to pause or end.
    fn settle(controller: &Controller) -> Status {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let status = controller.status();
            if status != Status::Running {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the run neither paused nor ended"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn paused_at(controller: &Controller) -> Point {
        match settle(controller) {
            Status::Paused(point) => point,
            status => panic!("expected a pause, got {status:?}"),
        }
    }

    /// Runs the script to its end, past every pause.
    fn finish(run: &Run) -> Ending {
        loop {
            match settle(&run.controller) {
                Status::Paused(_) => run.controller.act(Action::Continue),
                Status::Finished(ending) => return ending,
                Status::Running => unreachable!("settle waits while it runs"),
            }
        }
    }

    /// What a run showed: each Block's value, or its text for an error.
    fn shown(events: &async_channel::Receiver<EngineEvent>) -> Vec<String> {
        let mut blocks: Vec<(crate::model::BlockId, String)> = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                EngineEvent::Block { block, .. } => {
                    let text = match (&block.body, &block.value) {
                        (Body::Error(lines), _) => format!("error {lines:?}"),
                        (_, Some(value)) => format!("{value:?}"),
                        (body, None) => format!("{body:?}"),
                    };
                    blocks.push((block.id, text));
                }
                EngineEvent::BlockValue { block, value, .. } => {
                    if let Some(shown) = blocks.iter_mut().find(|(id, _)| *id == block) {
                        shown.1 = format!("{value:?}");
                    }
                }
                _ => {}
            }
        }
        blocks.into_iter().map(|(_, text)| text).collect()
    }

    /// What the script shows run as `nu` runs it, with no taps.
    fn shown_plainly(source: &str) -> Vec<String> {
        let snapshot = crate::engine::test_snapshot();
        let (sender, events) = async_channel::unbounded();
        let mut detached = Detached::new(&snapshot, Arc::new(AtomicBool::new(false)), sender);
        let mut working_set = StateWorkingSet::new(detached.engine_state_mut());
        let (block, walked) = parse_script(&mut working_set, &path(), source).expect("parses");
        let delta = working_set.render();
        set_file(&mut detached, &path());
        detached
            .engine_state_mut()
            .merge_delta(delta)
            .expect("merges");
        if detached.run_block(&block) == Ending::Done && walked.script.has_main {
            detached.run_source("main");
        }
        shown(&events)
    }

    /// What the script shows run under the debugger, never waiting.
    fn shown_with_taps(source: &str) -> Vec<String> {
        let run = start_script(source);
        finish(&run);
        shown(&run.events)
    }

    /// The first pipeline whose first element reads `label`.
    fn pipeline(script: &Script, label: &str) -> usize {
        script
            .pipelines
            .iter()
            .position(|pipeline| pipeline.elements[0].label == label)
            .unwrap_or_else(|| panic!("no pipeline starts with {label}"))
    }

    fn at(pipeline: usize, position: usize) -> Point {
        Point { pipeline, position }
    }

    /// The tree of `items`, a line each, indented by how deep it is.
    fn sketch(items: &[Item], depth: usize, lines: &mut Vec<String>) {
        let indent = "  ".repeat(depth);
        for item in items {
            match item {
                Item::Flow {
                    pipeline,
                    binds,
                    inner,
                } => {
                    let binds = binds
                        .as_ref()
                        .map(|binding| format!(" -> ${}", binding.name))
                        .unwrap_or_default();
                    lines.push(format!("{indent}flow {pipeline}{binds}"));
                    for (element, frame) in inner {
                        lines.push(format!("{indent}  {element}: {}", frame.title));
                        sketch(&frame.items, depth + 2, lines);
                    }
                }
                Item::Frame(frame) => {
                    lines.push(format!("{indent}frame {}", frame.title));
                    sketch(&frame.items, depth + 1, lines);
                }
                Item::Variable(binding) => lines.push(format!("{indent}${}", binding.name)),
                Item::Note(text) => lines.push(format!("{indent}note {text}")),
            }
        }
    }

    #[test]
    fn the_final_point_ends_mains_last_pipeline() {
        let snapshot = crate::engine::test_snapshot();
        let source = "def helper [] { 1 | each {|x| $x } }\n\
            def main [] {\n\
            \x20   let a = [1 2] | each {|x| $x * 2 }\n\
            \x20   $a | length\n\
            }\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");
        let point = script.final_point().expect("a final point");

        let labels: Vec<&str> = script.pipelines[point.pipeline]
            .elements
            .iter()
            .map(|element| element.label.as_str())
            .collect();
        assert_eq!(labels, ["$a", "length"]);
        assert_eq!(point.position, 2);
    }

    #[test]
    fn a_script_without_main_ends_with_its_own_last_pipeline() {
        let snapshot = crate::engine::test_snapshot();
        let source = "def main-ish [] { 1 }\n[1 2] | each {|x| $x }\n3 | into string\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");
        let point = script.final_point().expect("a final point");

        assert_eq!(script.main, None);
        assert_eq!(
            script
                .element_at(point)
                .map(|element| element.label.as_str()),
            Some("into string")
        );
    }

    #[test]
    fn a_body_ending_in_a_branch_has_no_final_point() {
        let snapshot = crate::engine::test_snapshot();
        let source = "def main [] {\n    if true { 1 } else { 2 }\n}\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");

        assert!(script.main.is_some());
        assert_eq!(script.final_point(), None);
    }

    #[test]
    fn a_script_with_only_main_subcommands_has_no_final_point() {
        let snapshot = crate::engine::test_snapshot();
        let source = "def 'main build' [] { 'built' }\n'loaded' | str length\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");

        assert!(script.has_main);
        assert_eq!(script.final_point(), None);
    }

    #[test]
    fn the_element_at_a_point_is_the_next_one_or_else_the_last() {
        let snapshot = crate::engine::test_snapshot();
        let script =
            outline(&snapshot.engine_state, &path(), "[3 1] | sort | first\n").expect("parses");
        let at = |position| {
            script
                .element_at(Point {
                    pipeline: 0,
                    position,
                })
                .map(|element| element.label.as_str())
        };

        assert_eq!(at(0), Some("[3 1]"));
        assert_eq!(at(1), Some("sort"));
        assert_eq!(at(3), Some("first"));
        assert_eq!(at(4), None);
    }

    #[test]
    fn an_element_covers_the_lines_its_text_spans() {
        let snapshot = crate::engine::test_snapshot();
        let source = "# a comment\n[1 2] | each {|x|\n    $x * 2\n} | sum\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");
        let elements = &script.pipelines[0].elements;

        assert_eq!(elements[0].lines(source), 1..2);
        assert_eq!(elements[1].lines(source), 1..4);
        assert_eq!(elements[2].lines(source), 3..4);
    }

    #[test]
    fn the_outline_nests_bodies_in_frames_and_binds_variables() {
        let snapshot = crate::engine::test_snapshot();
        let source = "use std/log\n\
            def main [] {\n\
            \x20   let files = [a b] | each { |f| $f | str upcase }\n\
            \x20   if ($files | is-empty) { print none } else { $files | length }\n\
            \x20   let picked = if true { 1 } else { 2 }\n\
            }\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");

        let mut lines = Vec::new();
        sketch(&script.items, 0, &mut lines);
        assert_eq!(
            lines,
            [
                "note use std/log",
                "frame def main []",
                "  flow 0 -> $files",
                "    1: each |f|",
                "      flow 1",
                "  frame if ($files | is-empty)",
                "    flow 2",
                "  frame else",
                "    flow 3",
                "  frame if true",
                "    flow 4",
                "  frame else",
                "    flow 5",
                "  $picked",
            ]
        );
        let labels: Vec<&str> = script.pipelines[0]
            .elements
            .iter()
            .map(|element| element.label.as_str())
            .collect();
        assert_eq!(labels, ["[a b]", "each { |f| $f | str upcase }"]);
        assert_eq!(script.pipelines[0].elements[0].line, 3);
        let Some(Item::Frame(main)) = script.items.get(1) else {
            panic!("main's frame");
        };
        assert!(main.defines.is_some());
        let Some(Item::Flow {
            binds: Some(files), ..
        }) = main.items.first()
        else {
            panic!("the flow binding $files");
        };
        assert_eq!(files.text, "let files");
        assert_eq!(script.pipelines[3].elements[0].reads, [files.var]);
        assert!(script.has_main);
    }

    #[test]
    fn an_alias_call_cant_change_the_arguments_its_alias_holds() {
        let snapshot = crate::engine::test_snapshot();
        let source = "alias shout = echo hello\nshout\n";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");

        let call = &script.pipelines.last().expect("a pipeline").elements[0];
        assert!(!call.properties.is_empty());
        assert!(
            call.properties
                .iter()
                .all(|property| property.range.is_none())
        );
    }

    #[test]
    fn an_element_has_its_arguments_and_flags_as_properties() {
        let snapshot = crate::engine::test_snapshot();
        let source = "def twice [n: int] { $n * 2 }\n\
            ls | where size > 1kb | sort-by name -r | first 2\n\
            ^echo hi there\n\
            twice 4";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");

        let element =
            |pipeline: usize, element: usize| &script.pipelines[pipeline].elements[element];
        let named = |element: &Element| -> Vec<(String, String)> {
            element
                .properties
                .iter()
                .map(|property| (property.name.clone(), property.value.clone()))
                .collect()
        };
        let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
        let (r#where, sort, first) = (element(1, 1), element(1, 2), element(1, 3));
        assert_eq!(
            (r#where.kind, r#where.name.as_str()),
            (Kind::Command, "where")
        );
        assert_eq!(r#where.detail, "size > 1kb");
        assert_eq!(named(r#where), [pair("condition", "size > 1kb")]);
        assert!(
            named(sort).contains(&pair("--reverse", "on")),
            "{:?}",
            named(sort)
        );
        assert_eq!(named(first), [pair("rows", "2")]);
        let echo = element(2, 0);
        assert_eq!(echo.kind, Kind::External);
        assert_eq!(
            named(echo),
            [pair("argument 1", "hi"), pair("argument 2", "there")]
        );
        let call = element(3, 0);
        assert_eq!(call.kind, Kind::Custom);
        let Some(Item::Frame(twice)) = script.items.first() else {
            panic!("twice's frame");
        };
        assert_eq!(call.calls, twice.defines);
        assert!(call.calls.is_some());
        assert_eq!(element(0, 0).kind, Kind::Expression);
        for pipeline in &script.pipelines {
            for element in &pipeline.elements {
                let whole = element.range.clone().expect("each element can be changed");
                for property in &element.properties {
                    let Some(range) = &property.range else {
                        continue;
                    };
                    assert_eq!(source[range.clone()], property.value);
                    assert!(whole.start <= range.start && range.end <= whole.end);
                }
            }
        }
    }

    #[test]
    fn a_box_that_changes_things_outside_jake_says_so() {
        let snapshot = crate::engine::test_snapshot();

        let script = outline(
            &snapshot.engine_state,
            &path(),
            "'x' | save -f out.txt
'x' | str length",
        )
        .expect("parses");

        let changes: Vec<Vec<bool>> = script
            .pipelines
            .iter()
            .map(|pipeline| pipeline.elements.iter().map(|e| e.changes).collect())
            .collect();
        assert_eq!(changes, [[false, true], [false, false]]);
    }

    #[test]
    fn a_long_list_is_copied_in_part() {
        let long = Value::test_list((0..RECORD_LIMIT as i64 + 5).map(Value::test_int).collect());
        let short = Value::test_list(vec![Value::test_int(1)]);

        let (long_copy, long_cut) = capped(&long);
        let (short_copy, short_cut) = capped(&short);

        assert_eq!(long_copy.as_list().map(<[Value]>::len), Ok(RECORD_LIMIT));
        assert!(long_cut);
        assert_eq!(short_copy, short);
        assert!(!short_cut);
    }

    #[test]
    fn bytes_read_as_text_unless_they_are_not() {
        let span = Span::test_data();

        let text = bytes_value(b"hi", ByteStreamType::Unknown, span);
        let binary = bytes_value(&[0xff, 0xfe], ByteStreamType::Unknown, span);
        let forced = bytes_value(b"hi", ByteStreamType::Binary, span);

        assert_eq!(text, Value::test_string("hi"));
        assert_eq!(binary, Value::test_binary(vec![0xff, 0xfe]));
        assert_eq!(forced, Value::test_binary(b"hi".to_vec()));
    }

    #[test]
    fn a_script_that_does_not_parse_says_why() {
        let snapshot = crate::engine::test_snapshot();

        let error = outline(&snapshot.engine_state, &path(), "def f [ { }").expect_err("fails");

        assert!(error.contains("jake-script-test.nu"), "{error}");
    }

    #[test]
    fn junctions_skip_programs_redirections_and_what_takes_their_output() {
        let snapshot = crate::engine::test_snapshot();
        let source = "^echo hi | complete\n[1] o> /dev/null\n[1] | describe";

        let script = outline(&snapshot.engine_state, &path(), source).expect("parses");

        let tapped: Vec<&[bool]> = script
            .pipelines
            .iter()
            .map(|pipeline| pipeline.tapped.as_slice())
            .collect();
        assert_eq!(
            tapped,
            [
                &[true, false, true][..],
                &[true, false][..],
                &[true, true, true][..],
            ]
        );
    }

    #[test]
    fn taps_run_inside_bodies_that_compile_inline() {
        let source = "def main [] {\n\
            \x20   let picked = if true { [1 2] | length } else { 0 }\n\
            \x20   for x in [1 2] { $x | into string }\n\
            \x20   mut n = 0\n\
            \x20   while $n < 2 { $n = $n + 1 }\n\
            \x20   match $picked { 2 => { 'two' | str upcase }, _ => { 'other' } }\n\
            }";
        let run = start_script(source);

        assert_eq!(finish(&run), Ending::Done);

        let reached = run.controller.summaries();
        let script = &run.script;
        let unreached = &script.pipelines[pipeline(script, "0")];
        assert!(unreached.tapped.contains(&true), "the else body has taps");
        for label in ["[1 2]", "$x", "$n = $n + 1", "'two'"] {
            let start = at(pipeline(script, label), 0);
            assert!(reached.contains_key(&start), "{label} ran past its taps");
        }
        assert!(!reached.contains_key(&at(pipeline(script, "0"), 0)));
        assert_eq!(reached[&at(pipeline(script, "$x"), 2)], "1 chars (2 times)");
        let length = run
            .controller
            .recording(at(pipeline(script, "[1 2]"), 2))
            .expect("recorded");
        assert_eq!(*length.output.value, Value::test_int(2));
    }

    #[test]
    fn a_script_shows_the_same_with_taps_as_without() {
        let sources = [
            "1.. | first 3",
            "1.. | each { $in * 2 } | first 3",
            "1.. | each { |x| print $x; $x } | first 3",
            "[a] | each { |x| do { ^echo $x } }\n'done'",
            "[1 2 3] | each { $in + 1 }",
            "[1 2] | each { |x| $in | describe }",
            "def f [] { if true { return 5 }; 6 }\nf",
            "mut s = 0\nfor x in 1..5 { if $x == 2 { continue }; if $x == 4 { break }; $s += $x }\n$s",
            "1..50 | par-each { $in * 2 } | sort | last",
            "ls | metadata",
            "^echo hi | complete",
            "[1 2] | each { error make { msg: boom } }",
            "try { error make { msg: inner } } catch { |e| $e.msg }",
            "'a b' | split row ' ' | to text",
            "0x[01 02] | bytes length",
            "[1]\n[2]",
            "def main [] { [1 2] | math sum }",
        ];
        for source in sources {
            let plainly = shown_plainly(source);

            assert!(!plainly.is_empty(), "{source} shows something");
            assert_eq!(shown_with_taps(source), plainly, "{source}");
        }
    }

    #[test]
    fn a_long_list_is_recorded_in_part_and_passed_whole() {
        let run = start_script("1..5000 | each { $in } | length");

        finish(&run);

        let list = run.controller.recording(at(0, 2)).expect("recorded");
        assert!(list.output.truncated);
        assert_eq!(
            list.output.value.as_list().map(<[Value]>::len),
            Ok(RECORD_LIMIT)
        );
        assert_eq!(
            *run.controller
                .recording(at(0, 3))
                .expect("recorded")
                .output
                .value,
            Value::test_int(5000)
        );
    }

    #[test]
    fn a_programs_output_that_nothing_uses_still_shows() {
        let sources = [
            ("do { ^echo hi }\n'done'", &["hi", "done"][..]),
            (
                "for x in [1 2] { do { ^echo $x } }\n'done'",
                &["1", "2", "done"],
            ),
            ("if true { do { ^echo hi } }\n'done'", &["hi", "done"]),
        ];
        for (source, expected) in sources {
            let run = start_script(source);

            assert_eq!(finish(&run), Ending::Done, "{source}");

            let shown = shown(&run.events);
            assert_eq!(shown.len(), expected.len(), "{source}: {shown:?}");
            for (shown, expected) in shown.iter().zip(expected) {
                assert!(shown.contains(expected), "{source}: {shown:?}");
            }
        }
    }

    #[test]
    fn a_list_copied_as_it_flows_holds_what_was_taken() {
        let run = start_script("1.. | each { $in * 2 } | first 3");

        finish(&run);

        let copy = run.controller.recording(at(0, 2)).expect("recorded");
        assert!(copy.output.truncated);
        assert_eq!(
            *copy.output.value,
            Value::test_list(vec![
                Value::test_int(2),
                Value::test_int(4),
                Value::test_int(6)
            ])
        );
    }

    #[test]
    fn a_script_with_only_main_subcommands_runs_the_one_named() {
        let snapshot = crate::engine::test_snapshot();
        let source = "def 'main build' [] { 'built' }\ndef 'main test' [] { 'tested' }";

        let run = start(&snapshot, &path(), source, "build").expect("parses");

        assert!(run.script.has_main);
        assert_eq!(finish(&run), Ending::Done);
        let shown = shown(&run.events);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].contains("built"), "{shown:?}");
    }

    #[test]
    fn steps_go_into_closures_over_calls_and_out_of_closures() {
        let source = "def double [x] { $x * 2 }\n\
            let a = [1 2] | each { |n| double $n }\n\
            $a | math sum";
        let run = start_script(source);
        let script = &run.script;
        let (list, closure, body, sum) = (
            pipeline(script, "[1 2]"),
            pipeline(script, "double $n"),
            pipeline(script, "$x * 2"),
            pipeline(script, "$a"),
        );
        let controller = &run.controller;
        let mut steps = vec![paused_at(controller)];
        for action in [
            Action::Step,
            Action::Step,
            Action::Step,
            Action::StepOver,
            Action::StepOut,
            Action::Step,
            Action::StepOut,
            Action::StepOver,
        ] {
            controller.act(action);
            steps.push(paused_at(controller));
        }

        // Into the closure the list's `each` runs, into `double`, back out
        // to the closure, which runs again for the second item, then out to
        // the top.
        assert_eq!(
            steps,
            [
                at(list, 0),
                at(list, 1),
                at(closure, 0),
                at(body, 0),
                at(body, 1),
                at(closure, 1),
                at(closure, 0),
                at(list, 2),
                at(sum, 0),
            ]
        );
        let names: Vec<String> = controller
            .variables()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["a"]);
        assert_eq!(finish(&run), Ending::Done);
    }

    #[test]
    fn continue_runs_to_a_breakpoint_and_stop_ends_the_run() {
        let run = start_script("[1 2] | each { $in }\n[3] | length\n'end'");
        let controller = &run.controller;
        assert_eq!(paused_at(controller), at(0, 0));

        controller.toggle_breakpoint(2);
        controller.act(Action::Continue);

        assert_eq!(paused_at(controller), at(2, 0));
        controller.act(Action::Stop);
        assert_eq!(settle(controller), Status::Finished(Ending::Stopped));
    }

    #[test]
    fn a_real_script_uses_files_beside_it_and_runs_main_with_arguments() {
        let directory =
            std::env::temp_dir().join(format!("jake-script-real-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("a directory");
        std::fs::write(
            directory.join("helpers.nu"),
            "export def greet [name: string] { $'hello ($name)' }\n",
        )
        .expect("writes");
        let source = "#!/usr/bin/env nu\nuse ./helpers.nu\n\
            def main [name: string] { helpers greet $name | str upcase }\n";
        let script_path = directory.join("greet.nu");
        let snapshot = crate::engine::test_snapshot();

        let run = start(&snapshot, &script_path, source, "jake").expect("parses");
        let ending = finish(&run);
        std::fs::remove_dir_all(&directory).expect("cleans up");

        assert_eq!(ending, Ending::Done);
        let shown = shown(&run.events);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].contains("HELLO JAKE"), "{shown:?}");
        assert_eq!(run.script.items[0], Item::Note("use ./helpers.nu".into()));
    }
}
