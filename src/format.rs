//! Nushell values as output blocks, laid out the way `table` lays them out.
//!
//! The text of every cell is what `table` prints for it, and its color comes
//! from `color_config` and `LS_COLORS`, so a block reads like the terminal
//! output it replaces.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use lscolors::LsColors;
use nu_color_config::StyleComputer;
use nu_protocol::engine::{EngineState, Stack};
use nu_protocol::{
    Config, DateTime, FilesizeFormatter, HumanTime, PipelineMetadata, TableIndexMode, Value,
};
// `par_iter` on slices, for formatting rows on every core.
use rayon::prelude::*;

mod closure_colors;

use self::closure_colors::ClosureColors;
use crate::ansi;
use crate::model::{
    Align, Body, Cell, Column, Row, Table, TableKind, TableRequest, TextStyle, ValueKind, numeric,
};

/// Bytes of a binary value shown as a hex dump before it is cut short.
const BINARY_PREVIEW_BYTES: usize = 4096;

/// Items in a list from which its rows are formatted on every core. Below
/// it, handing the rows to other threads costs more than it saves.
const PARALLEL_ROWS: usize = 512;

/// The fewest rows one thread takes at a time.
const ROWS_PER_TASK: usize = 128;

/// Turns values into blocks with one session's config and colors.
pub struct Formatter<'a> {
    config: Arc<Config>,
    /// `config.filesize`'s formatter, made once: Nushell makes one, and
    /// looks up the system locale, for every filesize it formats.
    filesizes: FilesizeFormatter,
    styles: StyleComputer<'a>,
    closure_colors: ClosureColors,
    ls_colors: Option<LsColors>,
    cwd: PathBuf,
    path_columns: Vec<String>,
    request: Arc<TableRequest>,
    metadata: Option<Arc<PipelineMetadata>>,
}

impl<'a> Formatter<'a> {
    /// A formatter for values that came with `metadata`, such as `ls` output,
    /// whose metadata names the columns that hold paths, or a `table` call's
    /// flags.
    ///
    /// # Arguments
    ///
    /// * `engine_state` - The session's engine, for config and color closures.
    /// * `stack` - The stack the value was produced on, for `$env`.
    /// * `metadata` - The pipeline metadata the value came with, if any.
    pub fn new(
        engine_state: &'a EngineState,
        stack: &'a Stack,
        metadata: Option<&PipelineMetadata>,
    ) -> Self {
        let config = stack.get_config(engine_state);
        let ls_colors = config.ls.use_ls_colors.then(|| {
            nu_utils::get_ls_colors(
                stack
                    .get_env_var(engine_state, "LS_COLORS")
                    .and_then(|value| value.clone().coerce_into_string().ok()),
            )
        });
        let cwd = engine_state
            .cwd(Some(stack))
            .map(|path| path.into_std_path_buf())
            .unwrap_or_default();
        Self {
            filesizes: config.filesize.formatter(),
            closure_colors: ClosureColors::new(&config),
            config,
            styles: StyleComputer::from_config(engine_state, stack),
            ls_colors,
            cwd,
            path_columns: metadata
                .map(|metadata| metadata.path_columns.clone())
                .unwrap_or_default(),
            request: Arc::new(TableRequest::from_metadata(metadata)),
            metadata: metadata.map(|metadata| Arc::new(metadata.clone())),
        }
    }

    /// The block body for a whole value; a custom value should go through
    /// [`crate::frame::shown`] first.
    ///
    /// # Arguments
    ///
    /// * `value` - The value an Entry produced, or one cell's nested value.
    ///
    /// # Returns
    ///
    /// `None` for `nothing`, which shows no output, as in the terminal.
    pub fn body(&self, value: &Value) -> Option<Body> {
        match value {
            Value::Nothing { .. } => None,
            Value::List { vals, .. } if vals.is_empty() => Some(Body::Note("empty list".into())),
            Value::Record { val, .. } if val.is_empty() => Some(Body::Note("empty record".into())),
            Value::List { .. } | Value::Record { .. } => {
                self.nested_table(value, 0, usize::MAX).map(Body::Table)
            }
            Value::Error { error, .. } => Some(Body::Error(ansi::parse(&error.to_string()))),
            Value::String { val, .. } => Some(Body::Text(ansi::parse(val))),
            Value::Binary { val, .. } => Some(Body::Text(ansi::parse(&hex_dump(val)))),
            other => {
                let style = self.value_style(other, None);
                let text = self.text(other);
                Some(Body::Text(vec![vec![crate::model::Span {
                    text: text.into(),
                    style,
                }]]))
            }
        }
    }

