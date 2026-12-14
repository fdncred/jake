//! Refinements written as polars plugin commands, for a dataframe's Block.
//! The steps keep the result a dataframe, so the Block after one shows rows
//! too: steps that make a lazyframe end in `polars collect`. A refinement
//! with no polars form isn't offered on a dataframe.

use nu_protocol::engine::EngineState;
use nu_protocol::{ShellError, Value};

use crate::frame::{Frame, FrameKind};
use crate::join::{Join, Kind};
use crate::pivot::{Op, Pivot};
use crate::refine::{Comparison, Conversion, Refinement, literal, member};

/// `refinement` as polars commands on `frame`.
///
/// # Arguments
///
/// * `refinement` - What to do.
/// * `frame` - The frame the Block's rows come from, whose column types
///   say how to write a date.
/// * `engine_state` - For writing a value as a NUON literal.
///
/// # Returns
///
/// `None` when polars has no command for it, such as setting one cell.
///
/// # Errors
///
/// Returns an error when a compared value has no NUON form.
pub fn code(
    refinement: &Refinement,
    frame: &Frame,
    engine_state: &EngineState,
) -> Result<Option<String>, ShellError> {
    if let Refinement::Collect = refinement {
        return Ok((frame.kind == FrameKind::Lazyframe).then(|| "polars collect".to_string()));
    }
    // A lazyframe's Block shows its plan, which has no columns to refine.
    if frame.kind == FrameKind::Lazyframe {
        return Ok(None);
    }
    Ok(match refinement {
        Refinement::Sort {
            column,
            descending: false,
        } => Some(format!("polars sort-by {}", member(column))),
        Refinement::Sort {
            column,
            descending: true,
        } => Some(format!(
            "polars sort-by {} --reverse [true]",
            member(column)
        )),
        Refinement::Hide { column } => Some(format!("polars drop {}", member(column))),
        Refinement::Keep { column } => {
            Some(format!("polars select {} | polars collect", member(column)))
        }
        Refinement::Among {
            column: Some(column),
            literals,
            keep,
            ..
        } => {
            // `is-in` then `expr-not` keeps nulls, as `not-in` does.
            let not = if *keep { "" } else { " | polars expr-not" };
            Some(format!(
                "polars filter ((polars col {}) | polars is-in [{}]{not})",
                member(column),
                literals.join(" ")
            ))
        }
        Refinement::Between {
            column: Some(column),
            low,
            high,
            ..
        } => {
            let bounds: Vec<String> = [(low, ">="), (high, "<=")]
                .into_iter()
                .filter_map(|(bound, operator)| {
                    bound.as_ref().map(|bound| {
                        format!("((polars col {}) {operator} {bound})", member(column))
                    })
                })
                .collect();
            match bounds.as_slice() {
                [] => None,
                [one] => Some(format!("polars filter {one}")),
                [low, high] => Some(format!("polars filter ({low} and {high})")),
                [_, _, _, ..] => None,
            }
        }
        Refinement::Where {
            column: Some(column),
            comparison,
            value,
            ..
        } => Some(compare(frame, column, *comparison, value, engine_state)?),
        Refinement::Frequency {
            column: Some(column),
        } => Some(format!(
            "polars get {} | polars value-counts | polars sort-by count --reverse [true]",
            member(column)
        )),
        Refinement::Pivot(pivot) => grouping(pivot).ok(),
        Refinement::Convert {
            column: Some(column),
            to,
        } => cast(*to).map(|dtype| format!("polars cast {dtype} {}", member(column))),
        Refinement::Get { .. }
        | Refinement::GetCell { .. }
        | Refinement::SetCell { .. }
        | Refinement::Among { column: None, .. }
        | Refinement::Between { column: None, .. }
        | Refinement::Where { column: None, .. }
        | Refinement::Frequency { column: None }
        | Refinement::Convert { column: None, .. }
        | Refinement::DetectAll
        | Refinement::Strings { .. }
        | Refinement::Collect => None,
    })
}

