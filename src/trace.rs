//! Row Trace: follow one row of a Stage's output through the Stages after
//! it, and say where it ended up or which Stage dropped it and why. A
//! `where` that dropped it has each part of its condition tried on the row.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use nu_parser::{TokenContents, lex};
use nu_protocol::{Config, Value};

use crate::engine::Snapshot;
use crate::refine::is_bare;
use crate::stages::{Output, Pipeline, Probe};

/// What became of the traced row at one Stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fate {
    /// It is this row of the Stage's output.
    Kept(usize),
    /// It is in this row's `column` list, as after `group-by`; the trace
    /// follows that row from here.
    Grouped {
        /// The row it went into.
        row: usize,
        /// The column that holds it.
        column: String,
    },
    /// It is not in the Stage's output, for these reasons.
    Dropped(Vec<Reason>),
    /// The Stage made a single value of the rows, such as a count.
    Folded(String),
    /// The trace can't go on, for this reason.
    Stopped(String),
    /// The row may still be there, but which row it became can't be told,
    /// for this reason.
    Lost(String),
}

/// Why a Stage dropped the row, or one part of why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reason {
    /// The code it is about, such as one part of a `where` condition.
    pub code: Option<String>,
    /// What it says, such as `is false: size is 300 B`.
    pub text: String,
}

impl Reason {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            code: None,
            text: text.into(),
        }
    }
}

/// One Stage the trace went through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The Stage's index.
    pub stage: usize,
    /// What became of the row there.
    pub fate: Fate,
}

/// Where the row is in a Stage's output.
#[derive(Debug, PartialEq)]
enum Found<'v> {
    /// At this row, which is how it reads now.
    At(usize, &'v Value),
    /// In this row's list in `column`, where it reads as the second value.
    Inside(usize, String),
    Missing,
    /// The output is not a list.
    NotList,
}

/// The columns whose values tell the row apart from every other, so the
/// row is still found after a Stage changes some of them.
fn keys_of(row: &Value, rows: &[Value]) -> Vec<(String, Value)> {
    let Value::Record { val, .. } = row else {
        return Vec::new();
    };
    val.iter()
        .filter(|(_, value)| !matches!(value, Value::List { .. } | Value::Record { .. }))
        .filter(|(name, value)| {
            rows.iter()
                .filter(|other| field(other, name) == Some(value))
                .count()
                == 1
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

fn field<'v>(row: &'v Value, name: &str) -> Option<&'v Value> {
    match row {
        Value::Record { val, .. } => val.get(name),
        _ => None,
    }
}

/// How surely `candidate` is the traced row: highest when it is the same,
/// then by how many of its key columns still agree, or when it is a record
/// of some of its columns, as `select` leaves. Zero when it isn't.
fn likeness(candidate: &Value, traced: &Value, keys: &[(String, Value)]) -> usize {
    if candidate == traced {
        return usize::MAX;
    }
    // Every column it had, as it had it, as `insert` leaves a row.
    if let (Value::Record { val: whole, .. }, Value::Record { val: part, .. }) = (candidate, traced)
        && !part.is_empty()
        && part
            .iter()
            .all(|(name, value)| whole.get(name) == Some(value))
    {
        return usize::MAX - 1;
    }
    let agreeing = keys
        .iter()
        .filter(|(name, value)| field(candidate, name) == Some(value))
        .count();
    let part_of = match (candidate, traced) {
        (Value::Record { val: part, .. }, Value::Record { val: whole, .. }) => {
            !part.is_empty()
                && part
                    .iter()
                    .all(|(name, value)| whole.get(name) == Some(value))
        }
        // `get name` leaves the key's values.
        (plain, _) => keys.iter().any(|(_, value)| plain == value),
    };
    agreeing + usize::from(part_of)
}

/// The row of `rows` most surely the traced one, if any is, and how surely.
fn likeliest(rows: &[Value], traced: &Value, keys: &[(String, Value)]) -> Option<(usize, usize)> {
    rows.iter()
        .map(|row| likeness(row, traced, keys))
        .enumerate()
        .filter(|(_, likeness)| *likeness > 0)
        // The first of equals, as `max_by_key` would keep the last.
        .min_by_key(|(at, likeness)| (std::cmp::Reverse(*likeness), *at))
}

/// Where the traced row is in `output`: a row, or an item of a row's list,
/// whichever is more surely it.
fn locate<'v>(output: &'v Value, traced: &Value, keys: &[(String, Value)]) -> Found<'v> {
    let Value::List { vals, .. } = output else {
        return Found::NotList;
    };
    let row = likeliest(vals, traced, keys);
    let inside =
        vals.iter()
            .enumerate()
            .filter_map(|(at, row)| match row {
                Value::Record { val, .. } => Some((at, val)),
                _ => None,
            })
            .flat_map(|(at, record)| {
                record.iter().filter_map(move |(name, value)| match value {
                    Value::List { vals, .. } => likeliest(vals, traced, keys)
                        .map(|(_, likeness)| (at, name.clone(), likeness)),
                    _ => None,
                })
            })
            .min_by_key(|(at, _, likeness)| (std::cmp::Reverse(*likeness), *at));
    match (row, inside) {
        (Some((_, row_likeness)), Some((at, column, likeness))) if likeness > row_likeness => {
            Found::Inside(at, column)
        }
        (Some((at, _)), _) => Found::At(at, &vals[at]),
        (None, Some((at, column, _))) => Found::Inside(at, column),
        (None, None) => Found::Missing,
    }
}

