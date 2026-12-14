//! Polars dataframes and lazyframes as a Block shows them. `nu` prints ten
//! rows from each end of a dataframe with a row of `...` between, which
//! puts text in every column; a Block shows the first rows instead, and
//! keeps the size and column types the plugin reports.

use std::sync::Arc;

use nu_protocol::engine::{Call, EngineState, Stack};
use nu_protocol::shell_error::generic::GenericError;
use nu_protocol::{Config, PipelineData, ShellError, Value};

use crate::model::Body;

/// How many of a dataframe's rows its Block shows.
pub const PREVIEW_ROWS: usize = 100;

/// Which polars value a Block shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// Rows held in memory.
    Dataframe,
    /// A query plan, which `polars collect` runs.
    Lazyframe,
}

impl FrameKind {
    /// The kind of a custom value whose plugin names its type `type_name`:
    /// only dataframes and lazyframes hold rows.
    pub fn of(type_name: &str) -> Option<Self> {
        match type_name {
            "polars_dataframe" => Some(Self::Dataframe),
            "polars_lazyframe" => Some(Self::Lazyframe),
            _ => None,
        }
    }

    /// The word for it, as in "dataframe".
    pub fn label(self) -> &'static str {
        match self {
            Self::Dataframe => "dataframe",
            Self::Lazyframe => "lazyframe",
        }
    }
}

/// A dataframe or lazyframe, as its Block knows it.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Dataframe or lazyframe.
    pub kind: FrameKind,
    /// How many rows it holds. A lazyframe's aren't known until collected.
    pub rows: Option<usize>,
    /// Each column's name and polars type, as `polars schema` writes them.
    pub dtypes: Vec<(String, String)>,
    /// The custom value itself, which Export saves whole.
    pub value: Value,
}

impl Frame {
    /// Whether it holds more rows than the `shown` its Block draws.
    pub fn partial(&self, shown: usize) -> bool {
        self.rows.is_some_and(|rows| rows > shown)
    }

    /// The polars type of `column`, as `polars schema` writes it.
    pub fn dtype(&self, column: &str) -> Option<&str> {
        self.dtypes
            .iter()
            .find(|(name, _)| name == column)
            .map(|(_, dtype)| dtype.as_str())
    }
}

/// What a Block shows for `value` when it is a custom value: a dataframe's
/// first rows, or a lazyframe's plan, with the frame they come from; any
/// other custom value's base value. A dataframe whose rows can't be read,
/// as when a polars command is missing, shows as `nu` prints it.
///
/// # Arguments
///
/// * `engine_state`, `stack` - The Session, whose polars commands read the
///   frame.
/// * `value` - The pipeline's result.
///
/// # Returns
///
/// `None` when `value` is no custom value and shows as it is.
///
/// # Errors
///
/// Returns the plugin's error when a custom value has no base value, or a
/// dataframe neither rows nor one.
pub fn shown(
    engine_state: &EngineState,
    stack: &mut Stack,
    value: &Value,
) -> Result<Option<(Value, Option<Frame>)>, ShellError> {
    let Value::Custom {
        val, internal_span, ..
    } = value
    else {
        return Ok(None);
    };
    let base = || val.to_base_value(*internal_span);
    match FrameKind::of(&val.type_name()) {
        Some(FrameKind::Dataframe) => match dataframe(engine_state, stack, value) {
            Ok((preview, frame)) => Ok(Some((preview, Some(frame)))),
            // When the base value fails too, the plugin's first error says
            // why better than what follows from it.
            Err(err) => match base() {
                Ok(base) => {
                    log::warn!("reading the dataframe's first rows failed: {err}");
                    Ok(Some((base, None)))
                }
                Err(_) => Err(err),
            },
        },
        Some(FrameKind::Lazyframe) => {
            // The plan first, so the plugin's own error is the one shown.
            let plan = base()?;
            // A lazyframe's schema comes from its plan, without running it.
            let dtypes = dtypes(engine_state, stack, value).unwrap_or_else(|err| {
                log::warn!("reading the lazyframe's schema failed: {err}");
                Vec::new()
            });
            let frame = Frame {
                kind: FrameKind::Lazyframe,
                rows: None,
                dtypes,
                value: value.clone(),
            };
            Ok(Some((plan, Some(frame))))
        }
        None => Ok(Some((base()?, None))),
    }
}

/// Gives a table body the frame its rows come from.
pub fn attach(body: &mut Body, frame: Option<Frame>) {
    if let Body::Table(table) = body {
        table.frame = frame.map(Arc::new);
    }
}

/// A dataframe's first [`PREVIEW_ROWS`] rows, with its size and types.
fn dataframe(
    engine_state: &EngineState,
    stack: &mut Stack,
    value: &Value,
) -> Result<(Value, Frame), ShellError> {
    let span = value.span();
    let preview = run(
        engine_state,
        stack,
        "polars into-nu",
        value,
        |builder, stack| {
            let rows = i64::try_from(PREVIEW_ROWS).unwrap_or(i64::MAX);
            builder.add_named(stack, "rows", "n", span, Value::int(rows, span));
        },
    )?;
    let rows = rows(engine_state, stack, value)?;
    let dtypes = dtypes(engine_state, stack, value)?;
    let frame = Frame {
        kind: FrameKind::Dataframe,
        rows: Some(rows),
        dtypes,
        value: value.clone(),
    };
    Ok((preview, frame))
}

