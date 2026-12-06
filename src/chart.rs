//! Charts: which columns of a Table a chart plots, and the values it draws.
//!
//! A chart reads the Table's cells, not its value, so it grows with a
//! streaming list as its rows arrive.

use gpui::SharedString;
use nu_protocol::{FromValue, IntoValue, PipelineMetadata};
use thiserror::Error;

use crate::model::{Table, TableKind, ValueKind};

/// The most bars a bar chart draws; past that it draws the first ones.
pub const MAX_BARS: usize = 200;

/// The kinds of chart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartKind {
    /// A bar per row, labeled by a column of names.
    Bar,
    /// A line through the rows in order.
    Line,
    /// How a column's values spread, as counts in ranges.
    Histogram,
    /// A point per row, from two columns of numbers.
    Scatter,
}

impl ChartKind {
    /// Every kind, in menu order.
    pub const ALL: [Self; 4] = [Self::Bar, Self::Line, Self::Histogram, Self::Scatter];

    /// Its name, as `chart` takes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Line => "line",
            Self::Histogram => "histogram",
            Self::Scatter => "scatter",
        }
    }

    /// The kind `name` names.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// What a `chart` call asks for. Each field is named after its argument.
#[derive(Clone, Debug, Default, PartialEq, FromValue, IntoValue)]
pub struct ChartRequest {
    /// The kind, such as `bar`; chosen from the data when `None`.
    pub kind: Option<String>,
    /// `--x`: the column along the bottom.
    pub x: Option<String>,
    /// `--y`: the column of values.
    pub y: Option<String>,
}

impl ChartRequest {
    /// The key of `PipelineMetadata::custom` that carries a request.
    pub const METADATA_KEY: &'static str = "jake_chart";

    /// The request that came with a value, if `chart` sent it.
    pub fn from_metadata(metadata: Option<&PipelineMetadata>) -> Option<Self> {
        metadata?
            .custom
            .get(Self::METADATA_KEY)
            .and_then(|value| Self::from_value(value.clone()).ok())
    }
}

/// Why a Table cannot be charted as asked.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ChartError {
    /// No column holds numbers.
    #[error("no column holds numbers to chart")]
    NoNumbers,
    /// A named column does not exist, or holds no numbers where numbers
    /// are needed.
    #[error("there is no column `{0}` of numbers to chart")]
    BadColumn(String),
    /// The kind is not one `chart` knows.
    #[error("`{0}` is not a kind of chart; try bar, line, histogram or scatter")]
    UnknownKind(String),
}

/// Which columns a chart plots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartSpec {
    /// The kind.
    pub kind: ChartKind,
    /// The data column along the bottom, or `None` for row numbers.
    pub x: Option<usize>,
    /// The data column of values.
    pub y: usize,
}

/// What a chart draws.
#[derive(Clone, Debug, PartialEq)]
pub enum ChartData {
    /// A value per label, for bars, lines and histograms.
    Labeled(Vec<(SharedString, f64)>),
    /// Points on two number lines, for scatter.
    Points(Vec<(f64, f64)>),
}

/// The kind most of a column's cells hold, ignoring empty ones.
pub fn column_kind(table: &Table, column: usize) -> ValueKind {
    let mut counts = [0usize; 11];
    let kinds = [
        ValueKind::Int,
        ValueKind::Float,
        ValueKind::Filesize,
        ValueKind::Duration,
        ValueKind::Date,
        ValueKind::String,
        ValueKind::Bool,
        ValueKind::Nothing,
        ValueKind::List,
        ValueKind::Record,
        ValueKind::Other,
    ];
    for row in &table.rows {
        if let Some(cell) = row.cells.get(column)
            && cell.kind != ValueKind::Nothing
            && let Some(slot) = kinds.iter().position(|kind| *kind == cell.kind)
        {
            counts[slot] += 1;
        }
    }
    counts
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| **count)
        .filter(|(_, count)| **count > 0)
        .map_or(ValueKind::Nothing, |(slot, _)| kinds[slot])
}

