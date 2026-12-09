//! The text under the graphics: what copying a block, or part of one, puts
//! on the clipboard.

use nu_parser::parse;
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::{EngineState, Stack, StateWorkingSet};
use nu_protocol::{PipelineData, PipelineExecutionData, PipelineMetadata, Record, Span, Value};
use thiserror::Error;
use unicode_width::UnicodeWidthStr;

use crate::engine::{self, Snapshot};
use crate::model::{Align, CellRange, Line, Table, TableRequest, plain_text};

/// Errors turning a value into text with nushell.
#[derive(Debug, Error)]
pub enum CopyError {
    /// The conversion pipeline did not parse, which is a bug in jake.
    #[error("could not parse `{0}`")]
    Parse(String),
    /// Only lists and records copy as table cells.
    #[error("only lists and records can be copied as table cells")]
    NotTabular,
    /// Nushell failed to convert the value.
    #[error(transparent)]
    Shell(#[from] nu_protocol::ShellError),
}

/// The formats Copy As offers, each a nushell conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    /// What `table` prints, without colors.
    Table,
    /// `to json`.
    Json,
    /// `to nuon`.
    Nuon,
    /// `to csv`.
    Csv,
    /// `to tsv`.
    Tsv,
    /// `to md`.
    Markdown,
}

impl Conversion {
    /// Every conversion, in menu order.
    pub const ALL: [Self; 6] = [
        Self::Table,
        Self::Json,
        Self::Nuon,
        Self::Csv,
        Self::Tsv,
        Self::Markdown,
    ];

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "Text",
            Self::Json => "JSON",
            Self::Nuon => "NUON",
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Markdown => "Markdown",
        }
    }

    /// The nushell pipeline that converts `$in`. `table` gets a width no
    /// output reaches, since jake is not bound by a terminal's columns.
    fn pipeline(self) -> &'static str {
        match self {
            Self::Table => "table --width 1000000 | ansi strip",
            Self::Json => "to json --indent 2",
            Self::Nuon => "to nuon --indent 2",
            Self::Csv => "to csv",
            Self::Tsv => "to tsv",
            Self::Markdown => "to md --pretty",
        }
    }
}

/// Converts `value` to text with nushell, on a copy of the session.
///
/// Runs on a background thread: it never waits on the engine thread, so
/// copying works while a long pipeline runs.
///
/// # Arguments
///
/// * `snapshot` - The session as of the last Entry.
/// * `value` - What to convert.
/// * `conversion` - Which format.
///
/// # Errors
///
/// Returns an error when nushell cannot convert the value, such as a nested
/// table to CSV.
pub fn convert(
    snapshot: &Snapshot,
    value: Value,
    conversion: Conversion,
) -> Result<String, CopyError> {
    run_pipeline(snapshot, value, conversion.pipeline())
}

/// What `table` prints for a range of a table's cells: those rows, numbered
/// as they were, and those columns, with `#` only when it was selected.
///
/// # Arguments
///
/// * `snapshot` - The session as of the last Entry.
/// * `value` - The table's whole value.
/// * `table` - The table as drawn.
/// * `range` - The selected cells, in display columns.
///
/// # Errors
///
/// Returns an error when the value is not a list or record, or nushell
/// fails to draw it.
pub fn table_cells(
    snapshot: &Snapshot,
    value: &Value,
    table: &Table,
    range: CellRange,
) -> Result<String, CopyError> {
    let picked = sub_value(value, table, range).ok_or(CopyError::NotTabular)?;
    let span = picked.span();
    let mut request = TableRequest::clone(&table.request);
    request.index = Some(
        if table.index && range.left == 0 && matches!(value, Value::List { .. }) {
            let first = table.request.first_index() + range.top;
            Value::int(i64::try_from(first).unwrap_or(i64::MAX), span)
        } else {
            Value::bool(false, span)
        },
    );
    let lines = table_text(snapshot, picked, None, &request, engine::table_width(0))?;
    Ok(plain_text(&lines))
}

