//! Refinements: what a click on a Table's header or cell asks of the
//! pipeline that made it, written as nushell code for the Prompt Editor.
//!
//! The code is put in the editor, never run: the user reads it, edits it if
//! they like, and presses Enter.

use nu_protocol::engine::EngineState;
use nu_protocol::{ShellError, Value};
use nuon::{ToNuonConfig, ToStyle};

use crate::model::{PathStep, ValueKind};
use crate::pivot::{self, Pivot};
use crate::stages::Pipeline;
use crate::strings::Step;

/// A path as a command's argument, quoted no more than it must be, as
/// nushell's own completions write one, safe whatever it contains. At the
/// head of a pipeline a bare path would run as a program, so a path used as
/// a value goes through [`nu_string`] instead.
///
/// # Arguments
///
/// * `path` - The path to write; one that isn't UTF-8 is read lossily.
///
/// # Returns
///
/// The path bare, such as `/tmp/orders.csv`. In backticks when a bare word
/// would end or read as something else, such as `` `/tmp/a b.csv` `` or
/// `` `true` ``. Quoted as [`nu_string`] writes it only when it has what a
/// backtick string still expands or can't hold: a glob character, a leading
/// `~`, a backtick or a control character, such as `'/tmp/a[1].csv'`.
pub fn nu_quote(path: &std::path::Path) -> String {
    let path = path.to_string_lossy();
    let literal =
        path.contains(LITERAL_ONLY) || path.starts_with('~') || path.contains(char::is_control);
    if literal {
        return nu_string(&path);
    }
    let backticks = path.is_empty()
        || path.contains(char::is_whitespace)
        || path.contains(ENDS_A_BARE_WORD)
        || path.starts_with(['-', '$'])
        || matches!(path.as_ref(), "true" | "false" | "null")
        || path.parse::<f64>().is_ok();
    match backticks {
        true => format!("`{path}`"),
        false => path.into_owned(),
    }
}

/// The most characters of a value a menu label shows.
const LABEL_CHARS: usize = 24;

/// What a path in backticks would still expand as a glob or can't hold.
/// Braces count, since a glob may expand them as alternatives.
const LITERAL_ONLY: [char; 5] = ['*', '?', '[', '{', '`'];

/// What ends a bare word or makes it read as other code.
const ENDS_A_BARE_WORD: [char; 9] = ['\'', '"', '#', '(', ')', '}', ']', '|', ';'];

/// Text as a nushell string literal: single-quoted, which takes every
/// character but `'` as itself, or else a raw string such as `r#'it's'#`,
/// with as many `#` as it takes that the text's own quotes can't end it.
pub fn nu_string(text: &str) -> String {
    if !text.contains('\'') {
        return format!("'{text}'");
    }
    let mut hashes = String::from("#");
    while text.contains(&format!("'{hashes}")) {
        hashes.push('#');
    }
    format!("r{hashes}'{text}'{hashes}")
}

/// How a `where` compares a column with a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    /// `==`
    Equal,
    /// `!=`
    NotEqual,
    /// `>`
    Greater,
    /// `<`
    Less,
}

impl Comparison {
    pub(crate) fn operator(self) -> &'static str {
        match self {
            Self::Equal => "==",
            Self::NotEqual => "!=",
            Self::Greater => ">",
            Self::Less => "<",
        }
    }
}

/// What a column's values can be made into: a type that an `into` command
/// converts to, or the type `detect type` reads in their text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    /// `detect type`: an int, float, bool or datetime where text reads as
    /// one, leaving other values as they are.
    Detected,
    /// `into string`.
    String,
    /// `into int`.
    Int,
    /// `into float`.
    Float,
    /// `into bool`.
    Bool,
    /// `into datetime`.
    Datetime,
    /// `into duration`.
    Duration,
    /// `into filesize`.
    Filesize,
}

impl Conversion {
    /// Every conversion, in the order a menu lists them.
    pub const ALL: [Self; 8] = [
        Self::Detected,
        Self::String,
        Self::Int,
        Self::Float,
        Self::Bool,
        Self::Datetime,
        Self::Duration,
        Self::Filesize,
    ];

    /// Its name in a menu, such as `int`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Detected => "detected type",
            Self::String => "string",
            Self::Int => "int",
            Self::Float => "float",
            Self::Bool => "bool",
            Self::Datetime => "datetime",
            Self::Duration => "duration",
            Self::Filesize => "filesize",
        }
    }

    /// The kind of value it makes, or `None` for a detected type, which
    /// depends on each value.
    fn kind(self) -> Option<ValueKind> {
        match self {
            Self::Detected => None,
            Self::String => Some(ValueKind::String),
            Self::Int => Some(ValueKind::Int),
            Self::Float => Some(ValueKind::Float),
            Self::Bool => Some(ValueKind::Bool),
            Self::Datetime => Some(ValueKind::Date),
            Self::Duration => Some(ValueKind::Duration),
            Self::Filesize => Some(ValueKind::Filesize),
        }
    }
}

