//! Column profiles: what a column of a Table holds, at a glance. The kinds
//! of value in it, how many cells are empty or distinct, its lowest and
//! highest values, and how its numbers spread.

use std::collections::HashSet;

use gpui::SharedString;

use crate::chart::{self, Extent};
use crate::model::{Table, ValueKind};

/// How many ranges a profile counts a column's numbers in.
pub const PROFILE_BINS: usize = 10;

/// A column's lowest and highest values.
#[derive(Clone, Debug, PartialEq)]
pub enum Extremes {
    /// Numbers, sizes, durations or dates, as their place on a number line.
    Numbers {
        /// The kind most cells hold, which says how to write the ends.
        kind: ValueKind,
        /// The lowest and highest.
        extent: Extent,
    },
    /// Text, first and last in alphabetical order.
    Text {
        /// The first.
        first: SharedString,
        /// The last.
        last: SharedString,
    },
}

/// What one column of a Table holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// Its cells, one per row.
    pub rows: usize,
    /// Cells holding nothing or empty text.
    pub empty: usize,
    /// Distinct texts among the cells that are not empty.
    pub unique: usize,
    /// How many cells hold each kind of value, most first.
    pub kinds: Vec<(ValueKind, usize)>,
    /// The lowest and highest values, for numbers and text.
    pub extremes: Option<Extremes>,
    /// How the column's numbers spread, as counts in equal ranges from
    /// lowest to highest; empty when it holds no numbers.
    pub bins: Vec<usize>,
}

impl Profile {
    /// Profiles one column of `table`.
    ///
    /// # Arguments
    ///
    /// * `table` - The rows so far.
    /// * `column` - A data column, not counting the index.
    ///
    /// # Returns
    ///
    /// The profile, which for a column no row has counts every cell empty.
    pub fn of(table: &Table, column: usize) -> Self {
        let kinds = table.kind_counts(column);
        let main = kinds.first().map_or(ValueKind::Nothing, |&(kind, _)| kind);
        let mut seen: HashSet<&str> = HashSet::with_capacity(table.rows.len());
        let mut empty = 0;
        let mut numbers = Vec::new();
        let mut first: Option<&SharedString> = None;
        let mut last: Option<&SharedString> = None;
        for row in &table.rows {
            let Some(cell) = row.cells.get(column) else {
                empty += 1;
                continue;
            };
            if cell.kind == ValueKind::Nothing || cell.text.is_empty() {
                empty += 1;
                continue;
            }
            seen.insert(&cell.text);
            if cell.kind != main {
                continue;
            }
            match cell.number {
                Some(number) => numbers.push(number),
                None if main == ValueKind::String => {
                    first = Some(first.map_or(&cell.text, |first| first.min(&cell.text)));
                    last = Some(last.map_or(&cell.text, |last| last.max(&cell.text)));
                }
                None => {}
            }
        }
        let extremes = match (Extent::of(numbers.iter().copied()), first, last) {
            (Some(extent), _, _) => Some(Extremes::Numbers { kind: main, extent }),
            (None, Some(first), Some(last)) => Some(Extremes::Text {
                first: first.clone(),
                last: last.clone(),
            }),
            (None, Some(_) | None, Some(_) | None) => None,
        };
        let bins = chart::histogram(&numbers, PROFILE_BINS)
            .into_iter()
            .map(|(_, count)| count)
            .collect();
        Self {
            rows: table.rows.len(),
            empty,
            unique: seen.len(),
            kinds,
            extremes,
            bins,
        }
    }

    /// The kinds as a line, such as `filesize 40 · string 2`, or `empty`.
    pub fn kinds_line(&self) -> String {
        if self.kinds.is_empty() {
            return "empty".to_string();
        }
        self.kinds
            .iter()
            .map(|(kind, count)| format!("{} {count}", kind.label()))
            .collect::<Vec<_>>()
            .join(" \u{00b7} ")
    }

