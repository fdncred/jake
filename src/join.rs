//! The Join Builder's model: which rows of two tables pair up, and the
//! `join` that pairs them.

use std::borrow::Cow;
use std::collections::HashSet;

use nu_protocol::{Config, Value};

use crate::refine::{member, subject};

/// Which rows a join keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// Rows with a partner on the other side.
    #[default]
    Inner,
    /// Every row of the first table, with its partner's columns if it has
    /// one.
    Left,
    /// Every row of the second table, likewise.
    Right,
    /// Every row of both.
    Outer,
    /// Rows of the first table with no partner, and none of the second's
    /// columns.
    Anti,
}

impl Kind {
    /// Every kind, in the order the builder offers them.
    pub const ALL: [Self; 5] = [
        Self::Inner,
        Self::Left,
        Self::Right,
        Self::Outer,
        Self::Anti,
    ];

    /// Its name on the builder's chips.
    pub fn name(self) -> &'static str {
        match self {
            Self::Inner => "Inner",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Outer => "Outer",
            Self::Anti => "Anti",
        }
    }

    /// What it keeps, for its chip's tooltip.
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Inner => "Rows that match on both sides",
            Self::Left => "Every row of the first table, with matches from the second",
            Self::Right => "Every row of the second table, with matches from the first",
            Self::Outer => "Every row of both tables",
            Self::Anti => "Rows of the first table that match nothing in the second",
        }
    }
}

/// A join of an Entry's result with another's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Join {
    /// Which rows it keeps.
    pub kind: Kind,
    /// The first table's key column.
    pub left_key: String,
    /// The second table's key column.
    pub right_key: String,
    /// The second table as an argument, as [`argument`] writes it: a
    /// variable such as `$orders`, or a subexpression such as
    /// `(open orders.csv)`.
    pub right: String,
}

impl Join {
    /// The code that joins a pipeline's output with the second table.
    ///
    /// # Examples
    ///
    /// ```
    /// use jake::join::{Join, Kind};
    ///
    /// let join = Join {
    ///     kind: Kind::Left,
    ///     left_key: "id".into(),
    ///     right_key: "user_id".into(),
    ///     right: "(open orders.csv)".into(),
    /// };
    /// assert_eq!(join.code(), "join --left (open orders.csv) id user_id");
    /// ```
    pub fn code(&self) -> String {
        let (left, right) = (member(&self.left_key), member(&self.right_key));
        let keys = if left == right {
            left
        } else {
            format!("{left} {right}")
        };
        let flag = match self.kind {
            Kind::Inner => "",
            Kind::Left => "--left ",
            Kind::Right => "--right ",
            Kind::Outer => "--outer ",
            Kind::Anti => {
                return format!(
                    "where {} not-in {}.{right}",
                    subject(Some(&self.left_key), false),
                    self.right
                );
            }
        };
        format!("join {flag}{} {keys}", self.right)
    }

    /// What the refinement says it does, such as `Left join on id`.
    pub fn label(&self) -> String {
        let keys = if self.left_key == self.right_key {
            self.left_key.clone()
        } else {
            format!("{} = {}", self.left_key, self.right_key)
        };
        match self.kind {
            Kind::Anti => format!("Rows with no match on {keys}"),
            kind => format!("{} join on {keys}", kind.name()),
        }
    }
}

/// How many rows of each side find a partner on the other, as
/// `(left matched, right matched)`.
pub fn matches(left: &[Value], left_key: &str, right: &[Value], right_key: &str) -> (usize, usize) {
    let config = Config::default();
    let keys = |rows: &[Value], key: &str| -> Vec<Option<String>> {
        rows.iter()
            .map(|row| match row {
                Value::Record { val, .. } => val
                    .get(key)
                    .filter(|value| !matches!(value, Value::Nothing { .. }))
                    .map(|value| value.to_expanded_string(",", &config)),
                _ => None,
            })
            .collect()
    };
    let (left_keys, right_keys) = (keys(left, left_key), keys(right, right_key));
    let left_set: HashSet<&str> = left_keys.iter().flatten().map(String::as_str).collect();
    let right_set: HashSet<&str> = right_keys.iter().flatten().map(String::as_str).collect();
    let count = |keys: &[Option<String>], other: &HashSet<&str>| {
        keys.iter()
            .flatten()
            .filter(|key| other.contains(key.as_str()))
            .count()
    };
    (count(&left_keys, &right_set), count(&right_keys, &left_set))
}

/// The key columns to start with: the pair, among columns named alike or
/// one named after the other's table such as `user_id` and `id`, under
/// which the most rows of the first table find a partner.
pub fn likely_keys(
    left: &[Value],
    left_columns: &[String],
    right: &[Value],
    right_columns: &[String],
) -> Option<(String, String)> {
    let candidates = left_columns.iter().flat_map(|left_key| {
        right_columns
            .iter()
            .filter(move |right_key| {
                left_key == *right_key
                    || left_key.ends_with(&format!("_{right_key}"))
                    || right_key.ends_with(&format!("_{left_key}"))
            })
            .map(move |right_key| (left_key, right_key))
    });
    candidates
        .map(|(left_key, right_key)| {
            let (matched, _) = matches(left, left_key, right, right_key);
            (matched, left_key, right_key)
        })
        .filter(|(matched, ..)| *matched > 0)
        // The first of equals, as `max_by_key` would keep the last.
        .min_by_key(|(matched, ..)| std::cmp::Reverse(*matched))
        .map(|(_, left_key, right_key)| (left_key.clone(), right_key.clone()))
}

