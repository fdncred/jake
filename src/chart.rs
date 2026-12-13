//! Charts: which columns of a Table a chart plots, and the values it draws.
//!
//! A chart reads the Table's cells, not its value, so it grows with a
//! streaming list as its rows arrive.

use std::borrow::Cow;
use std::collections::HashMap;

use gpui::SharedString;
use nu_protocol::{FromValue, IntoValue, PipelineMetadata};
use thiserror::Error;
use unicode_segmentation::UnicodeSegmentation;

use crate::model::{Table, TableKind, ValueKind};

/// The most bars a bar chart draws; past that it draws the first ones.
pub const MAX_BARS: usize = 200;
/// The most bars a bar chart draws lying on its side, one under another,
/// which makes it taller with each bar.
pub const MAX_HORIZONTAL_BARS: usize = 100;
/// The most characters a name beside a lying bar keeps; a longer one loses
/// its middle.
pub const MAX_NAME: usize = 40;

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
    /// `--y`: the column up the side.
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

    /// The request with the column `name` left for the data to suggest,
    /// on whichever axis it was, or `None` when it names no such column.
    pub fn without_column(&self, name: &str) -> Option<Self> {
        let names = |column: &Option<String>| column.as_deref() == Some(name);
        (names(&self.x) || names(&self.y)).then(|| Self {
            kind: self.kind.clone(),
            x: self.x.clone().filter(|x| x != name),
            y: self.y.clone().filter(|y| y != name),
        })
    }
}

/// How a table Block shows its result.
#[derive(Clone, Debug, PartialEq)]
pub enum ResultView {
    /// Drawn as a table.
    Drawn,
    /// As `table` prints it.
    Text,
    /// As this chart.
    Chart(ChartRequest),
}

/// How the user had a result shown, kept for when its Entry runs again.
/// The pick holds until the source asks for something else, with its own
/// `chart` or `table` call.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewChoice {
    /// How the source asked for it to be shown when the pick was made.
    asked: ResultView,
    /// How it was shown.
    shown: ResultView,
}

impl ViewChoice {
    /// A pick of `shown`, made while the source asked for `asked`.
    pub fn new(asked: ResultView, shown: ResultView) -> Self {
        Self { asked, shown }
    }

    /// How to show a new result, given how its source asks for it now.
    ///
    /// # Arguments
    ///
    /// * `asked` - How the new result's source asks for it to be shown.
    ///
    /// # Returns
    ///
    /// How to show it, and whether that is the user's pick rather than
    /// what the source asks for.
    pub fn apply(self, asked: ResultView) -> (ResultView, bool) {
        if self.asked == asked {
            let picked = self.shown != asked;
            (self.shown, picked)
        } else {
            (asked, false)
        }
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

/// Which way a bar chart's bars point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    /// Up from the bottom, with their values up the side. Every other kind
    /// of chart stands too.
    Standing,
    /// Out from the side, with their values along the bottom.
    Lying,
    /// Lying when the names they are plotted against don't fit side by
    /// side, else standing: no column was named for either axis.
    ToFit,
}

/// Which columns a chart plots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartSpec {
    /// The kind.
    pub kind: ChartKind,
    /// The data column the values are plotted against, or `None` for row
    /// numbers.
    pub against: Option<usize>,
    /// The data column of values.
    pub values: usize,
    /// Which way the bars point; it decides which of the two columns runs
    /// along the bottom.
    pub orientation: Orientation,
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
    table
        .kind_counts(column)
        .first()
        .map_or(ValueKind::Nothing, |&(kind, _)| kind)
}

/// The lowest and highest of some numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    /// The lowest.
    pub low: f64,
    /// The highest.
    pub high: f64,
}

impl Extent {
    /// The extent of `values`, leaving out NaN and infinities, or `None`
    /// when no value is left.
    pub fn of(values: impl IntoIterator<Item = f64>) -> Option<Self> {
        values
            .into_iter()
            .fold(None, |extent: Option<Self>, value| match extent {
                Some(extent) => Some(extent.with(value)),
                None => value.is_finite().then_some(Self {
                    low: value,
                    high: value,
                }),
            })
    }

