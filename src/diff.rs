//! What differs between two results: the cells a Live Entry's rerun changed,
//! and the Comparison of two results, row by row or line by line.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui::SharedString;
use similar::{ChangeTag, TextDiff};

use crate::copy;
use crate::model::{Align, Cell, Column, Line, Paint, Row, Span, Table, TableKind, TextStyle};

/// How a cell is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// It changed since a Live Entry's last run.
    Changed,
    /// It is new in a Comparison.
    Added,
    /// It is gone in a Comparison.
    Removed,
}

/// Marked cells, by (row, data column).
pub type Marks = HashMap<(usize, usize), Mark>;

/// How the rows of two tables pair up.
#[derive(Debug, PartialEq, Eq)]
struct Pairing {
    /// The column rows were matched by, or `None` when matched by position.
    key: Option<SharedString>,
    /// Each row of either table, in order, as (old row, new row).
    pairs: Vec<(Option<usize>, Option<usize>)>,
}

/// The leftmost column both tables have whose texts are non-empty and
/// unique in each, as (old column, new column).
fn key_columns(old: &Table, new: &Table) -> Option<(usize, usize)> {
    new.columns
        .iter()
        .enumerate()
        .find_map(|(new_column, column)| {
            let old_column = old.columns.iter().position(|old| old.name == column.name)?;
            (identifies(old, old_column) && identifies(new, new_column))
                .then_some((old_column, new_column))
        })
}

/// Whether every row has a non-empty text in `column`, no two the same.
fn identifies(table: &Table, column: usize) -> bool {
    let mut seen = HashSet::with_capacity(table.rows.len());
    table.rows.iter().all(|row| {
        row.cells
            .get(column)
            .is_some_and(|cell| !cell.text.is_empty() && seen.insert(&cell.text))
    })
}

/// Pairs rows by a key column when there is one, else by position. Rows
/// only `old` has come just before the first row after them in `old` that
/// is still there, so they show near where they were.
fn pair_rows(old: &Table, new: &Table) -> Pairing {
    let Some((old_key, new_key)) = key_columns(old, new) else {
        let pairs = (0..old.rows.len().max(new.rows.len()))
            .map(|row| {
                (
                    (row < old.rows.len()).then_some(row),
                    (row < new.rows.len()).then_some(row),
                )
            })
            .collect();
        return Pairing { key: None, pairs };
    };
    let old_rows: HashMap<&str, usize> = old
        .rows
        .iter()
        .enumerate()
        .filter_map(|(row, cells)| Some((cells.cells.get(old_key)?.text.as_ref(), row)))
        .collect();
    let was: Vec<Option<usize>> = new
        .rows
        .iter()
        .map(|row| {
            let key = row.cells.get(new_key)?;
            old_rows.get(key.text.as_ref()).copied()
        })
        .collect();
    let mut kept = vec![false; old.rows.len()];
    for &row in was.iter().flatten() {
        kept[row] = true;
    }
    let mut gone = (0..old.rows.len()).filter(|&row| !kept[row]).peekable();
    let mut pairs = Vec::with_capacity(old.rows.len().max(new.rows.len()));
    for (row, was) in was.into_iter().enumerate() {
        if let Some(was) = was {
            while let Some(old_row) = gone.next_if(|&old_row| old_row < was) {
                pairs.push((Some(old_row), None));
            }
        }
        pairs.push((was, Some(row)));
    }
    pairs.extend(gone.map(|old_row| (Some(old_row), None)));
    Pairing {
        key: Some(new.columns[new_key].name.clone()),
        pairs,
    }
}

/// Where each of `new`'s columns sits in `old`, if it is there.
fn shared_columns(old: &Table, new: &Table) -> Vec<Option<usize>> {
    new.columns
        .iter()
        .map(|column| old.columns.iter().position(|old| old.name == column.name))
        .collect()
}

/// Whether two cells, either of which may be past the end of a short row,
/// show the same: the same text and, for nested values, the same value.
fn same(old: Option<&Cell>, new: Option<&Cell>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => old.text == new.text && old.nested == new.nested,
        (Some(cell), None) | (None, Some(cell)) => cell.text.is_empty(),
        (None, None) => true,
    }
}