/// `polars filter` keeping the rows whose `column` compares with `value`.
/// Polars drops nulls from `!=`, which Nushell keeps, so `!=` is written
/// as `is-in` then `expr-not`; a null is matched with `is-null`.
fn compare(
    frame: &Frame,
    column: &str,
    comparison: Comparison,
    value: &Value,
    engine_state: &EngineState,
) -> Result<String, ShellError> {
    let subject = format!("(polars col {})", member(column));
    if value.is_nothing() {
        let test = match comparison {
            Comparison::Equal | Comparison::Less | Comparison::Greater => "is-null",
            Comparison::NotEqual => "is-not-null",
        };
        return Ok(format!("polars filter ({subject} | polars {test})"));
    }
    let literal = literal(value, engine_state)?;
    Ok(match comparison {
        Comparison::NotEqual => {
            format!("polars filter ({subject} | polars is-in [{literal}] | polars expr-not)")
        }
        Comparison::Equal | Comparison::Greater | Comparison::Less => {
            // A date is compared as the column's own type, time zone and
            // all, or polars refuses the comparison.
            let operand = match (value, frame.dtype(column)) {
                (Value::Date { .. }, Some(dtype)) => {
                    format!("(polars lit {literal} | polars cast '{}')", castable(dtype))
                }
                _ => literal,
            };
            format!(
                "polars filter ({subject} {} {operand})",
                comparison.operator()
            )
        }
    })
}

/// A column type as `polars schema` writes it, in the form `polars cast`
/// reads: a datetime without a time zone, such as `datetime<μs>`, is
/// `datetime<us, *>`.
fn castable(dtype: &str) -> String {
    let Some(inner) = dtype
        .strip_prefix("datetime<")
        .and_then(|inner| inner.strip_suffix('>'))
    else {
        return dtype.to_string();
    };
    let (unit, zone) = inner.split_once(", ").unwrap_or((inner, "*"));
    format!("datetime<{}, {zone}>", unit.replace('\u{3bc}', "u"))
}

/// The polars type a conversion casts to, for those polars can cast text
/// to: text, whole numbers and decimals.
fn cast(to: Conversion) -> Option<&'static str> {
    match to {
        Conversion::String => Some("str"),
        Conversion::Int => Some("i64"),
        Conversion::Float => Some("f64"),
        Conversion::Bool
        | Conversion::Datetime
        | Conversion::Duration
        | Conversion::Filesize
        | Conversion::Detected => None,
    }
}

/// A Pivot as `polars group-by` and `polars agg`, or across a column as
/// `polars pivot`, with the groups sorted by their keys so a rerun gives
/// them in the same order.
///
/// # Errors
///
/// Says why polars can't group this way, for the Pivot Builder to show.
pub fn grouping(pivot: &Pivot) -> Result<String, &'static str> {
    let (measures, ops) = pivot.measured();
    if pivot.keys.is_empty() {
        return Err("Polars pivots need a column to group by");
    }
    let keys: Vec<String> = pivot.keys.iter().map(|key| member(&key.name)).collect();
    let keys = keys.join(" ");
    let Some(spread) = &pivot.spread else {
        let exprs: Vec<String> = std::iter::once("(polars len | polars as count)".to_string())
            .chain(measures.iter().flat_map(|measure| {
                ops.iter().map(move |op| {
                    format!(
                        "(polars col {} | polars {} | polars as {})",
                        member(&measure.name),
                        expression(*op),
                        member(&format!("{}_{}", measure.name, op.name()))
                    )
                })
            }))
            .collect();
        return Ok(format!(
            "polars group-by {keys} | polars agg [{}] | polars sort-by {keys} | polars collect",
            exprs.join(" ")
        ));
    };
    let (Some(measure), Some(op)) = (measures.first(), ops.first()) else {
        return Err("Across with polars needs a column to measure");
    };
    let aggregate = match op {
        Op::Sum => "sum",
        Op::Avg => "mean",
        Op::Min => "min",
        Op::Max => "max",
        Op::Distinct => return Err("Polars can't count distinct values across a column"),
    };
    Ok(format!(
        "polars pivot --on [{}] --index [{keys}] --values [{}] --aggregate {aggregate} \
         | polars sort-by {keys} | polars collect",
        member(&spread.name),
        member(&measure.name)
    ))
}

/// The polars expression command that works out `op` over a group.
fn expression(op: Op) -> &'static str {
    match op {
        Op::Sum => "sum",
        Op::Avg => "mean",
        Op::Min => "min",
        Op::Max => "max",
        Op::Distinct => "n-unique",
    }
}

