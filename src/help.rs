//! Help while typing: the signature of the command around the caret, with
//! the parameter being typed and the command's examples; the first parse
//! error that is not about the text still being typed; and every command,
//! for Command Search.

use std::ops::Range;

use nu_cli::{SignatureLabel, find_active_call};
use nu_protocol::ast::{Argument, Block};
use nu_protocol::engine::{EngineState, StateWorkingSet};
use nu_protocol::{Flag, ParseError, PositionalArg, Signature};

/// The most examples Signature Help lists.
const MAX_EXAMPLES: usize = 6;

/// What to show for the text being typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Help {
    /// The command around the caret.
    pub signature: Option<SignatureHelp>,
    /// The first error not about the text being typed.
    pub problem: Option<Problem>,
}

/// A command's signature, with the parameter being typed picked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureHelp {
    /// The name, `{flags}`, then each positional parameter, as `nu`'s status
    /// line shows them.
    pub parts: Vec<String>,
    /// Which part is being typed.
    pub active: Option<usize>,
    /// What the command does.
    pub description: String,
    /// What the parameter being typed takes, such as
    /// `range <any>: The indexes to substring`.
    pub parameter: Option<String>,
    /// Ways to use it.
    pub examples: Vec<Example>,
}

/// One of a command's examples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    /// What it shows.
    pub description: String,
    /// The pipeline.
    pub source: String,
}

/// A parse error and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The bytes it covers in the text.
    pub range: Range<usize>,
    /// What is wrong, on one line.
    pub message: String,
}

/// A command as Command Search lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// Its name, such as `str join`.
    pub name: String,
    /// What it does, on one line.
    pub description: String,
    /// Its category, such as `strings`.
    pub category: String,
}

impl Help {
    /// What to show while `source` is typed with the caret at byte `caret`.
    ///
    /// # Arguments
    ///
    /// * `engine_state` - The Session's engine, which knows the commands.
    /// * `source` - The text in the Prompt Editor.
    /// * `caret` - Where the caret is, in bytes.
    ///
    /// # Returns
    ///
    /// Nothing for empty text or a caret off a character boundary.
    pub fn at(engine_state: &EngineState, source: &str, caret: usize) -> Self {
        let Some(before) = source.get(..caret) else {
            return Self::default();
        };
        if source.trim().is_empty() {
            return Self::default();
        }
        let mut working_set = StateWorkingSet::new(engine_state);
        let offset = working_set.next_span_start();
        let block = nu_parser::parse(&mut working_set, None, source.as_bytes(), false);
        let cursor = offset + caret;
        // Where the text before the caret ends, so a caret resting after a
        // space still belongs to the call before it.
        let typed = before.trim_end().len();
        let problem = first_error(&working_set.parse_errors, offset + typed, cursor).map(|error| {
            let span = error.span();
            let start = span.start.saturating_sub(offset).min(source.len());
            let end = span.end.saturating_sub(offset).clamp(start, source.len());
            Problem {
                range: start..end,
                message: error.headline_and_label(),
            }
        });
        let signature = typed
            .checked_sub(1)
            .and_then(|last| signature_help(&block, &working_set, offset + last, cursor));
        Self { signature, problem }
    }
}

/// The signature of the call around `search`, the last byte typed, with
/// the parameter at `cursor` picked out.
fn signature_help(
    block: &Block,
    working_set: &StateWorkingSet,
    search: usize,
    cursor: usize,
) -> Option<SignatureHelp> {
    let active = find_active_call(block, working_set, search, true)?;
    let decl = working_set.get_decl(active.call.decl_id);
    let signature = decl.signature();
    let label = SignatureLabel::new(&signature);
    let (part, parameter) = if active.in_head && cursor <= active.call.head.end {
        (None, None)
    } else if active.in_flag(working_set, cursor) {
        // The flag typed last before the caret.
        let flag = active.call.arguments.iter().rev().find_map(|argument| {
            let Argument::Named((long, short, _)) = argument else {
                return None;
            };
            if argument.span().start > cursor {
                return None;
            }
            signature.get_long_flag(&long.item).or_else(|| {
                short
                    .as_ref()
                    .and_then(|short| short.item.chars().next())
                    .and_then(|short| signature.get_short_flag(short))
            })
        });
        (label.flags_part(), flag.as_ref().map(describe_flag))
    } else {
        let index = active.positionals_before(cursor);
        (
            label.positional_part(index),
            positional(&signature, index).map(describe_positional),
        )
    };
    Some(SignatureHelp {
        parts: label.parts,
        active: part,
        description: decl.description().to_string(),
        parameter,
        examples: decl
            .examples()
            .into_iter()
            .take(MAX_EXAMPLES)
            .map(|example| Example {
                description: example.description.to_string(),
                source: example.example.to_string(),
            })
            .collect(),
    })
}

/// The `index`th positional parameter, or the rest parameter past them.
fn positional(signature: &Signature, index: usize) -> Option<&PositionalArg> {
    signature
        .required_positional
        .iter()
        .chain(&signature.optional_positional)
        .nth(index)
        .or(signature.rest_positional.as_ref())
}

/// `name <shape>: description`, the description left off when empty.
fn described(name: &str, shape: Option<String>, description: &str) -> String {
    let mut text = name.to_string();
    if let Some(shape) = shape {
        text.push_str(&format!(" <{shape}>"));
    }
    if !description.is_empty() {
        text.push_str(": ");
        text.push_str(description);
    }
    text
}