/// The cells of `new` that differ from `old`, marked as changed: a cell
/// whose row or column is new, or whose text or nested value differs.
///
/// # Arguments
///
/// * `old` - The table as it was.
/// * `new` - The table as it is now.
///
/// # Returns
///
/// Each changed cell, by (row, data column) in `new`.
pub fn changed_cells(old: &Table, new: &Table) -> Marks {
    let shared = shared_columns(old, new);
    let mut marks = Marks::new();
    for (was, now) in pair_rows(old, new).pairs {
        let Some(now) = now else {
            continue;
        };
        for (column, cell) in new.rows[now].cells.iter().enumerate() {
            let before = was
                .zip(shared.get(column).copied().flatten())
                .map(|(was, old_column)| old.rows[was].cells.get(old_column));
            if before.is_none_or(|before| !same(before, Some(cell))) {
                marks.insert((now, column), Mark::Changed);
            }
        }
    }
    marks
}

/// How many rows a Comparison found of each kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Rows in both, with a cell that differs.
    pub changed: usize,
    /// Rows only the new table has.
    pub added: usize,
    /// Rows only the old table has.
    pub removed: usize,
    /// Rows in both that are the same.
    pub same: usize,
}

/// Two tables compared: only the rows that differ, each after a `change`
/// cell saying what happened to it. A changed row shows twice, as it `was`
/// and as it is `now`, with the cells that differ marked.
#[derive(Clone, Debug)]
pub struct TableComparison {
    /// The rows that differ.
    pub table: Table,
    /// The cells to mark, by (row, data column) in `table`.
    pub marks: Marks,
    /// How many rows of each kind.
    pub counts: Counts,
    /// The column rows were matched by, or `None` when by position.
    pub key: Option<SharedString>,
    /// Columns only the new table has.
    pub columns_added: Vec<SharedString>,
    /// Columns only the old table has.
    pub columns_removed: Vec<SharedString>,
}

impl TableComparison {
    /// Whether nothing differs.
    pub fn is_same(&self) -> bool {
        self.table.rows.is_empty()
            && self.columns_added.is_empty()
            && self.columns_removed.is_empty()
    }

    /// One line saying what was found, such as `matched by name:
    /// 1 changed, 2 added, 0 removed, 40 the same`.
    pub fn summary(&self) -> String {
        let matched = match &self.key {
            Some(key) if key.is_empty() => "matched by value".to_string(),
            Some(key) => format!("matched by {key}"),
            None => "matched by position".to_string(),
        };
        let Counts {
            changed,
            added,
            removed,
            same,
        } = self.counts;
        let mut summary = format!(
            "{matched}: {changed} changed, {added} added, {removed} removed, {same} the same"
        );
        for (label, columns) in [
            ("new columns", &self.columns_added),
            ("columns gone", &self.columns_removed),
        ] {
            if !columns.is_empty() {
                let names: Vec<&str> = columns.iter().map(SharedString::as_ref).collect();
                summary.push_str(&format!("; {label}: {}", names.join(", ")));
            }
        }
        summary
    }
}

/// The `change` cell that starts a Comparison row, in a basic ANSI color.
fn change_cell(change: &'static str, color: u8) -> Cell {
    Cell {
        text: change.into(),
        style: TextStyle {
            fg: Some(Paint::Ansi(color)),
            ..TextStyle::default()
        },
        ..Cell::default()
    }
}

/// Where a Comparison column's cells come from: (old column, new column).
type Source = (Option<usize>, Option<usize>);

/// The ANSI colors a Comparison's added and removed rows are named in.
const ADDED_COLOR: u8 = 2;
const REMOVED_COLOR: u8 = 1;