/// A Join as `polars join`, with the second table made a dataframe, which
/// leaves one that already is as it was. A first table that isn't a
/// dataframe is made one first, when only the second is.
///
/// # Arguments
///
/// * `join` - The join built in the Join Builder.
/// * `left_frame` - Whether the first table is a dataframe already.
///
/// # Returns
///
/// `None` for a right or anti join, which polars doesn't have.
pub fn join(join: &Join, left_frame: bool) -> Option<String> {
    let flag = match join.kind {
        Kind::Inner => "",
        Kind::Left => " --left",
        Kind::Outer => " --full",
        Kind::Right | Kind::Anti => return None,
    };
    // `argument` wrote a pipeline in parentheses, or a bare variable.
    let right = join
        .right
        .strip_prefix('(')
        .and_then(|right| right.strip_suffix(')'))
        .unwrap_or(&join.right);
    let into = if left_frame { "" } else { "polars into-df | " };
    Some(format!(
        "{into}polars join ({right} | polars into-df) {} {}{flag}",
        member(&join.left_key),
        member(&join.right_key)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;
    use crate::pivot::Column;

    fn frame(kind: FrameKind) -> Frame {
        Frame {
            kind,
            rows: Some(1_000),
            dtypes: vec![
                ("total".into(), "f64".into()),
                ("when".into(), "datetime<ns, UTC>".into()),
                ("naive".into(), "datetime<\u{3bc}s>".into()),
            ],
            value: Value::test_nothing(),
        }
    }

    fn write(refinement: &Refinement) -> Option<String> {
        let snapshot = test_snapshot();
        code(
            refinement,
            &frame(FrameKind::Dataframe),
            &snapshot.engine_state,
        )
        .expect("written")
    }

    fn column(name: &str) -> Column {
        Column {
            name: name.into(),
            optional: false,
            numeric: true,
        }
    }

    #[test]
    fn column_steps_are_written_as_polars_commands() {
        let sort = |descending| Refinement::Sort {
            column: "my total".into(),
            descending,
        };
        assert_eq!(
            write(&sort(false)).as_deref(),
            Some("polars sort-by \"my total\"")
        );
        assert_eq!(
            write(&sort(true)).as_deref(),
            Some("polars sort-by \"my total\" --reverse [true]")
        );
        assert_eq!(
            write(&Refinement::Hide {
                column: "2024".into()
            })
            .as_deref(),
            Some("polars drop \"2024\"")
        );
        assert_eq!(
            write(&Refinement::Keep {
                column: "total".into()
            })
            .as_deref(),
            Some("polars select total | polars collect")
        );
        assert_eq!(
            write(&Refinement::Frequency {
                column: Some("total".into())
            })
            .as_deref(),
            Some("polars get total | polars value-counts | polars sort-by count --reverse [true]")
        );
    }

    #[test]
    fn filters_keep_nulls_where_nushell_would() {
        let among = |keep| Refinement::Among {
            column: Some("kind".into()),
            optional: false,
            literals: vec!["a".into(), "b".into()],
            keep,
        };
        assert_eq!(
            write(&among(true)).as_deref(),
            Some("polars filter ((polars col kind) | polars is-in [a b])")
        );
        assert_eq!(
            write(&among(false)).as_deref(),
            Some("polars filter ((polars col kind) | polars is-in [a b] | polars expr-not)")
        );
        let unequal = Refinement::Where {
            column: Some("total".into()),
            comparison: Comparison::NotEqual,
            value: Value::test_float(1.5),
            shown: "1.5".into(),
        };
        assert_eq!(
            write(&unequal).as_deref(),
            Some("polars filter ((polars col total) | polars is-in [1.5] | polars expr-not)")
        );
        let null = Refinement::Where {
            column: Some("total".into()),
            comparison: Comparison::Equal,
            value: Value::test_nothing(),
            shown: String::new(),
        };
        assert_eq!(
            write(&null).as_deref(),
            Some("polars filter ((polars col total) | polars is-null)")
        );
    }

    #[test]
    fn a_range_writes_the_ends_it_has() {
        let between = |low: Option<&str>, high: Option<&str>| Refinement::Between {
            column: Some("total".into()),
            optional: false,
            low: low.map(String::from),
            high: high.map(String::from),
        };
        assert_eq!(
            write(&between(Some("1"), Some("3"))).as_deref(),
            Some("polars filter (((polars col total) >= 1) and ((polars col total) <= 3))")
        );
        assert_eq!(
            write(&between(None, Some("3"))).as_deref(),
            Some("polars filter ((polars col total) <= 3)")
        );
        assert_eq!(write(&between(None, None)), None);
    }

    #[test]
    fn dates_are_compared_as_the_column_type() {
        let date = Value::test_date("2024-02-15T00:00:00+00:00".parse().expect("a date"));
        let after = |column: &str| Refinement::Where {
            column: Some(column.into()),
            comparison: Comparison::Greater,
            value: date.clone(),
            shown: "a date".into(),
        };
        assert_eq!(
            write(&after("when")).as_deref(),
            Some(
                "polars filter ((polars col when) > (polars lit 2024-02-15T00:00:00+00:00 \
                 | polars cast 'datetime<ns, UTC>'))"
            )
        );
        assert_eq!(
            write(&after("naive")).as_deref(),
            Some(
                "polars filter ((polars col naive) > (polars lit 2024-02-15T00:00:00+00:00 \
                 | polars cast 'datetime<us, *>'))"
            )
        );
    }

    #[test]
    fn pivots_group_then_sort_by_their_keys() {
        let mut pivot = Pivot {
            keys: vec![column("kind")],
            spread: None,
            measures: vec![column("total")],
            ops: vec![Op::Sum, Op::Distinct],
        };
        assert_eq!(
            write(&Refinement::Pivot(pivot.clone())).as_deref(),
            Some(
                "polars group-by kind | polars agg [(polars len | polars as count) \
                 (polars col total | polars sum | polars as total_sum) \
                 (polars col total | polars n-unique | polars as total_distinct)] \
                 | polars sort-by kind | polars collect"
            )
        );
        pivot.spread = Some(column("region"));
        pivot.ops = vec![Op::Avg];
        assert_eq!(
            write(&Refinement::Pivot(pivot.clone())).as_deref(),
            Some(
                "polars pivot --on [region] --index [kind] --values [total] --aggregate mean \
                 | polars sort-by kind | polars collect"
            )
        );
        pivot.ops = vec![Op::Distinct];
        assert_eq!(write(&Refinement::Pivot(pivot.clone())), None);
        pivot.keys.clear();
        pivot.ops = vec![Op::Sum];
        assert_eq!(write(&Refinement::Pivot(pivot)), None);
    }

    #[test]
    fn joins_make_both_tables_dataframes() {
        let built = |kind, right: &str| Join {
            kind,
            left_key: "id".into(),
            right_key: "user id".into(),
            right: right.into(),
        };
        assert_eq!(
            join(&built(Kind::Left, "$orders"), true).as_deref(),
            Some("polars join ($orders | polars into-df) id \"user id\" --left")
        );
        assert_eq!(
            join(&built(Kind::Outer, "(open orders.csv)"), false).as_deref(),
            Some(
                "polars into-df | polars join (open orders.csv | polars into-df) \
                 id \"user id\" --full"
            )
        );
        assert_eq!(join(&built(Kind::Anti, "$orders"), true), None);
        assert_eq!(join(&built(Kind::Right, "$orders"), true), None);
    }

    #[test]
    fn only_casts_polars_can_make_from_text_are_offered() {
        let convert = |to| Refinement::Convert {
            column: Some("n".into()),
            to,
        };
        assert_eq!(
            write(&convert(Conversion::Int)).as_deref(),
            Some("polars cast i64 n")
        );
        assert_eq!(write(&convert(Conversion::Bool)), None);
        assert_eq!(write(&convert(Conversion::Detected)), None);
        assert_eq!(write(&Refinement::DetectAll), None);
    }

    #[test]
    fn a_lazyframe_offers_only_collecting() {
        let snapshot = test_snapshot();
        let lazy = frame(FrameKind::Lazyframe);
        let written = |refinement: &Refinement| {
            code(refinement, &lazy, &snapshot.engine_state).expect("written")
        };
        assert_eq!(
            written(&Refinement::Collect).as_deref(),
            Some("polars collect")
        );
        assert_eq!(
            written(&Refinement::Hide {
                column: "total".into()
            }),
            None
        );
        assert_eq!(write(&Refinement::Collect), None);
    }
}
