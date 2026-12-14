//! What an Entry's output is made of, before anything is measured or painted.
//!
//! The engine turns nushell values into these types; the UI only paints them.
//! Every type here also knows its plain text, which is what copying yields.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::SharedString;
use nu_protocol::{FromValue, IntoValue, PipelineMetadata, Value};

use crate::frame::Frame;

/// One submitted pipeline in the transcript.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(pub u64);

/// One output block inside an Entry, unique across the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u64);

/// A color as nushell or a program names it. The UI turns `Ansi` indexes into
/// its theme's palette, so the 16 basic colors follow light and dark mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// The theme's text color, where a program asked for its terminal's
    /// default foreground in the background slot (reverse video).
    Foreground,
    /// The theme's surface color, where a program asked for its terminal's
    /// default background in the text slot (reverse video).
    Background,
    /// The theme's soft accent, behind text jake marks, such as the code a
    /// Cell Origin points at.
    Mark,
    /// One of the 16 basic ANSI colors, 0 to 15.
    Ansi(u8),
    /// An exact color, from the 256-color table or true color.
    Rgb(u8, u8, u8),
}

impl Paint {
    /// Converts a `nu_ansi_term` color, or `None` for its `Default`.
    pub fn from_nu(color: nu_ansi_term::Color) -> Option<Self> {
        use nu_ansi_term::Color as C;
        Some(match color {
            C::Black => Self::Ansi(0),
            C::Red => Self::Ansi(1),
            C::Green => Self::Ansi(2),
            C::Yellow => Self::Ansi(3),
            C::Blue => Self::Ansi(4),
            C::Purple | C::Magenta => Self::Ansi(5),
            C::Cyan => Self::Ansi(6),
            C::White => Self::Ansi(7),
            C::DarkGray => Self::Ansi(8),
            C::LightRed => Self::Ansi(9),
            C::LightGreen => Self::Ansi(10),
            C::LightYellow => Self::Ansi(11),
            C::LightBlue => Self::Ansi(12),
            C::LightPurple | C::LightMagenta => Self::Ansi(13),
            C::LightCyan => Self::Ansi(14),
            C::LightGray => Self::Ansi(15),
            C::Fixed(index) => Self::fixed(index),
            C::Rgb(r, g, b) => Self::Rgb(r, g, b),
            C::Default => return None,
        })
    }

    /// Converts a terminal program's color for the slot it sits in, or
    /// `None` for that slot's default.
    fn from_terminal(color: jake_term::Color, text_slot: bool) -> Option<Self> {
        use jake_term::Color as C;
        match color {
            C::Default => None,
            C::DefaultInverse if text_slot => Some(Self::Background),
            C::DefaultInverse => Some(Self::Foreground),
            C::Ansi(index) => Some(Self::Ansi(index)),
            C::Rgb(r, g, b) => Some(Self::Rgb(r, g, b)),
        }
    }

    /// The color at `index` in the xterm 256-color table.
    pub fn fixed(index: u8) -> Self {
        match index {
            0..=15 => Self::Ansi(index),
            16..=231 => {
                // A 6x6x6 cube: each axis steps through these six levels.
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let cube = index - 16;
                Self::Rgb(
                    LEVELS[usize::from(cube / 36)],
                    LEVELS[usize::from(cube / 6 % 6)],
                    LEVELS[usize::from(cube % 6)],
                )
            }
            232..=255 => {
                let level = 8 + (index - 232) * 10;
                Self::Rgb(level, level, level)
            }
        }
    }
}

/// How a run of text is drawn. `None` colors mean the surrounding default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextStyle {
    /// Text color.
    pub fg: Option<Paint>,
    /// Highlight behind the text.
    pub bg: Option<Paint>,
    /// Bold weight.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
    /// Underlined.
    pub underline: bool,
    /// Faint.
    pub dimmed: bool,
    /// Struck through.
    pub strikethrough: bool,
}

impl TextStyle {
    /// Converts a `nu_ansi_term` style, as nushell's `StyleComputer` returns.
    pub fn from_nu(style: &nu_ansi_term::Style) -> Self {
        let (fg, bg) = if style.is_reverse {
            (style.background, style.foreground)
        } else {
            (style.foreground, style.background)
        };
        Self {
            fg: fg.and_then(Paint::from_nu),
            bg: bg.and_then(Paint::from_nu),
            bold: style.is_bold,
            italic: style.is_italic,
            underline: style.is_underline,
            dimmed: style.is_dimmed,
            strikethrough: style.is_strikethrough,
        }
    }
}

