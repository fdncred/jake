//! Scrub: alt-drag a number, size, duration or date in the Prompt Editor
//! to step it in its own unit. Sizes and durations climb a ladder of round
//! values, such as 1kb, 2kb, 5kb and 10kb, or 30sec, 1min and 2min; dates
//! step a day at a time.

use std::ops::Range;
use std::sync::LazyLock;

use nu_parser::{FlatShape, flatten_block, parse};
use nu_protocol::engine::{EngineState, StateWorkingSet};
use nu_protocol::eval_const::eval_constant;
use nu_protocol::{DateTime, Filesize, Span, Value};

use crate::refine;

/// Round sizes, in bytes: 1, 2 and 5 of each power of ten.
static DECIMAL_SIZES: LazyLock<Vec<i64>> = LazyLock::new(|| {
    (0..=18)
        .flat_map(|power| [1, 2, 5].map(|step| step * 10_i64.pow(power)))
        .collect()
});

/// Sizes in binary units, in bytes: each power of two.
static BINARY_SIZES: LazyLock<Vec<i64>> =
    LazyLock::new(|| (0..63).map(|power| 1 << power).collect());

/// Round durations, in nanoseconds.
static DURATIONS: LazyLock<Vec<i64>> = LazyLock::new(|| {
    const SECOND: i64 = 1_000_000_000;
    const FINE: [i64; 9] = [1, 2, 5, 10, 20, 50, 100, 200, 500];
    let units: [(i64, &[i64]); 8] = [
        (1, &FINE),
        (1_000, &FINE),
        (1_000_000, &FINE),
        (SECOND, &[1, 2, 5, 10, 15, 30]),
        (60 * SECOND, &[1, 2, 5, 10, 15, 30]),
        (3_600 * SECOND, &[1, 2, 3, 6, 12]),
        (86_400 * SECOND, &[1, 2, 3, 4, 5, 6]),
        (604_800 * SECOND, &[1, 2, 3, 4, 8, 13, 26, 52]),
    ];
    units
        .into_iter()
        .flat_map(|(unit, steps)| steps.iter().map(move |step| step * unit))
        .collect()
});

/// What a literal is, and so how it steps.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Int(i64),
    /// A float steps by its last decimal place.
    Float {
        value: f64,
        decimals: usize,
    },
    Size {
        bytes: i64,
        /// Written in binary units such as `kib`, which step by doubling.
        binary: bool,
    },
    /// Nanoseconds.
    Duration(i64),
    Date {
        date: DateTime,
        /// Written without a time, as in `2024-01-15`.
        date_only: bool,
    },
}

/// A literal in the source that a scrub can step.
#[derive(Clone, Debug, PartialEq)]
pub struct Scrubbable {
    /// Where it sits in the source, in bytes, unit and all.
    pub range: Range<usize>,
    kind: Kind,
}

/// The number, size, duration or date literal at `offset`, if there is one.
///
/// # Arguments
///
/// * `engine_state` - The Session the source would run in, to parse it.
/// * `source` - The Prompt Editor's text.
/// * `offset` - Where the pointer is, in bytes.
pub fn literal_at(engine_state: &EngineState, source: &str, offset: usize) -> Option<Scrubbable> {
    let mut working_set = StateWorkingSet::new(engine_state);
    let base = working_set.next_span_start();
    let block = parse(&mut working_set, Some("scrub"), source.as_bytes(), false);
    let shapes = flatten_block(&working_set, &block);
    let local = |span: Span| span.start.saturating_sub(base)..span.end.saturating_sub(base);
    let range = shapes
        .iter()
        .enumerate()
        .find_map(|(index, (span, shape))| {
            if !matches!(
                shape,
                FlatShape::Int | FlatShape::Float | FlatShape::DateTime
            ) {
                return None;
            }
            let number = local(*span);
            // A unit right after the number, as in `1kb`, is part of it.
            let range = match shapes.get(index + 1) {
                Some((unit, FlatShape::String)) if local(*unit).start == number.end => {
                    number.start..local(*unit).end
                }
                Some(_) | None => number,
            };
            (range.start <= offset && offset <= range.end).then_some(range)
        })?;
    let text = source.get(range.clone())?;
    let kind = kind_of(engine_state, text)?;
    Some(Scrubbable { range, kind })
}

/// What a literal's text is, read as nushell reads it alone.
fn kind_of(engine_state: &EngineState, text: &str) -> Option<Kind> {
    let mut working_set = StateWorkingSet::new(engine_state);
    let block = parse(&mut working_set, None, text.as_bytes(), false);
    if !working_set.parse_errors.is_empty() {
        return None;
    }
    let expression = &block.pipelines.first()?.elements.first()?.expr;
    let digits = text.trim_start_matches(['-', '+']);
    Some(match eval_constant(&working_set, expression).ok()? {
        // Hex, octal and binary would come back in decimal.
        Value::Int { .. } if digits.starts_with("0x") || digits.starts_with("0o") => return None,
        Value::Int { .. } if digits.starts_with("0b") => return None,
        Value::Int { val, .. } => Kind::Int(val),
        Value::Float { val, .. } if val.is_finite() && !text.contains(['e', 'E']) => Kind::Float {
            value: val,
            decimals: text.split_once('.').map_or(0, |(_, after)| after.len()),
        },
        Value::Filesize { val, .. } => Kind::Size {
            bytes: val.get(),
            binary: text.contains("ib"),
        },
        Value::Duration { val, .. } => Kind::Duration(val),
        Value::Date { val, .. } => Kind::Date {
            date: val,
            date_only: !text.contains(['T', ':']),
        },
        _ => return None,
    })
}