    /// The extent grown to take in `value`, unless it is NaN or infinite.
    pub fn with(self, value: f64) -> Self {
        if !value.is_finite() {
            return self;
        }
        Self {
            low: self.low.min(value),
            high: self.high.max(value),
        }
    }

    /// The distance from low to high, or 1 when they are the same, so
    /// dividing by it is safe.
    pub fn span(self) -> f64 {
        if self.high > self.low {
            self.high - self.low
        } else {
            1.
        }
    }

    /// How far along a bar for `value` reaches, from 0 to 1: from zero when
    /// no value is below zero, else from the lowest.
    pub fn bar(self, value: f64) -> f32 {
        let from = self.low.min(0.);
        let to = self.high.max(0.);
        if to > from {
            // `as f32` keeps more precision than a bar's pixels show.
            ((value - from) / (to - from)).clamp(0., 1.) as f32
        } else {
            0.
        }
    }
}

/// Picks the kind and columns to plot: those `request` names, and for the
/// rest what the data suggests. A column of dates makes a line, a column of
/// names makes bars, and two columns of numbers make a scatter.
///
/// The request names columns by the axis they are drawn along. Bars lie
/// down, their values along the bottom, when y holds names (or, for a chart
/// asked to be bars, dates), or when a chart asked to be bars names only x
/// and it holds amounts. When neither axis is named, the room decides.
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
    let requested_kind = request
        .kind
        .as_deref()
        .map(|name| ChartKind::parse(name).ok_or_else(|| ChartError::UnknownKind(name.into())))
        .transpose()?;
    let named_x = named(table, request.x.as_deref())?;
    let named_y = named(table, request.y.as_deref())?;
    let is_amount = |column: usize| kinds[column].is_numeric() && kinds[column] != ValueKind::Date;
    let asked_for_bars = requested_kind == Some(ChartKind::Bar);
    let orientation = match requested_kind {
        Some(ChartKind::Line | ChartKind::Histogram | ChartKind::Scatter) => Orientation::Standing,
        Some(ChartKind::Bar) | None => match (named_x, named_y) {
            (_, Some((y, _))) if !kinds[y].is_numeric() || (asked_for_bars && !is_amount(y)) => {
                Orientation::Lying
            }
            (Some((x, _)), None) if asked_for_bars && is_amount(x) => Orientation::Lying,
            (Some(_), _) | (None, Some(_)) => Orientation::Standing,
            (None, None) => Orientation::ToFit,
        },
    };
    let (requested_kind, against, named_values) = match orientation {
        Orientation::Lying => (Some(ChartKind::Bar), named_y, named_x),
        Orientation::Standing | Orientation::ToFit => (requested_kind, named_x, named_y),
    };
    let against = against.map(|(column, _)| column);
    // A record charts its values against its keys.
    let record_values = (table.kind == TableKind::Record).then_some(1);
    let values = match named_values {
        Some((values, name)) => {
            if !kinds[values].is_numeric() {
                return Err(ChartError::BadColumn(name.to_string()));
            }
            values
        }
        // Dates are better plotted against than as values.
        None => record_values
            .filter(|values| kinds[*values].is_numeric())
            .or_else(|| (0..kinds.len()).find(|&c| Some(c) != against && is_amount(c)))
            .or_else(|| (0..kinds.len()).find(|&c| Some(c) != against && kinds[c].is_numeric()))
            .ok_or(ChartError::NoNumbers)?,
    };
    let other = |wanted: fn(ValueKind) -> bool| {
        (0..kinds.len()).find(|&column| column != values && wanted(kinds[column]))
    };
    let against = against.or_else(|| match requested_kind {
        Some(ChartKind::Scatter) => other(ValueKind::is_numeric),
        Some(ChartKind::Histogram) => None,
        Some(ChartKind::Bar) => other(|kind| kind == ValueKind::String)
            .or_else(|| other(|kind| kind == ValueKind::Date)),
        Some(ChartKind::Line) | None => other(|kind| kind == ValueKind::Date)
            .or_else(|| other(|kind| kind == ValueKind::String))
            .or_else(|| {
                requested_kind
                    .is_none()
                    .then(|| other(ValueKind::is_numeric))
                    .flatten()
            }),
    });
    let kind = requested_kind.unwrap_or(match against.map(|against| kinds[against]) {
        Some(ValueKind::String) => ChartKind::Bar,
        Some(kind) if kind != ValueKind::Date && kind.is_numeric() => ChartKind::Scatter,
        Some(_) | None => ChartKind::Line,
    });
    // Two columns of numbers, both chosen here, read left to right: the
    // first along the bottom.
    let (against, values) = match against {
        Some(later)
            if kind == ChartKind::Scatter
                && later > values
                && request.x.is_none()
                && request.y.is_none() =>
        {
            (Some(values), later)
        }
        Some(_) | None => (against, values),
    };
    let orientation = match kind {
        ChartKind::Bar => orientation,
        ChartKind::Line | ChartKind::Histogram | ChartKind::Scatter => Orientation::Standing,
    };
    Ok(ChartSpec {
        kind,
        against,
        values,
        orientation,
    })
}