/// What a column whose cells are of `kinds` can be made into: every type
/// but one that each of its cells is already, and a detected type only when
/// some cell holds text to read it from.
///
/// # Arguments
///
/// * `kinds` - Its kinds of value with their counts, as
///   [`crate::model::Table::kind_counts`] gives them, empty cells left out.
pub fn conversions(kinds: &[(ValueKind, usize)]) -> Vec<Conversion> {
    let only = match kinds {
        [(kind, _)] => Some(*kind),
        [] | [_, _, ..] => None,
    };
    Conversion::ALL
        .into_iter()
        .filter(|to| match to.kind() {
            None => kinds.iter().any(|(kind, _)| *kind == ValueKind::String),
            Some(kind) => only != Some(kind),
        })
        .collect()
}

/// One change to a result, as a command to add to its pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum Refinement {
    /// `sort-by column`, with `--reverse` when descending.
    Sort {
        /// The column.
        column: String,
        /// Largest first.
        descending: bool,
    },
    /// `reject column`: hides a column, or a record's field.
    Hide {
        /// The column or field.
        column: String,
    },
    /// `select column`: keeps only that column.
    Keep {
        /// The column.
        column: String,
    },
    /// `get column`: a column's values, or a record field's value.
    Get {
        /// The column or field.
        column: String,
    },
    /// `get 3.name`: one cell's value.
    GetCell {
        /// The cell path from the result to the cell.
        path: Vec<PathStep>,
    },
    /// `update 3.name <literal>`: the result with one cell set.
    SetCell {
        /// The cell path from the result to the cell.
        path: Vec<PathStep>,
        /// The new value, as nushell code.
        literal: String,
    },
    /// `where column in [..]`, or `not-in` when that names fewer values:
    /// keeps the rows whose value is checked in a Value Checklist.
    Among {
        /// The column, or `None` for the values themselves.
        column: Option<String>,
        /// Whether some rows lack the column, so it is read as `column?`.
        optional: bool,
        /// The values, as nushell code.
        literals: Vec<String>,
        /// `in` when true, `not-in` when false.
        keep: bool,
    },
    /// `where column >= low and column <= high`, either end left open.
    Between {
        /// The column, or `None` for the values themselves.
        column: Option<String>,
        /// Whether some rows lack the column, so it is read as `column?`.
        optional: bool,
        /// The lowest value kept, as nushell code.
        low: Option<String>,
        /// The highest value kept, as nushell code.
        high: Option<String>,
    },
    /// `histogram column`: each value of a column with its count and share.
    Frequency {
        /// The column, or `None` for the values themselves.
        column: Option<String>,
    },
    /// Rows grouped, counted and measured, built in the Pivot Builder.
    Pivot(Pivot),
    /// `into int column`, or `update cells { detect type } column`: a
    /// column's values, or a record field's value, made into another type.
    Convert {
        /// The column or field, or `None` for a list of plain values.
        column: Option<String>,
        /// What to make them.
        to: Conversion,
    },
    /// `update cells { detect type }`: every column's text read as the
    /// type it reads as.
    DetectAll,
    /// `polars collect`: runs a lazyframe's plan, for its rows.
    Collect,
    /// A step built in the String Builder, already written.
    Strings {
        /// What it does, such as trimming.
        step: Step,
        /// The nushell it wrote.
        code: String,
    },
    /// `where column <op> value`, or `where $it <op> value` for a list of
    /// plain values.
    Where {
        /// The column, or `None` for the values themselves.
        column: Option<String>,
        /// How to compare.
        comparison: Comparison,
        /// What to compare with.
        value: Value,
        /// The value as its cell shows it, for the menu.
        shown: String,
    },
}

