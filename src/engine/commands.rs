//! jake's versions of the commands that assume a terminal.
//!
//! Each wraps nushell's own command and keeps its signature and help, so
//! `help print` and completions read as in `nu`. Only what reaches the screen
//! changes: it becomes blocks in the transcript instead of terminal bytes.
//! `table` also draws text at the Table Width setting instead of the
//! terminal's width, since jake has no terminal.

use std::sync::Arc;

use anyhow::{Context, Result};
use nu_engine::command_prelude::*;
use nu_protocol::engine::StateWorkingSet;
use nu_protocol::shell_error::generic::GenericError;
use nu_protocol::{OutDest, PipelineMetadata};

use super::{Bridge, EngineEvent};
use crate::chart::{ChartKind, ChartRequest};
use crate::format::{Formatter, base_value};
use crate::model::{Block, Body, Line, TableRequest};

/// The width `table` gets for no limit: wider than any line it draws.
/// Width costs `table` nothing; it only stops columns being cut to `...`.
pub(crate) const UNLIMITED_WIDTH: i64 = 1_000_000;

/// Replaces `print`, `clear`, `term size`, `table`, `run-external`,
/// `input` and `input list` with jake's, adds `chart`, `compare` and
/// `explore`, and
/// wraps the commands an Effect Probe records.
///
/// # Errors
///
/// Fails when one of nushell's own commands is missing, which would mean a
/// nushell version jake was not built for.
pub(crate) fn add_jake_commands(engine_state: &mut EngineState, bridge: Arc<Bridge>) -> Result<()> {
    let print = original(engine_state, "print")?;
    let clear = original(engine_state, "clear")?;
    let term_size = original(engine_state, "term size")?;
    let table = original(engine_state, "table")?;
    let external = original(engine_state, "run-external")?;
    let input = original(engine_state, "input")?;
    let input_list = original(engine_state, "input list")?;

    let mut working_set = StateWorkingSet::new(engine_state);
    working_set.add_decl(Box::new(Print {
        inner: print,
        bridge: bridge.clone(),
    }));
    working_set.add_decl(Box::new(Clear {
        inner: clear,
        bridge: bridge.clone(),
    }));
    working_set.add_decl(Box::new(TermSize {
        inner: term_size,
        bridge: bridge.clone(),
    }));
    working_set.add_decl(Box::new(Table {
        inner: table,
        bridge: bridge.clone(),
    }));
    working_set.add_decl(Box::new(super::ask::Input {
        inner: input,
        bridge: bridge.clone(),
    }));
    working_set.add_decl(Box::new(super::ask::InputList {
        inner: input_list,
        bridge: bridge.clone(),
    }));
    working_set.add_decl(Box::new(super::ask::Explore));
    working_set.add_decl(Box::new(super::run::External {
        inner: external,
        bridge,
    }));
    working_set.add_decl(Box::new(Chart));
    working_set.add_decl(Box::new(super::compare::Compare));
    let delta = working_set.render();
    engine_state
        .merge_delta(delta)
        .context("add jake's commands")?;
    crate::effects::wrap_commands(engine_state).context("wrap the commands Effect Probes record")
}

/// A copy of nushell's command `name`, to wrap.
fn original(engine_state: &EngineState, name: &str) -> Result<Box<dyn Command>> {
    let id = engine_state
        .find_decl(name.as_bytes(), &[])
        .with_context(|| format!("nushell has no `{name}` command"))?;
    Ok(engine_state.get_decl(id).clone_box())
}

/// `print`: each value becomes a block. Text joins the text before it, as
/// lines printed one after another do in a terminal.
#[derive(Clone)]
struct Print {
    inner: Box<dyn Command>,
    bridge: Arc<Bridge>,
}

impl Command for Print {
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

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let args: Vec<Value> = call.rest(engine_state, stack, 0)?;
        if crate::effects::in_probe(engine_state) {
            return Ok(PipelineData::empty());
        }
        let metadata = input.metadata_ref().cloned();
        let values = if args.is_empty() {
            if input.is_nothing() {
                Vec::new()
            } else {
                vec![input.into_value(call.head)?]
            }
        } else {
            args
        };
        let bridge = Bridge::of(engine_state, &self.bridge);
        show_values(&bridge, engine_state, stack, metadata.as_ref(), values)?;
        Ok(PipelineData::empty())
    }
}