impl From<jake_term::Style> for TextStyle {
    fn from(style: jake_term::Style) -> Self {
        Self {
            fg: Paint::from_terminal(style.fg, true),
            bg: Paint::from_terminal(style.bg, false),
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
            dimmed: style.dim,
            strikethrough: style.strikethrough,
        }
    }
}

/// A styled run of text on one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    /// The text, without escapes or newlines.
    pub text: SharedString,
    /// How it is drawn.
    pub style: TextStyle,
}

/// One line of styled text.
pub type Line = Vec<Span>;

/// The plain text of styled lines, one line per line.
pub fn plain_text(lines: &[Line]) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        for span in line {
            out.push_str(&span.text);
        }
    }
    out
}

/// Which side of its column a cell's text sits on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    /// Text and mixed columns.
    #[default]
    Left,
    /// Number, filesize and duration columns, as `table` aligns them.
    Right,
    /// `missing_value_symbol`, which `table` centers.
    Center,
}

/// What kind of value a cell holds, for charts and column profiles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ValueKind {
    /// `int`.
    Int,
    /// `float`.
    Float,
    /// `filesize`.
    Filesize,
    /// `duration`.
    Duration,
    /// `datetime`.
    Date,
    /// `string`, and text such as globs.
    String,
    /// `bool`.
    Bool,
    /// `nothing`, or a column a record lacks.
    #[default]
    Nothing,
    /// A list.
    List,
    /// A record.
    Record,
    /// Anything else, such as binary or a closure.
    Other,
}

impl ValueKind {
    /// Every kind, in declaration order.
    pub const ALL: [Self; 11] = [
        Self::Int,
        Self::Float,
        Self::Filesize,
        Self::Duration,
        Self::Date,
        Self::String,
        Self::Bool,
        Self::Nothing,
        Self::List,
        Self::Record,
        Self::Other,
    ];

    /// Whether values of this kind sit on a number line.
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::Int | Self::Float | Self::Filesize | Self::Duration | Self::Date
        )
    }

    /// The kind of `value`.
    pub fn of(value: &Value) -> Self {
        match value {
            Value::Int { .. } => Self::Int,
            Value::Float { .. } => Self::Float,
            Value::Filesize { .. } => Self::Filesize,
            Value::Duration { .. } => Self::Duration,
            Value::Date { .. } => Self::Date,
            Value::String { .. } | Value::Glob { .. } => Self::String,
            Value::Bool { .. } => Self::Bool,
            Value::Nothing { .. } => Self::Nothing,
            Value::List { .. } => Self::List,
            Value::Record { .. } => Self::Record,
            Value::Range { .. }
            | Value::Closure { .. }
            | Value::Error { .. }
            | Value::Binary { .. }
            | Value::CellPath { .. }
            | Value::Custom { .. } => Self::Other,
        }
    }

    /// Its name, as `describe` says it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Filesize => "filesize",
            Self::Duration => "duration",
            Self::Date => "datetime",
            Self::String => "string",
            Self::Bool => "bool",
            Self::Nothing => "nothing",
            Self::List => "list",
            Self::Record => "record",
            Self::Other => "other",
        }
    }
}

/// Where a value sits on a number line, for charts: numbers as they are,
/// sizes in bytes, durations in nanoseconds and dates in seconds since 1970
/// by their own clock, so an axis reads the times the table shows whatever
/// their offsets. `None` for values with no such place.
pub fn numeric(value: &Value) -> Option<f64> {
    // `as f64` rounds integers past 2^53, which no chart can tell apart.
    match value {
        Value::Int { val, .. } => Some(*val as f64),
        Value::Float { val, .. } => Some(*val),
        Value::Filesize { val, .. } => Some(val.get() as f64),
        Value::Duration { val, .. } => Some(*val as f64),
        Value::Date { val, .. } => nu_protocol::jiff::tz::Offset::UTC
            .to_timestamp(val.to_civil())
            .ok()
            .map(|wall_clock| wall_clock.as_nanosecond() as f64 / 1e9),
        Value::Bool { .. }
        | Value::String { .. }
        | Value::Glob { .. }
        | Value::Range { .. }
        | Value::Record { .. }
        | Value::List { .. }
        | Value::Closure { .. }
        | Value::Error { .. }
        | Value::Binary { .. }
        | Value::CellPath { .. }
        | Value::Custom { .. }
        | Value::Nothing { .. } => None,
    }
}

