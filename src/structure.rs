//! Comparing two values by structure, as two files of any formats `open`
//! reads: records by key whatever their order, lists of records by a column
//! that tells their rows apart, and other lists by aligning equal items. Each
//! difference names its path, such as `dependencies.serde.version`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use nu_protocol::engine::EngineState;
use nu_protocol::{Config, Record, ShellError, Span, Value};
use nuon::{ToNuonConfig, ToStyle};
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

use crate::refine::member;

/// How long aligning lists may look for the fewest differences before it
/// settles for more, which are still right.
const ALIGN_TIMEOUT: Duration = Duration::from_secs(2);

/// What became of the value at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Only the second value has it.
    Added,
    /// Only the first value has it.
    Removed,
    /// Both have it, and it differs.
    Changed,
}

impl Change {
    /// How the `change` column writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
        }
    }
}

/// One difference between two values.
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    /// What became of it.
    pub change: Change,
    /// Where, such as `package[name=serde].version`; empty for the whole
    /// value.
    pub path: String,
    /// What the first value held there.
    pub was: Option<Value>,
    /// What the second value holds there.
    pub now: Option<Value>,
}

/// The differences between `was` and `now`, in the order their paths come.
///
/// Numbers compare by value, so the `1` of one file equals the `1.0` of
/// another, and spans don't count.
///
/// # Arguments
///
/// * `engine_state` - The Session, which writes list items as NUON to
///   align the equal ones, and whose interrupt stops the comparison.
/// * `was` - The first value.
/// * `now` - The second value.
/// * `span` - Where an interrupt is reported.
///
/// # Errors
///
/// Returns `ShellError::Interrupted` when the Session is interrupted.
pub fn differences(
    engine_state: &EngineState,
    was: &Value,
    now: &Value,
    span: Span,
) -> Result<Vec<Difference>, ShellError> {
    let mut walker = Walker {
        engine_state,
        span,
        deadline: Instant::now() + ALIGN_TIMEOUT,
        found: Vec::new(),
    };
    walker.walk(String::new(), was, now)?;
    Ok(walker.found)
}

/// What walking two values keeps.
struct Walker<'e> {
    engine_state: &'e EngineState,
    span: Span,
    /// When aligning lists, shared by all of them, stops looking for the
    /// fewest differences.
    deadline: Instant,
    found: Vec<Difference>,
}

/// The differences as a table with `change`, `path`, `was` and `now`
/// columns, as the `compare` command returns.
pub fn table(found: Vec<Difference>, span: Span) -> Value {
    let rows = found
        .into_iter()
        .map(|difference| {
            let mut record = Record::with_capacity(4);
            record.push("change", Value::string(difference.change.name(), span));
            record.push("path", Value::string(difference.path, span));
            record.push("was", difference.was.unwrap_or(Value::nothing(span)));
            record.push("now", difference.now.unwrap_or(Value::nothing(span)));
            Value::record(record, span)
        })
        .collect();
    Value::list(rows, span)
}