/// What `table` prints for `value` with `request`'s flags, as styled lines.
///
/// # Arguments
///
/// * `snapshot` - The session as of the last Entry, for config and colors.
/// * `value` - The value.
/// * `metadata` - The pipeline metadata it came with, which colors paths.
/// * `request` - The `table` flags.
/// * `width` - The columns `table` may use when `request` names no width.
///
/// # Errors
///
/// Returns `table`'s own errors, such as an unknown theme.
pub fn table_text(
    snapshot: &Snapshot,
    value: Value,
    metadata: Option<PipelineMetadata>,
    request: &TableRequest,
    width: i64,
) -> Result<Vec<Line>, CopyError> {
    let mut stack = snapshot.stack.as_ref().clone();
    Ok(engine::table_lines(
        &snapshot.engine_state,
        &mut stack,
        request,
        width,
        PipelineData::value(value, metadata),
    )?)
}

/// Runs `pipeline` on `value` in a copy of the session and collects its text.
///
/// # Arguments
///
/// * `snapshot` - The session as of the last Entry.
/// * `value` - The pipeline's input.
/// * `pipeline` - Nushell source that reads `$in`.
///
/// # Errors
///
/// Returns an error when the pipeline does not parse or fails.
pub fn run_pipeline(
    snapshot: &Snapshot,
    value: Value,
    pipeline: &str,
) -> Result<String, CopyError> {
    let (output, stack, engine_state) = run(snapshot, value, pipeline)?;
    let text = output
        .body
        .collect_string("\n", &stack.get_config(&engine_state))?;
    Ok(text.trim_end_matches('\n').to_string())
}

/// Runs `pipeline` on `value` in a copy of the session and collects its
/// value.
///
/// # Arguments
///
/// * `snapshot` - The session as of the last Entry.
/// * `value` - The pipeline's input.
/// * `pipeline` - Nushell source that reads `$in`.
///
/// # Errors
///
/// Returns an error when the pipeline does not parse or fails.
pub fn eval_value(snapshot: &Snapshot, value: Value, pipeline: &str) -> Result<Value, CopyError> {
    let (output, ..) = run(snapshot, value, pipeline)?;
    Ok(output.body.into_value(Span::unknown())?)
}

/// Runs `pipeline` on `value` in a copy of the session, returning its
/// output with the stack and state it ran in, which reading the output may
/// need.
fn run(
    snapshot: &Snapshot,
    value: Value,
    pipeline: &str,
) -> Result<(PipelineExecutionData, Stack, EngineState), CopyError> {
    let mut engine_state = snapshot.engine_state.as_ref().clone();
    // Captured, so nothing in the pipeline counts as reaching the screen.
    let mut stack = snapshot.stack.as_ref().clone().capture_all();
    let (block, delta) = {
        let mut working_set = StateWorkingSet::new(&engine_state);
        let block = parse(&mut working_set, None, pipeline.as_bytes(), false);
        if !working_set.parse_errors.is_empty() {
            return Err(CopyError::Parse(pipeline.to_string()));
        }
        (block, working_set.render())
    };
    engine_state.merge_delta(delta)?;
    let output = nu_engine::eval_block::<WithoutDebug>(
        &engine_state,
        &mut stack,
        &block,
        PipelineData::value(value, None),
    )?;
    Ok((output, stack, engine_state))
}

/// The part of a table's value a cell range covers: those rows, and those
/// columns of a list of records, or those fields of a record.
///
/// # Arguments
///
/// * `value` - The table's whole value.
/// * `table` - The table as drawn, for its column names.
/// * `range` - The selected cells, in display columns.
///
/// # Returns
///
/// `None` when the value is not a list or record.
pub fn sub_value(value: &Value, table: &Table, range: CellRange) -> Option<Value> {
    let index_offset = usize::from(table.index);
    // Display columns past the index, as data column numbers.
    let columns: Vec<&str> = (range.left..=range.right)
        .filter_map(|column| column.checked_sub(index_offset))
        .filter_map(|column| table.columns.get(column))
        .map(|column| column.name.as_ref())
        .collect();
    let span = value.span();
    match value {
        Value::List { vals, .. } => {
            let rows = vals
                .iter()
                .skip(range.top)
                .take(range.bottom + 1 - range.top)
                .map(|row| match row {
                    Value::Record { val, .. } if !columns.is_empty() => {
                        let picked: Record = val
                            .iter()
                            .filter(|(key, _)| columns.contains(&key.as_str()))
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect();
                        Value::record(picked, row.span())
                    }
                    other => other.clone(),
                })
                .collect();
            Some(Value::list(rows, span))
        }
        Value::Record { val, .. } => {
            let picked: Record = val
                .iter()
                .skip(range.top)
                .take(range.bottom + 1 - range.top)
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            Some(Value::record(picked, span))
        }
        _ => None,
    }
}