/// One table cell.
#[derive(Clone, Debug, Default)]
pub struct Cell {
    /// What `table` would print for the value, without escapes.
    pub text: SharedString,
    /// Its color from `color_config` or `LS_COLORS`.
    pub style: TextStyle,
    /// Where it sits in its column; `None` takes the column's alignment.
    pub align: Option<Align>,
    /// A nested list or record, which the UI can open as its own Block.
    pub nested: Option<Arc<Value>>,
    /// The nested value as a table drawn inside the cell, when `--expand`
    /// reached it.
    pub expanded: Option<Arc<Table>>,
    /// What kind of value it holds.
    pub kind: ValueKind,
    /// The value on a number line, for charts; see [`numeric`].
    pub number: Option<f64>,
}

impl Cell {
    /// How many lines its text takes, as `table` prints it.
    pub fn line_count(&self) -> usize {
        // Counting bytes is exact: `\n` is one byte in UTF-8 and never part
        // of a longer character.
        1 + self.text.bytes().filter(|byte| *byte == b'\n').count()
    }
}

/// A table column.
#[derive(Clone, Debug)]
pub struct Column {
    /// The header text. Empty for a list of plain values.
    pub name: SharedString,
    /// How its cells line up.
    pub align: Align,
}

/// One row: the `#` text and one cell per column.
#[derive(Clone, Debug)]
pub struct Row {
    /// The index column's text, when the table shows one.
    pub index: Option<SharedString>,
    /// One cell per column; a short row means the rest are empty.
    pub cells: Vec<Cell>,
}

impl Row {
    /// Whether the row is taller than one line: a cell holds a table drawn
    /// inside it, or text over several lines.
    pub fn is_tall(&self) -> bool {
        self.cells
            .iter()
            .any(|cell| cell.expanded.is_some() || cell.text.contains('\n'))
    }
}

/// What kind of value a table shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    /// A list: rows of records, or of plain values.
    List,
    /// A record: one row per field, keys in the first column.
    Record,
}

/// The flags of a `table` call whose output reaches the screen. They travel
/// with the value, so both the Drawn and the Text view of its Block honor
/// them. Each field is named after its flag.
#[derive(Clone, Debug, Default, PartialEq, FromValue, IntoValue)]
pub struct TableRequest {
    /// `--theme`: a `table.mode` name. Only Text shows it.
    pub theme: Option<String>,
    /// `--index`: `true` or `false` shows or hides the index column; a
    /// number shows it, counting from that number.
    pub index: Option<Value>,
    /// `--width`: the text's width in columns. Only Text uses it.
    pub width: Option<i64>,
    /// `--no-headers`.
    pub no_headers: bool,
    /// `--expand`: nested lists and records drawn inside their cells.
    pub expand: bool,
    /// `--expand-deep`: how many levels `--expand` opens; every level when
    /// `None`.
    pub expand_deep: Option<i64>,
    /// `--flatten`: a nested list of plain values shown as one line.
    pub flatten: bool,
    /// `--flatten-separator`: what goes between flattened items; a space
    /// when `None`.
    pub flatten_separator: Option<String>,
    /// `--collapse`. Only Text shows it; Drawn expands instead.
    pub collapse: bool,
    /// `--abbreviated`: the rows kept at each end.
    pub abbreviated: Option<i64>,
    /// `--icons`. Only Text shows them.
    pub icons: bool,
}

impl TableRequest {
    /// The key of `PipelineMetadata::custom` that carries a request.
    pub const METADATA_KEY: &'static str = "jake_table";