impl Walker<'_> {
    fn walk(&mut self, path: String, was: &Value, now: &Value) -> Result<(), ShellError> {
        match (was, now) {
            (Value::Record { val: was, .. }, Value::Record { val: now, .. }) => {
                self.walk_records(&path, was, now)
            }
            (Value::List { vals: was, .. }, Value::List { vals: now, .. }) => {
                self.engine_state.signals().check(&self.span)?;
                match row_key(was, now) {
                    Some(key) => self.walk_keyed(&path, &key, was, now),
                    None => self.walk_aligned(&path, was, now),
                }
            }
            _ if was == now => Ok(()),
            _ => {
                self.found.push(Difference {
                    change: Change::Changed,
                    path,
                    was: Some(was.clone()),
                    now: Some(now.clone()),
                });
                Ok(())
            }
        }
    }

    fn walk_records(&mut self, path: &str, was: &Record, now: &Record) -> Result<(), ShellError> {
        for (name, old) in was.iter() {
            let at = join(path, &member(name));
            match now.get(name) {
                Some(new) => self.walk(at, old, new)?,
                None => self.found.push(removed(at, old)),
            }
        }
        for (name, new) in now.iter().filter(|(name, _)| !was.contains(name)) {
            self.found.push(added(join(path, &member(name)), new));
        }
        Ok(())
    }

    /// Pairs rows that hold the same value in `key`.
    fn walk_keyed(
        &mut self,
        path: &str,
        key: &str,
        was: &[Value],
        now: &[Value],
    ) -> Result<(), ShellError> {
        let config = Config::default();
        let label = |row: &Value| {
            let value = field(row, key).map(|value| value.to_abbreviated_string(&config));
            format!("{path}[{}={}]", member(key), value.unwrap_or_default())
        };
        let old_rows: HashMap<String, &Value> = was.iter().map(|row| (label(row), row)).collect();
        let new_labels: HashSet<String> = now.iter().map(label).collect();
        for old in was {
            let at = label(old);
            if !new_labels.contains(&at) {
                self.found.push(removed(at, old));
            }
        }
        for new in now {
            let at = label(new);
            match old_rows.get(&at) {
                Some(old) => self.walk(at, old, new)?,
                None => self.found.push(added(at, new)),
            }
        }
        Ok(())
    }

    /// Aligns the items that are equal, then compares the rest by position.
    fn walk_aligned(&mut self, path: &str, was: &[Value], now: &[Value]) -> Result<(), ShellError> {
        // `similar` needs items it can hash, which values aren't, so each
        // is compared as its NUON.
        let nuon = |items: &[Value]| -> Vec<String> {
            items
                .iter()
                .map(|item| {
                    nuon::to_nuon(
                        self.engine_state,
                        item,
                        ToNuonConfig::default().style(ToStyle::Raw),
                    )
                    .unwrap_or_else(|_| item.to_debug_string())
                })
                .collect()
        };
        let (old_text, new_text) = (nuon(was), nuon(now));
        let ops = capture_diff_slices_deadline(
            Algorithm::Myers,
            &old_text,
            &new_text,
            Some(self.deadline),
        );
        for op in ops {
            let (old_range, new_range) = match op {
                DiffOp::Equal { .. } => continue,
                DiffOp::Delete {
                    old_index, old_len, ..
                } => (old_index..old_index + old_len, 0..0),
                DiffOp::Insert {
                    new_index, new_len, ..
                } => (0..0, new_index..new_index + new_len),
                DiffOp::Replace {
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                } => (
                    old_index..old_index + old_len,
                    new_index..new_index + new_len,
                ),
            };
            let paired = old_range.len().min(new_range.len());
            for (old, new) in old_range.clone().zip(new_range.clone()) {
                self.walk(join(path, &new.to_string()), &was[old], &now[new])?;
            }
            for old in old_range.skip(paired) {
                self.found
                    .push(removed(join(path, &old.to_string()), &was[old]));
            }
            for new in new_range.skip(paired) {
                self.found
                    .push(added(join(path, &new.to_string()), &now[new]));
            }
        }
        Ok(())
    }
}

/// The column that tells the rows of both lists apart, if one does: each
/// row of both has it as a plain value, no two rows of a list share one,
/// and at least half the rows of the shorter list find their pair by it.
fn row_key(was: &[Value], now: &[Value]) -> Option<String> {
    let Some(Value::Record { val: first, .. }) = was.first() else {
        return None;
    };
    let config = Config::default();
    let keys = |rows: &[Value], name: &str| -> Option<HashSet<String>> {
        let mut seen = HashSet::with_capacity(rows.len());
        for row in rows {
            let value = field(row, name)?;
            if matches!(value, Value::List { .. } | Value::Record { .. }) {
                return None;
            }
            if !seen.insert(value.to_abbreviated_string(&config)) {
                return None;
            }
        }
        Some(seen)
    };
    first.columns().find_map(|name| {
        let (old, new) = (keys(was, name)?, keys(now, name)?);
        let shared = old.intersection(&new).count();
        (!now.is_empty() && shared * 2 >= old.len().min(new.len())).then(|| name.clone())
    })
}