/// The parts of a condition joined by `and`, `or` or `xor` outside any
/// brackets, as written.
fn condition_parts(condition: &str) -> Vec<&str> {
    let (tokens, _) = lex(condition.as_bytes(), 0, &[], &[], true);
    let mut parts = Vec::new();
    let mut start = None;
    let mut end = 0;
    for token in tokens
        .iter()
        .filter(|token| token.contents == TokenContents::Item)
    {
        let word = &condition[token.span.start..token.span.end];
        if matches!(word, "and" | "or" | "xor") {
            if let Some(start) = start.take() {
                parts.push(&condition[start..end]);
            }
            continue;
        }
        start.get_or_insert(token.span.start);
        end = token.span.end;
    }
    if let Some(start) = start {
        parts.push(&condition[start..end]);
    }
    parts
}

/// Why a Stage that left the row out did so.
///
/// # Arguments
///
/// * `snapshot` - The Session the Stage ran in, to try a condition.
/// * `stage` - The Stage's source.
/// * `row` - The row as it went into the Stage.
/// * `place` - Which row it was going in, and of how many.
fn why_dropped(
    snapshot: &Snapshot,
    stage: &str,
    row: &Value,
    place: (usize, usize),
) -> Vec<Reason> {
    let (command, rest) = stage
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((stage.trim(), ""));
    match command {
        "where" => condition_parts(rest)
            .into_iter()
            .map(|part| {
                let truth = crate::copy::run_pipeline(
                    snapshot,
                    Value::list(vec![row.clone()], nu_protocol::Span::unknown()),
                    &format!("where {part} | is-not-empty"),
                )
                .unwrap_or_else(|_| "unknown".to_string());
                let subject = part.split_whitespace().next().unwrap_or_default();
                let shown = field(row, subject)
                    .filter(|_| is_bare(subject))
                    .map(|value| {
                        let value = value.to_abbreviated_string(&Config::default());
                        format!(": {subject} is {value}")
                    })
                    .unwrap_or_default();
                Reason {
                    code: Some(part.to_string()),
                    text: format!("is {truth}{shown}"),
                }
            })
            .collect(),
        "first" | "last" | "skip" | "take" | "drop" | "slice" | "range" => {
            vec![Reason::plain(format!(
                "it was row {} of {} going in",
                place.0, place.1
            ))]
        }
        "uniq" | "uniq-by" => vec![Reason::plain("a row like it came before it")],
        "compact" => vec![Reason::plain("it holds null")],
        _ => vec![Reason {
            code: Some(command.to_string()),
            text: "didn't pass it on".into(),
        }],
    }
}