    /// The block body for a pipeline's whole result: as [`Self::body`]
    /// gives it, except that a string whose content type says it is
    /// Markdown shows as Markdown.
    ///
    /// # Arguments
    ///
    /// * `value` - The value a pipeline produced.
    pub fn result(&self, value: &Value) -> Option<Body> {
        match (value, self.body(value)) {
            (Value::String { .. }, Some(Body::Text(lines)))
                if crate::model::is_markdown(self.metadata.as_deref()) =>
            {
                Some(Body::Markdown(lines))
            }
            (_, body) => body,
        }
    }

    /// A list table from rows already built with [`Self::rows`].
    ///
    /// # Arguments
    ///
    /// * `columns` - The columns the rows were built against.
    /// * `rows` - The rows.
    pub fn list_table(&self, columns: ColumnSet, rows: Vec<Row>) -> Table {
        let index = self
            .request
            .show_index()
            .unwrap_or_else(|| self.shows_index(columns.has_index_column));
        let header = !columns.names.is_empty() && !self.request.no_headers;
        Table {
            kind: TableKind::List,
            columns: columns.columns(),
            header,
            index,
            rows,
            request: self.request.clone(),
            text: None,
            metadata: self.metadata.clone(),
            omitted: 0,
            frame: None,
        }
    }

    /// Rows for list items, growing `columns` with any record keys not yet
    /// seen. Streams call it once per batch, with `start` the index of the
    /// batch's first item.
    ///
    /// # Arguments
    ///
    /// * `values` - The list items.
    /// * `columns` - The columns so far; new keys are added at the end.
    /// * `start` - The index of `values[0]` in the whole list.
    ///
    /// # Returns
    ///
    /// One row per item, its cells ordered as `columns` is after the call.
    pub fn rows(&self, values: &[Value], columns: &mut ColumnSet, start: usize) -> Vec<Row> {
        self.rows_at(values, columns, start, 0)
    }

    /// A nested list or record as a table of its first `rows` items or
    /// fields, as Nested draws it inside its cell and a peek shows it. The
    /// rest are counted in its `omitted`, and only the items kept are
    /// formatted, so a long list costs no more than a short one.
    ///
    /// Make the formatter without metadata, as for any nested value, so no
    /// `table` flags apply and the values nested in it stay summaries.
    ///
    /// # Arguments
    ///
    /// * `value` - The nested value.
    /// * `rows` - The most items or fields to keep.
    ///
    /// # Returns
    ///
    /// `None` when the value is neither a list nor a record.
    pub fn preview(&self, value: &Value, rows: usize) -> Option<Table> {
        self.nested_table(value, 0, rows)
    }

    /// The first `limit` items or fields of a list or record as a table
    /// whose cells are `depth` levels of nesting deep, or `None` when the
    /// value is neither.
    fn nested_table(&self, value: &Value, depth: usize, limit: usize) -> Option<Table> {
        let (mut table, total) = match value {
            Value::List { vals, .. } => {
                let mut columns = ColumnSet::default();
                let kept = &vals[..limit.min(vals.len())];
                let rows = self.rows_at(kept, &mut columns, 0, depth);
                (self.list_table(columns, rows), vals.len())
            }
            Value::Record { val, .. } => {
                (self.record_table(val.iter().take(limit), depth), val.len())
            }
            _ => return None,
        };
        table.omitted = total - table.rows.len();
        Some(table)
    }

    /// [`Self::rows`] for cells `depth` levels of nesting deep. A list of
    /// [`PARALLEL_ROWS`] items or more is formatted on every core, and its
    /// rows keep the list's order.
    fn rows_at(
        &self,
        values: &[Value],
        columns: &mut ColumnSet,
        start: usize,
        depth: usize,
    ) -> Vec<Row> {
        for value in values {
            if let Value::Record { val, .. } = value {
                for key in val.columns() {
                    columns.insert(key);
                }
            }
        }
        let names = columns.names.as_slice();
        let first = self.request.first_index() + start;
        let row = |(offset, value): (usize, &Value)| self.row(value, names, first + offset, depth);
        let rows: Vec<Row> = if values.len() >= PARALLEL_ROWS {
            values
                .par_iter()
                .with_min_len(ROWS_PER_TASK)
                .enumerate()
                .map(row)
                .collect()
        } else {
            values.iter().enumerate().map(row).collect()
        };
        columns.count_kinds(&rows);
        rows
    }