fn field<'v>(row: &'v Value, name: &str) -> Option<&'v Value> {
    match row {
        Value::Record { val, .. } => val.get(name),
        _ => None,
    }
}

fn join(path: &str, step: &str) -> String {
    if path.is_empty() {
        step.to_string()
    } else {
        format!("{path}.{step}")
    }
}

fn added(path: String, now: &Value) -> Difference {
    Difference {
        change: Change::Added,
        path,
        was: None,
        now: Some(now.clone()),
    }
}

fn removed(path: String, was: &Value) -> Difference {
    Difference {
        change: Change::Removed,
        path,
        was: Some(was.clone()),
        now: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(nuon: &str) -> Value {
        nuon::from_nuon(nuon, None).expect("nuon parses")
    }

    /// Each difference between two NUON literals, as `change path was now`.
    fn found(was: &str, now: &str) -> Vec<String> {
        let config = Config::default();
        let show = |value: Option<Value>| {
            value.map_or("-".to_string(), |value| {
                value.to_abbreviated_string(&config)
            })
        };
        differences(
            &EngineState::new(),
            &value(was),
            &value(now),
            Span::unknown(),
        )
        .expect("not interrupted")
        .into_iter()
        .map(|difference| {
            format!(
                "{} {} {} {}",
                difference.change.name(),
                difference.path,
                show(difference.was),
                show(difference.now)
            )
            .trim_end()
            .to_string()
        })
        .collect()
    }

    #[test]
    fn records_compare_by_key_whatever_their_order() {
        let changes = found(
            "{name: jake, dependencies: {serde: {version: 1.0.190}, log: 0.4}}",
            "{dependencies: {log: 0.4, serde: {version: 1.0.219}, anyhow: 1}, name: jake}",
        );

        assert_eq!(
            changes,
            [
                "changed dependencies.serde.version 1.0.190 1.0.219",
                "added dependencies.anyhow - 1",
            ]
        );
    }

    #[test]
    fn rows_pair_by_a_key_column_whatever_their_order() {
        let changes = found(
            "[[id price]; [1 10] [2 20] [3 30]]",
            "[[id price]; [3 30] [4 40] [1 12]]",
        );

        assert_eq!(
            changes,
            [
                "removed [id=2] {record 2 fields} -",
                "added [id=4] - {record 2 fields}",
                "changed [id=1].price 10 12",
            ]
        );
    }

    #[test]
    fn other_lists_align_equal_items() {
        let changes = found("{tags: [a b c d]}", "{tags: [a c d e]}");

        assert_eq!(changes, ["removed tags.1 b -", "added tags.3 - e"]);
    }

    #[test]
    fn numbers_compare_by_value_across_formats() {
        let changes = found("{port: 8080, ratio: 1}", "{port: 8080.0, ratio: 1.5}");

        assert_eq!(changes, ["changed ratio 1 1.5"]);
    }

    #[test]
    fn awkward_keys_are_quoted_in_paths() {
        let changes = found("{'a b': {x: 1}}", "{'a b': {x: 2}}");

        assert_eq!(changes, ["changed \"a b\".x 1 2"]);
    }

    #[test]
    fn the_table_has_change_path_was_and_now() {
        let table = table(
            differences(
                &EngineState::new(),
                &value("{a: 1}"),
                &value("{a: 2, b: 3}"),
                Span::unknown(),
            )
            .expect("not interrupted"),
            Span::unknown(),
        );

        assert_eq!(
            nuon::to_nuon(&EngineState::new(), &table, ToNuonConfig::default()).expect("nuon"),
            "[[change, path, was, now]; [changed, a, 1, 2], [added, b, null, 3]]"
        );
    }
}