    /// The request that came with a value, or the default when none did.
    pub fn from_metadata(metadata: Option<&PipelineMetadata>) -> Self {
        metadata
            .and_then(|metadata| metadata.custom.get(Self::METADATA_KEY))
            .and_then(|value| Self::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    /// Whether it asks for something only the Text view can show, so its
    /// Block opens as Text whatever the default.
    pub fn text_only(&self) -> bool {
        self.theme.is_some() || self.width.is_some() || self.collapse || self.icons
    }

    /// How many levels of nested values Drawn opens inside their cells.
    pub fn expand_depth(&self) -> usize {
        if !(self.expand || self.collapse) {
            return 0;
        }
        self.expand_deep
            .map_or(usize::MAX, |deep| usize::try_from(deep).unwrap_or(0))
    }

    /// `Some(show)` when `--index` decides the index column, else `None`
    /// for `table.index_mode` to decide.
    pub fn show_index(&self) -> Option<bool> {
        match self.index.as_ref()? {
            Value::Bool { val, .. } => Some(*val),
            Value::Int { .. } => Some(true),
            _ => None,
        }
    }

    /// The number of the first row: `--index N`, else 0.
    pub fn first_index(&self) -> usize {
        match self.index {
            Some(Value::Int { val, .. }) => usize::try_from(val).unwrap_or(0),
            _ => 0,
        }
    }

    /// `--abbreviated`, as a row count.
    pub fn abbreviated(&self) -> Option<usize> {
        self.abbreviated
            .map(|keep| usize::try_from(keep).unwrap_or(0))
    }
}

/// What an `explore` call asks of the explorer, beyond the `table` flags
/// its other flags become. Each field is named after its flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, FromValue, IntoValue)]
pub struct ExploreRequest {
    /// `--tail`: start at the last row.
    pub tail: bool,
}

impl ExploreRequest {
    /// The key of `PipelineMetadata::custom` that carries a request.
    pub const METADATA_KEY: &'static str = "jake_explore";

    /// The request that came with a value, if `explore` sent it.
    pub fn from_metadata(metadata: Option<&PipelineMetadata>) -> Option<Self> {
        metadata?
            .custom
            .get(Self::METADATA_KEY)
            .and_then(|value| Self::from_value(value.clone()).ok())
    }
}

/// A table, as `table` lays one out.
#[derive(Clone, Debug)]
pub struct Table {
    /// List or record.
    pub kind: TableKind,
    /// The columns; for a record, key and value.
    pub columns: Vec<Column>,
    /// Whether a header row is drawn.
    pub header: bool,
    /// Whether rows carry an index.
    pub index: bool,
    /// The rows.
    pub rows: Vec<Row>,
    /// The `table` flags it came with, shared so a table clones cheaply.
    pub request: Arc<TableRequest>,
    /// The same value as `table` prints it, when its Block opens as Text.
    pub text: Option<Vec<Line>>,
    /// The pipeline metadata the value came with, which `table` reads to
    /// color paths, as for `ls`.
    pub metadata: Option<Arc<PipelineMetadata>>,
    /// Items or fields of its value left out after the last row, which a
    /// table drawn inside a cell shows as an "N more" line.
    pub omitted: usize,
    /// The polars frame its rows come from: a dataframe's first rows, or a
    /// lazyframe's plan.
    pub frame: Option<Arc<Frame>>,
}

/// One step of a cell path, from the value a table draws to one of its
/// cells.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PathStep {
    /// A list item, by position.
    Row(usize),
    /// A record field, by name.
    Field(String),
}

impl Table {
    /// The table with only its first `count` rows, which clones no more
    /// rows than it keeps.
    ///
    /// # Arguments
    ///
    /// * `count` - How many rows to keep; more than there are keeps all.
    pub fn head(&self, count: usize) -> Self {
        Self {
            kind: self.kind,
            columns: self.columns.clone(),
            header: self.header,
            index: self.index,
            rows: self.rows[..count.min(self.rows.len())].to_vec(),
            request: self.request.clone(),
            // The text is of every row, which the head no longer shows.
            text: None,
            metadata: self.metadata.clone(),
            omitted: self.omitted,
            frame: self.frame.clone(),
        }
    }

    /// The line under a table cut short, such as `12 more rows`, or `None`
    /// when nothing was left out.
    pub fn omitted_line(&self) -> Option<String> {
        let (one, many) = match self.kind {
            TableKind::List => ("row", "rows"),
            TableKind::Record => ("field", "fields"),
        };
        match self.omitted {
            0 => None,
            1 => Some(format!("1 more {one}")),
            omitted => Some(format!("{omitted} more {many}")),
        }
    }

    /// The step from this table's value to the value in a cell, such as
    /// `[3].files` in a list, `[3]` in a list of plain values or `.name`
    /// in a record.
    ///
    /// # Arguments
    ///
    /// * `row` - The data row.
    /// * `column` - The data column, not counting the index.
    pub fn cell_step(&self, row: usize, column: usize) -> String {
        match self.kind {
            TableKind::List => match self.columns.get(column).map(|c| c.name.as_ref()) {
                None | Some("") => format!("[{row}]"),
                Some(name) => format!("[{row}].{name}"),
            },
            TableKind::Record => {
                let key = self
                    .rows
                    .get(row)
                    .and_then(|r| r.cells.first())
                    .map_or("", |cell| cell.text.as_ref());
                format!(".{key}")
            }
        }
    }

    /// The number of columns, counting the index.
    pub fn column_count(&self) -> usize {
        self.columns.len() + usize::from(self.index)
    }

    /// The header texts, with `#` first when there is an index.
    pub fn header_texts(&self) -> Vec<&str> {
        let mut texts = Vec::with_capacity(self.column_count());
        if self.index {
            texts.push("#");
        }
        texts.extend(self.columns.iter().map(|column| column.name.as_ref()));
        texts
    }