    /// One list item's row, its cells ordered as `names`, numbered `number`
    /// unless the item has an `index` of its own.
    fn row(&self, value: &Value, names: &[String], number: usize, depth: usize) -> Row {
        let (index, cells) = match value {
            Value::Record { val, .. } if !names.is_empty() => {
                let index = val
                    .get("index")
                    .map(|index| index.to_expanded_string("", &self.config));
                let cells = names
                    .iter()
                    .map(|name| match val.get(name) {
                        Some(cell) => self.cell(cell, Some(name), depth),
                        None => self.missing(),
                    })
                    .collect();
                (index, cells)
            }
            other => {
                // Room for the columns later records may bring.
                let mut cells = Vec::with_capacity(names.len().max(1));
                cells.push(self.cell(other, None, depth));
                (None, cells)
            }
        };
        Row {
            index: Some(index.unwrap_or_else(|| number.to_string()).into()),
            cells,
        }
    }

    /// A record's fields: one row each, the key styled like a header.
    fn record_table<'v>(
        &self,
        fields: impl Iterator<Item = (&'v String, &'v Value)>,
        depth: usize,
    ) -> Table {
        let header_style = TextStyle {
            bold: true,
            ..self.named_style("header")
        };
        let rows = fields
            .map(|(key, value)| Row {
                index: None,
                cells: vec![
                    Cell {
                        text: key.clone().into(),
                        style: header_style,
                        kind: ValueKind::String,
                        ..Cell::default()
                    },
                    self.cell(value, Some(key), depth),
                ],
            })
            .collect();
        Table {
            kind: TableKind::Record,
            columns: vec![
                Column {
                    name: "key".into(),
                    align: Align::Left,
                },
                Column {
                    name: "value".into(),
                    align: Align::Left,
                },
            ],
            header: false,
            index: false,
            rows,
            request: self.request.clone(),
            text: None,
            metadata: self.metadata.clone(),
            omitted: 0,
            frame: None,
        }
    }

    /// One value's cell, `depth` levels of nesting deep. A nested list or
    /// record shows its summary, such as `[table 3 rows]`, and keeps the
    /// value so the UI can open it. Within `--expand`'s reach it is a table
    /// inside the cell instead, or one line with `--flatten`.
    fn cell(&self, value: &Value, column: Option<&str>, depth: usize) -> Cell {
        let nested = match value {
            Value::List { vals, .. } => !vals.is_empty(),
            Value::Record { val, .. } => !val.is_empty(),
            _ => false,
        };
        let expands = nested && depth < self.request.expand_depth();
        let flattened = match value {
            Value::List { vals, .. } if expands && self.request.flatten => self.flattened(vals),
            _ => None,
        };
        let expanded = if expands && flattened.is_none() {
            self.nested_table(value, depth + 1, usize::MAX)
                .map(Arc::new)
        } else {
            None
        };
        let text = if let Some(flattened) = flattened {
            flattened
        } else if nested {
            value.to_abbreviated_string(&self.config)
        } else {
            self.text(value)
        };
        let style = self.value_style(value, column);
        Cell {
            text: ansi::strip(clean_cell_text(text)).into(),
            style,
            align: None,
            nested: nested.then(|| Arc::new(value.clone())),
            expanded,
            kind: ValueKind::of(value),
            number: numeric(value),
        }
    }

    /// `--flatten`'s one line for a list of plain values, or `None` when an
    /// item is itself a list or record.
    fn flattened(&self, values: &[Value]) -> Option<String> {
        let separator = self.request.flatten_separator.as_deref().unwrap_or(" ");
        let mut line = String::new();
        for (position, value) in values.iter().enumerate() {
            if matches!(value, Value::List { .. } | Value::Record { .. }) {
                return None;
            }
            if position > 0 {
                line.push_str(separator);
            }
            line.push_str(&self.text(value));
        }
        Some(line)
    }

    /// A plain value's text: floats at `float_precision`, nothing empty.
    fn text(&self, value: &Value) -> String {
        match value {
            Value::Float { val, .. } if self.config.float_precision >= 0 => {
                let precision = usize::try_from(self.config.float_precision).unwrap_or(0);
                format!("{val:.precision$}")
            }
            Value::Nothing { .. } => String::new(),
            Value::Filesize { val, .. } => self.filesizes.format(*val).to_string(),
            Value::Date { val, .. } if self.config.datetime_format.table.is_none() => {
                age(*val).to_string()
            }
            _ => value.to_abbreviated_string(&self.config),
        }
    }

    /// The color of a value: `LS_COLORS` for a path in a path column, else
    /// `color_config` by type, with a closure's colors kept for values that
    /// repeat.
    fn value_style(&self, value: &Value, column: Option<&str>) -> TextStyle {
        if let (Some(column), Value::String { val, .. }) = (column, value)
            && let Some(style) = self.path_style(column, val)
        {
            return style;
        }
        self.closure_colors
            .style(value, &self.styles)
            .or_else(|| self.styles.style_primitive(value).color_style)
            .map(|style| TextStyle::from_nu(&style))
            .unwrap_or_default()
    }

    /// As `table` does: the file's own metadata, without following a link,
    /// and a path with no style keeps the default color.
    fn path_style(&self, column: &str, path: &str) -> Option<TextStyle> {
        let ls_colors = self.ls_colors.as_ref()?;
        if !self.path_columns.iter().any(|name| name == column) {
            return None;
        }
        let metadata = std::fs::symlink_metadata(self.cwd.join(path)).ok();
        Some(
            ls_colors
                .style_for_path_with_metadata(path, metadata.as_ref())
                .map(|style| TextStyle::from_nu(&style.to_nu_ansi_term_style()))
                .unwrap_or_default(),
        )
    }

    fn named_style(&self, name: &str) -> TextStyle {
        TextStyle::from_nu(
            &self
                .styles
                .compute(name, &Value::nothing(nu_protocol::Span::unknown())),
        )
    }

    /// A record in a list that lacks one of the list's columns.
    fn missing(&self) -> Cell {
        Cell {
            text: self.config.table.missing_value_symbol.clone().into(),
            style: self.named_style("empty"),
            align: Some(Align::Center),
            ..Cell::default()
        }
    }

    fn shows_index(&self, has_index_column: bool) -> bool {
        match self.config.table.index_mode {
            TableIndexMode::Always => true,
            TableIndexMode::Never => false,
            TableIndexMode::Auto => has_index_column,
        }
    }
}

