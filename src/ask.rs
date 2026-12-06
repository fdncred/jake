//! Questions a pipeline asks while it runs, as `input` and `input list` ask
//! in a terminal, and the values their answers give.
//!
//! The engine thread builds a [`Question`], the UI draws it as an Ask Block,
//! and the [`Answer`] comes back over a channel while the pipeline waits.

use std::cmp::Reverse;

use nu_protocol::{Span, Value};
use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use unicode_width::UnicodeWidthStr;

/// The space between the columns of a table's choices.
const COLUMN_GAP: usize = 2;

/// A question an Entry asks while it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// A line of text, as `input` asks.
    Line(LineQuestion),
    /// One or more of a list, as `input list` asks.
    Pick(PickQuestion),
}

impl Question {
    /// The line shown above the answer.
    pub fn prompt(&self) -> &str {
        match self {
            Self::Line(line) => &line.prompt,
            Self::Pick(pick) => &pick.prompt,
        }
    }
}

/// What `input` asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineQuestion {
    /// The prompt, possibly empty.
    pub prompt: String,
    /// What an empty answer gives.
    pub default: Option<String>,
    /// Whether what is typed stays hidden, now and after.
    pub hidden: bool,
    /// Answer as soon as this many characters are typed.
    pub length: Option<usize>,
}

impl LineQuestion {
    /// The text an answer gives: what was typed, cut to `length`, or the
    /// default when nothing was typed.
    ///
    /// # Arguments
    ///
    /// * `typed` - The text in the field.
    ///
    /// # Returns
    ///
    /// The string `input` returns.
    pub fn answer(&self, typed: &str) -> String {
        match (&self.default, typed.is_empty(), self.length) {
            (Some(default), true, _) => default.clone(),
            (_, _, Some(length)) => typed.chars().take(length).collect(),
            (_, _, None) => typed.to_string(),
        }
    }

    /// Whether `typed` is long enough to answer without Enter.
    pub fn complete(&self, typed: &str) -> bool {
        self.length
            .is_some_and(|length| typed.chars().count() >= length)
    }
}

/// How a typed filter treats letter case.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    /// Exact unless the filter has no capitals.
    #[default]
    Smart,
    /// Always exact.
    Sensitive,
    /// Never exact.
    Insensitive,
}

impl Case {
    fn matching(self) -> CaseMatching {
        match self {
            Self::Smart => CaseMatching::Smart,
            Self::Sensitive => CaseMatching::Respect,
            Self::Insensitive => CaseMatching::Ignore,
        }
    }
}

/// What `input list` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickQuestion {
    /// The prompt, possibly empty.
    pub prompt: String,
    /// What can be picked.
    pub choices: Choices,
    /// Whether several can be picked.
    pub multi: bool,
    /// Whether a typed filter narrows the choices.
    pub fuzzy: bool,
    /// How the filter treats letter case.
    pub case: Case,
    /// Whether the filter matches each column on its own.
    pub per_column: bool,
    /// Whether the line counting the choices shows.
    pub footer: bool,
}

/// The choices of a [`PickQuestion`], each as the text it shows: one cell,
/// or one per column for a table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    /// Each row's cells joined, which the filter matches when there are
    /// columns; empty when there are none.
    joined: Vec<String>,
}

/// Choices laid out as lines of aligned text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Aligned {
    /// The column names, for a table.
    pub header: Option<String>,
    /// One line per choice.
    pub lines: Vec<String>,
}

impl Choices {
    /// Choices from their texts.
    ///
    /// # Arguments
    ///
    /// * `columns` - Column names, or none for a list of single values.
    /// * `rows` - Each choice's cells: one per column, or one alone.
    ///
    /// Line breaks and tabs in cells become spaces, so each choice keeps
    /// to one line.
    pub fn new(columns: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        let rows: Vec<Vec<String>> = rows
            .into_iter()
            .map(|cells| cells.into_iter().map(one_line).collect())
            .collect();
        let joined = if columns.is_empty() {
            Vec::new()
        } else {
            rows.iter().map(|cells| cells.join(" ")).collect()
        };
        Self {
            columns,
            rows,
            joined,
        }
    }

    /// How many choices there are.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The text the filter matches for a choice.
    fn name(&self, row: usize) -> &str {
        match self.joined.get(row) {
            Some(joined) => joined,
            None => self.rows[row].first().map_or("", String::as_str),
        }
    }

    /// A choice's text, its cells joined, as the Ask Block says once it
    /// is answered.
    ///
    /// # Arguments
    ///
    /// * `row` - The choice.
    pub fn text(&self, row: usize) -> &str {
        if row < self.rows.len() {
            self.name(row)
        } else {
            ""
        }
    }