/// How many rows a dataframe holds, from `polars shape`, which gives a
/// one-row dataframe of `rows` and `columns`.
fn rows(engine_state: &EngineState, stack: &mut Stack, value: &Value) -> Result<usize, ShellError> {
    let shape = run(engine_state, stack, "polars shape", value, |_, _| ())?;
    let base = match &shape {
        Value::Custom {
            val, internal_span, ..
        } => val.to_base_value(*internal_span)?,
        _ => shape,
    };
    base.into_list()?
        .first()
        .and_then(|row| row.get_data_by_key("rows"))
        .and_then(|rows| rows.as_int().ok())
        .and_then(|rows| usize::try_from(rows).ok())
        .ok_or_else(|| GenericError::new_internal("`polars shape` gave no row count", "").into())
}

/// Each column's name and polars type, from `polars schema`.
fn dtypes(
    engine_state: &EngineState,
    stack: &mut Stack,
    value: &Value,
) -> Result<Vec<(String, String)>, ShellError> {
    let schema = run(engine_state, stack, "polars schema", value, |_, _| ())?;
    let config: Arc<Config> = stack.get_config(engine_state);
    Ok(schema
        .into_record()?
        .into_iter()
        .map(|(column, dtype)| (column, dtype.to_expanded_string(", ", &config)))
        .collect())
}

/// Runs the command `name` on `input`, with the flags `flags` adds, as a
/// pipeline would without parsing one.
fn run(
    engine_state: &EngineState,
    stack: &mut Stack,
    name: &str,
    input: &Value,
    flags: impl FnOnce(&mut nu_protocol::ir::CallBuilder, &mut Stack),
) -> Result<Value, ShellError> {
    let head = input.span();
    let decl_id = engine_state
        .find_decl(name.as_bytes(), &[])
        .ok_or_else(|| GenericError::new_internal(format!("`{name}` is missing"), ""))?;
    let mut builder = Call::build(decl_id, head);
    flags(&mut builder, stack);
    let call = builder.finish();
    let output = engine_state.get_decl(decl_id).run(
        engine_state,
        stack,
        &call,
        PipelineData::value(input.clone(), None),
    );
    // The flags live on the stack's argument stack until the call leaves.
    call.leave(stack);
    output?.into_value(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dataframes_and_lazyframes_are_frames() {
        assert_eq!(
            FrameKind::of("polars_dataframe"),
            Some(FrameKind::Dataframe)
        );
        assert_eq!(
            FrameKind::of("polars_lazyframe"),
            Some(FrameKind::Lazyframe)
        );
        assert_eq!(FrameKind::of("polars_expression"), None);
        assert_eq!(FrameKind::of("SQLiteDatabase"), None);
    }

    #[test]
    fn a_frame_is_partial_only_when_it_holds_more_rows_than_shown() {
        let frame = |kind, rows| Frame {
            kind,
            rows,
            dtypes: vec![("when".into(), "datetime<ns, UTC>".into())],
            value: Value::test_nothing(),
        };
        assert!(frame(FrameKind::Dataframe, Some(101)).partial(100));
        assert!(!frame(FrameKind::Dataframe, Some(100)).partial(100));
        assert!(!frame(FrameKind::Lazyframe, None).partial(0));
        assert_eq!(
            frame(FrameKind::Dataframe, Some(1)).dtype("when"),
            Some("datetime<ns, UTC>")
        );
        assert_eq!(frame(FrameKind::Dataframe, Some(1)).dtype("who"), None);
    }

    /// A value named like a dataframe that has no rows to give, as one the
    /// plugin no longer holds.
    #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
    struct LostFrame;

    // `typetag` registers the type so Nushell can serialize a boxed custom
    // value; the trait requires it of every implementation.
    #[typetag::serde]
    impl nu_protocol::CustomValue for LostFrame {
        fn clone_value(&self, span: nu_protocol::Span) -> Value {
            Value::custom(Box::new(self.clone()), span)
        }

        fn type_name(&self) -> String {
            "polars_dataframe".into()
        }

        fn to_base_value(&self, _span: nu_protocol::Span) -> Result<Value, ShellError> {
            Err(GenericError::new_internal("not found in cache", "").into())
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_mut_any(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    #[test]
    fn a_dataframe_that_cannot_be_read_shows_the_first_error() {
        let engine_state = EngineState::new();
        let mut stack = Stack::new();
        let lost = Value::test_custom_value(Box::new(LostFrame));

        let err = shown(&engine_state, &mut stack, &lost).expect_err("no rows to show");

        let message = format!("{err:?}");
        assert!(message.contains("polars into-nu"), "{message}");
        assert!(!message.contains("not found in cache"), "{message}");
    }

    #[test]
    fn values_that_are_not_custom_show_as_they_are() {
        let engine_state = EngineState::new();
        let mut stack = Stack::new();
        let shown = shown(&engine_state, &mut stack, &Value::test_int(1)).expect("no error");
        assert!(shown.is_none());
    }
}
