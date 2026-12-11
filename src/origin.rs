//! Cell Origin: the code that made a value, found from the span nushell
//! keeps on every value.

use std::ops::Range;

use nu_protocol::Span;
use nu_protocol::engine::EngineState;

use crate::model::{Line, Paint, Span as Run};

/// The name nushell gives the files jake parses an Entry from.
pub const ENTRY_FILE: &str = "entry";

/// The longest code [`first_line`] quotes.
const QUOTE_CHARS: usize = 80;

/// Where a value was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// In the Entry's own source, at these bytes.
    Here(Range<usize>),
    /// In other code, such as a custom command's body or a config file.
    Elsewhere {
        /// The file, or `an earlier Entry`.
        file: String,
        /// The code's first line, shortened.
        code: String,
    },
}

/// Where `source`, parsed as an Entry, sits among the Session's spans.
/// Parsing a source already parsed reuses its file, so a repeated pipeline
/// points into the first one's.
pub fn entry_span(engine_state: &EngineState, source: &str) -> Option<Range<usize>> {
    engine_state
        .files()
        .rev()
        .find(|file| &*file.name == ENTRY_FILE && &*file.content == source.as_bytes())
        .map(|file| file.covered_span.start..file.covered_span.end)
}

/// Where the value with `span` was made, if the Session knows.
///
/// # Arguments
///
/// * `engine_state` - The Session after the Entry ran.
/// * `source` - Where the Entry's source sits among the Session's spans,
///   as the engine reported when it parsed it.
/// * `span` - The value's span.
///
/// # Returns
///
/// `None` for a value with no span, or one whose span lies in a file parsed
/// after the Entry's, which another run, such as a Probe, may have filled.
pub fn origin(engine_state: &EngineState, source: Range<usize>, span: Span) -> Option<Origin> {
    if span.start >= span.end {
        return None;
    }
    if source.start <= span.start && span.end <= source.end {
        return Some(Origin::Here(
            span.start - source.start..span.end - source.start,
        ));
    }
    let file = engine_state
        .files()
        .find(|file| file.covered_span.contains_span(span))?;
    let later = file.covered_span.start >= source.end;
    let entry = &*file.name == ENTRY_FILE;
    if later && entry {
        return None;
    }
    let start = span.start - file.covered_span.start;
    let bytes = file.content.get(start..start + (span.end - span.start))?;
    Some(Origin::Elsewhere {
        file: if entry {
            "an earlier Entry".to_string()
        } else {
            file.name.to_string()
        },
        code: first_line(bytes),
    })
}

/// The first line of some code, shortened, with `...` when there is more.
pub(crate) fn first_line(code: &[u8]) -> String {
    let text = String::from_utf8_lossy(code);
    let text = text.trim();
    let first = text.lines().next().unwrap_or_default().trim_end();
    let mut line: String = first.chars().take(QUOTE_CHARS).collect();
    if line.len() < text.len() {
        line.push_str("...");
    }
    line
}