    /// The value under a cell, and the cell path that reaches it from the
    /// value this table draws. The index column, and the only column of a
    /// list of plain values, stand for the whole item.
    ///
    /// # Arguments
    ///
    /// * `value` - The value this table draws.
    /// * `row` - A data row; an abbreviated table skips some when drawn.
    /// * `column` - A display column, counting the index.
    ///
    /// # Returns
    ///
    /// `None` for an empty cell, such as a column a row lacks, or when the
    /// value isn't the list or record the table was drawn from.
    pub fn cell_value<'v>(
        &self,
        value: &'v Value,
        row: usize,
        column: usize,
    ) -> Option<(Vec<PathStep>, &'v Value)> {
        match (self.kind, value) {
            (TableKind::List, Value::List { vals, .. }) => {
                let item = vals.get(row)?;
                let name = column
                    .checked_sub(usize::from(self.index))
                    .and_then(|column| self.columns.get(column))
                    .map_or("", |column| column.name.as_ref());
                if name.is_empty() {
                    return Some((vec![PathStep::Row(row)], item));
                }
                match item {
                    Value::Record { val, .. } => val.get(name).map(|cell| {
                        (
                            vec![PathStep::Row(row), PathStep::Field(name.to_string())],
                            cell,
                        )
                    }),
                    _ => None,
                }
            }
            (TableKind::Record, Value::Record { val, .. }) => val
                .iter()
                .nth(row)
                .map(|(key, cell)| (vec![PathStep::Field(key.clone())], cell)),
            (TableKind::List | TableKind::Record, _) => None,
        }
    }

    /// A cell's text by display column, counting the index as column 0
    /// when there is one.
    pub fn display_text(&self, row: usize, column: usize) -> &str {
        let Some(row) = self.rows.get(row) else {
            return "";
        };
        match (self.index, column) {
            (true, 0) => row.index.as_deref().unwrap_or(""),
            (true, column) => row.cells.get(column - 1).map_or("", |cell| &cell.text),
            (false, column) => row.cells.get(column).map_or("", |cell| &cell.text),
        }
    }

    /// The cell at a display column, or `None` for the index column or
    /// past the row's end.
    pub fn display_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        let column = column.checked_sub(usize::from(self.index))?;
        self.rows.get(row)?.cells.get(column)
    }

    /// How many of a column's cells hold each kind of value, most first,
    /// leaving out empty ones.
    ///
    /// # Arguments
    ///
    /// * `column` - A data column, not counting the index.
    pub fn kind_counts(&self, column: usize) -> Vec<(ValueKind, usize)> {
        let mut counts = [0usize; ValueKind::ALL.len()];
        for cell in self.rows.iter().filter_map(|row| row.cells.get(column)) {
            // A fieldless enum's `as usize` is its place in the declaration,
            // which `ValueKind::ALL` follows.
            counts[cell.kind as usize] += 1;
        }
        let mut kinds: Vec<(ValueKind, usize)> = ValueKind::ALL
            .into_iter()
            .zip(counts)
            .filter(|&(kind, count)| count > 0 && kind != ValueKind::Nothing)
            .collect();
        // A stable sort keeps kinds with equal counts in declaration order.
        kinds.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        kinds
    }

    /// The table drawn inside a cell, when `--expand` reached it.
    pub fn expanded(&self, row: usize, column: usize) -> Option<&Table> {
        self.display_cell(row, column)?.expanded.as_deref()
    }

    /// Whether any row is taller than one line, so rows differ in height.
    pub fn has_tall_rows(&self) -> bool {
        self.rows.iter().any(Row::is_tall)
    }

    /// The alignment of a display column.
    pub fn display_align(&self, column: usize) -> Align {
        match column.checked_sub(usize::from(self.index)) {
            None => Align::Right,
            Some(column) => self.columns.get(column).map_or(Align::Left, |c| c.align),
        }
    }
}

/// A rectangular range of table cells, inclusive, in display columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRange {
    /// First row.
    pub top: usize,
    /// Last row.
    pub bottom: usize,
    /// First display column.
    pub left: usize,
    /// Last display column.
    pub right: usize,
}

impl CellRange {
    /// The range spanned by two corner cells, given as `(row, column)`.
    pub fn spanning(a: (usize, usize), b: (usize, usize)) -> Self {
        Self {
            top: a.0.min(b.0),
            bottom: a.0.max(b.0),
            left: a.1.min(b.1),
            right: a.1.max(b.1),
        }
    }