/// How far `date` is from now, as [`HumanTime::from_now`] says it.
///
/// `from_now` reads the clock in the local time zone, which looks the zone
/// up each time, and threads formatting rows together wait on each other
/// for it. The span between two instants is the same in any zone, so this
/// reads the clock in UTC.
fn age(date: DateTime) -> HumanTime {
    match i64::try_from(date.nanos_since(DateTime::now_utc())) {
        Ok(nanos) => HumanTime::from_seconds((nanos as f64 / 1_000_000_000.0).round() as i64),
        // Centuries away, Nushell counts calendar years in the date's zone.
        Err(_) => HumanTime::from_now(date),
    }
}

/// Counts of a column's value kinds, to pick its alignment as `table` does.
#[derive(Clone, Copy, Debug, Default)]
struct Kinds {
    numbers: usize,
    other: usize,
}

impl Kinds {
    fn add(&mut self, kind: ValueKind) {
        match kind {
            ValueKind::Int | ValueKind::Float | ValueKind::Filesize | ValueKind::Duration => {
                self.numbers += 1;
            }
            ValueKind::Nothing => {}
            ValueKind::Date
            | ValueKind::String
            | ValueKind::Bool
            | ValueKind::List
            | ValueKind::Record
            | ValueKind::Other => self.other += 1,
        }
    }

    fn align(self) -> Align {
        if self.other == 0 && self.numbers > 0 {
            Align::Right
        } else {
            Align::Left
        }
    }
}