/// Whether a kind sits on a number line.
fn is_numeric(kind: ValueKind) -> bool {
    matches!(
        kind,
        ValueKind::Int
            | ValueKind::Float
            | ValueKind::Filesize
            | ValueKind::Duration
            | ValueKind::Date
    )
}

/// Picks the kind and columns to plot: those `request` names, and for the
/// rest what the data suggests. A column of dates makes a line, a column of
/// names makes bars, and two columns of numbers make a scatter.
///
/// # Arguments
///
/// * `table` - The rows so far.
/// * `request` - What a `chart` call or the chart's menus asked for.
///
/// # Errors
///
/// Returns an error when no column holds numbers, a named column is
/// missing, or the kind is unknown.
pub fn choose(table: &Table, request: &ChartRequest) -> Result<ChartSpec, ChartError> {
    let kinds: Vec<ValueKind> = (0..table.columns.len())
        .map(|column| column_kind(table, column))
        .collect();
    let find = |name: &str| {
        table
            .columns
            .iter()
            .position(|column| column.name == name)
            .ok_or_else(|| ChartError::BadColumn(name.to_string()))
    };
    let requested_kind = request
        .kind
        .as_deref()
        .map(|name| ChartKind::parse(name).ok_or_else(|| ChartError::UnknownKind(name.into())))
        .transpose()?;
    let x = request.x.as_deref().map(find).transpose()?;
    // A record charts its values against its keys.
    let record_values = (table.kind == TableKind::Record).then_some(1);
    let y = match request.y.as_deref() {
        Some(name) => {
            let y = find(name)?;
            if !is_numeric(kinds[y]) {
                return Err(ChartError::BadColumn(name.to_string()));
            }
            y
        }
        // Dates are better along the bottom than as values.
        None => record_values
            .filter(|values| is_numeric(kinds[*values]))
            .or_else(|| {
                (0..kinds.len())
                    .find(|&c| Some(c) != x && is_numeric(kinds[c]) && kinds[c] != ValueKind::Date)
            })
            .or_else(|| (0..kinds.len()).find(|&c| Some(c) != x && is_numeric(kinds[c])))
            .ok_or(ChartError::NoNumbers)?,
    };
    let other = |wanted: fn(ValueKind) -> bool| {
        (0..kinds.len()).find(|&column| column != y && wanted(kinds[column]))
    };
    let x = x.or_else(|| match requested_kind {
        Some(ChartKind::Scatter) => other(is_numeric),
        Some(ChartKind::Histogram) => None,
        Some(ChartKind::Bar) => other(|kind| kind == ValueKind::String)
            .or_else(|| other(|kind| kind == ValueKind::Date)),
        Some(ChartKind::Line) | None => other(|kind| kind == ValueKind::Date)
            .or_else(|| other(|kind| kind == ValueKind::String))
            .or_else(|| {
                requested_kind
                    .is_none()
                    .then(|| other(is_numeric))
                    .flatten()
            }),
    });
    let kind = requested_kind.unwrap_or(match x.map(|x| kinds[x]) {
        Some(ValueKind::String) => ChartKind::Bar,
        Some(kind) if kind != ValueKind::Date && is_numeric(kind) => ChartKind::Scatter,
        Some(_) | None => ChartKind::Line,
    });
    // Two columns of numbers, both chosen here, read left to right: the
    // first along the bottom.
    let (x, y) = match x {
        Some(later)
            if kind == ChartKind::Scatter
                && later > y
                && request.x.is_none()
                && request.y.is_none() =>
        {
            (Some(y), later)
        }
        Some(_) | None => (x, y),
    };
    Ok(ChartSpec { kind, x, y })
}

