//! Bash typed at jake's prompt, written as Nushell. When an Entry fails to
//! parse because of something bash writes another way, such as `&&`,
//! `$HOME` or `export NAME=value`, jake offers the Nushell for it.

use std::ops::Range;
use std::path::Path;

use nu_protocol::ParseError;
use nu_protocol::engine::{EngineState, StateWorkingSet};

use crate::refine::{nu_quote, nu_string};

/// The most fixes one rewrite makes. Each fixes the first parse error left.
const MOST_FIXES: usize = 16;

/// The Nushell for the bash in `source`.
///
/// # Arguments
///
/// * `engine_state` - The Session's engine, which knows its commands.
/// * `source` - What was typed.
///
/// # Returns
///
/// Code that parses, or `None` when `source` parses already or holds a
/// mistake that isn't bash written in Nushell.
///
/// # Examples
///
/// ```
/// # fn example(engine_state: &nu_protocol::engine::EngineState) {
/// let nushell = jake::bash::rewrite(engine_state, "ls && pwd");
/// assert_eq!(nushell.as_deref(), Some("ls ; pwd"));
/// # }
/// ```
pub fn rewrite(engine_state: &EngineState, source: &str) -> Option<String> {
    let mut text = source.to_string();
    for _ in 0..MOST_FIXES {
        let mut working_set = StateWorkingSet::new(engine_state);
        let offset = working_set.next_span_start();
        nu_parser::parse(&mut working_set, None, text.as_bytes(), false);
        let Some(error) = working_set.parse_errors.first() else {
            return (text != source).then_some(text);
        };
        let span = error.span();
        let range = span.start.checked_sub(offset)?..span.end.checked_sub(offset)?;
        text = fix(engine_state, &text, error, range)?;
    }
    None
}

/// `text` with the bash that made `error` written as Nushell.
fn fix(
    engine_state: &EngineState,
    text: &str,
    error: &ParseError,
    range: Range<usize>,
) -> Option<String> {
    if let Some(statement) = loop_or_test(text.trim()) {
        return Some(statement);
    }
    let splice = |with: &str| {
        let mut fixed = text.to_string();
        fixed.replace_range(range.clone(), with);
        fixed
    };
    match error {
        ParseError::ShellAndAnd(_) => Some(splice(";")),
        ParseError::ShellErrRedirect(_) => Some(external(engine_state, &splice("err>"), range)),
        ParseError::ShellOutErrRedirect(_) => Some(external(
            engine_state,
            &both_streams(text, range.clone())?,
            range,
        )),
        ParseError::ShellOrOr(_) => {
            let (left, right) = (text[..range.start].trim(), text[range.end..].trim());
            let one_statement = !text.contains([';', '\n']);
            (one_statement && !left.is_empty() && !right.is_empty())
                .then(|| format!("try {{ {left} }} catch {{ {right} }}"))
        }
        ParseError::EnvVarNotVar(name, _) => Some(splice(&format!("$env.{name}"))),
        ParseError::UnexpectedKeyword(keyword, _) if keyword == "export" => {
            // The error marks `export`; the statement runs to its end.
            let end = text[range.start..]
                .find([';', '\n'])
                .map_or(text.len(), |at| range.start + at);
            let statement = text[range.end..end].trim();
            let mut fixed = text.to_string();
            fixed.replace_range(range.start..end, &assignment(statement)?);
            Some(fixed)
        }
        ParseError::UnknownCommand(_) => Some(splice(&assignment(text.get(range.clone())?)?)),
        _ => expansion(text, range),
    }
}

/// Where bash expands something the error points at: `$(cmd)`, `${NAME}`,
/// `$?`, or a variable `$env.NAME = ...` made earlier in `text`.
fn expansion(text: &str, range: Range<usize>) -> Option<String> {
    let at = text.get(range.start..)?;
    let (length, with) = if at.starts_with("$(") {
        (1, String::new())
    } else if let Some(braced) = at.strip_prefix("${") {
        let name = braced.split_once('}')?.0;
        (name.len() + 3, format!("$env.{name}"))
    } else if at.starts_with("$?") {
        (2, "$env.LAST_EXIT_CODE".to_string())
    } else {
        let name = text.get(range.clone())?.strip_prefix('$')?;
        let made = text.contains(&format!("$env.{name} ="));
        (made && is_name(name)).then_some(())?;
        (name.len() + 1, format!("$env.{name}"))
    };
    let mut fixed = text.to_string();
    fixed.replace_range(range.start..range.start + length, &with);
    Some(fixed)
}

/// `text` running the program a redirection at `at` applies to, with `^`,
/// when Nushell has a command of that name. Bash runs the program, and
/// Nushell can't redirect what its own commands write to stderr.
fn external(engine_state: &EngineState, text: &str, at: Range<usize>) -> String {
    // The fix may have made the text shorter than where the error was.
    let before = text.get(..at.start.min(text.len())).unwrap_or(text);
    let start = before.rfind(['|', ';', '(']).map_or(0, |at| at + 1);
    let start = start + text[start..].len() - text[start..].trim_start().len();
    let name = text[start..].split_whitespace().next().unwrap_or_default();
    match engine_state.find_decl(name.as_bytes(), &[]) {
        Some(_) => format!("{}^{}", &text[..start], &text[start..]),
        None => text.to_string(),
    }
}

