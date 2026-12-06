//! What changed between two drawings of a table.

use std::collections::HashSet;

use crate::model::Table;

/// The cells of `new` that differ from `old`: rows are matched by
/// position and columns by name, so a cell counts as changed when its text
/// differs or its row or column is new.
///
/// # Arguments
///
/// * `old` - The table as it was.
/// * `new` - The table as it is now.
///
/// # Returns
///
/// Each changed cell as (row, data column) in `new`.
pub fn changed_cells(old: &Table, new: &Table) -> HashSet<(usize, usize)> {
    // Where each of `new`'s columns sits in `old`, if it was there.
    let old_columns: Vec<Option<usize>> = new
        .columns
        .iter()
        .map(|column| old.columns.iter().position(|old| old.name == column.name))
        .collect();
    let mut changed = HashSet::new();
    for (row, cells) in new.rows.iter().enumerate() {
        let before = old.rows.get(row);
        for (column, cell) in cells.cells.iter().enumerate() {
            let was = before
                .zip(old_columns.get(column).copied().flatten())
                .and_then(|(before, old_column)| before.cells.get(old_column));
            if was.is_none_or(|was| was.text != cell.text) {
                changed.insert((row, column));
            }
        }
    }
    changed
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
    fn changed_text_and_new_rows_are_marked() {
        let old = table("[[name n]; [a 1] [b 2]]");
        let new = table("[[name n]; [a 1] [b 3] [c 4]]");

        let changed = changed_cells(&old, &new);

        assert_eq!(changed, HashSet::from([(1, 1), (2, 0), (2, 1)]));
    }

    #[test]
    fn columns_match_by_name_and_new_ones_are_marked() {
        let old = table("[[n name]; [1 a]]");
        let new = table("[[name n extra]; [a 1 x]]");

        let changed = changed_cells(&old, &new);

        assert_eq!(changed, HashSet::from([(0, 2)]));
    }

    #[test]
    fn the_same_table_has_no_changes() {
        let old = table("[[name n]; [a 1]]");

        assert!(changed_cells(&old, &old).is_empty());
    }
}
