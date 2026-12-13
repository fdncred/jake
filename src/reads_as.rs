//! What a column of text reads as: the one type `detect type` makes of
//! every value in it, such as numbers that came in as text from a CSV file.
//! The table flags such a column and offers to convert it.

use std::collections::HashSet;

use nu_protocol::{Span, Value};

use crate::copy;
use crate::engine::Snapshot;

/// How many distinct texts are read first. The rest are read only when
/// these all agree, so a column of words costs no more than this.
const SAMPLE: usize = 64;

/// What `detect type` reads each text as, once each.
const DESCRIBE: &str = "each { detect type | describe } | uniq";

/// The type every value of a column of text reads as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadsAs {
    Int,
    Float,
    /// Ints and floats both, which `detect type` keeps apart.
    Number,
    Bool,
    Datetime,
    Duration,
}

impl ReadsAs {
    /// Its name in a sentence, such as `int` in "every value reads as int".
    pub fn label(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Number => "int or float",
            Self::Bool => "bool",
            Self::Datetime => "datetime",
            Self::Duration => "duration",
        }
    }

    /// The type values of the described `types` make together, or `None`
    /// when one stays text or they don't belong together.
    fn of<'a>(types: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut types: Vec<&str> = types.into_iter().collect();
        types.sort_unstable();
        types.dedup();
        match types.as_slice() {
            ["int"] => Some(Self::Int),
            ["float"] => Some(Self::Float),
            ["float", "int"] => Some(Self::Number),
            ["bool"] => Some(Self::Bool),
            ["datetime"] => Some(Self::Datetime),
            ["duration"] => Some(Self::Duration),
            _ => None,
        }
    }
}

/// The distinct texts of a column, in the order they first appear,
/// leaving out empty text and missing values.
///
/// # Arguments
///
/// * `value` - A list of records, or of plain values.
/// * `column` - The records' column, or `None` for the plain values.
///
/// # Returns
///
/// `None` when the value isn't a list or the column holds something other
/// than text.
pub fn column_texts<'a>(value: &'a Value, column: Option<&str>) -> Option<Vec<&'a str>> {
    let Value::List { vals, .. } = value else {
        return None;
    };
    let mut seen = HashSet::with_capacity(vals.len());
    let mut texts = Vec::new();
    for item in vals {
        let cell = match (column, item) {
            (Some(column), Value::Record { val, .. }) => val.get(column),
            (Some(_), _) => None,
            (None, item) => Some(item),
        };
        match cell {
            Some(Value::String { val, .. }) => {
                if !val.is_empty() && seen.insert(val.as_str()) {
                    texts.push(val.as_str());
                }
            }
            Some(Value::Nothing { .. }) | None => {}
            Some(_) => return None,
        }
    }
    Some(texts)
}

/// The one type `detect type` makes of every text in `texts`.
///
/// # Arguments
///
/// * `snapshot` - The Session to run `detect type` in.
/// * `texts` - Distinct texts, as [`column_texts`] gives them.
///
/// # Returns
///
/// `None` when there is no text, some of it stays text, or the types
/// don't belong together, such as ints and dates.
pub fn reads_as(snapshot: &Snapshot, texts: &[&str]) -> Option<ReadsAs> {
    let (sample, rest) = texts.split_at(texts.len().min(SAMPLE));
    let mut types = described(snapshot, sample)?;
    ReadsAs::of(types.iter().map(String::as_str))?;
    if !rest.is_empty() {
        types.extend(described(snapshot, rest)?);
    }
    ReadsAs::of(types.iter().map(String::as_str))
}

