//! Column Completion: Tab after `where`, `select`, `get` and other commands
//! that take columns offers the columns of the data reaching the caret's
//! Stage, nested paths included, and after `where column ==` that column's
//! values, most common first. The data comes from a Probe of the pipeline
//! before the Stage, which runs only when all of it is safe.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use nu_parser::{TokenContents, lex};
use nu_protocol::{Record, Type, Value};
use reedline::Suggestion;

use crate::checklist;
use crate::engine::Snapshot;
use crate::refine::member;
use crate::stages;

/// Commands whose every argument can be a column.
const EVERY_ARGUMENT: [&str; 10] = [
    "select",
    "reject",
    "get",
    "sort-by",
    "group-by",
    "uniq-by",
    "compact",
    "flatten",
    "move",
    "aggregate",
];
/// Commands whose first argument is a column.
const FIRST_ARGUMENT: [&str; 3] = ["update", "upsert", "histogram"];
/// Words in a `where` after which a column comes.
const JOINERS: [&str; 4] = ["and", "or", "xor", "not"];
/// How deep nested records are offered, as in `package.metadata.docs`.
const MAX_DEPTH: usize = 3;
/// The most columns or values offered.
const MAX_ITEMS: usize = 200;

/// What the caret asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wants {
    /// A column, or a nested path.
    Column,
    /// A value of the column written as this code, as in `where status ==`.
    Value(String),
}

/// Where the caret sits, as Column Completion sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The source before the caret's Stage, which makes its input.
    pub input: Range<usize>,
    /// The word the caret is in, which a completion replaces.
    pub word: Range<usize>,
    /// What the word should be.
    pub wants: Wants,
}

/// Where the caret sits, when it is in a column argument of a Stage after
/// the first.
///
/// # Arguments
///
/// * `source` - The Prompt Editor's text.
/// * `cursor` - The caret, in bytes.
///
/// # Returns
///
/// `None` anywhere else, such as in a command's name or the first Stage.
pub fn spot(source: &str, cursor: usize) -> Option<Spot> {
    let before = source.get(..cursor)?;
    let (tokens, _) = lex(before.as_bytes(), 0, &[], &[], true);
    let separator = tokens
        .iter()
        .rposition(|token| !matches!(token.contents, TokenContents::Item | TokenContents::Comment));
    // Newlines around a pipe are part of the pipeline.
    let pipe = separator.and_then(|at| {
        tokens[..=at]
            .iter()
            .rev()
            .find(|token| token.contents != TokenContents::Eol)
            .filter(|token| token.contents == TokenContents::Pipe)
    })?;
    let words: Vec<&str> = tokens[separator? + 1..]
        .iter()
        .filter(|token| token.contents == TokenContents::Item)
        .filter_map(|token| before.get(token.span.start..token.span.end))
        .collect();
    let typing = !before.ends_with(char::is_whitespace);
    let (command, arguments) = words.split_first()?;
    let arguments = match typing {
        // The last word is the one being typed; with none, the caret is in
        // the command's name.
        true => arguments.split_last()?.1,
        false => arguments,
    };
    let positional: Vec<&str> = arguments
        .iter()
        .copied()
        .filter(|argument| !argument.starts_with('-'))
        .collect();
    let wants = match *command {
        "where" => match positional.as_slice() {
            [] => Wants::Column,
            [.., last] if JOINERS.contains(last) => Wants::Column,
            [.., column, "==" | "!="] => Wants::Value((*column).to_string()),
            _ => return None,
        },
        command if EVERY_ARGUMENT.contains(&command) => Wants::Column,
        command if FIRST_ARGUMENT.contains(&command) && positional.is_empty() => Wants::Column,
        _ => return None,
    };
    let start = match typing {
        true => before
            .rfind(|c: char| c.is_whitespace() || "|;([{".contains(c))
            .map_or(0, |at| at + 1),
        false => cursor,
    };
    let end = source[cursor..]
        .find(|c: char| c.is_whitespace() || "|;)]}".contains(c))
        .map_or(source.len(), |at| cursor + at);
    if source.get(start..cursor)?.starts_with('-') {
        return None;
    }
    Some(Spot {
        input: 0..pipe.span.start,
        word: start..end,
        wants,
    })
}