/// The columns of a list being built, possibly over several stream batches.
#[derive(Clone, Debug, Default)]
pub struct ColumnSet {
    names: Vec<String>,
    kinds: Vec<Kinds>,
    positions: HashMap<String, usize>,
    /// Kinds of the single unnamed column of a list of plain values.
    plain: Kinds,
    /// A record had an `index` key, which `index_mode: auto` shows as `#`.
    has_index_column: bool,
}

impl ColumnSet {
    fn insert(&mut self, name: &str) {
        if name == "index" {
            self.has_index_column = true;
            return;
        }
        if self.positions.contains_key(name) {
            return;
        }
        self.positions.insert(name.to_string(), self.names.len());
        self.names.push(name.to_string());
        self.kinds.push(Kinds::default());
    }

    /// Counts the kinds of `rows`' cells toward each column's alignment. A
    /// row of a plain value has one cell, which counts toward the first
    /// column, or the unnamed one when no record has been seen.
    fn count_kinds(&mut self, rows: &[Row]) {
        for row in rows {
            match self.kinds.as_mut_slice() {
                [] => {
                    if let Some(cell) = row.cells.first() {
                        self.plain.add(cell.kind);
                    }
                }
                kinds => {
                    for (kinds, cell) in kinds.iter_mut().zip(&row.cells) {
                        kinds.add(cell.kind);
                    }
                }
            }
        }
    }

    /// The model columns, with alignment from the values seen so far.
    pub fn columns(&self) -> Vec<Column> {
        if self.names.is_empty() {
            return vec![Column {
                name: "".into(),
                align: self.plain.align(),
            }];
        }
        self.names
            .iter()
            .zip(&self.kinds)
            .map(|(name, kinds)| Column {
                name: name.clone().into(),
                align: kinds.align(),
            })
            .collect()
    }