/// `lines` with the bytes in `range` underlined over a soft accent, counting
/// a newline between lines, as the text they were drawn from has.
pub fn underline(lines: &[Line], range: &Range<usize>) -> Vec<Line> {
    let mut offset = 0;
    lines
        .iter()
        .map(|line| {
            let mut marked = Vec::with_capacity(line.len() + 2);
            for run in line {
                let (start, end) = (offset, offset + run.text.len());
                offset = end;
                let inside = range.start.max(start)..range.end.min(end);
                if inside.is_empty() {
                    marked.push(run.clone());
                    continue;
                }
                let text = run.text.as_ref();
                let pieces = [
                    (start..inside.start, false),
                    (inside.clone(), true),
                    (inside.end..end, false),
                ];
                for (piece, underlined) in pieces {
                    let Some(slice) = text.get(piece.start - start..piece.end - start) else {
                        continue;
                    };
                    if slice.is_empty() {
                        continue;
                    }
                    let mut style = run.style;
                    if underlined {
                        style.underline = true;
                        style.bg = Some(Paint::Mark);
                    }
                    marked.push(Run {
                        text: slice.to_string().into(),
                        style,
                    });
                }
            }
            offset += 1;
            marked
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use nu_engine::eval_block;
    use nu_parser::parse;
    use nu_protocol::debugger::WithoutDebug;
    use nu_protocol::engine::{Stack, StateWorkingSet};
    use nu_protocol::{PipelineData, Value};

    use super::*;
    use crate::model::TextStyle;

    /// Runs `lines` as Entries, one after another, and returns the Session
    /// and where the last one's source sits, with its result.
    fn ran(lines: &[&str]) -> (EngineState, Range<usize>, Value) {
        let snapshot = crate::engine::test_snapshot();
        let mut engine_state = (*snapshot.engine_state).clone();
        let mut stack = Stack::new();
        let mut last = None;
        for source in lines {
            let mut working_set = StateWorkingSet::new(&engine_state);
            let block = parse(&mut working_set, Some(ENTRY_FILE), source.as_bytes(), false);
            assert!(working_set.parse_errors.is_empty(), "{source} parses");
            let delta = working_set.render();
            engine_state.merge_delta(delta).expect("merges");
            let value = eval_block::<WithoutDebug>(
                &engine_state,
                &mut stack,
                &block,
                PipelineData::empty(),
            )
            .and_then(|data| data.body.into_value(Span::unknown()))
            .expect("runs");
            let range = entry_span(&engine_state, source).expect("the Entry's file");
            last = Some((range, value));
        }
        let (source, value) = last.expect("an Entry");
        (engine_state, source, value)
    }

    fn cell<'v>(value: &'v Value, row: usize, column: &str) -> &'v Value {
        let rows = value.as_list().expect("a list");
        rows[row]
            .as_record()
            .expect("a record")
            .get(column)
            .expect("the column")
    }

    #[test]
    fn a_value_points_at_the_code_that_made_it() {
        let source = "[[name size]; [a 2048]] | insert kb {|r| $r.size / 1024 } \
                      | update name {|r| $r.name | str upcase }";
        let (engine_state, range, value) = ran(&[source]);
        let at = |column| match origin(&engine_state, range.clone(), cell(&value, 0, column).span())
        {
            Some(Origin::Here(range)) => &source[range],
            other => panic!("{other:?}"),
        };

        assert_eq!(at("kb"), "$r.size / 1024");
        assert_eq!(at("name"), "str upcase");
    }

    #[test]
    fn a_repeated_source_points_into_its_first_file() {
        let source = "[[a]; [1]] | insert b {|r| $r.a + 1 }";
        let (engine_state, range, value) = ran(&[source, "2", source]);

        assert_eq!(
            origin(&engine_state, range, cell(&value, 0, "b").span()),
            Some(Origin::Here(27..35))
        );
    }

    #[test]
    fn a_value_made_in_an_earlier_entry_says_so() {
        let (engine_state, range, value) = ran(&[
            "def double [] { each {|n| $n * 2 } }",
            "[[n]; [1]] | get n | double | wrap n",
        ]);

        assert_eq!(
            origin(&engine_state, range, cell(&value, 0, "n").span()),
            Some(Origin::Elsewhere {
                file: "an earlier Entry".into(),
                code: "$n * 2".into()
            })
        );
    }

    #[test]
    fn no_span_or_a_later_entry_gives_none() {
        let (engine_state, range, _) = ran(&["1", "2"]);
        let first = 0..range.start;

        assert_eq!(origin(&engine_state, first.clone(), Span::unknown()), None);
        let later = Span::new(range.start, range.end);
        assert_eq!(origin(&engine_state, first.start..first.start, later), None);
    }

    #[test]
    fn underlining_splits_runs_across_lines() {
        let run = |text: &str| Run {
            text: text.to_string().into(),
            style: TextStyle::default(),
        };
        let lines = vec![vec![run("ls | "), run("where")], vec![run("| first 2")]];

        let marked = underline(&lines, &(8..14));

        let underlined: Vec<(&str, bool)> = marked
            .iter()
            .flatten()
            .map(|run| (run.text.as_ref(), run.style.underline))
            .collect();
        assert_eq!(
            underlined,
            [
                ("ls | ", false),
                ("whe", false),
                ("re", true),
                ("| f", true),
                ("irst 2", false)
            ]
        );
    }
}