/// Compares two tables row by row.
///
/// Rows are matched by the leftmost column both have whose values are
/// unique and non-empty in each, such as `name` for `ls`, else by
/// position. Only cells of columns both have are compared.
///
/// # Arguments
///
/// * `old` - The result compared from.
/// * `new` - The result compared with.
///
/// # Returns
///
/// The rows that differ, marked, with counts and the key used.
pub fn compare_tables(old: &Table, new: &Table) -> TableComparison {
    let pairing = pair_rows(old, new);
    let shared = shared_columns(old, new);
    let old_only: Vec<usize> = (0..old.columns.len())
        .filter(|&column| !shared.contains(&Some(column)))
        .collect();
    // Where each column after `change` comes from.
    let sources: Vec<Source> = shared
        .iter()
        .enumerate()
        .map(|(new_column, &old_column)| (old_column, Some(new_column)))
        .chain(old_only.iter().map(|&old_column| (Some(old_column), None)))
        .collect();
    let mut columns = Vec::with_capacity(sources.len() + 1);
    columns.push(Column {
        name: "change".into(),
        align: Align::Left,
    });
    columns.extend(new.columns.iter().cloned());
    columns.extend(old_only.iter().map(|&column| old.columns[column].clone()));

    let mut rows = Vec::new();
    let mut marks = Marks::new();
    let mut counts = Counts::default();
    // Adds a row of `change` with the cells `pick` chooses, marking those
    // `marked` says, as data columns after `change`.
    let mut push = |change: &'static str,
                    color: u8,
                    mark: Mark,
                    pick: &dyn Fn(&Source) -> Option<Cell>,
                    marked: &dyn Fn(usize) -> bool| {
        let row = rows.len();
        let mut cells = Vec::with_capacity(sources.len() + 1);
        cells.push(change_cell(change, color));
        cells.extend(
            sources
                .iter()
                .map(|source| pick(source).unwrap_or_default()),
        );
        for column in (0..sources.len()).filter(|&column| marked(column)) {
            marks.insert((row, column + 1), mark);
        }
        rows.push(Row { index: None, cells });
    };
    for (was, now) in pairing.pairs {
        let old_cell = |row: usize, column: Option<usize>| -> Option<&Cell> {
            column.and_then(|column| old.rows[row].cells.get(column))
        };
        let new_cell = |row: usize, column: Option<usize>| -> Option<&Cell> {
            column.and_then(|column| new.rows[row].cells.get(column))
        };
        match (was, now) {
            (Some(was), Some(now)) => {
                let differs: Vec<bool> = sources
                    .iter()
                    .map(|&(old_column, new_column)| {
                        old_column.is_some()
                            && new_column.is_some()
                            && !same(old_cell(was, old_column), new_cell(now, new_column))
                    })
                    .collect();
                if !differs.contains(&true) {
                    counts.same += 1;
                    continue;
                }
                counts.changed += 1;
                push(
                    "was",
                    REMOVED_COLOR,
                    Mark::Removed,
                    &|&(old_column, _)| old_cell(was, old_column).cloned(),
                    &|column| differs[column],
                );
                push(
                    "now",
                    ADDED_COLOR,
                    Mark::Added,
                    &|&(_, new_column)| new_cell(now, new_column).cloned(),
                    &|column| differs[column],
                );
            }
            (None, Some(now)) => {
                counts.added += 1;
                push(
                    "added",
                    ADDED_COLOR,
                    Mark::Added,
                    &|&(_, new_column)| new_cell(now, new_column).cloned(),
                    &|_| true,
                );
            }
            (Some(was), None) => {
                counts.removed += 1;
                push(
                    "removed",
                    REMOVED_COLOR,
                    Mark::Removed,
                    &|&(old_column, _)| old_cell(was, old_column).cloned(),
                    &|_| true,
                );
            }
            (None, None) => {}
        }
    }
    let columns_added = shared
        .iter()
        .zip(&new.columns)
        .filter(|(old_column, _)| old_column.is_none())
        .map(|(_, column)| column.name.clone())
        .collect();
    let columns_removed = old_only
        .iter()
        .map(|&column| old.columns[column].name.clone())
        .collect();
    TableComparison {
        table: Table {
            kind: TableKind::List,
            columns,
            header: true,
            index: false,
            rows,
            request: Arc::default(),
            text: None,
            // The cells keep their colors; metadata could carry a `chart`
            // request, which would draw the Comparison as a chart.
            metadata: None,
            omitted: 0,
        },
        marks,
        counts,
        key: pairing.key,
        columns_added,
        columns_removed,
    }
}

/// How many lines of context a text Comparison keeps around each change.
const CONTEXT_LINES: usize = 3;
/// How long a text Comparison may look for the smallest difference before
/// it settles for a larger one.
const DIFF_TIMEOUT: Duration = Duration::from_secs(2);

/// Two texts compared line by line.
#[derive(Clone, Debug, PartialEq)]
pub struct TextComparison {
    /// The changed lines, marked `+` or `-`, with a little context, and
    /// `...` between distant changes.
    pub lines: Vec<Line>,
    /// How many lines only the new text has.
    pub added: usize,
    /// How many lines only the old text has.
    pub removed: usize,
}

impl TextComparison {
    /// One line saying what was found.
    pub fn summary(&self) -> String {
        format!("{} lines added, {} removed", self.added, self.removed)
    }
}

/// One line of a text Comparison.
fn diff_line(text: String, fg: Option<Paint>, dimmed: bool) -> Line {
    vec![Span {
        text: text.into(),
        style: TextStyle {
            fg,
            dimmed,
            ..TextStyle::default()
        },
    }]
}

/// `text` ending in a newline. A last line without one would differ from
/// the same line with one, so a line added after it would show it as
/// changed too.
fn ended(text: &str) -> Cow<'_, str> {
    if text.ends_with('\n') {
        text.into()
    } else {
        format!("{text}\n").into()
    }
}