impl Refinement {
    /// The menu label.
    pub fn label(&self) -> String {
        match self {
            Self::Sort {
                column,
                descending: false,
            } => format!("Sort by {column}"),
            Self::Sort {
                column,
                descending: true,
            } => format!("Sort by {column}, descending"),
            Self::Hide { column } => format!("Hide {column}"),
            Self::Keep { column } => format!("Keep only {column}"),
            Self::Get { column } => format!("Get {column}"),
            Self::GetCell { path } => format!("Get {}", cell_path(path)),
            Self::SetCell { path, literal } => {
                format!(
                    "Set {} to {}",
                    cell_path(path),
                    shorten(literal, LABEL_CHARS)
                )
            }
            Self::Among {
                column,
                literals,
                keep,
                ..
            } => format!(
                "{} {} {} {}",
                if *keep {
                    "Keep rows whose"
                } else {
                    "Drop rows whose"
                },
                column.as_deref().unwrap_or("value"),
                if literals.len() == 1 {
                    "is"
                } else {
                    "is one of"
                },
                match literals.as_slice() {
                    [only] => shorten(only, LABEL_CHARS),
                    many => format!("{} values", many.len()),
                },
            ),
            Self::Between {
                column, low, high, ..
            } => {
                let column = column.as_deref().unwrap_or("values");
                match (low, high) {
                    (Some(low), Some(high)) => format!("Keep {column} from {low} to {high}"),
                    (Some(low), None) => format!("Keep {column} from {low} up"),
                    (None, Some(high)) => format!("Keep {column} up to {high}"),
                    (None, None) => format!("Keep every {column}"),
                }
            }
            Self::Frequency { column } => {
                format!("Frequency of {}", column.as_deref().unwrap_or("values"))
            }
            Self::Pivot(pivot) => pivot.label(),
            Self::Convert {
                column,
                to: Conversion::Detected,
            } => format!(
                "Detect the type of {}",
                column.as_deref().unwrap_or("each value")
            ),
            Self::Convert { column, to } => format!(
                "Convert {} to {}",
                column.as_deref().unwrap_or("values"),
                to.label()
            ),
            Self::DetectAll => "Detect every column's type".to_string(),
            Self::Collect => "Collect the lazyframe's rows".to_string(),
            Self::Strings { step, .. } => step.label().to_string(),
            Self::Where {
                comparison, shown, ..
            } => {
                let verb = match comparison {
                    Comparison::Equal => "Keep rows equal to",
                    Comparison::NotEqual => "Drop rows equal to",
                    Comparison::Greater => "Keep rows above",
                    Comparison::Less => "Keep rows below",
                };
                format!("{verb} {}", shorten(shown, LABEL_CHARS))
            }
        }
    }

    /// The command, such as `where status == failed`.
    ///
    /// # Arguments
    ///
    /// * `engine_state` - For writing a value as a NUON literal.
    ///
    /// # Errors
    ///
    /// Returns an error when a `where` value has no NUON form.
    pub fn code(&self, engine_state: &EngineState) -> Result<String, ShellError> {
        Ok(match self {
            Self::Sort {
                column,
                descending: false,
            } => format!("sort-by {}", member(column)),
            Self::Sort {
                column,
                descending: true,
            } => format!("sort-by {} --reverse", member(column)),
            Self::Hide { column } => format!("reject {}", member(column)),
            Self::Keep { column } => format!("select {}", member(column)),
            Self::Get { column } => format!("get {}", member(column)),
            Self::GetCell { path } => format!("get {}", cell_path(path)),
            Self::SetCell { path, literal } => format!("update {} {literal}", cell_path(path)),
            Self::Among {
                column,
                optional,
                literals,
                keep,
            } => format!(
                "where {} {} [{}]",
                subject(column.as_deref(), *optional),
                if *keep { "in" } else { "not-in" },
                literals.join(" ")
            ),
            Self::Between {
                column,
                optional,
                low,
                high,
            } => {
                let subject = subject(column.as_deref(), *optional);
                let bounds: Vec<String> = [(low, ">="), (high, "<=")]
                    .into_iter()
                    .filter_map(|(bound, operator)| {
                        bound
                            .as_ref()
                            .map(|bound| format!("{subject} {operator} {bound}"))
                    })
                    .collect();
                match bounds.as_slice() {
                    [] => "where true".to_string(),
                    _ => format!("where {}", bounds.join(" and ")),
                }
            }
            Self::Frequency { column } => pivot::frequency(column.as_deref()),
            Self::Pivot(pivot) => pivot.code(has_aggregate(engine_state)),
            Self::Convert { column, to } => convert(column.as_deref(), *to),
            Self::DetectAll => "update cells { detect type }".to_string(),
            Self::Collect => "polars collect".to_string(),
            Self::Strings { code, .. } => code.clone(),
            Self::Where {
                column,
                comparison,
                value,
                ..
            } => format!(
                "where {} {} {}",
                subject(column.as_deref(), false),
                comparison.operator(),
                literal(value, engine_state)?
            ),
        })
    }
}

