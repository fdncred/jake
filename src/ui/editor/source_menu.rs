//! Menus in `$env.config.menus` with a `source` closure, which a
//! keybinding's `menu` event opens. jake runs the closure when the key is
//! pressed, as nushell's menu completer does when the menu opens, and shows
//! what it returns in the completion menu. Typing closes that menu, so the
//! closure doesn't run again as the line changes.

use std::collections::HashSet;
use std::ops::Range;

use nu_engine::ClosureEvalOnce;
use nu_protocol::ast::Block;
use nu_protocol::engine::{Closure, Stack};
use nu_protocol::{
    Config, MenuInputMode, MenuLayout, MenuOutputMode, ParsedMenu, PipelineData, Record,
    ShellError, Span, Value,
};
use nu_utils::strip_ansi_string_unlikely;
use reedline::Suggestion;

use crate::engine::Snapshot;

/// The inputs nushell hands a menu source by name besides `buffer`. nu-cli
/// keeps how it works them out to itself, so these get nothing here.
const UNSUPPORTED_INPUTS: [&str; 2] = ["token", "place"];

/// A record with any of these keys holds the items in `completions`
/// rather than being one item.
const ENVELOPE_KEYS: [&str; 3] = ["completions", "options", "fallback"];

/// A menu of `$env.config.menus` whose `source` closure gives its items.
#[derive(Clone, Debug)]
pub(super) struct SourceMenu {
    closure: Closure,
    /// How much of the line an item without a span replaces.
    input: MenuInputMode,
    /// What taking an item replaces, when the menu says.
    output: Option<MenuOutputMode>,
    /// Whether a lone item is taken at once and a prefix the items share is
    /// typed, as nushell's columnar and ide menus do.
    quick: bool,
}

/// The names of `config`'s menus that have a `source`.
pub(super) fn sourced_names(config: &Config) -> HashSet<String> {
    config
        .menus
        .iter()
        .filter(|menu| menu.source.is_some())
        .map(|menu| name(menu, config))
        .collect()
}

/// A menu's name, read as nushell reads it.
fn name(menu: &ParsedMenu, config: &Config) -> String {
    menu.name.to_expanded_string("", config)
}

impl SourceMenu {
    /// The menu of `config` named `wanted`, when it has a source.
    ///
    /// # Errors
    ///
    /// Returns nushell's error when the menu's layout, `input_mode` or
    /// `output_mode` can't be read.
    pub(super) fn find(config: &Config, wanted: &str) -> Result<Option<Self>, ShellError> {
        let found = config.menus.iter().find_map(|menu| {
            let closure = menu.source.as_ref()?;
            (name(menu, config) == wanted).then_some((menu, closure))
        });
        let Some((menu, closure)) = found else {
            return Ok(None);
        };
        Ok(Some(Self {
            closure: closure.clone(),
            input: menu.input_mode(config)?,
            output: menu.output_mode(config)?,
            quick: matches!(menu.layout(config)?, MenuLayout::Columnar | MenuLayout::Ide),
        }))
    }

    /// Whether a lone item is taken at once and a prefix the items share is
    /// typed, rather than every item waiting in the menu.
    pub(super) fn quick(&self) -> bool {
        self.quick
    }

    /// Runs the source for `text` with the caret at `caret`.
    ///
    /// A parameter named `buffer` gets the line up to the caret, as in
    /// nushell, and `token` and `place` get nothing. A first or second
    /// parameter with another name gets the line the menu reads or the
    /// caret, as `|buffer, position|` sources always have.
    ///
    /// # Returns
    ///
    /// The items, each with the bytes of `text` it replaces. There are none
    /// when the closure fails, which is logged.
    pub(super) fn suggestions(
        &self,
        snapshot: &Snapshot,
        text: &str,
        caret: usize,
    ) -> Vec<Suggestion> {
        let caret = text.floor_char_boundary(caret);
        // What nushell hands the source, and what an item without a span
        // replaces: in `diff` mode, only what is typed after the menu opens,
        // which is nothing yet.
        let (handed, default) = match self.input {
            MenuInputMode::Diff => (text, caret..caret),
            MenuInputMode::CursorPrefix => (&text[..caret], 0..caret),
            MenuInputMode::FullBuffer => (text, 0..text.len()),
        };
        let span = Span::unknown();
        let stack = Stack::with_parent(snapshot.stack.clone())
            .collect_value()
            .suppress_stdin();
        // jake's `print` would add what the closure prints to the Transcript.
        let result = crate::engine::muted(|| {
            let eval = ClosureEvalOnce::try_new_preserve_out_dest(
                &snapshot.engine_state,
                &stack,
                self.closure.clone(),
                span,
            )?;
            let args = arguments(eval.block(), handed, caret);
            eval.add_args(args)?
                .run_with_input(PipelineData::empty())?
                .into_value(span)
        });
        match result {
            Ok(value) => items(value)
                .into_iter()
                .filter_map(|item| suggestion(item, &default, &text[..caret]))
                .map(|mut item| {
                    item.span = self.replaced(item.span, text.len());
                    item
                })
                .collect(),
            Err(err) => {
                log::error!("menu source failed: {err}");
                Vec::new()
            }
        }
    }