/// Compares two texts line by line.
///
/// # Arguments
///
/// * `old` - The text compared from.
/// * `new` - The text compared with.
///
/// # Returns
///
/// The lines that differ, with context, and how many were added and removed.
pub fn compare_texts(old: &str, new: &str) -> TextComparison {
    let (old, new) = (ended(old), ended(new));
    let diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(&old, &new);
    let mut lines = Vec::new();
    let (mut added, mut removed) = (0, 0);
    for (group, ops) in diff.grouped_ops(CONTEXT_LINES).iter().enumerate() {
        if group > 0 {
            lines.push(diff_line("...".to_string(), None, true));
        }
        for change in ops.iter().flat_map(|op| diff.iter_changes(op)) {
            let text = change.value().trim_end_matches(['\n', '\r']);
            let line = match change.tag() {
                ChangeTag::Delete => {
                    removed += 1;
                    diff_line(format!("- {text}"), Some(Paint::Ansi(REMOVED_COLOR)), false)
                }
                ChangeTag::Insert => {
                    added += 1;
                    diff_line(format!("+ {text}"), Some(Paint::Ansi(ADDED_COLOR)), false)
                }
                ChangeTag::Equal => diff_line(format!("  {text}"), None, true),
            };
            lines.push(line);
        }
    }
    TextComparison {
        lines,
        added,
        removed,
    }
}

/// One result to compare: a table, or text.
#[derive(Clone, Debug)]
pub enum Side {
    /// A table, as drawn.
    Table(Table),
    /// Text, without styles.
    Text(String),
}

impl Side {
    /// Its plain text: a table aligned as the Transcript copies it.
    fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Table(table) => copy::whole(table).into(),
            Self::Text(text) => text.as_str().into(),
        }
    }
}

/// What comparing two results found.
#[derive(Clone, Debug)]
pub enum Comparison {
    /// Both were tables. Boxed, as it is much the larger.
    Tables(Box<TableComparison>),
    /// At least one was text, so both were compared as text.
    Texts(TextComparison),
}