/// Shows `values` where `bridge`'s Session sends its output, as `print`
/// shows them.
///
/// # Arguments
///
/// * `bridge` - Where they go.
/// * `engine_state`, `stack` - The Session, for its config and `table`.
/// * `metadata` - What they came with, such as which columns hold paths.
/// * `values` - What to show.
///
/// # Errors
///
/// Fails when `table` fails to draw a table's text.
pub(crate) fn show_values(
    bridge: &Bridge,
    engine_state: &EngineState,
    stack: &mut Stack,
    metadata: Option<&PipelineMetadata>,
    values: Vec<Value>,
) -> Result<(), ShellError> {
    let bodies: Vec<(Body, Value)> = {
        let formatter = Formatter::new(engine_state, stack, metadata);
        let mut bodies = Vec::with_capacity(values.len());
        for value in values {
            let value = base_value(&value)?.unwrap_or(value);
            if let Some(body) = formatter.body(&value) {
                bodies.push((body, value));
            }
        }
        bodies
    };
    for (mut body, value) in bodies {
        add_table_text(bridge, engine_state, stack, &mut body, &value)?;
        let merge = matches!(body, Body::Text(_));
        bridge.emit(
            Block {
                id: bridge.block_id(),
                body,
                value: Some(Arc::new(value)),
            },
            merge,
        );
    }
    Ok(())
}

/// `clear`: empties the transcript.
#[derive(Clone)]
struct Clear {
    inner: Box<dyn Command>,
    bridge: Arc<Bridge>,
}

impl Command for Clear {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn signature(&self) -> Signature {
        self.inner.signature()
    }

    fn description(&self) -> &str {
        "Clear the transcript."
    }

    fn search_terms(&self) -> Vec<&str> {
        self.inner.search_terms()
    }

    fn examples(&self) -> Vec<Example<'_>> {
        Vec::new()
    }

    fn run(
        &self,
        engine_state: &EngineState,
        _stack: &mut Stack,
        _call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        if !crate::effects::in_probe(engine_state) {
            Bridge::of(engine_state, &self.bridge).send(EngineEvent::Clear);
        }
        Ok(PipelineData::empty())
    }
}

/// `term size`: the grid of characters the viewport has room for.
#[derive(Clone)]
struct TermSize {
    inner: Box<dyn Command>,
    bridge: Arc<Bridge>,
}

impl Command for TermSize {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn signature(&self) -> Signature {
        self.inner.signature()
    }

    fn description(&self) -> &str {
        "Returns a record containing the number of columns and rows that fit jake's viewport."
    }

    fn search_terms(&self) -> Vec<&str> {
        self.inner.search_terms()
    }

    fn examples(&self) -> Vec<Example<'_>> {
        Vec::new()
    }

    fn run(
        &self,
        engine_state: &EngineState,
        _stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let (cols, rows) = Bridge::of(engine_state, &self.bridge).grid();
        Ok(Value::record(
            nu_protocol::record! {
                "columns" => Value::int(i64::from(cols), call.head),
                "rows" => Value::int(i64::from(rows), call.head),
            },
            call.head,
        )
        .into_pipeline_data())
    }
}

/// `table`. When its output reaches the screen, jake draws the value, so
/// `table` only notes its flags on the data and passes it on; the Block then
/// honors them in both its Drawn and Text views. Anywhere else it is
/// nushell's `table`, at the Table Width setting unless given `--width`.
#[derive(Clone)]
struct Table {
    inner: Box<dyn Command>,
    bridge: Arc<Bridge>,
}