    /// What taking an item whose span is `span` replaces in a line `len`
    /// bytes long.
    fn replaced(&self, span: reedline::Span, len: usize) -> reedline::Span {
        match self.output {
            Some(MenuOutputMode::FullBuffer) => reedline::Span::new(0, len),
            Some(MenuOutputMode::ExtendToEnd) => reedline::Span::new(span.start, len),
            Some(MenuOutputMode::SuggestedSpan) | None => span,
        }
    }
}

/// `items`, worked out for `seen` with the caret at `caret`, as they apply
/// to `now`, which a key's events after its menu made of `seen`.
///
/// Those events usually put text in at the caret, as a binding of `[menu,
/// insertchar ' ']` does. An item that replaces text before the caret is
/// carried over as it is, and one after it moves along. Any other change
/// leaves nothing to show, since what each item replaces is no longer known.
pub(super) fn carry(
    items: Vec<Suggestion>,
    seen: &str,
    caret: usize,
    now: &str,
) -> Vec<Suggestion> {
    let caret = seen.floor_char_boundary(caret);
    let (before, after) = seen.split_at(caret);
    let put_in_at_caret =
        now.len() >= seen.len() && now.starts_with(before) && now.ends_with(after);
    if !put_in_at_caret {
        return Vec::new();
    }
    let added = now.len() - seen.len();
    items
        .into_iter()
        .filter_map(|mut item| {
            if item.span.start >= caret && item.span.end > caret {
                item.span = reedline::Span::new(item.span.start + added, item.span.end + added);
            } else if item.span.end > caret {
                // What was put in lies inside what the item replaces.
                return None;
            }
            Some(item)
        })
        .collect()
}

/// The values for `block`'s parameters, in order.
///
/// # Arguments
///
/// * `handed` - The line the menu reads, which its `input_mode` decides.
/// * `caret` - Where the caret is in it, in bytes.
fn arguments(block: &Block, handed: &str, caret: usize) -> Vec<Value> {
    let span = Span::unknown();
    let signature = &block.signature;
    signature
        .required_positional
        .iter()
        .chain(&signature.optional_positional)
        .enumerate()
        .map(
            |(index, parameter)| match (parameter.name.as_str(), index) {
                ("buffer", _) => Value::string(&handed[..caret], span),
                (name, _) if UNSUPPORTED_INPUTS.contains(&name) => Value::nothing(span),
                (_, 0) => Value::string(handed, span),
                (_, 1) => Value::int(i64::try_from(caret).unwrap_or(i64::MAX), span),
                (_, _) => Value::nothing(span),
            },
        )
        .collect()
}

/// The items a source returned: a list, one value, or a record holding
/// them in `completions`.
fn items(value: Value) -> Vec<Value> {
    match value {
        Value::Record { val, .. } if ENVELOPE_KEYS.iter().any(|key| val.contains(key)) => val
            .into_owned()
            .remove("completions")
            .and_then(|completions| completions.into_list().ok())
            .unwrap_or_default(),
        Value::Nothing { .. } => Vec::new(),
        Value::List { vals, .. } => vals.into_owned(),
        one => vec![one],
    }
}

/// One item as the menu shows it, read as nushell reads it: a record of
/// `value` and, if it likes, `description`, `display_override`, `span` and
/// `append_whitespace`, or a value that reads as a string.
///
/// # Arguments
///
/// * `default` - What the item replaces when it gives no span.
/// * `seen` - The line up to the caret, which a span stays within.
///
/// # Returns
///
/// `None` for a record without `value`, and for any other value that
/// doesn't read as a string.
fn suggestion(item: Value, default: &Range<usize>, seen: &str) -> Option<Suggestion> {
    let Value::Record { val, .. } = item else {
        return Some(Suggestion {
            value: strip_ansi_string_unlikely(item.coerce_into_string().ok()?),
            span: reedline::Span::new(default.start, default.end),
            ..Suggestion::default()
        });
    };
    let text = |key: &str| val.get(key).and_then(|value| value.coerce_string().ok());
    let span = val
        .get("span")
        .and_then(|span| span.as_record().ok())
        .map_or_else(|| default.clone(), |span| resolve(span, default, seen));
    Some(Suggestion {
        // A value that isn't text, such as a record, still makes an item.
        value: val
            .get("value")?
            .coerce_string()
            .map(strip_ansi_string_unlikely)
            .unwrap_or_default(),
        display_override: text("display_override"),
        description: text("description"),
        span: reedline::Span::new(span.start, span.end),
        append_whitespace: val
            .get("append_whitespace")
            .and_then(|whitespace| whitespace.as_bool().ok())
            .unwrap_or(false),
        ..Suggestion::default()
    })
}