/// Header and rows of a cell range, columns padded with spaces.
///
/// # Arguments
///
/// * `table` - The table as drawn.
/// * `range` - The selected cells, in display columns.
pub fn aligned(table: &Table, range: CellRange) -> String {
    let rows = grid(table, range);
    let mut widths = vec![0; range.right + 1 - range.left];
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.width());
        }
    }
    let lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(&widths)
                .enumerate()
                .map(|(offset, (cell, width))| {
                    let pad = " ".repeat(width.saturating_sub(cell.width()));
                    match table.display_align(range.left + offset) {
                        Align::Right => format!("{pad}{cell}"),
                        Align::Left | Align::Center => format!("{cell}{pad}"),
                    }
                })
                .collect();
            cells.join("  ").trim_end().to_string()
        })
        .collect();
    lines.join("\n")
}

/// A whole table as aligned plain text, as the Transcript copies it.
pub fn whole(table: &Table) -> String {
    match table.rows.len().checked_sub(1) {
        Some(bottom) => aligned(
            table,
            CellRange {
                top: 0,
                bottom,
                left: 0,
                right: table.column_count().saturating_sub(1),
            },
        ),
        None => String::new(),
    }
}

/// Header and rows of a cell range, tab-separated.
///
/// # Arguments
///
/// * `table` - The table as drawn.
/// * `range` - The selected cells, in display columns.
pub fn tsv(table: &Table, range: CellRange) -> String {
    grid(table, range)
        .iter()
        .map(|row| row.join("\t"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The texts in a cell range, with the header row first when the table
/// draws one and the range spans more than one cell.
fn grid(table: &Table, range: CellRange) -> Vec<Vec<&str>> {
    let mut rows = Vec::with_capacity(range.bottom + 2 - range.top);
    let single_cell = range.top == range.bottom && range.left == range.right;
    if table.header && !single_cell {
        let header = table.header_texts();
        rows.push(
            (range.left..=range.right)
                .map(|column| header.get(column).copied().unwrap_or(""))
                .collect(),
        );
    }
    for row in range.top..=range.bottom.min(table.rows.len().saturating_sub(1)) {
        rows.push(
            (range.left..=range.right)
                .map(|column| table.display_text(row, column))
                .collect(),
        );
    }
    rows
}

/// Whether a value is shaped for CSV and TSV: a list of records or a record.
pub fn is_tabular(value: &Value) -> bool {
    match value {
        Value::Record { .. } => true,
        Value::List { vals, .. } => vals.iter().all(|row| matches!(row, Value::Record { .. })),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nu_protocol::record;

    use super::*;
    use crate::model::{Cell, Column, Row, TableKind};

    fn table() -> Table {
        let cell = |text: &str| Cell {
            text: text.to_string().into(),
            ..Cell::default()
        };
        let column = |name: &str, align| Column {
            name: name.to_string().into(),
            align,
        };
        Table {
            kind: TableKind::List,
            columns: vec![column("name", Align::Left), column("size", Align::Right)],
            header: true,
            index: true,
            request: Default::default(),
            text: None,
            metadata: None,
            omitted: 0,
            rows: vec![
                Row {
                    index: Some("0".into()),
                    cells: vec![cell("Cargo.toml"), cell("1.2 kB")],
                },
                Row {
                    index: Some("1".into()),
                    cells: vec![cell("src"), cell("192 B")],
                },
            ],
        }
    }

    fn all() -> CellRange {
        CellRange {
            top: 0,
            bottom: 1,
            left: 0,
            right: 2,
        }
    }

    #[test]
    fn aligned_pads_columns_and_right_aligns_numbers() {
        let text = aligned(&table(), all());

        assert_eq!(
            text,
            "#  name          size\n0  Cargo.toml  1.2 kB\n1  src          192 B"
        );
    }

    #[test]
    fn tsv_separates_cells_with_tabs() {
        let range = CellRange {
            top: 1,
            bottom: 1,
            left: 1,
            right: 2,
        };

        assert_eq!(tsv(&table(), range), "name\tsize\nsrc\t192 B");
    }

    #[test]
    fn a_single_cell_copies_without_its_header() {
        let range = CellRange {
            top: 0,
            bottom: 0,
            left: 1,
            right: 1,
        };

        assert_eq!(tsv(&table(), range), "Cargo.toml");
    }

    fn snapshot() -> Snapshot {
        let engine_state = nu_cmd_lang::create_default_context();
        let engine_state = nu_command::add_shell_command_context(engine_state);
        let engine_state = nu_cmd_extra::add_extra_command_context(engine_state);
        // `table` colors a `name` column as paths, relative to `$env.PWD`,
        // which must be absolute without a trailing separator.
        let mut stack = nu_protocol::engine::Stack::new();
        let pwd = std::env::current_dir().expect("a working directory");
        let pwd = pwd.to_string_lossy().into_owned();
        stack.add_env_var("PWD".into(), Value::test_string(pwd));
        Snapshot {
            engine_state: Arc::new(engine_state),
            stack: Arc::new(stack),
        }
    }

    fn two_rows() -> Value {
        let row = |name: &str, size: i64| {
            Value::test_record(record! {
                "name" => Value::test_string(name),
                "size" => Value::test_int(size),
            })
        };
        Value::test_list(vec![row("a", 1), row("b", 2)])
    }

    #[test]
    fn table_cells_keep_row_numbers_and_drop_an_unselected_index() {
        let snapshot = snapshot();
        let second_row = CellRange {
            top: 1,
            bottom: 1,
            left: 0,
            right: 2,
        };
        let names_only = CellRange {
            left: 1,
            right: 1,
            ..all()
        };

        let numbered = table_cells(&snapshot, &two_rows(), &table(), second_row).expect("draws");
        let unnumbered = table_cells(&snapshot, &two_rows(), &table(), names_only).expect("draws");

        let numbered_rows: Vec<&str> = numbered.lines().filter(|l| l.contains(" b ")).collect();
        assert_eq!(numbered_rows.len(), 1, "{numbered}");
        assert!(numbered_rows[0].contains(" 1 "), "{numbered}");
        assert!(!numbered.contains(" a "), "{numbered}");
        assert!(!unnumbered.contains('#'), "{unnumbered}");
        assert!(!unnumbered.contains("size"), "{unnumbered}");
        assert!(unnumbered.contains(" a "), "{unnumbered}");
    }

    #[test]
    fn sub_value_picks_rows_and_columns() {
        let value = two_rows();
        let range = CellRange {
            top: 1,
            bottom: 1,
            left: 2,
            right: 2,
        };

        let picked = sub_value(&value, &table(), range).expect("a list");

        assert_eq!(
            picked,
            Value::test_list(vec![Value::test_record(
                record! { "size" => Value::test_int(2) }
            )])
        );
    }

    #[test]
    fn convert_runs_nushell_on_a_snapshot() {
        let snapshot = snapshot();
        let value = Value::test_list(vec![Value::test_record(
            record! { "a" => Value::test_int(1) },
        )]);

        let json = convert(&snapshot, value.clone(), Conversion::Json).expect("to json");
        let csv = convert(&snapshot, value, Conversion::Csv).expect("to csv");

        assert_eq!(json, "[\n  {\n    \"a\": 1\n  }\n]");
        assert_eq!(csv, "a\n1");
    }
}