/// The command that makes `column`'s values, or a list's plain values when
/// it is `None`, into `to`. `update cells` takes no list, so a list's
/// values are detected one by one with `each`.
pub(crate) fn convert(column: Option<&str>, to: Conversion) -> String {
    match (to, column) {
        (Conversion::Detected, Some(column)) => {
            format!("update cells {{ detect type }} {}", member(column))
        }
        (Conversion::Detected, None) => "each { detect type }".to_string(),
        (
            Conversion::String
            | Conversion::Int
            | Conversion::Float
            | Conversion::Bool
            | Conversion::Datetime
            | Conversion::Duration
            | Conversion::Filesize,
            Some(column),
        ) => format!("into {} {}", to.label(), member(column)),
        (
            Conversion::String
            | Conversion::Int
            | Conversion::Float
            | Conversion::Bool
            | Conversion::Datetime
            | Conversion::Duration
            | Conversion::Filesize,
            None,
        ) => format!("into {}", to.label()),
    }
}

/// Whether std-rfc's `aggregate` is in scope, as `use std-rfc/tables
/// aggregate` brings it: a command by that name with an `--ops` flag.
fn has_aggregate(engine_state: &EngineState) -> bool {
    engine_state.find_decl(b"aggregate", &[]).is_some_and(|id| {
        engine_state
            .get_decl(id)
            .signature()
            .get_long_flag("ops")
            .is_some()
    })
}

/// What a column's header offers.
///
/// # Arguments
///
/// * `column` - The column's name.
pub fn for_column(column: &str) -> Vec<Refinement> {
    let column = column.to_string();
    vec![
        Refinement::Sort {
            column: column.clone(),
            descending: false,
        },
        Refinement::Sort {
            column: column.clone(),
            descending: true,
        },
        Refinement::Hide {
            column: column.clone(),
        },
        Refinement::Keep {
            column: column.clone(),
        },
        Refinement::Get { column },
    ]
}

/// What a cell of a list offers: keeping or dropping rows like it, and for
/// numbers, sizes, durations and dates, rows above or below it.
///
/// # Arguments
///
/// * `column` - The cell's column, or `None` in a list of plain values.
/// * `value` - The cell's value.
/// * `shown` - The value as its cell shows it.
///
/// # Returns
///
/// Nothing for values no literal can stand for, such as a closure.
pub fn for_cell(column: Option<&str>, value: &Value, shown: &str) -> Vec<Refinement> {
    if matches!(
        value,
        Value::Closure { .. } | Value::Error { .. } | Value::Custom { .. }
    ) {
        return Vec::new();
    }
    let ordered = matches!(
        value,
        Value::Int { .. }
            | Value::Float { .. }
            | Value::Filesize { .. }
            | Value::Duration { .. }
            | Value::Date { .. }
    );
    let comparisons: &[Comparison] = if ordered {
        &[
            Comparison::Equal,
            Comparison::NotEqual,
            Comparison::Greater,
            Comparison::Less,
        ]
    } else {
        &[Comparison::Equal, Comparison::NotEqual]
    };
    comparisons
        .iter()
        .map(|comparison| Refinement::Where {
            column: column.map(str::to_string),
            comparison: *comparison,
            value: value.clone(),
            shown: shown.to_string(),
        })
        .collect()
}

/// What a field of a record offers.
///
/// # Arguments
///
/// * `field` - The field's name.
pub fn for_field(field: &str) -> Vec<Refinement> {
    vec![
        Refinement::Get {
            column: field.to_string(),
        },
        Refinement::Hide {
            column: field.to_string(),
        },
    ]
}

/// The pipeline a refinement is added to: the source, without a trailing
/// `table` or `chart` (which only say how to show the data) or anything
/// after the last Stage, such as a comment.
///
/// # Arguments
///
/// * `source` - The Entry's source.
/// * `pipeline` - The source's Stages, when it parsed.
/// * `through` - The last Stage to keep, or `None` for all of them.
pub fn base<'a>(source: &'a str, pipeline: Option<&Pipeline>, through: Option<usize>) -> &'a str {
    let Some(pipeline) = pipeline else {
        return source.trim_end();
    };
    let last = through.unwrap_or(pipeline.stages.len().saturating_sub(1));
    let ends_in_display = through.is_none()
        && last > 0
        && pipeline.stages.get(last).is_some_and(|stage| {
            matches!(
                stage.label.split_whitespace().next(),
                Some("table" | "chart" | "explore")
            )
        });
    let last = if ends_in_display { last - 1 } else { last };
    pipeline
        .stages
        .get(last)
        .and_then(|stage| source.get(..stage.range.end))
        .unwrap_or(source)
        .trim_end()
}

/// The Prompt Editor's new text: `code` added to what it holds when that
/// already builds on `base`, else to `base`.
///
/// # Arguments
///
/// * `editor` - What the editor holds now.
/// * `base` - The pipeline being refined.
/// * `code` - The refinement's command.
pub fn compose(editor: &str, base: &str, code: &str) -> String {
    let editor = editor.trim_end();
    let start = if editor.starts_with(base) {
        editor
    } else {
        base
    };
    format!("{start} | {code}")
}