/// The bytes an item's `span` record names. An offset is kept within
/// `seen`, and one left out or negative is the default's.
fn resolve(span: &Record, default: &Range<usize>, seen: &str) -> Range<usize> {
    let offset =
        |key: &str, fallback: usize| match span.get(key).and_then(|offset| offset.as_int().ok()) {
            Some(offset) if offset >= 0 => {
                seen.floor_char_boundary(usize::try_from(offset).unwrap_or(usize::MAX))
            }
            Some(_) | None => fallback,
        };
    let (start, end) = (offset("start", default.start), offset("end", default.end));
    match start > end {
        true => end..end,
        false => start..end,
    }
}

#[cfg(test)]
mod tests {
    use super::super::keymap::testing::sourced_menu;
    use super::*;

    /// The menu `config` makes of `menus`, after `setup` in a Session, and
    /// that Session's snapshot.
    fn menu(setup: &str, menu: &str) -> (Snapshot, SourceMenu) {
        let (snapshot, _) =
            crate::engine::test_snapshots_after(&[setup, &format!("$env.config.menus = [{menu}]")]);
        let config = snapshot.stack.get_config(&snapshot.engine_state);
        let found = SourceMenu::find(&config, "m")
            .expect("the menu reads")
            .expect("the menu has a source");
        (snapshot, found)
    }

    /// A columnar menu named `m` in `mode` whose source is `source`.
    fn columnar(mode: &str, source: &str) -> String {
        format!(
            "{{name: m, input_mode: {mode}, marker: '', \
             type: {{layout: columnar}}, style: {{}}, source: {source}}}"
        )
    }

    fn values(items: &[Suggestion]) -> Vec<(&str, usize, usize)> {
        items
            .iter()
            .map(|item| (item.value.as_str(), item.span.start, item.span.end))
            .collect()
    }

    #[test]
    fn a_buffer_and_position_source_gets_the_line_up_to_the_caret() {
        let (snapshot, prefix) = menu(
            "",
            &columnar(
                "cursor_prefix",
                r#"{|buffer, position| [$"($buffer)|($position)"]}"#,
            ),
        );

        let items = prefix.suggestions(&snapshot, "str tr | x", 6);

        assert_eq!(values(&items), vec![("str tr|6", 0, 6)]);
        assert!(prefix.quick());
    }

    #[test]
    fn a_diff_menu_inserts_at_the_caret_and_a_full_buffer_one_replaces_the_line() {
        // A first parameter with another name than `buffer` is the line the
        // menu reads, all of it in these modes.
        let source = r#"{|line, position| [$"($line)|($position)"]}"#;
        let (diff_snapshot, diff) = menu("", &columnar("diff", source));
        let (full_snapshot, full) = menu("", &columnar("full_buffer", source));

        assert_eq!(
            values(&diff.suggestions(&diff_snapshot, "ls | x", 3)),
            vec![("ls | x|3", 3, 3)]
        );
        assert_eq!(
            values(&full.suggestions(&full_snapshot, "ls | x", 3)),
            vec![("ls | x|3", 0, 6)]
        );
    }

    #[test]
    fn named_inputs_and_fewer_parameters_are_handed_over() {
        let (snapshot, named) = menu(
            "",
            &columnar("diff", "{|token, buffer| [($token | describe) $buffer]}"),
        );
        let (none_snapshot, none) = menu("", &columnar("diff", "{|| [a b] }"));

        // `buffer` is nushell's named input, the line up to the caret.
        assert_eq!(
            values(&named.suggestions(&snapshot, "ls | x", 3)),
            vec![("nothing", 3, 3), ("ls ", 3, 3)]
        );
        assert_eq!(
            values(&none.suggestions(&none_snapshot, "ls", 2)),
            vec![("a", 2, 2), ("b", 2, 2)]
        );
    }