impl Command for Table {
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

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        mut input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        if call.has_flag(engine_state, stack, "list")? {
            return self.inner.run(engine_state, stack, call, input);
        }
        let request = table_request(engine_state, stack, call)?;
        let tabular = matches!(
            input,
            PipelineData::ListStream(..)
                | PipelineData::Value(Value::List { .. } | Value::Record { .. }, _)
        );
        if tabular && super::terminal::to_screen(engine_state, stack) {
            let mut metadata = input.take_metadata().unwrap_or_default();
            metadata
                .custom
                .insert(TableRequest::METADATA_KEY, request.into_value(call.head));
            return Ok(input.set_metadata(Some(metadata)));
        }
        let width = Bridge::of(engine_state, &self.bridge).table_width();
        run_table(engine_state, stack, call.head, &request, width, input)
    }
}

/// `chart`: jake's own command. At the end of a Screen-bound pipeline it
/// notes what kind of chart to draw on the data and passes it on, as `table`
/// does with its flags; the Block then opens as a chart. Anywhere else it
/// passes its input on untouched.
#[derive(Clone)]
struct Chart;

impl Command for Chart {
    fn name(&self) -> &str {
        "chart"
    }

    fn signature(&self) -> Signature {
        Signature::build("chart")
            .input_output_types(vec![(Type::Any, Type::Any)])
            .optional(
                "kind",
                SyntaxShape::String,
                "bar, line, histogram or scatter; chosen from the data when left out.",
            )
            .named(
                "x",
                SyntaxShape::String,
                "The column along the bottom.",
                Some('x'),
            )
            .named("y", SyntaxShape::String, "The column of values.", Some('y'))
            .category(Category::Chart)
    }

    fn description(&self) -> &str {
        "Draw a list or record as a chart in jake's transcript."
    }

    fn extra_description(&self) -> &str {
        "Only at the end of a pipeline whose output reaches the screen; anywhere else the \
         input passes through unchanged. The chart's menus change its kind and columns."
    }

    fn search_terms(&self) -> Vec<&str> {
        vec!["plot", "graph", "bar", "line", "histogram", "scatter"]
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                description: "Chart file sizes as bars",
                example: "ls | chart bar --x name --y size",
                result: None,
            },
            Example {
                description: "Chart how a column's values spread",
                example: "ls | chart histogram --y size",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        mut input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let kind: Option<Spanned<String>> = call.opt(engine_state, stack, 0)?;
        if let Some(kind) = &kind
            && ChartKind::parse(&kind.item).is_none()
        {
            return Err(ShellError::Generic(GenericError::new(
                format!("`{}` is not a kind of chart", kind.item),
                "try bar, line, histogram or scatter",
                kind.span,
            )));
        }
        let request = ChartRequest {
            kind: kind.map(|kind| kind.item),
            x: call.get_flag(engine_state, stack, "x")?,
            y: call.get_flag(engine_state, stack, "y")?,
        };
        let tabular = matches!(
            input,
            PipelineData::ListStream(..)
                | PipelineData::Value(Value::List { .. } | Value::Record { .. }, _)
        );
        if tabular && super::terminal::to_screen(engine_state, stack) {
            let mut metadata = input.take_metadata().unwrap_or_default();
            metadata
                .custom
                .insert(ChartRequest::METADATA_KEY, request.into_value(call.head));
            return Ok(input.set_metadata(Some(metadata)));
        }
        Ok(input)
    }
}

/// The flags a `table` call was given.
fn table_request(
    engine_state: &EngineState,
    stack: &mut Stack,
    call: &Call,
) -> Result<TableRequest, ShellError> {
    Ok(TableRequest {
        theme: call.get_flag(engine_state, stack, "theme")?,
        index: call.get_flag(engine_state, stack, "index")?,
        width: call.get_flag(engine_state, stack, "width")?,
        no_headers: call.has_flag(engine_state, stack, "no-headers")?,
        expand: call.has_flag(engine_state, stack, "expand")?,
        expand_deep: call.get_flag(engine_state, stack, "expand-deep")?,
        flatten: call.has_flag(engine_state, stack, "flatten")?,
        flatten_separator: call.get_flag(engine_state, stack, "flatten-separator")?,
        collapse: call.has_flag(engine_state, stack, "collapse")?,
        abbreviated: call.get_flag(engine_state, stack, "abbreviated")?,
        icons: call.has_flag(engine_state, stack, "icons")?,
    })
}