impl Scrubbable {
    /// The literal moved `steps` steps up, or down when negative, written as
    /// nushell code.
    ///
    /// # Arguments
    ///
    /// * `steps` - How far, in steps of the literal's own unit.
    /// * `engine_state` - For writing a date with a time.
    ///
    /// # Returns
    ///
    /// `None` past what the type can hold.
    pub fn stepped(&self, steps: i64, engine_state: &EngineState) -> Option<String> {
        let span = Span::unknown();
        let value = match &self.kind {
            Kind::Int(value) => return value.checked_add(steps).map(|value| value.to_string()),
            Kind::Float { value, decimals } => {
                let step = 10_f64.powi(-i32::try_from(*decimals).ok()?);
                return Some(format!("{:.*}", decimals, value + steps as f64 * step));
            }
            Kind::Size { bytes, binary } => {
                let ladder = if *binary {
                    &BINARY_SIZES
                } else {
                    &DECIMAL_SIZES
                };
                Value::filesize(Filesize::new(climb(*bytes, ladder, steps)), span)
            }
            Kind::Duration(nanoseconds) => {
                Value::duration(climb(*nanoseconds, &DURATIONS, steps), span)
            }
            Kind::Date { date, date_only } => {
                // The date keeps its offset, so a day is always 86,400 seconds.
                let date = date.checked_add_seconds(steps.checked_mul(86_400)?)?;
                if *date_only {
                    return date.format("%Y-%m-%d").ok();
                }
                Value::date(date, span)
            }
        };
        refine::literal(&value, engine_state).ok()
    }
}

/// `value` moved `steps` rungs along `ladder`, which climbs in order. From
/// between two rungs, the first step lands on the nearer one that way.
fn climb(value: i64, ladder: &[i64], steps: i64) -> i64 {
    if steps == 0 {
        return value;
    }
    if value < 0 {
        // A negative value climbs its size the other way.
        return -climb(-value, ladder, -steps);
    }
    if value == 0 && steps < 0 {
        return 0;
    }
    // The first rung at or above the value.
    let above = ladder.partition_point(|&rung| rung < value) as i64;
    let on_rung = ladder.get(above as usize) == Some(&value);
    let rung = match steps > 0 && !on_rung {
        true => above + steps - 1,
        false => above + steps,
    };
    ladder[rung.clamp(0, ladder.len() as i64 - 1) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The literal at `offset` in `source`, stepped `steps` times.
    fn scrub(source: &str, offset: usize, steps: i64) -> Option<String> {
        let engine_state = crate::engine::test_snapshot().engine_state;
        literal_at(&engine_state, source, offset)?.stepped(steps, &engine_state)
    }

    #[test]
    fn the_literal_is_found_by_its_number_or_its_unit() {
        let engine_state = crate::engine::test_snapshot().engine_state;
        let source = "ls | where size > 10kb | first 3";

        let on_number = literal_at(&engine_state, source, 19).map(|found| found.range);
        let on_unit = literal_at(&engine_state, source, 21).map(|found| found.range);
        let on_column = literal_at(&engine_state, source, 12);

        assert_eq!(on_number, Some(18..22));
        assert_eq!(on_unit, Some(18..22));
        assert_eq!(on_column, None);
    }

    #[test]
    fn sizes_climb_round_values() {
        assert_eq!(scrub("1kb", 0, 1).as_deref(), Some("2kb"));
        assert_eq!(scrub("1kb", 0, 3).as_deref(), Some("10kb"));
        assert_eq!(scrub("1kb", 0, -1).as_deref(), Some("500b"));
        assert_eq!(
            scrub("3kb", 0, 1).as_deref(),
            Some("5kb"),
            "from between rungs"
        );
        assert_eq!(scrub("3kb", 0, -1).as_deref(), Some("2kb"));
        assert_eq!(
            scrub("1kib", 0, 1).as_deref(),
            Some("2kib"),
            "binary doubles"
        );
    }

    #[test]
    fn durations_climb_round_values() {
        assert_eq!(scrub("30sec", 0, 1).as_deref(), Some("1min"));
        assert_eq!(scrub("1min", 0, -1).as_deref(), Some("30sec"));
        assert_eq!(scrub("90sec", 0, 1).as_deref(), Some("2min"));
        assert_eq!(scrub("12hr", 0, 1).as_deref(), Some("1day"));
    }

    #[test]
    fn numbers_step_by_their_last_place_and_dates_by_a_day() {
        assert_eq!(scrub("first 7", 6, 3).as_deref(), Some("10"));
        assert_eq!(scrub("1.25", 0, 1).as_deref(), Some("1.26"));
        assert_eq!(scrub("1.25", 0, -30).as_deref(), Some("0.95"));
        assert_eq!(scrub("2024-01-31", 3, 1).as_deref(), Some("2024-02-01"));
    }

    #[test]
    fn other_literals_are_left_alone() {
        assert_eq!(scrub("0x1f", 1, 1), None, "hex");
        assert_eq!(scrub("\"10kb\"", 2, 1), None, "a string");
        assert_eq!(scrub("1e3", 0, 1), None, "an exponent");
    }
}