    #[test]
    fn a_record_item_gives_its_description_span_and_whitespace() {
        let source = "{|| [
            {value: alpha, description: first, span: {start: 1, end: 99}, append_whitespace: true}
            {value: {a: 1}}
            {description: 'no value'}
            {a: 1}
            3
        ]}";
        let (snapshot, menu) = menu("", &columnar("cursor_prefix", source));

        let items = menu.suggestions(&snapshot, "abc def", 3);

        // A span stays within the line up to the caret.
        assert_eq!(
            values(&items),
            vec![("alpha", 1, 3), ("", 0, 3), ("3", 0, 3)]
        );
        assert_eq!(items[0].description.as_deref(), Some("first"));
        assert!(items[0].append_whitespace);
    }

    #[test]
    fn a_record_of_completions_one_value_and_nothing_are_read_as_nushell_does() {
        let (snapshot, envelope) = menu(
            "",
            &columnar(
                "cursor_prefix",
                "{|| {completions: [x y], options: {sort: false}} }",
            ),
        );
        let (one_snapshot, one) = menu("", &columnar("cursor_prefix", "{|| 'only' }"));
        let (nothing_snapshot, nothing) = menu("", &columnar("cursor_prefix", "{|| null }"));

        assert_eq!(
            values(&envelope.suggestions(&snapshot, "", 0)),
            vec![("x", 0, 0), ("y", 0, 0)]
        );
        assert_eq!(
            values(&one.suggestions(&one_snapshot, "", 0)),
            vec![("only", 0, 0)]
        );
        assert!(nothing.suggestions(&nothing_snapshot, "", 0).is_empty());
    }

    #[test]
    fn a_failing_source_gives_nothing() {
        let (snapshot, failing) = menu("", &columnar("diff", "{|| error make {msg: 'no'} }"));

        assert!(failing.suggestions(&snapshot, "x", 1).is_empty());
    }

    #[test]
    fn output_mode_widens_what_an_item_replaces() {
        let source = "{|| [{value: x, span: {start: 1, end: 2}}] }";
        let full = format!(
            "{{name: m, input_mode: cursor_prefix, output_mode: full_buffer, marker: '', \
             type: {{layout: list}}, style: {{}}, source: {source}}}"
        );
        let to_end = full.replace("full_buffer", "extend_to_end");
        let (full_snapshot, full) = menu("", &full);
        let (to_end_snapshot, to_end) = menu("", &to_end);

        assert_eq!(
            values(&full.suggestions(&full_snapshot, "abcdef", 3)),
            vec![("x", 0, 6)]
        );
        assert_eq!(
            values(&to_end.suggestions(&to_end_snapshot, "abcdef", 3)),
            vec![("x", 1, 6)]
        );
        assert!(!full.quick());
    }

    #[test]
    fn the_source_sees_the_sessions_variables() {
        let (snapshot, menu) = menu(
            "let fruit = [apple banana]",
            &columnar("diff", "{|| $fruit }"),
        );

        assert_eq!(
            values(&menu.suggestions(&snapshot, "", 0)),
            vec![("apple", 0, 0), ("banana", 0, 0)]
        );
    }

    fn at(value: &str, start: usize, end: usize) -> Suggestion {
        Suggestion {
            value: value.to_string(),
            span: reedline::Span::new(start, end),
            ..Suggestion::default()
        }
    }

    #[test]
    fn items_carry_over_text_put_in_at_the_caret() {
        let items = vec![at("before", 0, 2), at("here", 2, 2), at("after", 2, 4)];

        let same = carry(items.clone(), "$x|y", 2, "$x|y");
        let spaced = carry(items.clone(), "$x|y", 2, "$x |y");
        let elsewhere = carry(items, "$x|y", 2, "$x|");

        assert_eq!(
            values(&same),
            vec![("before", 0, 2), ("here", 2, 2), ("after", 2, 4)]
        );
        assert_eq!(
            values(&spaced),
            vec![("before", 0, 2), ("here", 2, 2), ("after", 3, 5)]
        );
        assert!(elsewhere.is_empty());
    }

    #[test]
    fn an_item_across_the_caret_is_dropped_when_text_is_put_in_there() {
        let items = vec![at("whole", 0, 4), at("start", 0, 1)];

        assert_eq!(
            values(&carry(items, "abcd", 2, "abXcd")),
            vec![("start", 0, 1)]
        );
    }

    #[test]
    fn only_menus_with_a_source_are_found() {
        let mut config = Config::default();
        let plain = config.menus.len();

        assert!(sourced_names(&config).is_empty());
        assert!(SourceMenu::find(&config, "completion_menu").is_ok_and(|menu| menu.is_none()));
        config.menus.push(sourced_menu("mine"));

        assert_eq!(config.menus.len(), plain + 1);
        assert_eq!(sourced_names(&config), HashSet::from(["mine".to_string()]));
        let mine = SourceMenu::find(&config, "mine")
            .expect("the menu reads")
            .expect("the menu has a source");
        assert_eq!(mine.input, MenuInputMode::CursorPrefix);
        assert!(mine.quick());
    }
}