/// A variable name for a table read by `source`: the file's stem for
/// `open orders.csv`, else `right`.
pub fn variable_for(source: &str) -> String {
    let path = source.trim().strip_prefix("open ").and_then(|rest| {
        let rest = rest.trim_start();
        match rest.chars().next() {
            Some(quote @ ('\'' | '"' | '`')) => rest[1..].split(quote).next(),
            _ => rest.split_whitespace().next(),
        }
    });
    let stem = path
        .and_then(|path| std::path::Path::new(path).file_stem()?.to_str())
        .map(|stem| {
            stem.chars()
                .map(|c| match c.is_ascii_alphanumeric() {
                    true => c.to_ascii_lowercase(),
                    false => '_',
                })
                .collect::<String>()
        });
    match stem {
        Some(stem) if stem.starts_with(|c: char| c.is_ascii_alphabetic()) => stem,
        Some(_) | None => "right".to_string(),
    }
}

/// A pipeline written as one command argument: a variable, or a cell path
/// into one, as it is, and anything else in parentheses.
///
/// # Examples
///
/// ```
/// use jake::join::argument;
///
/// assert_eq!(argument("$customers"), "$customers");
/// assert_eq!(argument("open orders.csv"), "(open orders.csv)");
/// ```
pub fn argument(pipeline: &str) -> Cow<'_, str> {
    let pipeline = pipeline.trim();
    match is_variable_path(pipeline) {
        true => Cow::Borrowed(pipeline),
        false => Cow::Owned(format!("({pipeline})")),
    }
}

/// Whether `code` is a variable or a cell path into one, such as `$orders`
/// or `$data.rows.0`. Quoted members and anything with spaces don't count,
/// which only costs them parentheses they could have done without.
fn is_variable_path(code: &str) -> bool {
    code.strip_prefix('$').is_some_and(|path| {
        path.starts_with(|c: char| c.is_alphanumeric() || c == '_')
            && path
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '?'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(nuon: &str) -> Vec<Value> {
        nuon::from_nuon(nuon, None)
            .expect("nuon parses")
            .into_list()
            .expect("a list")
    }

    fn join(kind: Kind, left_key: &str, right_key: &str) -> Join {
        Join {
            kind,
            left_key: left_key.into(),
            right_key: right_key.into(),
            right: "$orders".into(),
        }
    }

    #[test]
    fn each_kind_writes_its_join() {
        assert_eq!(join(Kind::Inner, "id", "id").code(), "join $orders id");
        assert_eq!(
            join(Kind::Outer, "id", "user id").code(),
            "join --outer $orders id \"user id\""
        );
        assert_eq!(
            join(Kind::Anti, "user id", "id").code(),
            "where $it.\"user id\" not-in $orders.id"
        );
    }

    #[test]
    fn only_a_variable_goes_without_parentheses() {
        assert_eq!(argument("$customers"), "$customers");
        assert_eq!(argument(" $data.rows.0? "), "$data.rows.0?");
        assert_eq!(argument("open orders.csv"), "(open orders.csv)");
        assert_eq!(argument("$orders | first 3"), "($orders | first 3)");
        assert_eq!(argument("$orders.\"user id\""), "($orders.\"user id\")");
        assert_eq!(argument("$"), "($)");
    }

    #[test]
    fn matches_count_rows_with_a_partner_on_each_side() {
        let users = rows("[[id name]; [1 ann] [2 bo] [3 cy]]");
        let orders = rows("[[user_id total]; [1 5] [1 7] [4 2]]");

        assert_eq!(matches(&users, "id", &orders, "user_id"), (1, 2));
    }

    #[test]
    fn likely_keys_pair_a_column_with_one_named_after_it() {
        let users = rows("[[id name]; [1 ann] [2 bo]]");
        let orders = rows("[[order user_id]; [10 2] [11 2]]");
        let columns =
            |names: &[&str]| -> Vec<String> { names.iter().map(ToString::to_string).collect() };

        assert_eq!(
            likely_keys(
                &users,
                &columns(&["id", "name"]),
                &orders,
                &columns(&["order", "user_id"])
            ),
            Some(("id".into(), "user_id".into()))
        );
    }

    #[test]
    fn variables_are_named_after_the_file() {
        assert_eq!(
            variable_for("open 'Orders 2024.csv' | where x"),
            "orders_2024"
        );
        assert_eq!(variable_for("open 2024.csv"), "right");
        assert_eq!(variable_for("ls"), "right");
    }

    #[test]
    fn every_kind_runs_on_awkward_column_names() {
        let snapshot = crate::engine::test_snapshot();
        let left = "[[\"user id\" name]; [1 ann] [2 bo]]";
        let right = "([[\"user id\" total]; [1 5]])";
        let run = |kind| {
            let join = Join {
                kind,
                left_key: "user id".into(),
                right_key: "user id".into(),
                right: right.into(),
            };
            crate::copy::run_pipeline(
                &snapshot,
                Value::test_nothing(),
                &format!("{left} | {} | length", join.code()),
            )
            .expect("runs")
        };

        let counts: Vec<String> = Kind::ALL.into_iter().map(run).collect();

        assert_eq!(counts, ["1", "2", "1", "2", "1"]);
    }
}
