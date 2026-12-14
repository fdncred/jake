//! Value Checklists: a column's distinct values with how many rows hold
//! each, its range when its values are ordered, and the `where` that keeps
//! what is checked.

use std::cmp::Ordering;
use std::collections::HashMap;

use nu_protocol::Value;
use nu_protocol::engine::EngineState;

use crate::refine::{self, Refinement};

/// One distinct value of a column.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The value as nushell code for a list, which also tells values
    /// apart: a word bare, anything else as a literal.
    pub literal: String,
    /// The value as a cell shows it.
    pub shown: String,
    /// How many rows hold it.
    pub count: usize,
}

/// What a column holds, for its checklist.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Distinct {
    /// Its distinct values, most common first.
    pub choices: Vec<Choice>,
    /// How many rows lack the column, which a `where` then reads as
    /// `column?`.
    pub missing: usize,
    /// The lowest and highest values as nushell code, when every value is
    /// a number, or every value a size, a duration or a date.
    pub range: Option<(String, String)>,
}

/// Which of a column's values can be ordered against each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Number,
    Size,
    Duration,
    Date,
}

fn order_of(value: &Value) -> Option<Order> {
    match value {
        Value::Int { .. } | Value::Float { .. } => Some(Order::Number),
        Value::Filesize { .. } => Some(Order::Size),
        Value::Duration { .. } => Some(Order::Duration),
        Value::Date { .. } => Some(Order::Date),
        _ => None,
    }
}

/// Counts the distinct values of one column of a list.
///
/// # Arguments
///
/// * `items` - The list's items.
/// * `column` - The column, or `None` for a list of plain values.
///
/// # Returns
///
/// The values, most common first and then in the order they first appear,
/// and the range when they can be ordered.
pub fn distinct(items: &[Value], column: Option<&str>) -> Distinct {
    // NUON needs an engine only to write closures, which have no literal.
    let engine_state = EngineState::new();
    let mut found: HashMap<String, usize> = HashMap::new();
    let mut choices: Vec<Choice> = Vec::new();
    // The first value of each choice, for sorting an ordered column.
    let mut firsts: Vec<&Value> = Vec::new();
    let mut missing = 0;
    let mut range: Option<(&Value, &Value)> = None;
    let mut order: Option<Option<Order>> = None;
    for item in items {
        let value = match (column, item) {
            (None, value) => Some(value),
            (Some(column), Value::Record { val, .. }) => val.get(column),
            (Some(_), _) => None,
        };
        let Some(value) = value else {
            missing += 1;
            continue;
        };
        let literal = match value {
            // A word needs no quotes in a list, which keeps the code short.
            Value::String { val, .. } if refine::is_bare(val) => val.clone(),
            _ => match refine::literal(value, &engine_state) {
                Ok(literal) => literal,
                Err(_) => continue,
            },
        };
        match found.get(&literal) {
            Some(&at) => choices[at].count += 1,
            None => {
                found.insert(literal.clone(), choices.len());
                firsts.push(value);
                choices.push(Choice {
                    literal,
                    shown: value.to_abbreviated_string(&nu_protocol::Config::default()),
                    count: 1,
                });
            }
        }
        if matches!(value, Value::Nothing { .. }) {
            continue;
        }
        // One kind of ordered value throughout, or no range at all.
        let kind = order_of(value);
        match order {
            None => order = Some(kind),
            Some(seen) if seen != kind => order = Some(None),
            Some(_) => {}
        }
        if kind.is_some() {
            range = Some(match range {
                None => (value, value),
                Some((low, high)) => (
                    if value.partial_cmp(low) == Some(Ordering::Less) {
                        value
                    } else {
                        low
                    },
                    if value.partial_cmp(high) == Some(Ordering::Greater) {
                        value
                    } else {
                        high
                    },
                ),
            });
        }
    }
    let ordered = order.flatten().is_some();
    let mut paired: Vec<(Choice, &Value)> = choices.into_iter().zip(firsts).collect();
    if ordered {
        // Lowest first, as a spreadsheet lists numbers; nushell orders null
        // last.
        paired.sort_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    } else {
        // A stable sort keeps first appearances in order among equal counts.
        paired.sort_by_key(|(choice, _)| std::cmp::Reverse(choice.count));
    }
    let choices: Vec<Choice> = paired.into_iter().map(|(choice, _)| choice).collect();
    let range = range.filter(|_| ordered).and_then(|(low, high)| {
        Some((
            refine::literal(low, &engine_state).ok()?,
            refine::literal(high, &engine_state).ok()?,
        ))
    });
    Distinct {
        choices,
        missing,
        range,
    }
}