/// `2>&1` as Nushell writes it: `o+e>|` before a pipe, or `o+e> file` in
/// place of the redirection to a file it follows.
fn both_streams(text: &str, range: Range<usize>) -> Option<String> {
    let (before, after) = (
        text[..range.start].trim_end(),
        text[range.end..].trim_start(),
    );
    if let Some(rest) = after.strip_prefix('|') {
        return Some(format!("{before} o+e>| {}", rest.trim_start()));
    }
    let (command, file) = before.rsplit_once('>')?;
    let command = command.strip_suffix('1').unwrap_or(command).trim_end();
    let file = file.trim();
    (!file.is_empty() && !file.contains(char::is_whitespace)).then(|| {
        format!("{command} o+e> {file} {after}")
            .trim_end()
            .to_string()
    })
}

/// `NAME=value`, which sets a variable in bash, as `$env.NAME = 'value'`.
fn assignment(statement: &str) -> Option<String> {
    let (name, value) = statement.split_once('=')?;
    if !is_name(name) || value.contains(char::is_whitespace) && !quoted(value) {
        return None;
    }
    Some(format!("$env.{name} = {}", string(value)))
}

/// Whether bash would read `value` as one quoted word.
fn quoted(value: &str) -> bool {
    value.len() >= 2
        && (value.starts_with('"') && value.ends_with('"')
            || value.starts_with('\'') && value.ends_with('\''))
}

/// A bash word as a Nushell string: single quotes stay as they are, and
/// text with `$` in it becomes an interpolated string.
fn string(word: &str) -> String {
    if word.starts_with('\'') && quoted(word) {
        return word.to_string();
    }
    let body = match quoted(word) {
        true => &word[1..word.len() - 1],
        false => word,
    };
    match body.contains('$') {
        true => format!("$\"{}\"", interpolated(body)),
        false => nu_string(body),
    }
}