/// The column of `table` called `name`, if a name is given, with the name
/// to complain about it by.
///
/// # Errors
///
/// Returns [`ChartError::BadColumn`] when `table` has no such column.
fn named<'n>(table: &Table, name: Option<&'n str>) -> Result<Option<(usize, &'n str)>, ChartError> {
    name.map(|name| {
        table
            .columns
            .iter()
            .position(|column| column.name == name)
            .map(|column| (column, name))
            .ok_or_else(|| ChartError::BadColumn(name.to_string()))
    })
    .transpose()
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
                .against
                .filter(|&x| column_kind(table, x) == ValueKind::Date)
                .map(|x| date_pattern(rows.clone().filter_map(|row| number(row, x))));
            ChartData::Labeled(
                rows.filter_map(|row| {
                    let value = number(row, spec.values)?;
                    let label = match spec.against {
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
            let values: Vec<f64> = rows.filter_map(|row| number(row, spec.values)).collect();
            let kind = column_kind(table, spec.values);
            ChartData::Labeled(
                histogram(&values, bin_count(values.len()))
                    .into_iter()
                    .map(|(start, count)| (format_value(kind, start).into(), count as f64))
                    .collect(),
            )
        }
        ChartKind::Scatter => ChartData::Points(
            rows.filter_map(|row| {
                let x = match spec.against {
                    Some(x) => number(row, x)?,
                    None => row as f64,
                };
                Some((x, number(row, spec.values)?))
            })
            .collect(),
        ),
    };
    match data {
        ChartData::Labeled(mut points) => {
            make_unique(points.iter_mut().map(|(label, _)| label));
            ChartData::Labeled(points)
        }
        points @ ChartData::Points(_) => points,
    }
}

/// Makes labels unique, since a chart keys its bars and points by label: a
/// repeat gets its count, as `a (2)`.
fn make_unique<'a>(labels: impl Iterator<Item = &'a mut SharedString>) {
    let mut seen: HashMap<SharedString, usize> = HashMap::with_capacity(labels.size_hint().0);
    for label in labels {
        // Cloning a `SharedString` copies a pointer, not the text.
        let count = seen.entry(label.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            *label = format!("{label} ({count})").into();
        }
    }
}

/// `name` cut to at most `most` characters by putting an ellipsis in place
/// of its middle, since names often differ at their ends, as paths and
/// `Helper (GPU)` do. A character is what a reader sees as one, however
/// many code points it takes.
///
/// # Arguments
///
/// * `name` - The text to shorten.
/// * `most` - The most characters to keep, the ellipsis included.
///
/// # Returns
///
/// `name` itself when it is short enough, else a shortened copy.
///
/// # Examples
///
/// ```
/// assert_eq!(jake::chart::shorten("abcdefghij", 5), "ab…ij");
/// ```
pub fn shorten(name: &str, most: usize) -> Cow<'_, str> {
    let count = name.graphemes(true).count();
    if count <= most {
        return Cow::Borrowed(name);
    }
    let kept = most.saturating_sub(1);
    let tail = kept / 2;
    let head = kept - tail;
    // The byte where a character starts, since slicing a `str` takes bytes.
    let start = |character: usize| {
        name.grapheme_indices(true)
            .nth(character)
            .map_or(name.len(), |(at, _)| at)
    };
    Cow::Owned(format!(
        "{}…{}",
        &name[..start(head)],
        &name[start(count - tail)..]
    ))
}