/// Compares two results: two tables row by row, anything else line by
/// line, a table as its aligned text.
///
/// # Arguments
///
/// * `old` - The result compared from.
/// * `new` - The result compared with.
///
/// # Returns
///
/// What differs.
pub fn compare(old: &Side, new: &Side) -> Comparison {
    match (old, new) {
        (Side::Table(old), Side::Table(new)) => {
            Comparison::Tables(Box::new(compare_tables(old, new)))
        }
        (Side::Table(_) | Side::Text(_), Side::Table(_) | Side::Text(_)) => {
            Comparison::Texts(compare_texts(&old.text(), &new.text()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;
    use crate::format::Formatter;
    use crate::model::{Body, plain_text};

    /// The Table `nuon` (a NUON literal) is drawn as.
    fn table(nuon: &str) -> Table {
        let snapshot = test_snapshot();
        let value = nuon::from_nuon(nuon, None).expect("nuon parses");
        match Formatter::new(&snapshot.engine_state, &snapshot.stack, None).body(&value) {
            Some(Body::Table(table)) => table,
            Some(_) | None => panic!("`{nuon}` is not a table"),
        }
    }

    /// Each row of a Comparison's table as its cell texts.
    fn texts(comparison: &TableComparison) -> Vec<Vec<String>> {
        comparison
            .table
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text.to_string()).collect())
            .collect()
    }

    #[test]
    fn changed_text_and_new_rows_are_marked() {
        let old = table("[[n v]; [1 a] [2 b]]");
        let new = table("[[n v]; [1 a] [2 c] [3 d]]");

        let changed = changed_cells(&old, &new);

        assert_eq!(
            changed,
            Marks::from([
                ((1, 1), Mark::Changed),
                ((2, 0), Mark::Changed),
                ((2, 1), Mark::Changed)
            ])
        );
    }

    #[test]
    fn columns_match_by_name_and_new_ones_are_marked() {
        let old = table("[[n name]; [1 a]]");
        let new = table("[[name n extra]; [a 1 x]]");

        let changed = changed_cells(&old, &new);

        assert_eq!(changed, Marks::from([((0, 2), Mark::Changed)]));
    }

    #[test]
    fn a_row_inserted_by_key_marks_only_itself() {
        let old = table("[[name size]; [a 1] [c 3]]");
        let new = table("[[name size]; [a 1] [b 2] [c 3]]");

        let changed = changed_cells(&old, &new);

        assert_eq!(
            changed,
            Marks::from([((1, 0), Mark::Changed), ((1, 1), Mark::Changed)])
        );
    }

    #[test]
    fn nested_values_that_differ_are_changed() {
        let old = table("[[name files]; [a [1 2]]]");
        let new = table("[[name files]; [a [1 3]]]");

        let changed = changed_cells(&old, &new);

        assert_eq!(changed, Marks::from([((0, 1), Mark::Changed)]));
    }

    #[test]
    fn the_same_table_has_no_changes() {
        let old = table("[[name n]; [a 1]]");

        assert!(changed_cells(&old, &old).is_empty());
    }

    #[test]
    fn reordered_rows_with_a_key_are_the_same() {
        let old = table("[[name size]; [a 1] [b 2] [c 3]]");
        let new = table("[[name size]; [c 3] [a 1] [b 2]]");

        let comparison = compare_tables(&old, &new);

        assert!(comparison.is_same());
        assert_eq!(comparison.key.as_deref(), Some("name"));
        assert_eq!(comparison.counts.same, 3);
    }

    #[test]
    fn changed_rows_show_as_they_were_and_are() {
        let old = table("[[name size]; [a 1] [gone 9] [b 2]]");
        let new = table("[[name size]; [a 1] [b 5] [new 7]]");

        let comparison = compare_tables(&old, &new);

        assert_eq!(
            texts(&comparison),
            [
                ["removed", "gone", "9"],
                ["was", "b", "2"],
                ["now", "b", "5"],
                ["added", "new", "7"],
            ]
        );
        assert_eq!(comparison.marks.get(&(1, 2)), Some(&Mark::Removed));
        assert_eq!(comparison.marks.get(&(2, 2)), Some(&Mark::Added));
        assert_eq!(comparison.marks.get(&(2, 1)), None);
        assert_eq!(comparison.marks.get(&(3, 1)), Some(&Mark::Added));
        assert_eq!(
            comparison.counts,
            Counts {
                changed: 1,
                added: 1,
                removed: 1,
                same: 1
            }
        );
    }

    #[test]
    fn duplicate_keys_fall_back_to_position() {
        let old = table("[[name size]; [a 1] [a 1]]");
        let new = table("[[name size]; [a 1] [a 3]]");

        let comparison = compare_tables(&old, &new);

        assert_eq!(comparison.key, None);
        assert_eq!(texts(&comparison), [["was", "a", "1"], ["now", "a", "3"]]);
        assert!(
            comparison
                .summary()
                .starts_with("matched by position: 1 changed")
        );
    }

    #[test]
    fn records_match_by_their_keys() {
        let old = table("{a: 1, b: 2}");
        let new = table("{b: 2, a: 3, c: 4}");

        let comparison = compare_tables(&old, &new);

        assert_eq!(comparison.key.as_deref(), Some("key"));
        assert_eq!(
            texts(&comparison),
            [["was", "a", "1"], ["now", "a", "3"], ["added", "c", "4"]]
        );
    }

    #[test]
    fn columns_only_one_side_has_are_listed_not_compared() {
        let old = table("[[name gone]; [a 1]]");
        let new = table("[[name extra]; [a 2]]");

        let comparison = compare_tables(&old, &new);

        assert!(comparison.table.rows.is_empty());
        assert!(!comparison.is_same());
        assert_eq!(
            comparison.summary(),
            "matched by name: 0 changed, 0 added, 0 removed, 1 the same; \
             new columns: extra; columns gone: gone"
        );
    }

    #[test]
    fn texts_show_changed_lines_with_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\n";

        let comparison = compare_texts(old, new);

        let shown: Vec<String> = comparison
            .lines
            .iter()
            .map(|line| plain_text(std::slice::from_ref(line)))
            .collect();
        assert_eq!(
            shown,
            [
                "  a", "- b", "+ B", "  c", "  d", "  e", "...", "  h", "  i", "  j", "+ k"
            ]
        );
        assert_eq!((comparison.added, comparison.removed), (2, 1));
    }

    #[test]
    fn a_last_line_without_a_newline_is_not_a_change() {
        let comparison = compare_texts("a\nb", "a\nb\nc");

        let shown: Vec<String> = comparison
            .lines
            .iter()
            .map(|line| plain_text(std::slice::from_ref(line)))
            .collect();
        assert_eq!(shown, ["  a", "  b", "+ c"]);
    }

    #[test]
    fn a_table_and_text_compare_as_text() {
        let old = Side::Table(table("[[name]; [a] [b]]"));
        let new = Side::Text(copy::whole(&table("[[name]; [a] [c]]")));

        let comparison = compare(&old, &new);

        let Comparison::Texts(texts) = comparison else {
            panic!("a table and text should compare as text");
        };
        assert_eq!((texts.added, texts.removed), (1, 1));
    }
}