    /// The choices as aligned lines, with column names above a table's.
    pub fn aligned(&self) -> Aligned {
        if self.columns.is_empty() {
            return Aligned {
                header: None,
                lines: self.rows.iter().map(|cells| cells.join(" ")).collect(),
            };
        }
        let widths: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .map(|(column, name)| {
                self.rows
                    .iter()
                    .filter_map(|cells| cells.get(column))
                    .map(|cell| cell.width())
                    .chain([name.width()])
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let line = |cells: &mut dyn Iterator<Item = &str>| -> String {
            let mut line = String::new();
            for (column, (cell, width)) in cells.zip(&widths).enumerate() {
                if column > 0 {
                    line.push_str(&" ".repeat(COLUMN_GAP));
                }
                line.push_str(cell);
                line.push_str(&" ".repeat(width.saturating_sub(cell.width())));
            }
            line.truncate(line.trim_end().len());
            line
        };
        Aligned {
            header: Some(line(&mut self.columns.iter().map(String::as_str))),
            lines: self
                .rows
                .iter()
                .map(|cells| {
                    let mut padded = cells
                        .iter()
                        .map(String::as_str)
                        .chain(std::iter::repeat(""))
                        .take(self.columns.len());
                    line(&mut padded)
                })
                .collect(),
        }
    }

    /// The choices a typed filter keeps, best match first; all of them in
    /// order when the filter is empty.
    ///
    /// # Arguments
    ///
    /// * `filter` - What was typed.
    /// * `case` - How letter case counts.
    /// * `per_column` - Match each column on its own and keep the best,
    ///   rather than all of a row's text at once.
    ///
    /// # Returns
    ///
    /// The kept choices' indexes.
    pub fn matching(&self, filter: &str, case: Case, per_column: bool) -> Vec<usize> {
        if filter.is_empty() {
            return (0..self.rows.len()).collect();
        }
        let atom = Atom::new(
            filter,
            case.matching(),
            Normalization::Smart,
            AtomKind::Fuzzy,
            false,
        );
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buffer = Vec::new();
        let mut score = |text: &str| atom.score(Utf32Str::new(text, &mut buffer), &mut matcher);
        let mut scored: Vec<(usize, u16)> = (0..self.rows.len())
            .filter_map(|row| {
                let best = if per_column && !self.columns.is_empty() {
                    self.rows[row].iter().filter_map(|cell| score(cell)).max()
                } else {
                    score(self.name(row))
                };
                best.map(|best| (row, best))
            })
            .collect();
        // A stable sort, so equal matches keep their order.
        scored.sort_by_key(|&(_, score)| Reverse(score));
        scored.into_iter().map(|(row, _)| row).collect()
    }
}

/// A cell's text on one line.
fn one_line(text: String) -> String {
    if text.contains(['\n', '\r', '\t']) {
        text.replace(['\n', '\r', '\t'], " ")
    } else {
        text
    }
}

/// How the UI answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The text typed for a [`LineQuestion`].
    Line(String),
    /// The indexes picked for a [`PickQuestion`], in order.
    Picked(Vec<usize>),
    /// Nothing was picked.
    Cancelled,
}

/// The value `input list` returns for what was picked.
///
/// # Arguments
///
/// * `values` - The values the choices show, in order.
/// * `picked` - The indexes picked, in order, or `None` when cancelled.
/// * `multi` - Whether several could be picked, which returns a list.
/// * `index` - Return indexes rather than values.
/// * `span` - Where the call is.
///
/// # Returns
///
/// The picked value, a list of them, or nothing when cancelled.
pub fn picked_value(
    values: Vec<Value>,
    picked: Option<&[usize]>,
    multi: bool,
    index: bool,
    span: Span,
) -> Value {
    let Some(picked) = picked else {
        return Value::nothing(span);
    };
    let as_index = |row: usize| Value::int(i64::try_from(row).unwrap_or(i64::MAX), span);
    match (multi, index) {
        (true, true) => Value::list(picked.iter().copied().map(as_index).collect(), span),
        (true, false) => {
            let mut slots: Vec<Option<Value>> = values.into_iter().map(Some).collect();
            Value::list(
                picked
                    .iter()
                    .filter_map(|&row| slots.get_mut(row).and_then(Option::take))
                    .collect(),
                span,
            )
        }
        (false, true) => picked
            .first()
            .map_or_else(|| Value::nothing(span), |&row| as_index(row)),
        (false, false) => picked
            .first()
            .and_then(|&row| values.into_iter().nth(row))
            .unwrap_or_else(|| Value::nothing(span)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| text.to_string()).collect()
    }

    fn list(texts: &[&str]) -> Choices {
        Choices::new(
            Vec::new(),
            texts.iter().map(|text| vec![text.to_string()]).collect(),
        )
    }

    #[test]
    fn an_empty_answer_gives_the_default() {
        let question = LineQuestion {
            default: Some("blue".into()),
            ..LineQuestion::default()
        };

        assert_eq!(question.answer(""), "blue");
        assert_eq!(question.answer("red"), "red");
    }

    #[test]
    fn a_length_answers_on_its_own_and_cuts_the_text() {
        let question = LineQuestion {
            length: Some(2),
            ..LineQuestion::default()
        };

        assert!(!question.complete("y"));
        assert!(question.complete("ye"));
        assert_eq!(question.answer("yes"), "ye");
    }

    #[test]
    fn a_table_lines_up_under_its_columns() {
        let choices = Choices::new(
            strings(&["name", "size"]),
            vec![
                strings(&["a.txt", "1 kB"]),
                strings(&["bigger.rs", "10 kB"]),
            ],
        );

        let aligned = choices.aligned();

        assert_eq!(aligned.header.as_deref(), Some("name       size"));
        assert_eq!(aligned.lines, ["a.txt      1 kB", "bigger.rs  10 kB"]);
    }

    #[test]
    fn missing_cells_and_line_breaks_keep_rows_on_one_line() {
        let choices = Choices::new(
            strings(&["a", "b"]),
            vec![strings(&["one\ntwo"]), strings(&["x", "y"])],
        );

        let aligned = choices.aligned();

        assert_eq!(aligned.lines, ["one two", "x        y"]);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        let choices = Choices::new(
            strings(&["k", "v"]),
            vec![strings(&["\u{65e5}\u{672c}", "1"]), strings(&["abc", "2"])],
        );

        let aligned = choices.aligned();

        assert_eq!(aligned.lines, ["\u{65e5}\u{672c}  1", "abc   2"]);
    }

    #[test]
    fn an_empty_filter_keeps_everything_in_order() {
        let choices = list(&["b", "a"]);

        assert_eq!(choices.matching("", Case::Smart, false), [0, 1]);
    }

    #[test]
    fn the_filter_keeps_matches_best_first() {
        let choices = list(&["m_a_i_n", "README.md", "main"]);

        let kept = choices.matching("main", Case::Smart, false);

        assert_eq!(kept, [2, 0]);
    }

    #[test]
    fn smart_case_is_exact_only_with_capitals() {
        let choices = list(&["Apple", "apple"]);

        assert_eq!(choices.matching("apple", Case::Smart, false).len(), 2);
        assert_eq!(choices.matching("Apple", Case::Smart, false), [0]);
        assert_eq!(choices.matching("apple", Case::Sensitive, false), [1]);
        assert_eq!(choices.matching("APPLE", Case::Insensitive, false).len(), 2);
    }

    #[test]
    fn per_column_matching_does_not_span_columns() {
        let choices = Choices::new(
            strings(&["first", "last"]),
            vec![strings(&["ab", "cd"]), strings(&["abcd", "x"])],
        );

        assert_eq!(choices.matching("abcd", Case::Smart, false).len(), 2);
        assert_eq!(choices.matching("abcd", Case::Smart, true), [1]);
    }

    #[test]
    fn picks_become_values_indexes_or_nothing() {
        let span = Span::test_data();
        let values = || vec![Value::test_string("a"), Value::test_string("b")];

        let one = picked_value(values(), Some(&[1]), false, false, span);
        let index = picked_value(values(), Some(&[1]), false, true, span);
        let several = picked_value(values(), Some(&[1, 0]), true, false, span);
        let indexes = picked_value(values(), Some(&[0, 1]), true, true, span);
        let none = picked_value(values(), None, true, false, span);

        assert_eq!(one, Value::test_string("b"));
        assert_eq!(index, Value::test_int(1));
        assert_eq!(
            several,
            Value::test_list(vec![Value::test_string("b"), Value::test_string("a")])
        );
        assert_eq!(
            indexes,
            Value::test_list(vec![Value::test_int(0), Value::test_int(1)])
        );
        assert_eq!(none, Value::test_nothing());
    }

    #[test]
    fn a_choice_reads_as_its_cells_joined() {
        let choices = Choices::new(strings(&["a", "b"]), vec![strings(&["x", "y"])]);

        assert_eq!(choices.text(0), "x y");
        assert_eq!(choices.text(5), "");
    }
}