/// The names written beside lying bars: each [`shorten`]ed to
/// [`MAX_NAME`], and made unique again, since bars are keyed by name.
pub fn short_names<'a>(names: impl Iterator<Item = &'a SharedString>) -> Vec<SharedString> {
    let mut short: Vec<SharedString> = names
        .map(|name| match shorten(name, MAX_NAME) {
            Cow::Borrowed(_) => name.clone(),
            Cow::Owned(text) => text.into(),
        })
        .collect();
    make_unique(short.iter_mut());
    short
}

/// How many ranges a histogram of `count` values counts them in: the
/// square root of the count, from 1 to 40.
pub fn bin_count(count: usize) -> usize {
    // `as usize` truncates a positive float toward zero, as wanted here.
    ((count as f64).sqrt().ceil() as usize).clamp(1, 40)
}

/// Counts `values` in `bins` equal ranges, leaving out NaN and infinities.
/// Returns each range's start and count, or nothing when no value is left.
pub fn histogram(values: &[f64], bins: usize) -> Vec<(f64, usize)> {
    let Some(Extent { low, high }) = Extent::of(values.iter().copied()) else {
        return Vec::new();
    };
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
    use crate::engine::test_table as table;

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
                against: Some(0),
                values: 1,
                orientation: Orientation::ToFit,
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
        assert_eq!(line.against, Some(0));
        assert_eq!(
            data(&dated, &line),
            ChartData::Labeled(vec![("2024-01-01".into(), 1.), ("2024-01-02".into(), 2.)])
        );
        assert_eq!(
            scatter,
            ChartSpec {
                kind: ChartKind::Scatter,
                against: Some(0),
                values: 1,
                orientation: Orientation::Standing,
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
                against: None,
                values: 0,
                orientation: Orientation::Standing,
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
                against: Some(0),
                values: 1,
                orientation: Orientation::ToFit,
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
                against: None,
                values: 2,
                orientation: Orientation::Standing,
            })
        );
        assert_eq!(
            scatter,
            Ok(ChartSpec {
                kind: ChartKind::Scatter,
                against: Some(1),
                values: 2,
                orientation: Orientation::Standing,
            })
        );
        assert_eq!(missing, Err(ChartError::BadColumn("nope".into())));
        assert_eq!(
            bars,
            Ok(ChartSpec {
                kind: ChartKind::Bar,
                against: Some(1),
                values: 2,
                orientation: Orientation::ToFit,
            })
        );
        assert_eq!(unknown, Err(ChartError::UnknownKind("pie".into())));
        assert_eq!(
            text_y,
            Ok(ChartSpec {
                kind: ChartKind::Bar,
                against: Some(0),
                values: 1,
                orientation: Orientation::Lying,
            })
        );
    }

    #[test]
    fn bars_lie_down_with_their_values_along_the_bottom() {
        let table = table_with_dates();
        let request = |kind: Option<&str>, x: Option<&str>, y: Option<&str>| ChartRequest {
            kind: kind.map(str::to_string),
            x: x.map(str::to_string),
            y: y.map(str::to_string),
        };
        let orientation = |request: ChartRequest| {
            choose(&table, &request).map(|spec| (spec.against, spec.values, spec.orientation))
        };

        let names_up_the_side = orientation(request(None, Some("n"), Some("name")));
        let dates_up_the_side = orientation(request(Some("bar"), Some("n"), Some("when")));
        let amounts_along_the_bottom = orientation(request(Some("bar"), Some("n"), None));
        let names_along_the_bottom = orientation(request(None, Some("name"), Some("n")));
        let two_names = orientation(request(None, Some("name"), Some("name")));

        assert_eq!(names_up_the_side, Ok((Some(1), 2, Orientation::Lying)));
        assert_eq!(dates_up_the_side, Ok((Some(0), 2, Orientation::Lying)));
        assert_eq!(
            amounts_along_the_bottom,
            Ok((Some(1), 2, Orientation::Lying))
        );
        assert_eq!(
            names_along_the_bottom,
            Ok((Some(1), 2, Orientation::Standing))
        );
        assert_eq!(two_names, Err(ChartError::BadColumn("name".into())));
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
    fn long_names_lose_their_middle_and_stay_apart() {
        let accented = "e\u{301}".repeat(10);
        let names: Vec<SharedString> = vec![
            "short".into(),
            format!("{}-one", "x".repeat(50)).into(),
            format!("{}-one", "x".repeat(51)).into(),
        ];

        let short = short_names(names.iter());

        assert_eq!(shorten("abc", 3), Cow::Borrowed("abc"));
        assert_eq!(shorten("abcdefghij", 5), "ab…ij");
        assert_eq!(shorten(&accented, 5), "e\u{301}e\u{301}…e\u{301}e\u{301}");
        assert_eq!(short[0], "short");
        assert_eq!(short[1].graphemes(true).count(), MAX_NAME);
        assert!(short[1].ends_with("-one"));
        assert_eq!(short[2], format!("{} (2)", short[1]));
    }

    #[test]
    fn a_column_that_is_gone_is_left_to_the_data() {
        let request = ChartRequest {
            kind: Some("bar".to_string()),
            x: Some("name".to_string()),
            y: Some("size".to_string()),
        };

        let without_size = request.without_column("size");

        assert_eq!(
            without_size,
            Some(ChartRequest {
                y: None,
                ..request.clone()
            })
        );
        assert_eq!(request.without_column("other"), None);
    }

    #[test]
    fn a_pick_holds_until_the_source_asks_for_something_else() {
        let kind = |name: &str| {
            ResultView::Chart(ChartRequest {
                kind: Some(name.to_string()),
                ..ChartRequest::default()
            })
        };
        let any_chart = ResultView::Chart(ChartRequest::default());
        let charted = ViewChoice::new(ResultView::Drawn, any_chart.clone());
        let tabled = ViewChoice::new(kind("bar"), ResultView::Drawn);
        let unchanged = ViewChoice::new(kind("bar"), kind("bar"));
        let printed = ViewChoice::new(ResultView::Drawn, ResultView::Text);
        let drawn = ViewChoice::new(ResultView::Text, ResultView::Drawn);

        assert_eq!(charted.clone().apply(ResultView::Drawn), (any_chart, true));
        assert_eq!(charted.apply(kind("line")), (kind("line"), false));
        assert_eq!(tabled.clone().apply(kind("bar")), (ResultView::Drawn, true));
        assert_eq!(tabled.apply(ResultView::Drawn), (ResultView::Drawn, false));
        assert_eq!(unchanged.apply(kind("bar")), (kind("bar"), false));
        assert_eq!(
            printed.clone().apply(ResultView::Drawn),
            (ResultView::Text, true)
        );
        assert_eq!(printed.apply(kind("bar")), (kind("bar"), false));
        assert_eq!(drawn.apply(ResultView::Text), (ResultView::Drawn, true));
    }

    #[test]
    fn histograms_count_values_in_equal_ranges() {
        let values = [1., 2., 2., 3., 9., f64::NAN];
        let bins = histogram(&values, bin_count(values.len()));
        let single = histogram(&[5., 5.], bin_count(2));

        assert_eq!(bins.len(), 3);
        assert_eq!(bins.iter().map(|(_, count)| count).sum::<usize>(), 5);
        assert_eq!(bins[0], (1., 4));
        assert_eq!(single, vec![(5., 2), (5., 0)]);
        assert!(histogram(&[], 10).is_empty());
        assert_eq!(histogram(&[0., 10.], 10).len(), 10);
    }

    #[test]
    fn extents_skip_what_is_not_a_number_and_measure_bars() {
        let extent = Extent::of([3., f64::NAN, -1., f64::INFINITY]);
        let positive = Extent { low: 2., high: 8. };

        assert_eq!(extent, Some(Extent { low: -1., high: 3. }));
        assert_eq!(Extent::of([f64::NAN]), None);
        assert_eq!(positive.bar(4.), 0.5);
        assert_eq!(extent.map(|extent| extent.bar(1.)), Some(0.5));
        assert_eq!(Extent { low: 0., high: 0. }.bar(0.), 0.);
        assert_eq!(Extent { low: 5., high: 5. }.span(), 1.);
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