/// Whether `name` can stand bare as a column in nushell, or as a string in
/// a list: a word that is not a literal such as `true` or a number.
pub(crate) fn is_bare(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !matches!(name, "true" | "false" | "null")
        // Nushell reads these as floats in any case.
        && !name.eq_ignore_ascii_case("inf")
        && !name.eq_ignore_ascii_case("nan")
}

/// What a `where` compares: a column, bare when it can be, `$it` for a
/// list's plain values, and with `?` when some rows lack the column.
pub(crate) fn subject(column: Option<&str>, optional: bool) -> String {
    let mark = if optional { "?" } else { "" };
    match column {
        Some(column) if is_bare(column) => format!("{column}{mark}"),
        Some(column) => format!("$it.{}{mark}", member(column)),
        None => "$it".to_string(),
    }
}

/// Sizes by the unit, largest first: decimal, then binary.
const SIZE_UNITS: [(&str, i64); 12] = [
    ("eb", 1_000_000_000_000_000_000),
    ("pb", 1_000_000_000_000_000),
    ("tb", 1_000_000_000_000),
    ("gb", 1_000_000_000),
    ("mb", 1_000_000),
    ("kb", 1_000),
    ("eib", 1 << 60),
    ("pib", 1 << 50),
    ("tib", 1 << 40),
    ("gib", 1 << 30),
    ("mib", 1 << 20),
    ("kib", 1 << 10),
];

/// Durations by the unit, largest first, in nanoseconds.
const DURATION_UNITS: [(&str, i64); 7] = [
    ("wk", 604_800_000_000_000),
    ("day", 86_400_000_000_000),
    ("hr", 3_600_000_000_000),
    ("min", 60_000_000_000),
    ("sec", 1_000_000_000),
    ("ms", 1_000_000),
    ("us", 1_000),
];

/// `amount` in the first of `units` that holds it whole, or in `base`.
fn scaled(amount: i64, units: &[(&str, i64)], base: &str) -> String {
    units
        .iter()
        .find(|(_, size)| amount != 0 && amount % size == 0)
        .map_or_else(
            || format!("{amount}{base}"),
            |(unit, size)| format!("{}{unit}", amount / size),
        )
}

/// A value as nushell code: a size or duration in the largest unit that
/// holds it whole, such as `1kb`, `1kib` or `90sec`, and anything else as
/// NUON.
///
/// # Arguments
///
/// * `value` - The value.
/// * `engine_state` - For NUON, which needs one only for closures.
///
/// # Errors
///
/// Returns an error when the value has no NUON form, as a closure has none.
pub fn literal(value: &Value, engine_state: &EngineState) -> Result<String, ShellError> {
    match value {
        Value::Filesize { val, .. } => Ok(scaled(val.get(), &SIZE_UNITS, "b")),
        Value::Duration { val, .. } => Ok(scaled(*val, &DURATION_UNITS, "ns")),
        _ => nuon::to_nuon(
            engine_state,
            value,
            ToNuonConfig::default().style(ToStyle::Raw),
        ),
    }
}