    /// The lowest and highest values, written as the table writes them.
    pub fn extremes_line(&self) -> Option<String> {
        match self.extremes.as_ref()? {
            Extremes::Numbers { kind, extent } => Some(format!(
                "{} to {}",
                chart::format_value(*kind, extent.low),
                chart::format_value(*kind, extent.high),
            )),
            Extremes::Text { first, last } => Some(format!("{first} to {last}")),
        }
    }
}

/// Where a column's data bars start and end: its numbers, sizes and
/// durations, but not dates, which have no zero to grow from. `None` when
/// the column holds none of them.
///
/// # Arguments
///
/// * `table` - The rows.
/// * `column` - A data column, not counting the index.
pub fn bar_extent(table: &Table, column: usize) -> Option<Extent> {
    Extent::of(
        table
            .rows
            .iter()
            .filter_map(|row| bar_number(row.cells.get(column)?)),
    )
}

/// A cell's number when it gets a data bar.
pub fn bar_number(cell: &crate::model::Cell) -> Option<f64> {
    match cell.kind {
        ValueKind::Int | ValueKind::Float | ValueKind::Filesize | ValueKind::Duration => {
            cell.number
        }
        ValueKind::Date
        | ValueKind::String
        | ValueKind::Bool
        | ValueKind::Nothing
        | ValueKind::List
        | ValueKind::Record
        | ValueKind::Other => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;
    use crate::format::Formatter;
    use crate::model::Body;

    /// The Table `nuon` (a NUON literal) is drawn as.
    fn table(nuon: &str) -> Table {
        let snapshot = test_snapshot();
        let value = nuon::from_nuon(nuon, None).expect("nuon parses");
        match Formatter::new(&snapshot.engine_state, &snapshot.stack, None).body(&value) {
            Some(Body::Table(table)) => table,
            Some(_) | None => panic!("`{nuon}` is not a table"),
        }
    }

    #[test]
    fn numbers_profile_with_extremes_and_bins() {
        let table = table("[[size]; [1kb] [2kb] [2kb] [10kb] [null]]");

        let profile = Profile::of(&table, 0);

        assert_eq!(profile.rows, 5);
        assert_eq!(profile.empty, 1);
        assert_eq!(profile.unique, 3);
        assert_eq!(profile.kinds, vec![(ValueKind::Filesize, 4)]);
        assert_eq!(profile.kinds_line(), "filesize 4");
        assert_eq!(
            profile.extremes_line().as_deref(),
            Some("1.0 kB to 10.0 kB")
        );
        assert_eq!(profile.bins.len(), PROFILE_BINS);
        assert_eq!(profile.bins.iter().sum::<usize>(), 4);
        assert_eq!(profile.bins[..2], [1, 2]);
        assert_eq!(profile.bins[PROFILE_BINS - 1], 1);
    }

    #[test]
    fn text_profiles_first_and_last_and_mixed_kinds() {
        let table = table("[[name]; [pear] [apple] [7] [fig]]");

        let profile = Profile::of(&table, 0);

        assert_eq!(
            profile.kinds,
            vec![(ValueKind::String, 3), (ValueKind::Int, 1)]
        );
        assert_eq!(profile.kinds_line(), "string 3 \u{00b7} int 1");
        assert_eq!(profile.extremes_line().as_deref(), Some("apple to pear"));
        assert!(profile.bins.is_empty());
    }

    #[test]
    fn missing_columns_count_as_empty() {
        let table = table("[{a: 1} {b: 2}]");

        let profile = Profile::of(&table, 0);

        assert_eq!(profile.empty, 1);
        assert_eq!(profile.unique, 1);
    }

    #[test]
    fn bars_cover_numbers_but_not_dates_or_text() {
        let table = table("[[n when name]; [-2 2024-01-01 a] [6 2024-02-01 b]]");

        assert_eq!(bar_extent(&table, 0), Some(Extent { low: -2., high: 6. }));
        assert_eq!(bar_extent(&table, 1), None);
        assert_eq!(bar_extent(&table, 2), None);
    }
}
