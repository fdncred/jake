//! The colors `color_config` closures give values, kept for one formatting
//! pass, so a value that repeats, as most text in a column does, runs its
//! closure once instead of once a cell.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::RwLock;

use nu_ansi_term::Style;
use nu_color_config::StyleComputer;
use nu_protocol::{Config, Value};

/// The most values kept for each kind of key, so a column of values that
/// never repeat, such as times, doesn't fill memory with colors.
const MOST_KEPT: usize = 4096;

/// The `color_config` keys this keeps colors for: the types of value that
/// a key can be made from cheaply.
const KEPT_TYPES: [&str; 7] = [
    "bool", "int", "float", "filesize", "duration", "datetime", "string",
];

/// A value that isn't text, as a key: its type and its bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Scalar {
    Bool(bool),
    Int(i64),
    /// The float's bits, since `f64` isn't `Eq`. `0.0` and `-0.0` are two
    /// keys, which only costs a second run of the closure.
    Float(u64),
    Filesize(i64),
    Duration(i64),
    /// Seconds, nanoseconds, the offset from UTC in seconds and the time
    /// zone's name, so the same moment in two zones, which a closure may
    /// color apart, is two keys.
    Date(i64, u32, i32, Option<&'static str>),
}

/// Colors closures gave values in one formatting pass. `RwLock` lets every
/// thread formatting rows read at once; one writes only on a value's first
/// run.
#[derive(Debug, Default)]
pub(super) struct ClosureColors {
    /// The `color_config` keys whose colors are closures.
    closures: Vec<&'static str>,
    texts: RwLock<HashMap<Box<str>, Style>>,
    scalars: RwLock<HashMap<Scalar, Style>>,
}

impl ClosureColors {
    /// Colors for the types `config` colors with closures.
    pub(super) fn new(config: &Config) -> Self {
        let closures = KEPT_TYPES
            .into_iter()
            .filter(|name| matches!(config.color_config.get(*name), Some(Value::Closure { .. })))
            .collect();
        Self {
            closures,
            ..Self::default()
        }
    }

    /// The color a closure gives `value`, run only the first time the value
    /// comes.
    ///
    /// # Arguments
    ///
    /// * `value` - The value to color.
    /// * `styles` - What runs the closure, as `table` would.
    ///
    /// # Returns
    ///
    /// `None` when `value`'s color isn't a closure, or is one this doesn't
    /// keep, so the caller asks `styles` itself.
    pub(super) fn style(&self, value: &Value, styles: &StyleComputer) -> Option<Style> {
        let name = match value {
            Value::Bool { .. } => "bool",
            Value::Int { .. } => "int",
            Value::Float { .. } => "float",
            Value::Filesize { .. } => "filesize",
            Value::Duration { .. } => "duration",
            Value::Date { .. } => "datetime",
            Value::String { .. } => "string",
            _ => return None,
        };
        if !self.closures.contains(&name) {
            return None;
        }
        let compute = || styles.compute(name, value);
        let scalar = match value {
            Value::String { val, .. } => {
                return Some(kept(
                    &self.texts,
                    val.as_str(),
                    || val.as_str().into(),
                    compute,
                ));
            }
            Value::Bool { val, .. } => Scalar::Bool(*val),
            Value::Int { val, .. } => Scalar::Int(*val),
            Value::Float { val, .. } => Scalar::Float(val.to_bits()),
            Value::Filesize { val, .. } => Scalar::Filesize(val.get()),
            Value::Duration { val, .. } => Scalar::Duration(*val),
            Value::Date { val, .. } => Scalar::Date(
                val.unix_seconds(),
                val.subsec_nanos(),
                val.offset().seconds(),
                val.time_zone_name(),
            ),
            _ => return None,
        };
        Some(kept(&self.scalars, &scalar, || scalar, compute))
    }
}

/// The color kept for `key` in `map`, or what `compute` gives, kept while
/// the map holds fewer than [`MOST_KEPT`].
///
/// `Borrow` lets a text be looked up as `&str` and stored as `Box<str>`,
/// so a color already kept costs no allocation. Once the map is full, a
/// value it doesn't hold skips the write lock, so a column of values that
/// never repeat doesn't keep the other threads waiting. A poisoned lock,
/// left by a thread that panicked, only costs the closure a run.
fn kept<K, Q>(
    map: &RwLock<HashMap<K, Style>>,
    key: &Q,
    owned: impl FnOnce() -> K,
    compute: impl FnOnce() -> Style,
) -> Style
where
    K: Borrow<Q> + Eq + Hash,
    Q: Eq + Hash + ?Sized,
{
    let full = match map.read() {
        Ok(map) => match map.get(key) {
            Some(style) => return *style,
            None => map.len() >= MOST_KEPT,
        },
        Err(_) => true,
    };
    let style = compute();
    if !full
        && let Ok(mut map) = map.write()
        && map.len() < MOST_KEPT
    {
        map.insert(owned(), style);
    }
    style
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use nu_ansi_term::Color;

    use super::*;

    #[test]
    fn a_value_that_repeats_runs_its_closure_once() {
        let map = RwLock::new(HashMap::new());
        let runs = Cell::new(0);
        let compute = || {
            runs.set(runs.get() + 1);
            Style::new().fg(Color::Red)
        };

        let first = kept(&map, "a", || Box::<str>::from("a"), compute);
        let again = kept(&map, "a", || Box::<str>::from("a"), compute);

        assert_eq!(first, again);
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn values_past_the_most_kept_run_their_closure_each_time() {
        let map = RwLock::new((0..MOST_KEPT as i64).map(|n| (n, Style::new())).collect());
        let runs = Cell::new(0);
        let compute = || {
            runs.set(runs.get() + 1);
            Style::new().bold()
        };

        kept(&map, &-1, || -1, compute);
        kept(&map, &-1, || -1, compute);

        assert_eq!(runs.get(), 2);
        assert_eq!(map.read().expect("the lock is whole").len(), MOST_KEPT);
    }
}
