//! Pivots: a table's rows grouped by some columns, counted and measured,
//! and optionally spread across another column's values. The code is plain
//! Nushell, or std-rfc's `aggregate` when the Session has it in scope; both
//! name their columns the same way, such as `size_sum`.

use nu_protocol::Value;

use crate::refine::member;

/// What a Pivot works out over a measured column's values in each group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `math sum`.
    Sum,
    /// `math avg`.
    Avg,
    /// `math min`.
    Min,
    /// `math max`.
    Max,
    /// `uniq | length`: how many different values.
    Distinct,
}

impl Op {
    /// Every operation, in the order the builder offers them.
    pub const ALL: [Self; 5] = [Self::Sum, Self::Avg, Self::Min, Self::Max, Self::Distinct];

    /// `aggregate`'s operations when `--ops` is left out, in its order.
    const AGGREGATE_DEFAULT: [Self; 4] = [Self::Min, Self::Avg, Self::Max, Self::Sum];

    /// The name, which ends the column it makes, as in `size_sum`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Min => "min",
            Self::Max => "max",
            Self::Distinct => "distinct",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::Sum => "math sum",
            Self::Avg => "math avg",
            Self::Min => "math min",
            Self::Max => "math max",
            Self::Distinct => "uniq | length",
        }
    }

    /// Whether it needs numbers: `sum` and `avg` fail on text.
    pub fn needs_numbers(self) -> bool {
        matches!(self, Self::Sum | Self::Avg)
    }
}

/// One of a table's columns, as a Pivot sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// The column's name.
    pub name: String,
    /// Whether some rows lack it or hold null there.
    pub optional: bool,
    /// Whether every value it holds is a number, size or duration.
    pub numeric: bool,
}

/// The columns of a list of records, in the order they first appear.
///
/// # Arguments
///
/// * `items` - The rows.
///
/// # Returns
///
/// Nothing when no row is a record.
pub fn columns(items: &[Value]) -> Vec<Column> {
    let mut found: Vec<Column> = Vec::new();
    // How many rows hold a non-null value in each column, by place.
    let mut filled: Vec<usize> = Vec::new();
    for item in items {
        let Value::Record { val, .. } = item else {
            continue;
        };
        for (name, value) in val.iter() {
            let place = match found.iter().position(|column| column.name == *name) {
                Some(place) => place,
                None => {
                    found.push(Column {
                        name: name.clone(),
                        optional: false,
                        numeric: true,
                    });
                    filled.push(0);
                    found.len() - 1
                }
            };
            if matches!(value, Value::Nothing { .. }) {
                continue;
            }
            filled[place] += 1;
            found[place].numeric &= matches!(
                value,
                Value::Int { .. }
                    | Value::Float { .. }
                    | Value::Filesize { .. }
                    | Value::Duration { .. }
            );
        }
    }
    for (column, filled) in found.iter_mut().zip(filled) {
        column.optional = filled < items.len();
        // A column of nothing but nulls holds no numbers to add up.
        column.numeric &= filled > 0;
    }
    found
}

/// A grouping the builder writes as code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pivot {
    /// The columns to group by, in order.
    pub keys: Vec<Column>,
    /// A column whose values become columns, one number in each cell.
    pub spread: Option<Column>,
    /// The columns to measure.
    pub measures: Vec<Column>,
    /// What to work out over each measured column.
    pub ops: Vec<Op>,
}

/// Why a Pivot can't be written yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotReady {
    /// Nothing to group by.
    NoGroups,
    /// A spread table holds one number in each cell, so one measure at most.
    SpreadMeasures,
    /// `sum` or `avg` of a column that holds more than numbers.
    NotNumbers(String),
}

impl std::fmt::Display for NotReady {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoGroups => formatter.write_str("Pick a column to group by"),
            Self::SpreadMeasures => {
                formatter.write_str("Across shows one number a cell: pick one measure")
            }
            Self::NotNumbers(column) => write!(formatter, "{column} holds more than numbers"),
        }
    }
}

impl Pivot {
    /// The measured columns and operations that make columns: neither
    /// counts without the other.
    fn measured(&self) -> (&[Column], &[Op]) {
        if self.measures.is_empty() || self.ops.is_empty() {
            (&[], &[])
        } else {
            (&self.measures, &self.ops)
        }
    }

    /// Why it can't be written yet, if it can't.
    pub fn not_ready(&self) -> Option<NotReady> {
        let (measures, ops) = self.measured();
        if self.keys.is_empty() && self.spread.is_none() {
            return Some(NotReady::NoGroups);
        }
        if self.spread.is_some() && measures.len() * ops.len() > 1 {
            return Some(NotReady::SpreadMeasures);
        }
        if !ops.iter().any(|op| op.needs_numbers()) {
            return None;
        }
        measures
            .iter()
            .find(|measure| !measure.numeric)
            .map(|text| NotReady::NotNumbers(text.name.clone()))
    }