fn describe_positional(argument: &PositionalArg) -> String {
    described(
        &argument.name,
        Some(argument.shape.to_string()),
        &argument.desc,
    )
}

fn describe_flag(flag: &Flag) -> String {
    let name = match flag.short {
        Some(short) => format!("--{} (-{short})", flag.long),
        None => format!("--{}", flag.long),
    };
    described(
        &name,
        flag.arg.as_ref().map(ToString::to_string),
        &flag.desc,
    )
}

/// The error to show: the first one not about the text still being typed,
/// and none while the text is unfinished, as an open bracket leaves it.
///
/// An error touching the caret is in the token being typed. One saying
/// something is missing, found between the end of the typed text (`typed`)
/// and the caret, is about the token that comes next.
fn first_error(errors: &[ParseError], typed: usize, cursor: usize) -> Option<&ParseError> {
    if matches!(
        errors.first(),
        Some(ParseError::UnexpectedEof(..) | ParseError::Unclosed(..))
    ) {
        return None;
    }
    errors.iter().find(|error| {
        let span = error.span();
        let at_cursor = span.start <= cursor && cursor <= span.end;
        let next_token = awaits_input(error) && span.start <= cursor && typed <= span.end;
        !(at_cursor || next_token)
    })
}

/// Whether `error` says the text stops short of something it needs.
fn awaits_input(error: &ParseError) -> bool {
    matches!(
        error,
        ParseError::MissingPositional(..)
            | ParseError::KeywordMissingArgument(..)
            | ParseError::MissingFlagParam(..)
            | ParseError::MissingRequiredFlag(..)
            | ParseError::MissingType(..)
            | ParseError::IncompleteMathExpression(..)
            | ParseError::Expected(..)
            | ParseError::ExpectedWithStringMsg(..)
            | ParseError::ExpectedKeyword(..)
    )
}

/// Every command the Session can run, by name.
///
/// # Arguments
///
/// * `engine_state` - The Session's engine.
pub fn commands(engine_state: &EngineState) -> Vec<Command> {
    engine_state
        .get_decls_sorted(false)
        .into_iter()
        .map(|(name, id)| {
            let decl = engine_state.get_decl(id);
            Command {
                name: String::from_utf8_lossy(&name).into_owned(),
                description: decl.description().lines().next().unwrap_or("").to_string(),
                category: decl.signature().category.to_string(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;

    fn help(source: &str) -> Help {
        Help::at(&test_snapshot().engine_state, source, source.len())
    }

    fn active_part(help: &Help) -> Option<String> {
        let signature = help.signature.as_ref()?;
        signature
            .active
            .and_then(|index| signature.parts.get(index).cloned())
    }

    #[test]
    fn the_parameter_being_typed_is_picked_out() {
        let help = help("'hello' | str substring ");

        assert_eq!(active_part(&help).as_deref(), Some("<range>"));
        let signature = help.signature.expect("a signature");
        assert_eq!(
            signature.parts.first().map(String::as_str),
            Some("str substring")
        );
        assert!(
            signature
                .parameter
                .is_some_and(|text| text.starts_with("range <"))
        );
        assert!(!signature.description.is_empty());
    }

    #[test]
    fn on_the_name_nothing_is_picked_out() {
        let help = help("str substring");

        let signature = help.signature.expect("a signature");
        assert_eq!(signature.active, None);
        assert_eq!(signature.parameter, None);
    }

    #[test]
    fn a_flag_names_itself() {
        let help = help("ls --all");

        assert_eq!(active_part(&help).as_deref(), Some("{flags}"));
        let parameter = help.signature.and_then(|signature| signature.parameter);
        assert!(parameter.is_some_and(|text| text.starts_with("--all (-a)")));
    }

    #[test]
    fn examples_come_with_the_signature() {
        let help = help("ls ");

        let examples = help.signature.expect("a signature").examples;
        assert!(!examples.is_empty() && examples.len() <= MAX_EXAMPLES);
        assert!(examples[0].source.contains("ls"));
    }

    #[test]
    fn an_error_away_from_the_caret_is_reported_where_it_is() {
        let help = help("into intt | first");

        let problem = help.problem.expect("a problem");
        assert_eq!(problem.range, 5..9);
        assert!(!problem.message.is_empty());
    }

    #[test]
    fn unfinished_text_and_the_token_being_typed_are_not_errors() {
        assert_eq!(help("ls | where {").problem, None);
        assert_eq!(help("into intt").problem, None);
        assert_eq!(help("str substring ").problem, None);
    }

    #[test]
    fn nothing_for_empty_text_or_a_split_character() {
        let engine_state = test_snapshot().engine_state;

        assert_eq!(Help::at(&engine_state, "  ", 2), Help::default());
        assert_eq!(Help::at(&engine_state, "'é'", 2), Help::default());
    }

    #[test]
    fn commands_are_listed_with_their_category() {
        let commands = commands(&test_snapshot().engine_state);

        let ls = commands
            .iter()
            .find(|command| command.name == "ls")
            .expect("ls is listed");
        assert_eq!(ls.category, "filesystem");
        assert!(!ls.description.is_empty());
    }
}