/// A column or nested path of the data, and the type of its first value.
#[derive(Clone, Debug, PartialEq)]
struct Path {
    members: Vec<String>,
    kind: Type,
}

impl Path {
    /// The path as nushell code, as in `package."file size"`.
    fn code(&self) -> String {
        self.members
            .iter()
            .map(|name| member(name))
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The path unquoted and lowercased, to match what was typed.
    fn plain(&self) -> String {
        self.members.join(".").to_lowercase()
    }
}

/// The columns of a table, or the fields of a record, and the paths into
/// the records they hold, in the order they first appear.
fn paths(value: &Value) -> Vec<Path> {
    let mut found = Vec::new();
    // Where each path's place is, keyed by its members.
    let mut places = HashMap::new();
    match value {
        Value::List { vals, .. } => {
            for row in vals {
                if let Value::Record { val, .. } = row {
                    visit(val, &mut Vec::new(), &mut found, &mut places);
                }
            }
        }
        Value::Record { val, .. } => visit(val, &mut Vec::new(), &mut found, &mut places),
        _ => {}
    }
    found
}

fn visit(
    record: &Record,
    prefix: &mut Vec<String>,
    found: &mut Vec<Path>,
    places: &mut HashMap<Vec<String>, usize>,
) {
    for (name, value) in record.iter() {
        prefix.push(name.clone());
        let kind = value.get_type();
        match places.get(prefix.as_slice()) {
            // A null tells nothing of the type; a later value may.
            Some(&place) if found[place].kind == Type::Nothing => found[place].kind = kind,
            Some(_) => {}
            None if found.len() < MAX_ITEMS => {
                places.insert(prefix.clone(), found.len());
                found.push(Path {
                    members: prefix.clone(),
                    kind,
                });
            }
            None => {}
        }
        if let Value::Record { val, .. } = value
            && prefix.len() < MAX_DEPTH
        {
            visit(val, prefix, found, places);
        }
        prefix.pop();
    }
}

/// What a typed word matches against: unquoted and lowercased.
fn typed(word: &str) -> String {
    word.trim_start_matches(['"', '\'', '`']).to_lowercase()
}

/// The completions for a spot, from the data reaching its Stage.
///
/// # Arguments
///
/// * `input` - What the Stages before the caret's passed on.
/// * `spot` - Where the caret sits.
/// * `source` - The Prompt Editor's text.
///
/// # Returns
///
/// Columns, or a column's values, that start with what was typed.
pub fn suggestions(input: &Value, spot: &Spot, source: &str) -> Vec<Suggestion> {
    let word = typed(
        source
            .get(spot.word.start..spot.word.end)
            .unwrap_or_default(),
    );
    let span = reedline::Span::new(spot.word.start, spot.word.end);
    let paths = paths(input);
    match &spot.wants {
        Wants::Column => paths
            .iter()
            .filter(|path| path.plain().starts_with(&word))
            .map(|path| Suggestion {
                value: path.code(),
                description: Some(path.kind.get_non_specified_string()),
                span,
                append_whitespace: true,
                ..Suggestion::default()
            })
            .collect(),
        Wants::Value(column) => {
            let Some(path) = paths
                .iter()
                .find(|path| path.code() == *column || path.plain() == typed(column))
            else {
                return Vec::new();
            };
            let rows: &[Value] = match input {
                Value::List { vals, .. } => vals,
                _ => &[],
            };
            let values: Vec<Value> = rows
                .iter()
                .filter_map(|row| {
                    path.members
                        .iter()
                        .try_fold(row, |value, name| match value {
                            Value::Record { val, .. } => val.get(name),
                            _ => None,
                        })
                })
                .cloned()
                .collect();
            let mut choices = checklist::distinct(&values, None).choices;
            // Ordered columns come lowest first; completion wants the most
            // common first, as a stable sort keeps ties in that order.
            choices.sort_by_key(|choice| std::cmp::Reverse(choice.count));
            choices
                .into_iter()
                .filter(|choice| typed(&choice.literal).starts_with(&word))
                .take(MAX_ITEMS)
                .map(|choice| Suggestion {
                    description: Some(match choice.count {
                        1 => "1 row".to_string(),
                        count => format!("{count} rows"),
                    }),
                    value: choice.literal,
                    span,
                    append_whitespace: true,
                    ..Suggestion::default()
                })
                .collect()
        }
    }
}

/// The completions for the caret from the data reaching its Stage, probing
/// the pipeline before it.
///
/// # Arguments
///
/// * `snapshot` - The Session the Prompt Editor's text would run in.
/// * `source` - The Prompt Editor's text.
/// * `cursor` - The caret, in bytes.
/// * `cancel` - Set to stop the Probe.
///
/// # Returns
///
/// Nothing when the caret is not in a column argument, or the pipeline
/// before it is held, as at an external program or a command that writes.
pub fn complete(
    snapshot: &Snapshot,
    source: &str,
    cursor: usize,
    cancel: Arc<AtomicBool>,
) -> Vec<Suggestion> {
    let Some(spot) = spot(source, cursor) else {
        return Vec::new();
    };
    let Some(input) = source
        .get(spot.input.clone())
        .and_then(|input| stages::probe_source(snapshot, input, cancel))
    else {
        return Vec::new();
    };
    suggestions(&input.value, &spot, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wants(source: &str) -> Option<Wants> {
        spot(source, source.len()).map(|spot| spot.wants)
    }

    fn completed(source: &str) -> Vec<String> {
        let snapshot = crate::engine::test_snapshot();
        complete(
            &snapshot,
            source,
            source.len(),
            Arc::new(AtomicBool::new(false)),
        )
        .into_iter()
        .map(|suggestion| suggestion.value)
        .collect()
    }

    const ROWS: &str = "[[name status meta]; [a ok {v: 1, \"file size\": 2}] \
                        [b failed {v: 2}] [c failed {v: 3}]]";

    #[test]
    fn the_caret_wants_a_column_after_column_commands() {
        assert_eq!(wants("ls | where "), Some(Wants::Column));
        assert_eq!(wants("ls | where na"), Some(Wants::Column));
        assert_eq!(wants("ls | where size > 1kb and ty"), Some(Wants::Column));
        assert_eq!(wants("ls\n| select name ty"), Some(Wants::Column));
        assert_eq!(wants("ls |\n  sort-by --reverse "), Some(Wants::Column));
        assert_eq!(wants("ls | update "), Some(Wants::Column));
        assert_eq!(
            wants("ls | where type == "),
            Some(Wants::Value("type".into()))
        );
        assert_eq!(
            wants("ls | where \"a b\" != fi"),
            Some(Wants::Value("\"a b\"".into()))
        );
    }

    #[test]
    fn the_caret_wants_nothing_elsewhere() {
        assert_eq!(wants("ls | wh"), None, "a command's name");
        assert_eq!(wants("where "), None, "no Stage before");
        assert_eq!(wants("ls; where "), None, "a new pipeline");
        assert_eq!(wants("ls | each "), None, "not a column command");
        assert_eq!(wants("ls | update name "), None, "update's value");
        assert_eq!(wants("ls | where size > "), None, "a comparison's value");
        assert_eq!(wants("ls | select --"), None, "a flag");
    }

    #[test]
    fn the_word_runs_to_its_end_and_the_input_to_the_pipe() {
        let source = "ls | get na | first";
        let spot = spot(source, 10).expect("a column");

        assert_eq!(&source[spot.input.clone()], "ls ");
        assert_eq!(&source[spot.word.clone()], "na");
    }

    #[test]
    fn columns_and_nested_paths_complete_from_the_data() {
        let columns = completed(&format!("{ROWS} | get "));
        let nested = completed(&format!("{ROWS} | select meta.fi"));

        assert_eq!(
            columns,
            ["name", "status", "meta", "meta.v", "meta.\"file size\""]
        );
        assert_eq!(nested, ["meta.\"file size\""]);
    }

    #[test]
    fn values_complete_most_common_first() {
        let values = completed(&format!("{ROWS} | where status == "));
        let typed = completed(&format!("{ROWS} | where meta.v != 2"));

        assert_eq!(values, ["failed", "ok"]);
        assert_eq!(typed, ["2"]);
    }

    #[test]
    fn held_pipelines_complete_nothing() {
        assert!(completed("^ls | where ").is_empty());
        assert!(completed("ls | save -f x.json | where ").is_empty());
    }
}