/// Runs nushell's own `table` on `input` with `request`'s flags.
///
/// # Arguments
///
/// * `engine_state` - The engine, which holds nushell's `table`.
/// * `stack` - The stack to run it on; its config sets colors and theme.
/// * `head` - The span errors point at.
/// * `request` - The flags.
/// * `width` - The columns it may use when `request` names no width.
///
/// # Returns
///
/// What `table` returns: text, usually as a stream.
///
/// # Errors
///
/// Returns `table`'s own errors, such as an unknown theme.
pub(crate) fn run_table(
    engine_state: &EngineState,
    stack: &mut Stack,
    head: Span,
    request: &TableRequest,
    width: i64,
    input: PipelineData,
) -> Result<PipelineData, ShellError> {
    let decl_id = engine_state.table_decl_id.ok_or_else(|| {
        GenericError::new("`table` is missing", "nushell has no `table` command", head)
    })?;
    let mut builder = Call::build(decl_id, head);
    let int = |val: i64| Value::int(val, head);
    let string = |val: &str| Value::string(val, head);
    if let Some(theme) = &request.theme {
        builder.add_named(stack, "theme", "t", head, string(theme));
    }
    if let Some(index) = &request.index {
        builder.add_named(stack, "index", "i", head, index.clone());
    }
    builder.add_named(
        stack,
        "width",
        "w",
        head,
        int(request.width.unwrap_or(width)),
    );
    if request.no_headers {
        builder.add_flag(stack, "no-headers", "", head);
    }
    if request.expand {
        builder.add_flag(stack, "expand", "e", head);
    }
    if let Some(deep) = request.expand_deep {
        builder.add_named(stack, "expand-deep", "d", head, int(deep));
    }
    if request.flatten {
        builder.add_flag(stack, "flatten", "", head);
    }
    if let Some(separator) = &request.flatten_separator {
        builder.add_named(stack, "flatten-separator", "", head, string(separator));
    }
    if request.collapse {
        builder.add_flag(stack, "collapse", "c", head);
    }
    if let Some(keep) = request.abbreviated {
        builder.add_named(stack, "abbreviated", "a", head, int(keep));
    }
    if request.icons {
        builder.add_flag(stack, "icons", "o", head);
    }
    let call = builder.finish();
    let output = engine_state
        .get_decl(decl_id)
        .run(engine_state, stack, &call, input);
    // The flags live on the stack's argument stack until the call leaves.
    call.leave(stack);
    output
}

/// What `table` prints for `input` with `request`'s flags, as styled
/// lines. `input`'s metadata colors paths, as for `ls`.
///
/// # Errors
///
/// Returns `table`'s own errors.
pub(crate) fn table_lines(
    engine_state: &EngineState,
    stack: &mut Stack,
    request: &TableRequest,
    width: i64,
    input: PipelineData,
) -> Result<Vec<Line>, ShellError> {
    let span = input.span().unwrap_or_else(Span::unknown);
    let text = run_table(engine_state, stack, span, request, width, input)?
        .collect_string("\n", &stack.get_config(engine_state))?;
    Ok(crate::ansi::parse(text.trim_end_matches('\n')))
}

/// Whether a table opens as Text: when its flags need Text, or the
/// setting says tables open as Text.
pub(crate) fn opens_as_text(bridge: &Bridge, request: &TableRequest) -> bool {
    request.text_only() || bridge.text_tables()
}

/// Gives a table body its text when it opens as Text, so the Block shows
/// `table`'s text from the start.
///
/// # Errors
///
/// Returns `table`'s own errors, as `nu` would show them.
pub(crate) fn add_table_text(
    bridge: &Bridge,
    engine_state: &EngineState,
    stack: &mut Stack,
    body: &mut Body,
    value: &Value,
) -> Result<(), ShellError> {
    if let Body::Table(table) = body
        && opens_as_text(bridge, &table.request)
    {
        let width = bridge.table_width();
        let metadata = table.metadata.as_deref().cloned();
        table.text = Some(table_lines(
            engine_state,
            stack,
            &table.request,
            width,
            PipelineData::value(value.clone(), metadata),
        )?);
    }
    Ok(())
}