/// The types `detect type` reads `texts` as, once each.
fn described(snapshot: &Snapshot, texts: &[&str]) -> Option<Vec<String>> {
    if texts.is_empty() {
        return None;
    }
    let span = Span::unknown();
    let list = Value::list(
        texts
            .iter()
            .map(|text| Value::string(*text, span))
            .collect(),
        span,
    );
    let described = copy::eval_value(snapshot, list, DESCRIBE)
        .map_err(|err| log::error!("could not read a column's type: {err}"))
        .ok()?;
    described
        .into_list()
        .ok()?
        .into_iter()
        .map(|name| name.into_string().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;

    fn read(texts: &[&str]) -> Option<ReadsAs> {
        reads_as(&test_snapshot(), texts)
    }

    #[test]
    fn text_that_detect_type_reads_alike_reads_as_that_type() {
        assert_eq!(read(&["1", "1,000", "-3"]), Some(ReadsAs::Int));
        assert_eq!(read(&["1.5", "2.25"]), Some(ReadsAs::Float));
        assert_eq!(read(&["1", "2.5"]), Some(ReadsAs::Number));
        assert_eq!(read(&["true", "FALSE"]), Some(ReadsAs::Bool));
        assert_eq!(read(&["2024-01-02", "2024-03-04"]), Some(ReadsAs::Datetime));
        assert_eq!(read(&["3sec", "1min"]), Some(ReadsAs::Duration));
    }

    #[test]
    fn words_mixed_types_or_no_text_read_as_nothing() {
        assert_eq!(read(&["apple", "pear"]), None);
        assert_eq!(read(&["1", "two"]), None);
        assert_eq!(read(&["1", "2024-01-02"]), None);
        assert_eq!(read(&[]), None);
    }

    #[test]
    fn a_word_past_the_sample_still_counts() {
        let numbers: Vec<String> = (0..SAMPLE + 10).map(|n| n.to_string()).collect();
        let mut texts: Vec<&str> = numbers.iter().map(String::as_str).collect();
        assert_eq!(read(&texts), Some(ReadsAs::Int));

        texts.push("many");

        assert_eq!(read(&texts), None);
    }

    #[test]
    fn the_conversion_leaves_what_a_column_skips_alone() {
        let span = Span::unknown();
        let row = |cell: Option<Value>| {
            let mut record = nu_protocol::Record::new();
            match cell {
                Some(cell) => record.push("n", cell),
                None => record.push("m", Value::int(2, span)),
            }
            Value::record(record, span)
        };
        let table = Value::list(
            vec![
                row(Some(Value::string("1", span))),
                row(Some(Value::string("", span))),
                row(Some(Value::nothing(span))),
                row(None),
                row(Some(Value::string("1,000", span))),
            ],
            span,
        );
        let texts = column_texts(&table, Some("n")).expect("a column of text");
        assert_eq!(read(&texts), Some(ReadsAs::Int));

        let convert = crate::refine::convert(Some("n"), crate::refine::Conversion::Detected);
        let converted = copy::eval_value(&test_snapshot(), table, &convert)
            .expect("the conversion runs on empty, missing and absent cells");

        let cells: Vec<Option<Value>> = converted
            .into_list()
            .expect("a list")
            .into_iter()
            .map(|row| row.into_record().expect("a record").get("n").cloned())
            .collect();
        assert_eq!(
            cells,
            vec![
                Some(Value::int(1, span)),
                Some(Value::string("", span)),
                Some(Value::nothing(span)),
                None,
                Some(Value::int(1000, span)),
            ]
        );
    }

    #[test]
    fn a_column_gives_its_distinct_texts_without_empty_or_missing_ones() {
        let span = Span::unknown();
        let row = |cell: Option<Value>| {
            let mut record = nu_protocol::Record::new();
            if let Some(cell) = cell {
                record.push("n", cell);
            }
            Value::record(record, span)
        };
        let table = Value::list(
            vec![
                row(Some(Value::string("1", span))),
                row(Some(Value::string("", span))),
                row(Some(Value::nothing(span))),
                row(None),
                row(Some(Value::string("1", span))),
                row(Some(Value::string("2", span))),
            ],
            span,
        );

        assert_eq!(column_texts(&table, Some("n")), Some(vec!["1", "2"]));
        let mixed = Value::list(vec![row(Some(Value::int(1, span)))], span);
        assert_eq!(column_texts(&mixed, Some("n")), None);
        let plain = Value::list(vec![Value::string("a", span)], span);
        assert_eq!(column_texts(&plain, None), Some(vec!["a"]));
    }
}