    /// The code that groups the rows, as nushell writes it.
    ///
    /// # Arguments
    ///
    /// * `aggregate` - Whether std-rfc's `aggregate` is in scope, to use it
    ///   in place of the longer plain form.
    ///
    /// # Returns
    ///
    /// The code, which the caller should only ask for once `not_ready` is
    /// `None`.
    pub fn code(&self, aggregate: bool) -> String {
        let (measures, ops) = self.measured();
        let keys: Vec<String> = self.keys.iter().map(key).collect();
        let grouped = format!("group-by {} --to-table", keys.join(" "));
        let Some(spread) = &self.spread else {
            if aggregate && !measures.iter().any(|measure| measure.optional) {
                return aggregated(&grouped, measures, ops);
            }
            let fields: Vec<String> = std::iter::once("count: ($in | length)".to_string())
                .chain(measures.iter().flat_map(|measure| {
                    ops.iter().map(move |op| {
                        format!(
                            "{}: ({} | {})",
                            member(&format!("{}_{}", measure.name, op.name())),
                            values(measure, "$in."),
                            op.command()
                        )
                    })
                }))
                .collect();
            return format!(
                "{grouped} | update items {{ {{{}}} }} | flatten items",
                fields.join(", ")
            );
        };
        let cell = match (measures.first(), ops.first()) {
            (Some(measure), Some(op)) => {
                format!("{} | {}", values(measure, "get "), op.command())
            }
            _ => "length".to_string(),
        };
        let spread = format!("group-by {} | update cells {{ {cell} }}", key(spread));
        match keys.is_empty() {
            true => spread,
            false => format!("{grouped} | update items {{ {spread} }} | flatten items"),
        }
    }

    /// What the code does, in words, as in "Count rows by type and ext".
    pub fn label(&self) -> String {
        let (measures, ops) = self.measured();
        let measured = (!measures.is_empty()).then(|| {
            let ops: Vec<&str> = ops.iter().map(|op| op.name()).collect();
            let measures: Vec<&str> = measures
                .iter()
                .map(|measure| measure.name.as_str())
                .collect();
            format!("{} of {}", and_list(&ops), and_list(&measures))
        });
        let mut label = match (measured, &self.spread) {
            (None, _) => "Count rows".to_string(),
            (Some(measured), None) => format!("Count rows, with {measured},"),
            (Some(measured), Some(_)) => {
                let mut measured = measured;
                if let Some(first) = measured.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                measured
            }
        };
        if !self.keys.is_empty() {
            let keys: Vec<&str> = self.keys.iter().map(|key| key.name.as_str()).collect();
            label = format!("{label} by {}", and_list(&keys));
        }
        if let Some(spread) = &self.spread {
            label = format!("{label} across {}", spread.name);
        }
        label
    }
}

/// `group-by keys --to-table | aggregate measures --ops {...}`.
fn aggregated(grouped: &str, measures: &[Column], ops: &[Op]) -> String {
    let mut code = format!("{grouped} | aggregate");
    for measure in measures {
        code = format!("{code} {}", member(&measure.name));
    }
    if !measures.is_empty() && ops != Op::AGGREGATE_DEFAULT {
        let ops: Vec<String> = ops
            .iter()
            .map(|op| format!("{}: {{{}}}", op.name(), op.command()))
            .collect();
        code = format!("{code} --ops {{{}}}", ops.join(", "));
    }
    code
}

/// A column to group by: `ext?` when some rows lack it, so they are left
/// out rather than stopping the pipeline.
fn key(column: &Column) -> String {
    let mark = if column.optional { "?" } else { "" };
    format!("{}{mark}", member(&column.name))
}

/// A measured column's values, after `access` such as `$in.` or `get `,
/// with the nulls taken out when some rows lack it.
fn values(measure: &Column, access: &str) -> String {
    match measure.optional {
        true => format!("{access}{}? | compact", member(&measure.name)),
        false => format!("{access}{}", member(&measure.name)),
    }
}

/// "a", "a and b", "a, b and c".
fn and_list<S: AsRef<str>>(words: &[S]) -> String {
    match words {
        [] => String::new(),
        [only] => only.as_ref().to_string(),
        [rest @ .., last] => {
            let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", rest.join(", "), last.as_ref())
        }
    }
}