    /// Whether the range holds the cell.
    pub fn contains(&self, row: usize, column: usize) -> bool {
        (self.top..=self.bottom).contains(&row) && (self.left..=self.right).contains(&column)
    }
}

/// One row of a terminal program's screen as a styled line.
///
/// # Arguments
///
/// * `row` - The row.
///
/// # Returns
///
/// The line, one span per run of equal style.
pub fn terminal_row(row: &jake_term::Line) -> Line {
    row.spans
        .iter()
        .map(|span| Span {
            text: span.text.clone().into(),
            style: span.style.into(),
        })
        .collect()
}

/// A terminal program's final screen as text lines, with rows the terminal
/// soft-wrapped joined back into the lines the program wrote.
///
/// # Arguments
///
/// * `rows` - The screen and its scrollback, top to bottom.
///
/// # Returns
///
/// The lines, without trailing blank ones.
pub fn terminal_text(rows: &[jake_term::Line]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut continues = false;
    for row in rows {
        let spans = terminal_row(row);
        match lines.last_mut() {
            Some(last) if continues => last.extend(spans),
            Some(_) | None => lines.push(spans),
        }
        continues = row.wrapped;
    }
    while lines
        .last()
        .is_some_and(|line| line.iter().all(|span| span.text.trim().is_empty()))
    {
        lines.pop();
    }
    lines
}

/// A program running in a pseudo-terminal, shared by the engine thread,
/// which waits for it, and the UI, which paints it and types into it.
pub struct LiveTerminal {
    session: jake_term::Session,
    changed: Arc<AtomicBool>,
}

impl LiveTerminal {
    /// Wraps a started session.
    ///
    /// # Arguments
    ///
    /// * `session` - The running program.
    /// * `changed` - The flag its output sets; see [`Self::take_change`].
    pub fn new(session: jake_term::Session, changed: Arc<AtomicBool>) -> Self {
        Self { session, changed }
    }

    /// The running program.
    pub fn session(&self) -> &jake_term::Session {
        &self.session
    }

    /// Clears the flag the program's output sets. The engine tells the UI
    /// about new output only while the flag is clear, so a busy program
    /// sends one notice per repaint instead of one per write.
    ///
    /// # Returns
    ///
    /// Whether there was output since the last call.
    pub fn take_change(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

impl std::fmt::Debug for LiveTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveTerminal")
            .field("pid", &self.session.pid())
            .finish_non_exhaustive()
    }
}

/// The body of an output block.
#[derive(Clone, Debug)]
pub enum Body {
    /// A list or record.
    Table(Table),
    /// Text: a string, a plain value, captured output.
    Text(Vec<Line>),
    /// Text whose content type says it is Markdown, as `open --raw` gives
    /// for a `.md` file and `to md` makes.
    Markdown(Vec<Line>),
    /// A nushell error or warning, as nushell reports it.
    Error(Vec<Line>),
    /// A program running in a pseudo-terminal; it becomes text when it exits.
    Terminal(Arc<LiveTerminal>),
    /// A muted note, such as `empty list`.
    Note(SharedString),
}

/// Whether pipeline metadata says its data is Markdown: a content type of
/// `text/markdown` or `text/x-markdown`, with or without parameters.
///
/// # Arguments
///
/// * `metadata` - The metadata a pipeline's result came with.
pub fn is_markdown(metadata: Option<&PipelineMetadata>) -> bool {
    metadata
        .and_then(|metadata| metadata.content_type.as_deref())
        .and_then(|content_type| content_type.split(';').next())
        .map(str::trim)
        .is_some_and(|essence| {
            essence.eq_ignore_ascii_case("text/markdown")
                || essence.eq_ignore_ascii_case("text/x-markdown")
        })
}

/// One output block of an Entry.
#[derive(Clone, Debug)]
pub struct Block {
    /// Unique across the session.
    pub id: BlockId,
    /// What it shows.
    pub body: Body,
    /// The value it shows, kept for Copy As and Export.
    pub value: Option<Arc<Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(kind: TableKind, index: bool, names: &[&str], rows: usize) -> Table {
        Table {
            kind,
            columns: names
                .iter()
                .map(|name| Column {
                    name: (*name).into(),
                    align: Align::Left,
                })
                .collect(),
            header: true,
            index,
            rows: (0..rows)
                .map(|_| Row {
                    index: None,
                    cells: Vec::new(),
                })
                .collect(),
            request: Arc::default(),
            text: None,
            metadata: None,
            omitted: 0,
            frame: None,
        }
    }