/// Commands that pass on some of their rows as they came, so a row
/// missing from their output was dropped.
const FILTERS: [&str; 13] = [
    "where", "filter", "find", "first", "last", "skip", "take", "drop", "slice", "range", "uniq",
    "uniq-by", "compact",
];

/// Commands that pass on every row in another order.
const REORDERS: [&str; 4] = ["sort", "sort-by", "reverse", "shuffle"];

/// What a Row Trace follows.
#[derive(Clone)]
pub struct TraceRequest {
    /// The Session the Entry ran in.
    pub snapshot: Snapshot,
    /// The Entry's Stages.
    pub pipeline: Arc<Pipeline>,
    /// The Stage whose output holds the row.
    pub from: usize,
    /// That Stage's output.
    pub output: Arc<Value>,
    /// The row's index in it.
    pub row: usize,
}

/// Follows one row of a Stage's output through the Stages after it,
/// running them in a Probe as the Stage Strip does, and stops at the first
/// Stage that isn't safe to run again.
///
/// A Stage such as `each` or `update` that passes on as many rows as it
/// got is followed by position. Others are searched for the row by its
/// values; when a filter's output lacks it, the filter dropped it.
///
/// # Arguments
///
/// * `request` - The row, and the Stages to follow it through.
/// * `cancel` - Set to stop the Probe.
///
/// # Returns
///
/// A Step for each Stage after the row's the trace reached.
pub fn trace(request: TraceRequest, cancel: Arc<AtomicBool>) -> Vec<Step> {
    let TraceRequest {
        snapshot,
        pipeline,
        from,
        output,
        row,
    } = request;
    let rows = output.as_list().unwrap_or_default();
    let Some(start) = rows.get(row) else {
        return Vec::new();
    };
    let mut traced = start.clone();
    let mut keys = keys_of(&traced, rows);
    let mut place = (row, rows.len());
    let mut probe = Probe::new(&snapshot, pipeline.clone(), cancel, false);
    probe.resume_at(
        from + 1,
        Output {
            value: output.clone(),
            truncated: false,
            metadata: None,
            effects: Arc::default(),
        },
    );
    let mut steps = Vec::new();
    for (stage, info) in pipeline.stages.iter().enumerate().skip(from + 1) {
        if !info.safe {
            steps.push(Step {
                stage,
                fate: Fate::Stopped("it isn't safe to run again".into()),
            });
            break;
        }
        let output = match probe.step() {
            Some((_, Ok(output))) => output,
            Some((_, Err(err))) => {
                steps.push(Step {
                    stage,
                    fate: Fate::Stopped(err.to_string()),
                });
                break;
            }
            None => break,
        };
        let text = pipeline.stage_text(stage);
        let command = text.split_whitespace().next().unwrap_or_default();
        let rows = output.value.as_list().ok();
        let by_position = !FILTERS.contains(&command)
            && !REORDERS.contains(&command)
            && rows.is_some_and(|rows| rows.len() == place.1);
        let found = match rows {
            Some(rows) if by_position => Found::At(place.0, &rows[place.0]),
            _ => locate(&output.value, &traced, &keys),
        };
        let fate = match found {
            Found::At(at, now) => {
                let rows = rows.unwrap_or_default();
                traced = now.clone();
                keys = keys_of(&traced, rows);
                place = (at, rows.len());
                Fate::Kept(at)
            }
            Found::Inside(at, column) => {
                // From here on, the group stands for the row.
                let rows = rows.unwrap_or_default();
                traced = rows[at].clone();
                keys = keys_of(&traced, rows);
                place = (at, rows.len());
                Fate::Grouped { row: at, column }
            }
            Found::Missing if FILTERS.contains(&command) => {
                Fate::Dropped(why_dropped(&snapshot, text, &traced, place))
            }
            Found::Missing if output.truncated => {
                Fate::Lost("it may be past the rows a Probe keeps".into())
            }
            Found::Missing => Fate::Lost(format!("can't tell which row `{command}` made of it")),
            Found::NotList => Fate::Folded(output.summary()),
        };
        let ends = matches!(fate, Fate::Dropped(_) | Fate::Folded(_) | Fate::Lost(_));
        steps.push(Step { stage, fate });
        if ends {
            break;
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Traces row `row` of Stage `from` of `source`.
    fn traced(source: &str, from: usize, row: usize) -> Vec<Fate> {
        let snapshot = crate::engine::test_snapshot();
        let pipeline =
            Arc::new(crate::stages::split(&snapshot.engine_state, source).expect("Stages"));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut probe = Probe::new(&snapshot, pipeline.clone(), cancel.clone(), false);
        let output = (0..=from)
            .filter_map(|_| probe.step())
            .last()
            .and_then(|(_, output)| output.ok())
            .expect("the Stage's output");
        let request = TraceRequest {
            snapshot,
            pipeline,
            from,
            output: output.value,
            row,
        };
        trace(request, cancel)
            .into_iter()
            .map(|step| step.fate)
            .collect()
    }

    const FILES: &str = "[[name size kind]; [a.txt 300kb file] [b.txt 2kb file] \
                         [c.md 50kb doc] [d.txt 9kb file]]";

    #[test]
    fn a_kept_row_is_followed_to_where_it_ends() {
        let fates = traced(
            &format!("{FILES} | where size < 100kb | sort-by size | update name {{ str upcase }}"),
            0,
            3,
        );

        assert_eq!(fates, [Fate::Kept(2), Fate::Kept(1), Fate::Kept(1)]);
    }

    #[test]
    fn a_where_says_which_part_of_its_condition_failed() {
        let fates = traced(
            &format!("{FILES} | where size < 100kb and kind == file | first 1"),
            0,
            0,
        );

        assert_eq!(
            fates,
            [Fate::Dropped(vec![
                Reason {
                    code: Some("size < 100kb".into()),
                    text: "is false: size is 300.0 kB".into(),
                },
                Reason {
                    code: Some("kind == file".into()),
                    text: "is true: kind is file".into(),
                },
            ])]
        );
    }

    #[test]
    fn a_first_says_where_the_row_was() {
        let fates = traced(&format!("{FILES} | sort-by size | first 2"), 0, 0);

        assert_eq!(
            fates,
            [
                Fate::Kept(3),
                Fate::Dropped(vec![Reason::plain("it was row 3 of 4 going in")])
            ]
        );
    }

    #[test]
    fn groups_and_folds_end_where_they_should() {
        let grouped = traced(
            &format!("{FILES} | group-by kind --to-table | length"),
            0,
            2,
        );

        assert_eq!(
            grouped,
            [
                Fate::Grouped {
                    row: 1,
                    column: "items".into()
                },
                Fate::Folded("2".into())
            ]
        );
    }

    #[test]
    fn a_stage_that_maps_every_row_is_followed_by_position() {
        let mapped = traced("[1 2 3] | each { $in * 2 }", 0, 1);
        let inserted = traced("[[a]; [1] [1]] | insert b 2 | update a 5", 0, 1);

        assert_eq!(mapped, [Fate::Kept(1)]);
        assert_eq!(inserted, [Fate::Kept(1), Fate::Kept(1)]);
    }

    #[test]
    fn a_row_no_filter_dropped_is_lost_not_dropped() {
        let fates = traced("[[a]; [[1 2]] [[3]]] | flatten a", 0, 1);

        assert_eq!(
            fates,
            [Fate::Lost(
                "can't tell which row `flatten` made of it".into()
            )]
        );
    }

    #[test]
    fn a_held_stage_stops_the_trace() {
        let fates = traced(&format!("{FILES} | save -f traced.nuon"), 0, 0);

        assert_eq!(fates, [Fate::Stopped("it isn't safe to run again".into())]);
    }

    #[test]
    fn conditions_split_outside_brackets() {
        assert_eq!(
            condition_parts("size < 1kb and (a or b) or name =~ x"),
            ["size < 1kb", "(a or b)", "name =~ x"]
        );
    }
}