/// The `where` that keeps the checked values: `in` the checked ones, or
/// `not-in` the unchecked ones when those are fewer, so the code stays
/// short. Values counted from only some of the rows always give `not-in`,
/// so rows holding a value the count never saw are kept.
///
/// # Arguments
///
/// * `column` - The column, or `None` for a list of plain values.
/// * `distinct` - The column's values.
/// * `checked` - Whether each of `distinct.choices` is checked.
/// * `every_row` - Whether `distinct` was counted from every row.
///
/// # Returns
///
/// `None` when every value is checked, which keeps every row, or none is.
pub fn among(
    column: Option<&str>,
    distinct: &Distinct,
    checked: &[bool],
    every_row: bool,
) -> Option<Refinement> {
    let picked = |want: bool| -> Vec<String> {
        distinct
            .choices
            .iter()
            .zip(checked)
            .filter(|(_, checked)| **checked == want)
            .map(|(choice, _)| choice.literal.clone())
            .collect()
    };
    let (kept, dropped) = (picked(true), picked(false));
    if kept.is_empty() || dropped.is_empty() {
        return None;
    }
    let keep = every_row && kept.len() <= dropped.len();
    Some(Refinement::Among {
        column: column.map(str::to_string),
        optional: distinct.missing > 0,
        literals: if keep { kept } else { dropped },
        keep,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nu_protocol::record;

    fn files() -> Vec<Value> {
        let row = |kind: &str, size: i64| {
            Value::test_record(record! {
                "type" => Value::test_string(kind),
                "size" => Value::test_filesize(size),
            })
        };
        vec![
            row("file", 2_000),
            row("dir", 0),
            row("file", 10_000),
            row("symlink", 1_000),
            row("file", 500),
        ]
    }

    #[test]
    fn values_are_counted_most_common_first() {
        let found = distinct(&files(), Some("type"));

        let counts: Vec<(&str, usize)> = found
            .choices
            .iter()
            .map(|choice| (choice.literal.as_str(), choice.count))
            .collect();

        assert_eq!(counts, [("file", 3), ("dir", 1), ("symlink", 1)]);
        assert_eq!(found.missing, 0);
        assert_eq!(found.range, None, "strings have no range");
    }

    #[test]
    fn ordered_values_have_a_range() {
        let sizes = distinct(&files(), Some("size"));
        let mixed = distinct(
            &[
                Value::test_int(3),
                Value::test_string("x"),
                Value::test_int(1),
            ],
            None,
        );
        let numbers = distinct(
            &[
                Value::test_int(3),
                Value::test_float(0.5),
                Value::test_nothing(),
            ],
            None,
        );

        assert_eq!(sizes.range, Some(("0b".into(), "10kb".into())));
        let listed: Vec<&str> = sizes
            .choices
            .iter()
            .map(|choice| choice.literal.as_str())
            .collect();
        assert_eq!(listed, ["0b", "500b", "1kb", "2kb", "10kb"], "lowest first");
        assert_eq!(mixed.range, None);
        assert_eq!(numbers.range, Some(("0.5".into(), "3".into())));
    }

    #[test]
    fn rows_without_the_column_are_counted_apart() {
        let items = [
            Value::test_record(record! { "a" => Value::test_int(1) }),
            Value::test_record(record! { "b" => Value::test_int(2) }),
            Value::test_int(3),
        ];

        let found = distinct(&items, Some("a"));

        assert_eq!(found.missing, 2);
        assert_eq!(found.choices.len(), 1);
    }

    #[test]
    fn the_shorter_list_is_written() {
        let found = distinct(&files(), Some("type"));

        let keep_one = among(Some("type"), &found, &[false, true, false], true);
        let drop_one = among(Some("type"), &found, &[true, true, false], true);

        assert_eq!(
            keep_one,
            Some(Refinement::Among {
                column: Some("type".into()),
                optional: false,
                literals: vec!["dir".into()],
                keep: true,
            })
        );
        assert!(matches!(
            drop_one,
            Some(Refinement::Among { keep: false, ref literals, .. }) if literals == &["symlink"]
        ));
        assert_eq!(among(Some("type"), &found, &[true; 3], true), None);
        assert_eq!(among(Some("type"), &found, &[false; 3], true), None);
    }

    #[test]
    fn values_from_some_rows_drop_only_the_unchecked() {
        let found = distinct(&files(), Some("type"));

        let keep_one = among(Some("type"), &found, &[false, true, false], false);

        assert!(matches!(
            keep_one,
            Some(Refinement::Among { keep: false, ref literals, .. })
                if literals == &["file", "symlink"]
        ));
    }
}