    #[test]
    fn a_cell_step_names_the_row_and_column_or_the_key() {
        let list = drawn(TableKind::List, true, &["files"], 4);
        let plain = drawn(TableKind::List, true, &[""], 4);
        let mut record = drawn(TableKind::Record, false, &["key", "value"], 1);
        record.rows[0].cells = vec![Cell {
            text: "name".into(),
            ..Cell::default()
        }];

        assert_eq!(list.cell_step(3, 0), "[3].files");
        assert_eq!(plain.cell_step(3, 0), "[3]");
        assert_eq!(record.cell_step(0, 1), ".name");
    }

    #[test]
    fn a_cell_finds_its_value_and_path() {
        let value = Value::test_list(vec![
            Value::test_record(nu_protocol::record! { "name" => Value::test_string("a") }),
            Value::test_record(nu_protocol::record! { "size" => Value::test_int(2) }),
        ]);
        let table = drawn(TableKind::List, true, &["name", "size"], 2);

        let name = table.cell_value(&value, 0, 1);
        let missing = table.cell_value(&value, 1, 1);
        let size = table.cell_value(&value, 1, 2);
        let index = table.cell_value(&value, 1, 0);

        assert_eq!(
            name,
            Some((
                vec![PathStep::Row(0), PathStep::Field("name".into())],
                &Value::test_string("a")
            ))
        );
        assert_eq!(missing, None, "row 1 has no name");
        assert_eq!(size.map(|(path, _)| path.len()), Some(2));
        assert_eq!(index.map(|(path, _)| path), Some(vec![PathStep::Row(1)]));
    }

    #[test]
    fn plain_values_and_record_fields_are_whole_items() {
        let list = Value::test_list(vec![Value::test_int(7), Value::test_int(8)]);
        let record = Value::test_record(nu_protocol::record! {
            "a" => Value::test_int(1),
            "b c" => Value::test_int(2),
        });
        let plain = drawn(TableKind::List, false, &[""], 2);
        let fields = drawn(TableKind::Record, false, &["", ""], 2);

        assert_eq!(
            plain.cell_value(&list, 1, 0),
            Some((vec![PathStep::Row(1)], &Value::test_int(8)))
        );
        assert_eq!(
            fields.cell_value(&record, 1, 1),
            Some((vec![PathStep::Field("b c".into())], &Value::test_int(2)))
        );
        assert_eq!(fields.cell_value(&list, 0, 0), None, "not the value drawn");
    }

    #[test]
    fn a_request_survives_pipeline_metadata() {
        let request = TableRequest {
            theme: Some("basic".into()),
            expand: true,
            abbreviated: Some(3),
            ..TableRequest::default()
        };
        let mut metadata = PipelineMetadata::default();
        metadata.custom.insert(
            TableRequest::METADATA_KEY,
            request.clone().into_value(nu_protocol::Span::test_data()),
        );

        let read = TableRequest::from_metadata(Some(&metadata));

        assert_eq!(read, request);
        assert_eq!(TableRequest::from_metadata(None), TableRequest::default());
    }

    #[test]
    fn only_some_flags_need_text() {
        let themed = TableRequest {
            theme: Some("basic".into()),
            ..TableRequest::default()
        };
        let expanded = TableRequest {
            expand: true,
            no_headers: true,
            ..TableRequest::default()
        };

        assert!(themed.text_only());
        assert!(!expanded.text_only());
        assert!(!TableRequest::default().text_only());
    }

    #[test]
    fn expand_depth_counts_levels() {
        let deep = |expand_deep| TableRequest {
            expand: true,
            expand_deep,
            ..TableRequest::default()
        };

        assert_eq!(TableRequest::default().expand_depth(), 0);
        assert_eq!(deep(None).expand_depth(), usize::MAX);
        assert_eq!(deep(Some(2)).expand_depth(), 2);
        assert_eq!(deep(Some(-1)).expand_depth(), 0);
    }

    #[test]
    fn index_flag_shows_hides_or_numbers() {
        let index = |value| TableRequest {
            index: Some(value),
            ..TableRequest::default()
        };

        assert_eq!(index(Value::test_bool(false)).show_index(), Some(false));
        assert_eq!(index(Value::test_int(4)).show_index(), Some(true));
        assert_eq!(index(Value::test_int(4)).first_index(), 4);
        assert_eq!(TableRequest::default().show_index(), None);
    }

