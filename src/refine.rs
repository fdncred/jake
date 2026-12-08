//! Refinements: what a click on a Table's header or cell asks of the
//! pipeline that made it, written as nushell code for the Prompt Editor.
//!
//! The code is put in the editor, never run: the user reads it, edits it if
//! they like, and presses Enter.

use nu_protocol::engine::EngineState;
use nu_protocol::{ShellError, Value};
use nuon::{ToNuonConfig, ToStyle};

use crate::model::PathStep;
use crate::stages::Pipeline;

/// A path as a nushell raw string literal, safe whatever it contains.
///
/// # Arguments
///
/// * `path` - The path to quote; one that isn't UTF-8 is read lossily.
///
/// # Returns
///
/// A literal such as `r#'/tmp/a b.csv'#`, with as many `#` as it takes
/// that the path's own quotes can't end it.
pub fn nu_quote(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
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
    fn operator(self) -> &'static str {
        match self {
            Self::Equal => "==",
            Self::NotEqual => "!=",
            Self::Greater => ">",
            Self::Less => "<",
        }
    }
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
                format!("Set {} to {}", cell_path(path), shorten(literal))
            }
            Self::Where {
                comparison, shown, ..
            } => {
                let verb = match comparison {
                    Comparison::Equal => "Keep rows equal to",
                    Comparison::NotEqual => "Drop rows equal to",
                    Comparison::Greater => "Keep rows above",
                    Comparison::Less => "Keep rows below",
                };
                format!("{verb} {}", shorten(shown))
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
            Self::Where {
                column,
                comparison,
                value,
                ..
            } => {
                let subject = match column {
                    Some(column) if is_bare(column) => column.clone(),
                    Some(column) => format!("$it.{}", member(column)),
                    None => "$it".to_string(),
                };
                let literal = nuon::to_nuon(
                    engine_state,
                    value,
                    ToNuonConfig::default().style(ToStyle::Raw),
                )?;
                format!("where {subject} {} {literal}", comparison.operator())
            }
        })
    }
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

/// Whether `name` can stand bare as a column in nushell: a word that is not
/// a literal such as `true` or a number.
fn is_bare(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !matches!(name, "true" | "false" | "null")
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

/// A literal cut short for a menu label.
fn shorten(literal: &str) -> String {
    const MAX: usize = 24;
    match literal.char_indices().nth(MAX) {
        Some((cut, _)) => format!("{}...", &literal[..cut]),
        None => literal.to_string(),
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
    fn paths_quote_as_raw_strings() {
        assert_eq!(
            nu_quote(std::path::Path::new("/tmp/a b.csv")),
            "r#'/tmp/a b.csv'#"
        );
        assert_eq!(
            nu_quote(std::path::Path::new("/tmp/x'#y")),
            "r##'/tmp/x'#y'##"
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