/// `histogram column`, as VisiData's frequency table: each value of a column
/// with its count and share, most common first.
///
/// # Arguments
///
/// * `column` - The column, or `None` for a list of plain values.
pub fn frequency(column: Option<&str>) -> String {
    match column {
        Some(column) => format!("histogram {}", member(column)),
        None => "histogram".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use nu_protocol::{Record, Span};

    use super::*;

    fn column(name: &str) -> Column {
        Column {
            name: name.into(),
            optional: false,
            numeric: true,
        }
    }

    fn row(fields: &[(&str, Value)]) -> Value {
        let record: Record = fields
            .iter()
            .map(|(name, value)| ((*name).to_string(), value.clone()))
            .collect();
        Value::test_record(record)
    }

    #[test]
    fn columns_are_found_in_every_row() {
        let rows = [
            row(&[
                ("type", Value::test_string("file")),
                ("size", Value::test_int(3)),
            ]),
            row(&[
                ("type", Value::test_string("dir")),
                ("size", Value::nothing(Span::test_data())),
            ]),
            row(&[
                ("name", Value::test_string("x")),
                ("type", Value::test_string("file")),
            ]),
        ];

        let found = columns(&rows);

        let names: Vec<(&str, bool, bool)> = found
            .iter()
            .map(|column| (column.name.as_str(), column.optional, column.numeric))
            .collect();
        assert_eq!(
            names,
            [
                ("type", false, false),
                ("size", true, true),
                ("name", true, false)
            ]
        );
    }

    #[test]
    fn a_count_groups_by_its_keys() {
        let pivot = Pivot {
            keys: vec![
                column("type"),
                Column {
                    optional: true,
                    ..column("ext")
                },
            ],
            ..Pivot::default()
        };

        assert_eq!(pivot.not_ready(), None);
        assert_eq!(
            pivot.code(false),
            "group-by type ext? --to-table | update items { {count: ($in | length)} } \
             | flatten items"
        );
        assert_eq!(
            pivot.code(true),
            "group-by type ext? --to-table | aggregate"
        );
        assert_eq!(pivot.label(), "Count rows by type and ext");
    }

    #[test]
    fn measures_are_named_as_aggregate_names_them() {
        let pivot = Pivot {
            keys: vec![column("type")],
            measures: vec![
                column("size"),
                Column {
                    optional: true,
                    ..column("file size")
                },
            ],
            ops: vec![Op::Sum, Op::Distinct],
            ..Pivot::default()
        };

        assert_eq!(
            pivot.code(false),
            "group-by type --to-table | update items { {count: ($in | length), \
             size_sum: ($in.size | math sum), size_distinct: ($in.size | uniq | length), \
             \"file size_sum\": ($in.\"file size\"? | compact | math sum), \
             \"file size_distinct\": ($in.\"file size\"? | compact | uniq | length)} } \
             | flatten items"
        );
        assert_eq!(
            pivot.label(),
            "Count rows, with sum and distinct of size and file size, by type"
        );
    }

    #[test]
    fn aggregate_is_used_when_in_scope() {
        let mut pivot = Pivot {
            keys: vec![column("type")],
            measures: vec![column("size")],
            ops: Op::AGGREGATE_DEFAULT.to_vec(),
            ..Pivot::default()
        };

        assert_eq!(
            pivot.code(true),
            "group-by type --to-table | aggregate size"
        );
        pivot.ops = vec![Op::Max, Op::Distinct];
        assert_eq!(
            pivot.code(true),
            "group-by type --to-table | aggregate size --ops {max: {math max}, \
             distinct: {uniq | length}}"
        );
        pivot.measures[0].optional = true;
        assert!(
            pivot.code(true).ends_with("| flatten items"),
            "aggregate can't skip nulls"
        );
    }

    #[test]
    fn a_spread_puts_one_number_in_each_cell() {
        let mut pivot = Pivot {
            keys: vec![column("type")],
            spread: Some(column("ext")),
            ..Pivot::default()
        };

        assert_eq!(
            pivot.code(false),
            "group-by type --to-table | update items { group-by ext | update cells { length } } \
             | flatten items"
        );
        assert_eq!(pivot.label(), "Count rows by type across ext");
        pivot.measures = vec![column("size")];
        pivot.ops = vec![Op::Sum];
        assert_eq!(
            pivot.code(true),
            "group-by type --to-table | update items { group-by ext \
             | update cells { get size | math sum } } | flatten items"
        );
        assert_eq!(pivot.label(), "Sum of size by type across ext");
        pivot.keys.clear();
        assert_eq!(
            pivot.code(false),
            "group-by ext | update cells { get size | math sum }"
        );
        pivot.ops.push(Op::Avg);
        assert_eq!(pivot.not_ready(), Some(NotReady::SpreadMeasures));
    }

    #[test]
    fn sums_need_numbers_and_groups_need_keys() {
        let mut pivot = Pivot::default();
        assert_eq!(pivot.not_ready(), Some(NotReady::NoGroups));

        pivot.keys = vec![column("type")];
        pivot.measures = vec![Column {
            numeric: false,
            ..column("name")
        }];
        pivot.ops = vec![Op::Distinct];
        assert_eq!(pivot.not_ready(), None);
        pivot.ops.push(Op::Avg);
        assert_eq!(pivot.not_ready(), Some(NotReady::NotNumbers("name".into())));
    }

    #[test]
    fn a_frequency_is_a_histogram() {
        assert_eq!(frequency(Some("type")), "histogram type");
        assert_eq!(frequency(Some("file type")), "histogram \"file type\"");
        assert_eq!(frequency(None), "histogram");
    }
}