    fn row(text: &str, wrapped: bool) -> jake_term::Line {
        jake_term::Line {
            spans: vec![jake_term::Span {
                text: text.to_string(),
                style: jake_term::Style {
                    fg: jake_term::Color::DefaultInverse,
                    bg: jake_term::Color::Ansi(4),
                    ..jake_term::Style::default()
                },
            }],
            wrapped,
        }
    }

    #[test]
    fn terminal_text_joins_wrapped_rows_and_drops_blank_tail() {
        let rows = [
            row("abc", true),
            row("def", false),
            row("ghi", false),
            row("  ", false),
        ];

        let lines = terminal_text(&rows);

        assert_eq!(plain_text(&lines), "abcdef\nghi");
    }

    #[test]
    fn reverse_video_defaults_become_theme_colors() {
        let line = terminal_row(&row("x", false));

        assert_eq!(line[0].style.fg, Some(Paint::Background));
        assert_eq!(line[0].style.bg, Some(Paint::Ansi(4)));
    }

    fn table() -> Table {
        let cell = |text: &str| Cell {
            text: text.to_string().into(),
            ..Cell::default()
        };
        Table {
            kind: TableKind::List,
            columns: vec![
                Column {
                    name: "name".into(),
                    align: Align::Left,
                },
                Column {
                    name: "size".into(),
                    align: Align::Right,
                },
            ],
            header: true,
            index: true,
            request: Default::default(),
            text: None,
            metadata: None,
            omitted: 0,
            frame: None,
            rows: vec![Row {
                index: Some("0".into()),
                cells: vec![cell("Cargo.toml"), cell("1.2 kB")],
            }],
        }
    }

    #[test]
    fn text_over_several_lines_makes_a_tall_row() {
        let mut table = table();
        let one_line = table.rows[0].is_tall();

        table.rows[0].cells[1].text = "1.2 kB\nsecond\n".into();

        assert!(!one_line);
        assert!(table.rows[0].is_tall());
        assert!(table.has_tall_rows());
        assert_eq!(table.rows[0].cells[0].line_count(), 1);
        assert_eq!(table.rows[0].cells[1].line_count(), 3);
    }

    #[test]
    fn markdown_is_known_by_its_content_type() {
        let typed = |content_type: &str| PipelineMetadata {
            content_type: Some(content_type.into()),
            ..PipelineMetadata::default()
        };

        assert!(is_markdown(Some(&typed("text/markdown"))));
        assert!(is_markdown(Some(&typed("Text/Markdown; charset=UTF-8"))));
        assert!(is_markdown(Some(&typed("text/x-markdown"))));
        assert!(!is_markdown(Some(&typed("text/plain"))));
        assert!(!is_markdown(Some(&PipelineMetadata::default())));
        assert!(!is_markdown(None));
    }

    #[test]
    fn the_head_keeps_the_first_rows() {
        let mut table = table();
        table.rows.push(table.rows[0].clone());
        table.text = Some(Vec::new());

        let head = table.head(1);

        assert_eq!(head.rows.len(), 1);
        assert_eq!(head.header_texts(), table.header_texts());
        assert!(head.text.is_none());
        assert_eq!(table.head(9).rows.len(), 2);
    }

    #[test]
    fn display_columns_count_the_index_first() {
        let table = table();

        assert_eq!(table.column_count(), 3);
        assert_eq!(table.header_texts(), vec!["#", "name", "size"]);
        assert_eq!(table.display_text(0, 0), "0");
        assert_eq!(table.display_text(0, 2), "1.2 kB");
        assert_eq!(table.display_align(0), Align::Right);
        assert_eq!(table.display_text(5, 1), "");
    }

    #[test]
    fn cell_range_spans_corners_in_any_order() {
        let range = CellRange::spanning((3, 2), (1, 0));

        assert_eq!(
            range,
            CellRange {
                top: 1,
                bottom: 3,
                left: 0,
                right: 2
            }
        );
        assert!(range.contains(2, 1));
        assert!(!range.contains(4, 1));
    }

    #[test]
    fn fixed_colors_follow_the_xterm_table() {
        assert_eq!(Paint::fixed(9), Paint::Ansi(9));
        assert_eq!(Paint::fixed(196), Paint::Rgb(255, 0, 0));
        assert_eq!(Paint::fixed(232), Paint::Rgb(8, 8, 8));
    }

    #[test]
    fn reverse_swaps_colors() {
        let style = nu_ansi_term::Style::new()
            .fg(nu_ansi_term::Color::Red)
            .reverse();

        let converted = TextStyle::from_nu(&style);

        assert_eq!(converted.fg, None);
        assert_eq!(converted.bg, Some(Paint::Ansi(1)));
    }
}