/// What a chart of `table` draws as `spec` says. Rows without a number
/// in the plotted columns are left out.
pub fn data(table: &Table, spec: &ChartSpec) -> ChartData {
    let number = |row: usize, column: usize| {
        table
            .rows
            .get(row)
            .and_then(|row| row.cells.get(column))
            .and_then(|cell| cell.number)
    };
    let rows = 0..table.rows.len();
    let data = match spec.kind {
        ChartKind::Bar | ChartKind::Line => {
            let limit = match spec.kind {
                ChartKind::Bar => MAX_BARS,
                ChartKind::Line | ChartKind::Histogram | ChartKind::Scatter => usize::MAX,
            };
            // A date cell's text may read "2 years ago"; along an axis the
            // date itself reads better.
            let pattern = spec
                .x
                .filter(|&x| column_kind(table, x) == ValueKind::Date)
                .map(|x| date_pattern(rows.clone().filter_map(|row| number(row, x))));
            ChartData::Labeled(
                rows.filter_map(|row| {
                    let value = number(row, spec.y)?;
                    let label = match spec.x {
                        Some(x) => {
                            let cell = table.rows[row].cells.get(x);
                            let date = cell.and_then(|cell| cell.number).zip(pattern);
                            match date {
                                Some((date, pattern)) => format_date(date, pattern).into(),
                                None => cell.map(|cell| cell.text.clone()).unwrap_or_default(),
                            }
                        }
                        None => row.to_string().into(),
                    };
                    Some((label, value))
                })
                .take(limit)
                .collect(),
            )
        }
        ChartKind::Histogram => {
            let values: Vec<f64> = rows.filter_map(|row| number(row, spec.y)).collect();
            let kind = column_kind(table, spec.y);
            ChartData::Labeled(
                histogram(&values)
                    .into_iter()
                    .map(|(start, count)| (format_value(kind, start).into(), count as f64))
                    .collect(),
            )
        }
        ChartKind::Scatter => ChartData::Points(
            rows.filter_map(|row| {
                let x = match spec.x {
                    Some(x) => number(row, x)?,
                    None => row as f64,
                };
                Some((x, number(row, spec.y)?))
            })
            .collect(),
        ),
    };
    match data {
        ChartData::Labeled(points) => ChartData::Labeled(unique_labels(points)),
        points @ ChartData::Points(_) => points,
    }
}

/// Labels made unique, since a chart keys its bars and points by label: a
/// repeat gets its count, as `a (2)`.
fn unique_labels(points: Vec<(SharedString, f64)>) -> Vec<(SharedString, f64)> {
    let mut seen: std::collections::HashMap<SharedString, usize> =
        std::collections::HashMap::with_capacity(points.len());
    points
        .into_iter()
        .map(|(label, value)| {
            let count = seen.entry(label.clone()).or_insert(0);
            *count += 1;
            match *count {
                1 => (label, value),
                count => (format!("{label} ({count})").into(), value),
            }
        })
        .collect()
}

/// Counts `values` in equal ranges: the square root of their count, from 1
/// to 40 of them. Returns each range's start and count.
pub fn histogram(values: &[f64]) -> Vec<(f64, usize)> {
    let Some((low, high)) = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .fold(None, |range: Option<(f64, f64)>, value| {
            Some(range.map_or((value, value), |(low, high)| {
                (low.min(value), high.max(value))
            }))
        })
    else {
        return Vec::new();
    };
    // `as usize` truncates a positive float toward zero, as wanted here.
    let bins = ((values.len() as f64).sqrt().ceil() as usize).clamp(1, 40);
    let width = (high - low) / bins as f64;
    let mut counts = vec![0usize; bins];
    for value in values.iter().filter(|value| value.is_finite()) {
        let bin = if width > 0. {
            (((value - low) / width) as usize).min(bins - 1)
        } else {
            0
        };
        counts[bin] += 1;
    }
    counts
        .into_iter()
        .enumerate()
        .map(|(bin, count)| (low + width * bin as f64, count))
        .collect()
}

/// How dates along an axis are written, by how far apart they are: days
/// alone when every one is at midnight, times alone within one day.
fn date_pattern(dates: impl Iterator<Item = f64>) -> &'static str {
    const DAY: f64 = 86_400.;
    let (low, high, midnights) = dates.fold(
        (f64::INFINITY, f64::NEG_INFINITY, true),
        |(low, high, midnights), date| {
            (
                low.min(date),
                high.max(date),
                midnights && date.rem_euclid(DAY) == 0.,
            )
        },
    );
    if midnights {
        "%Y-%m-%d"
    } else if high - low < DAY {
        "%H:%M:%S"
    } else {
        "%Y-%m-%d %H:%M"
    }
}