/// A cell path as nushell writes it, such as `3.name`. A field whose name
/// is a number is quoted, so it isn't taken for a row.
pub fn cell_path(steps: &[PathStep]) -> String {
    steps
        .iter()
        .map(|step| match step {
            PathStep::Row(row) => row.to_string(),
            PathStep::Field(name) => member(name),
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// A column name as one member of a cell path: bare when it can be, else a
/// quoted string, which nushell takes as a single member even with dots.
pub(crate) fn member(name: &str) -> String {
    if is_bare(name) {
        name.to_string()
    } else {
        nu_utils::escape_quote_string(name)
    }
}

/// `text`, or its first `most` characters followed by `...`.
pub(crate) fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;

    fn rows() -> Value {
        let row = |name: &str, size: i64, spaced: i64, dotted: &str| {
            Value::test_record(nu_protocol::record! {
                "name" => Value::test_string(name),
                "size" => Value::test_filesize(size),
                "a b" => Value::test_int(spaced),
                "a.b" => Value::test_string(dotted),
                "true" => Value::test_bool(spaced == 1),
            })
        };
        Value::test_list(vec![
            row("one", 100, 1, "x"),
            row("two", 300, 2, "y"),
            row("three", 200, 3, "x"),
        ])
    }

    /// Runs `refinement` on the test rows and returns the result as NUON.
    fn run(refinement: &Refinement, then: &str) -> String {
        let snapshot = test_snapshot();
        let code = refinement
            .code(&snapshot.engine_state)
            .expect("a literal for the value");
        crate::copy::run_pipeline(&snapshot, rows(), &format!("{code} {then} | to nuon"))
            .unwrap_or_else(|err| panic!("`{code}` failed: {err}"))
    }

    #[test]
    fn header_refinements_run_on_awkward_column_names() {
        let refinements: Vec<Refinement> = ["a b", "a.b", "true", "name"]
            .into_iter()
            .flat_map(for_column)
            .collect();

        for refinement in &refinements {
            run(refinement, "");
        }
        assert_eq!(run(&for_column("a.b")[4], ""), "[x, y, x]");
        assert_eq!(
            run(&for_column("a b")[1], "| get name"),
            "[three, two, one]"
        );
    }

    #[test]
    fn pivots_and_frequencies_run_on_awkward_column_names() {
        let column = |name: &str| pivot::Column {
            name: name.into(),
            optional: false,
            numeric: true,
        };
        let pivot = Pivot {
            keys: vec![column("a.b")],
            measures: vec![column("size"), column("a b")],
            ops: vec![pivot::Op::Sum, pivot::Op::Max],
            ..Pivot::default()
        };
        let plain = Refinement::Pivot(pivot.clone());
        let frequency = Refinement::Frequency {
            column: Some("a.b".into()),
        };

        let grouped = run(&plain, "");
        let (with_aggregate, _) =
            crate::engine::test_snapshots_after(&["use std-rfc/tables aggregate"]);
        let code = plain
            .code(&with_aggregate.engine_state)
            .expect("a pivot's code");
        let aggregated =
            crate::copy::run_pipeline(&with_aggregate, rows(), &format!("{code} | to nuon"))
                .unwrap_or_else(|err| panic!("`{code}` failed: {err}"));

        assert_eq!(
            grouped,
            "[[\"a.b\", count, size_sum, size_max, \"a b_sum\", \"a b_max\"]; \
             [x, 2, 300b, 200b, 4, 3], [y, 1, 300b, 300b, 2, 2]]"
        );
        assert!(code.contains("| aggregate size \"a b\" --ops"), "{code}");
        assert_eq!(aggregated, grouped, "aggregate and the plain form agree");
        assert_eq!(
            run(&frequency, "| select \"a.b\" count"),
            "[[\"a.b\", count]; [x, 2], [y, 1]]"
        );
    }

    #[test]
    fn cell_refinements_keep_the_rows_they_say() {
        let names = |column: &str, value: Value, pick: usize| {
            run(&for_cell(Some(column), &value, "")[pick], "| get name")
        };

        assert_eq!(names("a.b", Value::test_string("x"), 0), "[one, three]");
        assert_eq!(names("a b", Value::test_int(2), 2), "[three]");
        assert_eq!(names("size", Value::test_filesize(200), 3), "[one]");
        assert_eq!(names("true", Value::test_bool(true), 1), "[two, three]");
    }

    #[test]
    fn plain_values_compare_themselves() {
        let snapshot = test_snapshot();
        let refinement = &for_cell(None, &Value::test_int(2), "2")[2];
        let code = refinement
            .code(&snapshot.engine_state)
            .expect("an int literal");

        let kept = crate::copy::run_pipeline(
            &snapshot,
            Value::test_list(vec![
                Value::test_int(1),
                Value::test_int(2),
                Value::test_int(3),
            ]),
            &format!("{code} | to nuon"),
        )
        .expect("runs");

        assert_eq!(code, "where $it > 2");
        assert_eq!(kept, "[3]");
        assert_eq!(refinement.label(), "Keep rows above 2");
    }

    #[test]
    fn words_that_read_as_literals_are_not_bare() {
        assert!(is_bare("file-1"));
        assert!(!is_bare("null"));
        assert!(!is_bare("NaN"));
        assert!(!is_bare("inf"));
        assert!(!is_bare("2x"));
    }

    #[test]
    fn sizes_and_durations_read_in_whole_units() {
        let engine_state = &test_snapshot().engine_state;
        let size = |bytes: i64| {
            literal(&Value::test_filesize(bytes), engine_state).expect("a size has a literal")
        };
        let duration = |nanos: i64| {
            literal(&Value::test_duration(nanos), engine_state).expect("a duration has one")
        };

        assert_eq!(size(1_000), "1kb");
        assert_eq!(size(1_024), "1kib");
        assert_eq!(size(1_500), "1500b");
        assert_eq!(size(0), "0b");
        assert_eq!(size(2_000_000_000), "2gb");
        assert_eq!(duration(90_000_000_000), "90sec");
        assert_eq!(duration(3_600_000_000_000), "1hr");
        assert_eq!(duration(-1_500_000), "-1500us");
        assert_eq!(
            literal(&Value::test_string("a b"), engine_state).ok(),
            Some("\"a b\"".into())
        );
    }

    #[test]
    fn checked_values_keep_or_drop_rows() {
        let engine_state = &test_snapshot().engine_state;
        let among = |column: Option<&str>, optional: bool, keep: bool| {
            Refinement::Among {
                column: column.map(str::to_string),
                optional,
                literals: vec!["file".into(), "symlink".into()],
                keep,
            }
            .code(engine_state)
            .ok()
        };
        let between = Refinement::Between {
            column: Some("size".into()),
            optional: false,
            low: Some("1kb".into()),
            high: Some("10kb".into()),
        };
        let floor = Refinement::Between {
            column: Some("file size".into()),
            optional: true,
            low: Some("1kb".into()),
            high: None,
        };

        assert_eq!(
            among(Some("type"), false, true).as_deref(),
            Some("where type in [file symlink]")
        );
        assert_eq!(
            among(Some("type"), true, false).as_deref(),
            Some("where type? not-in [file symlink]")
        );
        assert_eq!(
            among(None, false, true).as_deref(),
            Some("where $it in [file symlink]")
        );
        assert_eq!(
            between.code(engine_state).ok().as_deref(),
            Some("where size >= 1kb and size <= 10kb")
        );
        assert_eq!(
            floor.code(engine_state).ok().as_deref(),
            Some("where $it.\"file size\"? >= 1kb")
        );
        assert_eq!(between.label(), "Keep size from 1kb to 10kb");
    }

    #[test]
    fn cells_are_got_and_set_by_their_path() {
        let snapshot = test_snapshot();
        let path = vec![PathStep::Row(3), PathStep::Field("file name".into())];
        let numbered = vec![PathStep::Field("3".into())];

        let get = Refinement::GetCell { path: path.clone() };
        let set = Refinement::SetCell {
            path,
            literal: "\"x\"".into(),
        };

        assert_eq!(
            get.code(&snapshot.engine_state).ok(),
            Some("get 3.\"file name\"".into())
        );
        assert_eq!(
            set.code(&snapshot.engine_state).ok(),
            Some("update 3.\"file name\" \"x\"".into())
        );
        assert_eq!(cell_path(&numbered), "\"3\"");
        assert_eq!(set.label(), "Set 3.\"file name\" to \"x\"");
    }

    #[test]
    fn paths_are_bare_unless_a_bare_word_would_misread_them() {
        let quote = |path: &str| nu_quote(std::path::Path::new(path));

        assert_eq!(quote("settings.nuon"), "settings.nuon");
        assert_eq!(
            quote("/tmp/data-2024/a=b,c@d.csv"),
            "/tmp/data-2024/a=b,c@d.csv"
        );
        assert_eq!(quote("1kb"), "1kb");
        assert_eq!(quote("/tmp/a b.csv"), "`/tmp/a b.csv`");
        assert_eq!(quote("/tmp/x'#y"), "`/tmp/x'#y`");
        assert_eq!(quote("-x.csv"), "`-x.csv`");
        assert_eq!(quote("$x.csv"), "`$x.csv`");
        assert_eq!(quote("2024"), "`2024`");
        assert_eq!(quote("null"), "`null`");
        assert_eq!(quote(""), "``");
    }

    #[test]
    fn paths_a_backtick_string_would_expand_are_quoted() {
        let quote = |path: &str| nu_quote(std::path::Path::new(path));

        assert_eq!(quote("/tmp/a[1].csv"), "'/tmp/a[1].csv'");
        assert_eq!(quote("a*b.csv"), "'a*b.csv'");
        assert_eq!(quote("{a,b}.csv"), "'{a,b}.csv'");
        assert_eq!(quote("~notes.csv"), "'~notes.csv'");
        assert_eq!(quote("a`b.csv"), "'a`b.csv'");
        assert_eq!(quote("it's [1].csv"), "r#'it's [1].csv'#");
        assert_eq!(quote("a\nb"), "'a\nb'");
    }

    #[test]
    fn quoted_paths_open_the_file_they_name() {
        let dir = std::env::temp_dir().join(format!("jake quote [{}]", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch folder");
        // Windows file names can't hold these.
        let names = [
            "plain.csv",
            "a b.csv",
            "it's.csv",
            "a#b.csv",
            "(x).csv",
            "x}.csv",
            "true",
            "null",
            "2024",
            "-x.csv",
            "$x.csv",
            "~t.csv",
            "a[1].csv",
            "{a,b}.csv",
            "a`b.csv",
            "it's [1].csv",
            "a*b.csv",
            "a|b.csv",
            "say \"hi\".csv",
        ]
        .into_iter()
        .filter(|name| !cfg!(windows) || !name.contains(['*', '|', '"']));
        let snapshot = crate::engine::test_snapshot();

        for name in names {
            std::fs::write(dir.join(name), name).expect("scratch file");
            let code = format!(
                "cd {}; open --raw {} | decode",
                nu_quote(&dir),
                nu_quote(std::path::Path::new(name))
            );
            let read = crate::copy::run_pipeline(&snapshot, Value::test_nothing(), &code);

            assert_eq!(read.as_deref().ok(), Some(name), "{code}: {read:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_with_quotes_becomes_a_raw_string() {
        assert_eq!(nu_string("it's"), "r#'it's'#");
        assert_eq!(
            nu_string(r#"select "a" from "b""#),
            r#"'select "a" from "b"'"#
        );
    }

    #[test]
    fn strings_only_compare_for_equality_and_quote_as_needed() {
        let snapshot = test_snapshot();

        let refinements = for_cell(Some("name"), &Value::test_string("it's \"x\""), "");
        let closure = Value::test_closure(nu_protocol::engine::Closure {
            block_id: nu_protocol::BlockId::new(0),
            captures: Vec::new(),
        });

        assert_eq!(refinements.len(), 2);
        assert_eq!(
            refinements[0]
                .code(&snapshot.engine_state)
                .expect("a string literal"),
            r#"where name == "it's \"x\"""#
        );
        assert!(for_cell(Some("name"), &closure, "").is_empty());
    }

    #[test]
    fn conversions_run_into_or_detect_type() {
        let convert = |column: Option<&str>, to: Conversion| Refinement::Convert {
            column: column.map(str::to_string),
            to,
        };
        let engine_state = EngineState::new();
        let code = |refinement: Refinement| refinement.code(&engine_state).expect("code");

        let to_int = convert(Some("mem"), Conversion::Int);
        let spaced = convert(Some("a b"), Conversion::Float);
        let plain = convert(None, Conversion::Datetime);
        let detected = convert(Some("a b"), Conversion::Detected);
        let detected_plain = convert(None, Conversion::Detected);

        assert_eq!(to_int.label(), "Convert mem to int");
        assert_eq!(code(to_int), "into int mem");
        assert_eq!(code(spaced), "into float \"a b\"");
        assert_eq!(plain.label(), "Convert values to datetime");
        assert_eq!(code(plain), "into datetime");
        assert_eq!(detected.label(), "Detect the type of a b");
        assert_eq!(code(detected), "update cells { detect type } \"a b\"");
        assert_eq!(code(detected_plain), "each { detect type }");
        assert_eq!(code(Refinement::DetectAll), "update cells { detect type }");
    }

    #[test]
    fn a_string_step_is_named_for_its_step_and_writes_its_code() {
        let refinement = Refinement::Strings {
            step: Step::Trim,
            code: "str trim name".to_string(),
        };

        assert_eq!(refinement.label(), "Trim");
        assert_eq!(
            refinement.code(&EngineState::new()).ok().as_deref(),
            Some("str trim name")
        );
    }

    #[test]
    fn a_column_is_not_offered_the_type_it_has() {
        let ints = conversions(&[(ValueKind::Int, 3)]);
        let text = conversions(&[(ValueKind::String, 2)]);
        let mixed = conversions(&[(ValueKind::String, 2), (ValueKind::Int, 1)]);

        assert!(!ints.contains(&Conversion::Int));
        assert!(!ints.contains(&Conversion::Detected));
        assert!(ints.contains(&Conversion::String));
        assert!(!text.contains(&Conversion::String));
        assert_eq!(text.first(), Some(&Conversion::Detected));
        assert_eq!(mixed, Conversion::ALL.to_vec());
    }

    #[test]
    fn the_base_drops_a_trailing_table_or_chart_and_comments() {
        let engine_state = &test_snapshot().engine_state;
        let source = "let x = 1\nls | where size > 1kb | table -e  # look";
        let charted = "ls | chart bar";
        let pipeline = crate::stages::split(engine_state, source);
        let chart_pipeline = crate::stages::split(engine_state, charted);

        let whole = base(source, pipeline.as_ref(), None);
        let first = base(source, pipeline.as_ref(), Some(0));
        let uncharted = base(charted, chart_pipeline.as_ref(), None);

        assert_eq!(uncharted, "ls");
        assert_eq!(whole, "let x = 1\nls | where size > 1kb");
        assert_eq!(first, "let x = 1\nls");
        assert_eq!(base("ls  \n", None, None), "ls");
    }

    #[test]
    fn refinements_add_up_in_the_editor() {
        let first = compose("", "ls", "where size > 1kb");
        let second = compose(&first, "ls", "reject type");
        let elsewhere = compose("sys host", "ls", "reject type");

        assert_eq!(second, "ls | where size > 1kb | reject type");
        assert_eq!(elsewhere, "ls | reject type");
    }
}