/// The inside of a bash double-quoted string as the inside of a Nushell
/// `$"..."`: `$NAME` and `${NAME}` read the environment, `$(cmd)` runs.
fn interpolated(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 16);
    let mut rest = body;
    while let Some(at) = rest.find(['$', '(', ')']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if let Some(inner) = tail.strip_prefix("$(") {
            let close = inner.find(')').unwrap_or(inner.len());
            out.push_str(&format!("({})", &inner[..close]));
            rest = inner.get(close + 1..).unwrap_or_default();
        } else if let Some(braced) = tail.strip_prefix("${")
            && let Some((name, after)) = braced.split_once('}')
        {
            out.push_str(&format!("($env.{name})"));
            rest = after;
        } else if let Some(named) = tail.strip_prefix('$') {
            let length = named
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(named.len());
            match length {
                0 => out.push('$'),
                _ => out.push_str(&format!("($env.{})", &named[..length])),
            }
            rest = &named[length..];
        } else {
            // A parenthesis that is only text, which `$"..."` would run.
            out.push('\\');
            out.push_str(&tail[..1]);
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Whether `name` can name a variable.
fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A bash `for ... do ... done` or `if [ ... ]; then ... fi` on one line,
/// as Nushell.
fn loop_or_test(statement: &str) -> Option<String> {
    match statement.starts_with("for ") {
        true => for_loop(statement),
        false => test(statement),
    }
}

/// `for NAME in WORDS; do BODY; done` as `for NAME in LIST { BODY }`. Words
/// become a list, one glob the names `ls` matches, which like bash's are
/// relative, sorted and leave out hidden files, and `$(cmd)` the command's
/// output.
/// `echo` in the body becomes `print`, since a loop keeps none of its
/// values.
fn for_loop(statement: &str) -> Option<String> {
    let (head, rest) = statement.strip_prefix("for ")?.split_once("; do")?;
    let (name, words) = head.split_once(" in ")?;
    let body = statement_body(rest.strip_suffix("done")?)?;
    let words = words.trim();
    let list = if let Some(inner) = words.strip_prefix("$(").and_then(|w| w.strip_suffix(')')) {
        format!("({inner})")
    } else if !words.contains(' ') && words.contains(['*', '?']) {
        format!("(ls {words} | get name)")
    } else {
        let items: Vec<String> = words
            .split_whitespace()
            .map(|word| nu_quote(Path::new(word)))
            .collect();
        format!("[{}]", items.join(" "))
    };
    let body = match body.strip_prefix("echo ") {
        Some(printed) => format!("print {printed}"),
        None => body.to_string(),
    };
    is_name(name.trim()).then(|| format!("for {} in {list} {{ {body} }}", name.trim()))
}

/// `if [ -e PATH ]; then A; else B; fi`, with `-e`, `-f` or `-d`, as an
/// `if` on `path exists` or `path type`.
fn test(statement: &str) -> Option<String> {
    let rest = statement.strip_prefix("if ")?;
    let (condition, rest) = match rest.strip_prefix("[[ ") {
        Some(inner) => inner.split_once(" ]]")?,
        None => rest.strip_prefix("[ ")?.split_once(" ]")?,
    };
    let branches = statement_body(rest.trim_start().strip_prefix(";")?.strip_suffix("fi")?)?;
    let branches = branches.strip_prefix("then")?.trim_start();
    let (then, otherwise) = match branches.split_once("; else") {
        Some((then, otherwise)) => (then, Some(otherwise.trim())),
        None => (branches, None),
    };
    let (flag, operand) = condition.trim().split_once(' ')?;
    let operand = operand.trim();
    // A string, since a bare word first in parentheses would run.
    let path = match operand.starts_with('$') {
        true => operand.to_string(),
        false => string(operand),
    };
    let condition = match flag {
        "-e" => format!("({path} | path exists)"),
        "-f" => format!("(({path} | path type) == file)"),
        "-d" => format!("(({path} | path type) == dir)"),
        _ => return None,
    };
    let otherwise = otherwise
        .map(|otherwise| format!(" else {{ {} }}", otherwise.trim_end_matches(';').trim()))
        .unwrap_or_default();
    Some(format!(
        "if {condition} {{ {} }}{otherwise}",
        then.trim_end_matches(';').trim()
    ))
}

/// The commands between bash's `do` or `then` and its `done` or `fi`,
/// without the `;` that ends them.
fn statement_body(text: &str) -> Option<&str> {
    let body = text.trim().trim_end_matches(';').trim();
    (!body.is_empty()).then_some(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;

    fn nu(source: &str) -> Option<String> {
        rewrite(&test_snapshot().engine_state, source)
    }

    #[test]
    fn operators_bash_has_and_nushell_names_differently() {
        assert_eq!(nu("ls && pwd").as_deref(), Some("ls ; pwd"));
        assert_eq!(
            nu("ls nope || echo failed").as_deref(),
            Some("try { ls nope } catch { echo failed }")
        );
        assert_eq!(nu("ls 2> err.txt").as_deref(), Some("^ls err> err.txt"));
        assert_eq!(nu("ls 2>&1 | lines").as_deref(), Some("^ls o+e>| lines"));
        assert_eq!(
            nu("pwd; ls > out.txt 2>&1").as_deref(),
            Some("pwd; ^ls o+e> out.txt")
        );
        assert_eq!(
            nu("git status 2>&1 | lines").as_deref(),
            Some("git status o+e>| lines")
        );
    }

    #[test]
    fn variables_come_from_the_environment() {
        assert_eq!(nu("echo $?").as_deref(), Some("echo $env.LAST_EXIT_CODE"));
        assert_eq!(nu("echo ${PWD}").as_deref(), Some("echo $env.PWD"));
        assert_eq!(nu("echo $(pwd)").as_deref(), Some("echo (pwd)"));
        assert_eq!(
            nu("export GREETING=hello").as_deref(),
            Some("$env.GREETING = 'hello'")
        );
        assert_eq!(
            nu("GREETING=hello").as_deref(),
            Some("$env.GREETING = 'hello'")
        );
        assert_eq!(
            nu("export GREETING=hello; echo $GREETING").as_deref(),
            Some("$env.GREETING = 'hello'; echo $env.GREETING")
        );
        assert_eq!(
            nu("NAME=\"jake $PWD\"; echo $NAME").as_deref(),
            Some("$env.NAME = $\"jake ($env.PWD)\"; echo $env.NAME")
        );
    }

    #[test]
    fn loops_and_tests_on_one_line() {
        assert_eq!(
            nu("for f in *.md; do echo $f; done").as_deref(),
            Some("for f in (ls *.md | get name) { print $f }")
        );
        assert_eq!(
            nu("for n in one two; do echo $n; done").as_deref(),
            Some("for n in [one two] { print $n }")
        );
        assert_eq!(
            nu("if [ -f stock.csv ]; then echo yes; else echo no; fi").as_deref(),
            Some("if (('stock.csv' | path type) == file) { echo yes } else { echo no }")
        );
        assert_eq!(
            nu("if [[ -d src ]]; then echo yes; fi").as_deref(),
            Some("if (('src' | path type) == dir) { echo yes }")
        );
    }

    #[test]
    fn text_with_parentheses_stays_text() {
        assert_eq!(interpolated("cost (net) $X"), "cost \\(net\\) ($env.X)");
    }

    #[test]
    fn nushell_and_other_mistakes_are_left_alone() {
        assert_eq!(nu("ls | where size > 1kb"), None);
        assert_eq!(nu("ls | where"), None);
        assert_eq!(nu("echo (\"unclosed\""), None);
        assert_eq!(nu("export X=a b"), None);
    }
}