/// A date, given as seconds since 1970 by its own clock, in `pattern`.
fn format_date(seconds: f64, pattern: &str) -> String {
    // `as i128` drops what is left below a nanosecond.
    nu_protocol::DateTime::from_unix_nanos(
        (seconds * 1e9) as i128,
        nu_protocol::jiff::tz::Offset::UTC,
    )
    .and_then(|date| date.format(pattern).ok())
    .unwrap_or_default()
}

/// A number on a chart's axis, written as the kind of value it stands for:
/// sizes in kB and MB, durations in units, dates as dates, with the time
/// only when it is not midnight.
pub fn format_value(kind: ValueKind, value: f64) -> String {
    // `as i64` saturates at the ends of its range, which no axis reaches.
    match kind {
        ValueKind::Filesize => nu_protocol::FilesizeFormatter::new()
            .precision(1)
            .format(nu_protocol::Filesize::new(value as i64))
            .to_string(),
        ValueKind::Duration => {
            nu_protocol::format_duration(value as i64, nu_protocol::DurationMaxUnit::default())
        }
        ValueKind::Date => format_date(value, date_pattern(std::iter::once(value))),
        ValueKind::Int
        | ValueKind::Float
        | ValueKind::String
        | ValueKind::Bool
        | ValueKind::Nothing
        | ValueKind::List
        | ValueKind::Record
        | ValueKind::Other => {
            if value.fract() == 0. && value.abs() < 1e15 {
                format!("{}", value as i64)
            } else {
                // Ticks between whole numbers, such as 0.5, keep only the
                // digits they need.
                let text = format!("{value:.2}");
                text.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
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

    fn table_with_dates() -> Table {
        table("[[when name n]; [2024-01-01 a 1] [2024-01-02 b 2]]")
    }

    #[test]
    fn names_and_numbers_make_bars() {
        let table = table("[[name size]; [a 1kb] [b 3kb]]");

        let spec = choose(&table, &ChartRequest::default()).expect("a chart");

        assert_eq!(
            spec,
            ChartSpec {
                kind: ChartKind::Bar,
                x: Some(0),
                y: 1
            }
        );
        assert_eq!(
            data(&table, &spec),
            ChartData::Labeled(vec![("a".into(), 1000.), ("b".into(), 3000.)])
        );
    }

    #[test]
    fn dates_make_a_line_and_two_numbers_a_scatter() {
        let dated = table("[[when n]; [2024-01-01 1] [2024-01-02 2]]");
        let paired = table("[[a b]; [1 10] [2 20]]");

        let line = choose(&dated, &ChartRequest::default()).expect("a chart");
        let scatter = choose(&paired, &ChartRequest::default()).expect("a chart");

        assert_eq!(line.kind, ChartKind::Line);
        assert_eq!(line.x, Some(0));
        assert_eq!(
            data(&dated, &line),
            ChartData::Labeled(vec![("2024-01-01".into(), 1.), ("2024-01-02".into(), 2.)])
        );
        assert_eq!(
            scatter,
            ChartSpec {
                kind: ChartKind::Scatter,
                x: Some(0),
                y: 1
            }
        );
        assert_eq!(
            data(&paired, &scatter),
            ChartData::Points(vec![(1., 10.), (2., 20.)])
        );
    }

    #[test]
    fn a_list_of_numbers_is_a_line_by_row() {
        let table = table("[3 1 2]");

        let spec = choose(&table, &ChartRequest::default()).expect("a chart");

        assert_eq!(
            spec,
            ChartSpec {
                kind: ChartKind::Line,
                x: None,
                y: 0
            }
        );
    }

    #[test]
    fn a_record_charts_values_against_keys() {
        let table = table("{a: 1, b: 2}");

        let spec = choose(&table, &ChartRequest::default()).expect("a chart");

        assert_eq!(
            spec,
            ChartSpec {
                kind: ChartKind::Bar,
                x: Some(0),
                y: 1
            }
        );
    }

    #[test]
    fn requests_name_kinds_and_columns() {
        let table = table("[[name size n]; [a 1kb 5] [b 3kb 6]]");
        let request = |kind: &str, x: Option<&str>, y: Option<&str>| ChartRequest {
            kind: Some(kind.to_string()),
            x: x.map(str::to_string),
            y: y.map(str::to_string),
        };

        let histogram = choose(&table, &request("histogram", None, Some("n")));
        let scatter = choose(&table, &request("scatter", None, None));
        let missing = choose(&table, &request("bar", Some("nope"), None));
        let dated = table_with_dates();
        let bars = choose(&dated, &request("bar", None, None));
        let unknown = choose(&table, &request("pie", None, None));
        let text_y = choose(&table, &request("bar", None, Some("name")));

        assert_eq!(
            histogram,
            Ok(ChartSpec {
                kind: ChartKind::Histogram,
                x: None,
                y: 2
            })
        );
        assert_eq!(
            scatter,
            Ok(ChartSpec {
                kind: ChartKind::Scatter,
                x: Some(1),
                y: 2
            })
        );
        assert_eq!(missing, Err(ChartError::BadColumn("nope".into())));
        assert_eq!(
            bars,
            Ok(ChartSpec {
                kind: ChartKind::Bar,
                x: Some(1),
                y: 2
            })
        );
        assert_eq!(unknown, Err(ChartError::UnknownKind("pie".into())));
        assert_eq!(text_y, Err(ChartError::BadColumn("name".into())));
    }

    #[test]
    fn text_alone_cannot_be_charted() {
        let table = table("[[a]; [x] [y]]");

        assert_eq!(
            choose(&table, &ChartRequest::default()),
            Err(ChartError::NoNumbers)
        );
    }

    #[test]
    fn repeated_labels_stay_apart() {
        let table = table("[[name n]; [a 1] [a 2] [b 3]]");

        let spec = choose(&table, &ChartRequest::default()).expect("a chart");

        assert_eq!(
            data(&table, &spec),
            ChartData::Labeled(vec![
                ("a".into(), 1.),
                ("a (2)".into(), 2.),
                ("b".into(), 3.)
            ])
        );
    }

    #[test]
    fn histograms_count_values_in_equal_ranges() {
        let bins = histogram(&[1., 2., 2., 3., 9., f64::NAN]);
        let single = histogram(&[5., 5.]);

        assert_eq!(bins.len(), 3);
        assert_eq!(bins.iter().map(|(_, count)| count).sum::<usize>(), 5);
        assert_eq!(bins[0], (1., 4));
        assert_eq!(single, vec![(5., 2), (5., 0)]);
        assert!(histogram(&[]).is_empty());
    }

    #[test]
    fn axis_values_read_as_their_kind() {
        assert_eq!(format_value(ValueKind::Int, 3.0), "3");
        assert_eq!(format_value(ValueKind::Float, 2.5), "2.5");
        assert_eq!(format_value(ValueKind::Int, 0.25), "0.25");
        assert_eq!(format_value(ValueKind::Float, 1.0 / 3.0), "0.33");
        assert_eq!(format_value(ValueKind::Filesize, 4399.), "4.3 kB");
        assert_eq!(format_value(ValueKind::Filesize, 700.), "700 B");
        assert_eq!(format_value(ValueKind::Date, 0.), "1970-01-01");
        assert_eq!(format_value(ValueKind::Date, 90.), "00:01:30");
        assert_eq!(date_pattern([0., 86_400. * 3.].into_iter()), "%Y-%m-%d");
        assert_eq!(
            date_pattern([60., 86_400. * 3.].into_iter()),
            "%Y-%m-%d %H:%M"
        );
        assert_eq!(date_pattern([60., 120.].into_iter()), "%H:%M:%S");
        assert_eq!(format_value(ValueKind::Duration, 1e9), "1sec");
    }
}