    /// How many named columns there are so far.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Whether no record key has been seen yet.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// A cell's text as `table` cleans it: carriage returns dropped, rather
/// than taken as a return to the start of the line, and each tab shown as
/// four spaces. Text with neither comes back untouched, without copying.
fn clean_cell_text(text: String) -> String {
    if !text.contains(['\r', '\t']) {
        return text;
    }
    text.replace('\r', "").replace('\t', "    ")
}

/// A hex dump of the first bytes of `bytes`, like `xxd`, with a note of the
/// length when it is cut short.
fn hex_dump(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let shown = &bytes[..bytes.len().min(BINARY_PREVIEW_BYTES)];
    let mut out = String::with_capacity(shown.len() * 4);
    for (row, chunk) in shown.chunks(16).enumerate() {
        let _ = write!(out, "{:08x}  ", row * 16);
        for index in 0..16 {
            match chunk.get(index) {
                Some(byte) => {
                    let _ = write!(out, "{byte:02x} ");
                }
                None => out.push_str("   "),
            }
            // A wider gap between the two halves of the row, as `xxd -g1`.
            if index == 7 {
                out.push(' ');
            }
        }
        out.push(' ');
        out.extend(chunk.iter().map(|&byte| {
            if byte.is_ascii_graphic() || byte == b' ' {
                char::from(byte)
            } else {
                '.'
            }
        }));
        out.push('\n');
    }
    if bytes.len() > shown.len() {
        let _ = write!(out, "… {} bytes in all", bytes.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use nu_protocol::{Span, record};

    use super::*;
    use crate::model::Body;

    fn with_formatter<T>(test: impl FnOnce(&Formatter) -> T) -> T {
        let engine_state = nu_cmd_lang::create_default_context();
        let stack = Stack::new();
        let formatter = Formatter::new(&engine_state, &stack, None);
        test(&formatter)
    }

    /// Runs `test` with a formatter for a value `table` drew with `request`.
    fn with_request<T>(request: TableRequest, test: impl FnOnce(&Formatter) -> T) -> T {
        let engine_state = nu_cmd_lang::create_default_context();
        let stack = Stack::new();
        let mut metadata = PipelineMetadata::default();
        metadata.custom.insert(
            TableRequest::METADATA_KEY,
            nu_protocol::IntoValue::into_value(request, Span::test_data()),
        );
        let formatter = Formatter::new(&engine_state, &stack, Some(&metadata));
        test(&formatter)
    }

    /// `[[a]; [{x: [[p]; [1]]}]]`: a record holding a list of records.
    fn twice_nested() -> Value {
        Value::test_list(vec![Value::test_record(record! {
            "a" => Value::test_record(record! {
                "x" => Value::test_list(vec![Value::test_record(record! {
                    "p" => Value::test_int(1),
                })]),
            }),
        })])
    }

    #[test]
    fn a_closure_color_kept_for_a_repeated_value_is_the_closures_own() {
        use nu_engine::eval_block;
        use nu_protocol::PipelineData;
        use nu_protocol::debugger::WithoutDebug;
        use nu_protocol::engine::StateWorkingSet;

        let mut engine_state = nu_cmd_lang::create_default_context();
        let mut stack = Stack::new();
        let source = "$env.config.color_config.string = \
            {|| if $in == 'warm' { 'red' } else { 'blue' } }";
        let mut working_set = StateWorkingSet::new(&engine_state);
        let block = nu_parser::parse(&mut working_set, None, source.as_bytes(), false);
        engine_state
            .merge_delta(working_set.render())
            .expect("the color merges");
        eval_block::<WithoutDebug>(&engine_state, &mut stack, &block, PipelineData::empty())
            .expect("the color is set");
        let formatter = Formatter::new(&engine_state, &stack, None);
        let style = |text: &str| formatter.value_style(&Value::test_string(text), None);

        let (warm, cool, warm_again) = (style("warm"), style("cool"), style("warm"));

        assert_eq!(warm, TextStyle::from_nu(&nu_ansi_term::Color::Red.normal()));
        assert_eq!(
            cool,
            TextStyle::from_nu(&nu_ansi_term::Color::Blue.normal())
        );
        assert_eq!(warm_again, warm);
    }

    fn table_of(body: Option<Body>) -> Table {
        match body {
            Some(Body::Table(table)) => table,
            other => panic!("expected a table, got {other:?}"),
        }
    }

    #[test]
    fn a_markdown_string_shows_as_markdown() {
        let engine_state = nu_cmd_lang::create_default_context();
        let stack = Stack::new();
        let metadata = PipelineMetadata {
            content_type: Some("text/markdown".into()),
            ..PipelineMetadata::default()
        };
        let formatter = Formatter::new(&engine_state, &stack, Some(&metadata));

        let text = formatter.result(&Value::test_string("# Title"));
        let number = formatter.result(&Value::test_int(1));
        let nested = formatter.body(&Value::test_string("# Title"));

        assert!(matches!(text, Some(Body::Markdown(_))));
        assert!(matches!(number, Some(Body::Text(_))), "only strings");
        assert!(
            matches!(nested, Some(Body::Text(_))),
            "body leaves it as text"
        );
    }

    #[test]
    fn expand_draws_every_nested_level_inside_its_cell() {
        let request = TableRequest {
            expand: true,
            ..TableRequest::default()
        };

        let table = table_of(with_request(request, |formatter| {
            formatter.body(&twice_nested())
        }));

        let record = table.expanded(0, 1).expect("`a` drawn inside its cell");
        assert_eq!(record.kind, TableKind::Record);
        let list = record.expanded(0, 1).expect("`x` drawn inside its cell");
        assert_eq!(list.header_texts(), vec!["#", "p"]);
    }

    #[test]
    fn expand_deep_stops_at_its_depth() {
        let request = TableRequest {
            expand: true,
            expand_deep: Some(1),
            ..TableRequest::default()
        };

        let table = table_of(with_request(request, |formatter| {
            formatter.body(&twice_nested())
        }));

        let record = table.expanded(0, 1).expect("the first level opens");
        assert!(record.expanded(0, 1).is_none());
        assert_eq!(record.display_text(0, 1), "[table 1 row]");
    }

    #[test]
    fn flatten_puts_a_plain_list_on_one_line() {
        let value = Value::test_list(vec![Value::test_record(record! {
            "a" => Value::test_list(vec![Value::test_int(1), Value::test_int(2)]),
        })]);
        let request = TableRequest {
            expand: true,
            flatten: true,
            flatten_separator: Some(", ".into()),
            ..TableRequest::default()
        };

        let table = table_of(with_request(request, |formatter| formatter.body(&value)));

        assert_eq!(table.display_text(0, 1), "1, 2");
        assert!(table.expanded(0, 1).is_none());
    }

    #[test]
    fn index_and_headers_follow_the_flags() {
        let value = Value::test_list(vec![
            Value::test_record(record! { "a" => Value::test_int(1) }),
            Value::test_record(record! { "a" => Value::test_int(2) }),
        ]);
        let numbered = TableRequest {
            index: Some(Value::test_int(5)),
            no_headers: true,
            ..TableRequest::default()
        };
        let hidden = TableRequest {
            index: Some(Value::test_bool(false)),
            ..TableRequest::default()
        };

        let numbered = table_of(with_request(numbered, |formatter| formatter.body(&value)));
        let hidden = table_of(with_request(hidden, |formatter| formatter.body(&value)));

        assert!(!numbered.header);
        assert_eq!(numbered.display_text(1, 0), "6");
        assert!(!hidden.index);
    }

    #[test]
    fn without_expand_nested_values_stay_summaries() {
        let table = table_of(with_formatter(|formatter| formatter.body(&twice_nested())));

        assert!(table.expanded(0, 1).is_none());
        assert!(!table.has_tall_rows());
    }

    #[test]
    fn list_of_records_is_a_table_with_header_and_index() {
        let value = Value::test_list(vec![
            Value::test_record(
                record! { "name" => Value::test_string("a"), "size" => Value::test_int(1) },
            ),
            Value::test_record(record! { "name" => Value::test_string("b") }),
        ]);

        let body = with_formatter(|formatter| formatter.body(&value));

        let Some(Body::Table(table)) = body else {
            panic!("expected a table, got {body:?}");
        };
        assert_eq!(table.header_texts(), vec!["#", "name", "size"]);
        assert_eq!(table.display_text(1, 0), "1");
        assert_eq!(table.display_align(2), Align::Right);
        // The second record lacks `size`, which shows the missing symbol.
        assert_eq!(table.rows[1].cells[1].align, Some(Align::Center));
    }

    #[test]
    fn nested_values_show_their_summary_and_keep_the_value() {
        let value = Value::test_record(record! {
            "tags" => Value::test_list(vec![Value::test_string("x"), Value::test_string("y")]),
        });

        let body = with_formatter(|formatter| formatter.body(&value));

        let Some(Body::Table(table)) = body else {
            panic!("expected a table, got {body:?}");
        };
        assert_eq!(table.kind, TableKind::Record);
        assert_eq!(table.rows[0].cells[1].text.as_ref(), "[list 2 items]");
        assert!(table.rows[0].cells[1].nested.is_some());
    }

    #[test]
    fn a_preview_keeps_the_first_items_and_counts_the_rest() {
        let list = Value::test_list(
            (0..25)
                .map(|n| Value::test_record(record! { "n" => Value::test_int(n) }))
                .collect(),
        );
        let fields = Value::test_record(record! {
            "a" => Value::test_int(1),
            "b" => Value::test_int(2),
            "c" => Value::test_int(3),
        });

        let (list, fields) = with_formatter(|formatter| {
            (formatter.preview(&list, 10), formatter.preview(&fields, 2))
        });

        let list = list.expect("a list previews");
        assert_eq!(list.rows.len(), 10);
        assert_eq!(list.display_text(9, 1), "9");
        assert_eq!(list.omitted_line().as_deref(), Some("15 more rows"));
        let fields = fields.expect("a record previews");
        assert_eq!(fields.kind, TableKind::Record);
        assert_eq!(fields.display_text(1, 0), "b");
        assert_eq!(fields.omitted_line().as_deref(), Some("1 more field"));
    }

    #[test]
    fn a_preview_opens_one_level_and_only_lists_and_records() {
        let (preview, plain, short) = with_formatter(|formatter| {
            (
                formatter.preview(&twice_nested(), 10),
                formatter.preview(&Value::test_int(1), 10),
                formatter.preview(&Value::test_list(vec![Value::test_int(1)]), 10),
            )
        });

        let preview = preview.expect("a list previews");
        assert_eq!(preview.display_text(0, 1), "{record 1 field}");
        assert!(preview.expanded(0, 1).is_none());
        assert!(
            preview
                .display_cell(0, 1)
                .is_some_and(|cell| cell.nested.is_some())
        );
        assert_eq!(preview.omitted_line(), None);
        assert!(plain.is_none());
        assert_eq!(short.map(|short| short.rows.len()), Some(1));
    }

    #[test]
    fn cells_drop_carriage_returns_and_widen_tabs_as_table_does() {
        let value = Value::test_record(record! {
            "a" => Value::test_string("ab\rc\r\nd\te"),
        });

        let table = table_of(with_formatter(|formatter| formatter.body(&value)));

        assert_eq!(table.display_text(0, 1), "abc\nd    e");
    }

    #[test]
    fn plain_values_and_empties() {
        with_formatter(|formatter| {
            assert!(formatter.body(&Value::nothing(Span::test_data())).is_none());
            assert!(matches!(
                formatter.body(&Value::test_list(vec![])),
                Some(Body::Note(note)) if note.as_ref() == "empty list"
            ));
            let Some(Body::Text(lines)) = formatter.body(&Value::test_int(42)) else {
                panic!("expected text");
            };
            assert_eq!(crate::model::plain_text(&lines), "42");
        });
    }

    #[test]
    fn streamed_batches_grow_the_columns() {
        with_formatter(|formatter| {
            let mut columns = ColumnSet::default();
            let first = formatter.rows(
                &[Value::test_record(record! { "a" => Value::test_int(1) })],
                &mut columns,
                0,
            );
            let second = formatter.rows(
                &[Value::test_record(record! { "b" => Value::test_int(2) })],
                &mut columns,
                1,
            );

            assert_eq!(columns.len(), 2);
            assert_eq!(first[0].cells.len(), 1);
            assert_eq!(second[0].cells.len(), 2);
            assert_eq!(second[0].index.as_deref(), Some("1"));
        });
    }

    #[test]
    fn a_long_list_keeps_its_order_numbers_and_alignment_across_threads() {
        with_formatter(|formatter| {
            let count = PARALLEL_ROWS * 4;
            let mut values: Vec<Value> = (0..count)
                .map(|n| Value::test_record(record! { "n" => Value::test_int(n as i64) }))
                .collect();
            values.push(Value::test_record(
                record! { "word" => Value::test_string("x") },
            ));
            values.push(Value::test_int(7));
            let mut columns = ColumnSet::default();

            let rows = formatter.rows(&values, &mut columns, 10);

            assert_eq!(rows.len(), count + 2);
            for (number, row) in rows.iter().enumerate().take(count) {
                assert_eq!(
                    row.index.as_deref(),
                    Some((number + 10).to_string().as_str())
                );
                assert_eq!(row.cells[0].text.as_ref(), number.to_string());
            }
            // A missing cell doesn't count against a column of numbers, and
            // a plain value counts toward the first column.
            let aligns: Vec<Align> = columns
                .columns()
                .iter()
                .map(|column| column.align)
                .collect();
            assert_eq!(aligns, [Align::Right, Align::Left]);
            assert_eq!(rows[count].cells[1].text.as_ref(), "x");
            assert_eq!(rows[count + 1].cells[0].text.as_ref(), "7");
        });
    }

    #[test]
    fn filesizes_and_dates_read_as_nushell_writes_them() {
        with_formatter(|formatter| {
            for bytes in [0, 999, 1_500, 1_500_000, -4_096, i64::MAX] {
                let size = Value::test_filesize(bytes);
                assert_eq!(
                    formatter.text(&size),
                    size.to_abbreviated_string(&formatter.config)
                );
            }
            let now = DateTime::now_utc();
            let hours = |count: i64| {
                DateTime::from_unix_seconds(
                    now.unix_nanos() as i64 / 1_000_000_000 + count * 3600,
                    0,
                    now.offset(),
                )
                .expect("a date in range")
            };
            for date in [hours(-3), hours(50), hours(-24 * 400)] {
                assert_eq!(age(date), HumanTime::from_now(date));
            }
            let medieval = DateTime::parse_rfc3339("1450-06-01T00:00:00Z").expect("a valid date");
            assert_eq!(age(medieval), HumanTime::from_now(medieval));
        });
    }

    #[test]
    fn hex_dump_matches_xxd_layout() {
        let dump = hex_dump(b"ABC");

        assert!(dump.starts_with("00000000  41 42 43    "));
        assert!(dump.trim_end().ends_with("ABC"));
    }
}
