//! What the Session holds: its variables, environment, modules and
//! overlays, and which of them the last Entry added or changed.

use std::collections::{BTreeMap, HashMap};

use nu_engine::scope::ScopeData;
use nu_protocol::engine::{EngineState, Stack};
use nu_protocol::{Config, DeclId, Span, Value};

use crate::refine::shorten;

/// The environment variable every Entry sets, which would always be marked.
const VOLATILE: &str = "CMD_DURATION_MS";

/// How the last Entry ended, which it sets too. Going back to another
/// Session changes both without telling a person anything.
const EXIT_CODE: &str = "LAST_EXIT_CODE";

/// The most characters of a value an Item shows.
const PREVIEW_CHARS: usize = 120;

/// The most bindings [`restored`] gives a line each, and the most it names
/// in `$env`.
const RESTORED: usize = 8;

/// Which kind of binding an Item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// `let`, `mut` and `const` variables.
    Variables,
    /// `$env`.
    Environment,
    /// Modules in scope.
    Modules,
    /// Active overlays.
    Overlays,
}

impl Section {
    /// Every section, in the order shown: the long environment last.
    pub const ALL: [Self; 4] = [
        Self::Variables,
        Self::Modules,
        Self::Overlays,
        Self::Environment,
    ];

    /// The heading.
    pub fn label(self) -> &'static str {
        match self {
            Self::Variables => "Variables",
            Self::Environment => "Environment",
            Self::Modules => "Modules",
            Self::Overlays => "Overlays",
        }
    }
}

/// How the last Entry touched an Item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// It did not exist before.
    Added,
    /// Its value is different.
    Changed,
}

/// One binding as the Scope Panel lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Its section.
    pub section: Section,
    /// Its name, with `$` for a variable.
    pub name: String,
    /// Its type, or a module's description.
    pub detail: String,
    /// Its value on one line, cut short.
    pub preview: String,
    /// Set when the last Entry added or changed it.
    pub change: Option<Change>,
}

impl Item {
    /// What clicking it puts in the prompt: the variable, a cell path into
    /// `$env`, or the module or overlay's name.
    pub fn insertion(&self) -> String {
        match self.section {
            Section::Environment => format!("$env.{}", crate::refine::member(&self.name)),
            Section::Variables | Section::Modules | Section::Overlays => self.name.clone(),
        }
    }

    /// Whether its name contains `filter`, ignoring case. `filter` must
    /// already be lowercase.
    pub fn matches(&self, filter: &str) -> bool {
        filter.is_empty() || self.name.to_lowercase().contains(filter)
    }
}

/// One binding with its value, before it becomes an Item.
struct Binding {
    section: Section,
    name: String,
    detail: String,
    value: Option<Value>,
}

impl Binding {
    /// What a sentence calls it.
    fn title(&self) -> String {
        match self.section {
            Section::Variables | Section::Environment => self.name.clone(),
            Section::Modules => format!("The module {}", self.name),
            Section::Overlays => format!("The overlay {}", self.name),
        }
    }

    /// Its value on one line, cut short, with quotes around a string so it
    /// doesn't read as part of a sentence.
    fn preview(&self, config: &Config) -> Option<String> {
        let value = self.value.as_ref()?;
        let text = one_line(&value.to_abbreviated_string(config));
        Some(match value {
            Value::String { .. } => format!("\"{text}\""),
            _ => text,
        })
    }
}

/// Lists what a Session holds, marking what is new or different since
/// `before`.
///
/// # Arguments
///
/// * `engine_state` - The Session's engine.
/// * `stack` - The Session's stack.
/// * `before` - The Session as it was before the last Entry, if known.
///
/// # Returns
///
/// The Items, by section, each sorted by name except overlays, which keep
/// their order.
pub fn items(
    engine_state: &EngineState,
    stack: &Stack,
    before: Option<(&EngineState, &Stack)>,
) -> Vec<Item> {
    let config = stack.get_config(engine_state);
    let earlier: Option<HashMap<(Section, String), Option<Value>>> =
        before.map(|(engine_state, stack)| {
            bindings(engine_state, stack)
                .into_iter()
                .map(|binding| ((binding.section, binding.name), binding.value))
                .collect()
        });
    bindings(engine_state, stack)
        .into_iter()
        .map(|binding| {
            let change = earlier.as_ref().and_then(|earlier| {
                match earlier.get(&(binding.section, binding.name.clone())) {
                    None => Some(Change::Added),
                    Some(old)
                        if old != &binding.value
                            && (binding.section, binding.name.as_str())
                                != (Section::Environment, VOLATILE) =>
                    {
                        Some(Change::Changed)
                    }
                    Some(_) => None,
                }
            });
            Item {
                preview: binding
                    .value
                    .as_ref()
                    .map(|value| one_line(&value.to_abbreviated_string(&config)))
                    .unwrap_or_default(),
                section: binding.section,
                name: binding.name,
                detail: binding.detail,
                change,
            }
        })
        .collect()
}

/// Says what is different once the Session is one kept from before again.
///
/// # Arguments
///
/// * `from` - The Session that was left.
/// * `to` - The Session that is back.
///
/// # Returns
///
/// A line for each variable, module, overlay and command, such as `$rate is
/// 0.25 again. It was "a quarter".`, then one that names what differs in
/// `$env`, where prompt hooks may change something on every Entry.
pub fn restored(from: (&EngineState, &Stack), to: (&EngineState, &Stack)) -> Vec<String> {
    let config = to.1.get_config(to.0);
    let mut left: BTreeMap<(Section, String), Binding> = bindings(from.0, from.1)
        .into_iter()
        .map(|binding| ((binding.section, binding.name.clone()), binding))
        .collect();
    let mut lines = Vec::new();
    let mut environment = Vec::new();
    for binding in bindings(to.0, to.1) {
        let old = left.remove(&(binding.section, binding.name.clone()));
        if old.as_ref().is_some_and(|old| old.value == binding.value) {
            continue;
        }
        let (title, now) = (binding.title(), binding.preview(&config));
        let was = old.and_then(|old| old.preview(&config));
        lines.push(match (binding.section, now, was) {
            (Section::Environment, ..) => {
                environment.push(binding.name);
                continue;
            }
            // Such as two lists as long as each other.
            (_, Some(now), Some(was)) if now == was => format!("{title} is as it was before."),
            (_, Some(now), Some(was)) => format!("{title} is {now} again. It was {was}."),
            (_, Some(now), None) => format!("{title} is {now} again."),
            (_, None, _) => format!("{title} is back."),
        });
    }
    for gone in left.into_values() {
        match gone.section {
            Section::Environment => environment.push(gone.name),
            Section::Variables | Section::Modules | Section::Overlays => {
                lines.push(format!("{} is gone.", gone.title()));
            }
        }
    }
    let mut commands: BTreeMap<Vec<u8>, DeclId> =
        from.0.get_decls_sorted(false).into_iter().collect();
    for (name, id) in to.0.get_decls_sorted(false) {
        let what = match commands.remove(&name) {
            // A command defined again gets a new id, but after a rewind that
            // can be the id of one rewound past, so the code has to match.
            Some(old) if old == id && code(from.0, id) == code(to.0, id) => continue,
            Some(_) => "as it was before",
            None => "back",
        };
        lines.push(format!(
            "The command {} is {what}.",
            String::from_utf8_lossy(&name)
        ));
    }
    lines.extend(
        commands
            .into_keys()
            .map(|name| format!("The command {} is gone.", String::from_utf8_lossy(&name))),
    );
    let more = lines.len().saturating_sub(RESTORED);
    if more > 0 {
        lines.truncate(RESTORED);
        lines.push(format!("{more} more changed."));
    }
    environment.retain(|name| ![VOLATILE, EXIT_CODE].contains(&name.as_str()));
    let more = environment.len().saturating_sub(RESTORED);
    environment.truncate(RESTORED);
    match (environment.is_empty(), more) {
        (true, _) => {}
        (false, 0) => lines.push(format!("Put back in $env: {}.", environment.join(", "))),
        (false, more) => lines.push(format!(
            "Put back in $env: {} and {more} more.",
            environment.join(", ")
        )),
    }
    lines
}

/// The code a `def` or an alias runs, or `None` for a command that is not
/// written in nushell.
fn code(engine_state: &EngineState, id: DeclId) -> Option<&[u8]> {
    let command = engine_state.get_decl(id);
    let span = match command.block_id() {
        Some(block) => engine_state.get_block(block).span,
        None => command.as_alias().map(|alias| alias.wrapped_call.span),
    };
    span.map(|span| engine_state.get_span_contents(span))
}

/// Every binding a Session holds, by section.
fn bindings(engine_state: &EngineState, stack: &Stack) -> Vec<Binding> {
    let span = Span::unknown();
    let variables = ScopeData::new(engine_state, stack)
        .collect_vars(span)
        .into_iter()
        .filter_map(|record| {
            let record = record.into_record().ok()?;
            let text = |field: &str| {
                record
                    .get(field)
                    .and_then(|value| value.as_str().ok())
                    .map(str::to_string)
            };
            Some(Binding {
                section: Section::Variables,
                name: text("name")?,
                detail: text("type").unwrap_or_default(),
                value: record.get("value").cloned(),
            })
        });
    let environment: BTreeMap<String, Value> =
        stack.get_env_vars(engine_state).into_iter().collect();
    let environment = environment.into_iter().map(|(name, value)| Binding {
        section: Section::Environment,
        detail: value.get_type().to_string(),
        name,
        value: Some(value),
    });
    // A module can be in more than one overlay; the map keeps one of each.
    let modules: BTreeMap<String, Binding> = engine_state
        .active_overlays(&[])
        .flat_map(|overlay| overlay.modules.iter())
        .map(|(name, id)| {
            let name = String::from_utf8_lossy(name).into_owned();
            let binding = Binding {
                section: Section::Modules,
                name: name.clone(),
                detail: engine_state
                    .build_module_desc(*id)
                    .map(|(description, _)| description)
                    .unwrap_or_default(),
                value: None,
            };
            (name, binding)
        })
        .collect();
    let overlays = stack.active_overlays.iter().map(|name| Binding {
        section: Section::Overlays,
        name: name.clone(),
        detail: String::new(),
        value: None,
    });
    variables
        .chain(environment)
        .chain(modules.into_values())
        .chain(overlays)
        .collect()
}

/// `text` on one line, cut to [`PREVIEW_CHARS`] characters.
fn one_line(text: &str) -> String {
    shorten(text, PREVIEW_CHARS).replace(['\n', '\r', '\t'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshots_after;

    fn find<'a>(items: &'a [Item], section: Section, name: &str) -> &'a Item {
        items
            .iter()
            .find(|item| item.section == section && item.name == name)
            .unwrap_or_else(|| panic!("no {name} in {section:?}"))
    }

    #[test]
    fn variables_and_env_show_their_type_and_value() {
        let (after, _) = test_snapshots_after(&["let x = 42; $env.JAKE_SCOPE = [a b]"]);

        let items = items(&after.engine_state, &after.stack, None);

        let x = find(&items, Section::Variables, "$x");
        assert_eq!((x.detail.as_str(), x.preview.as_str()), ("int", "42"));
        let env = find(&items, Section::Environment, "JAKE_SCOPE");
        assert_eq!(env.preview, "[list 2 items]");
        assert_eq!(x.change, None);
        assert!(items.iter().any(|item| item.section == Section::Overlays));
    }

    #[test]
    fn the_last_entry_marks_what_it_added_and_changed() {
        let (after, before) =
            test_snapshots_after(&["let a = 1; $env.JAKE_K = 1", "let b = 2; $env.JAKE_K = 2"]);

        let items = items(
            &after.engine_state,
            &after.stack,
            Some((&before.engine_state, &before.stack)),
        );

        assert_eq!(find(&items, Section::Variables, "$a").change, None);
        assert_eq!(
            find(&items, Section::Variables, "$b").change,
            Some(Change::Added)
        );
        assert_eq!(
            find(&items, Section::Environment, "JAKE_K").change,
            Some(Change::Changed)
        );
        assert_eq!(
            find(&items, Section::Environment, "CMD_DURATION_MS").change,
            None
        );
    }

    #[test]
    fn going_back_names_what_changed_and_what_it_was() {
        let (after, before) = test_snapshots_after(&[
            "let rate = 0.25; $env.JAKE_K = 1",
            "let rate = 'a quarter'; let extra = 5; $env.JAKE_K = 2; module jake_tools { }",
        ]);
        let (after, before) = (
            (after.engine_state.as_ref(), after.stack.as_ref()),
            (before.engine_state.as_ref(), before.stack.as_ref()),
        );

        assert_eq!(
            restored(after, before),
            [
                "$rate is 0.25 again. It was \"a quarter\".",
                "$extra is gone.",
                "The module jake_tools is gone.",
                "Put back in $env: JAKE_K.",
            ]
        );
        assert_eq!(
            restored(before, after),
            [
                "$extra is 5 again.",
                "$rate is \"a quarter\" again. It was 0.25.",
                "The module jake_tools is back.",
                "Put back in $env: JAKE_K.",
            ]
        );
    }

    #[test]
    fn going_back_past_an_entry_that_changed_nothing_says_nothing() {
        let (after, before) = test_snapshots_after(&["let a = 1", "$a + 1"]);

        let lines = restored(
            (&after.engine_state, &after.stack),
            (&before.engine_state, &before.stack),
        );

        assert_eq!(lines, Vec::<String>::new());
    }

    #[test]
    fn going_back_names_commands() {
        let (after, before) = test_snapshots_after(&[
            "def greet [] { 'hi' }",
            "def greet [] { 'changed' }; def extra [] { 1 }",
        ]);

        let lines = restored(
            (&after.engine_state, &after.stack),
            (&before.engine_state, &before.stack),
        );

        assert_eq!(
            lines,
            [
                "The command greet is as it was before.",
                "The command extra is gone.",
            ]
        );
    }

    /// After a rewind, the next definition gets the id that the one rewound
    /// past had.
    #[test]
    fn a_command_that_took_anothers_id_is_still_different() {
        for (one, other) in [
            ("def greet [] { 'hi' }", "def greet [] { 'yo' }"),
            ("alias greet = echo hi", "alias greet = echo yo"),
        ] {
            let ((from, _), (to, _)) =
                (test_snapshots_after(&[one]), test_snapshots_after(&[other]));

            let lines = restored(
                (&from.engine_state, &from.stack),
                (&to.engine_state, &to.stack),
            );

            assert!(
                lines.contains(&"The command greet is as it was before.".to_string()),
                "{other}: {lines:?}"
            );
        }
    }

    #[test]
    fn going_back_counts_what_it_does_not_name() {
        let many: String = (0..RESTORED + 3)
            .map(|index| format!("let v{index} = 1; "))
            .collect();
        let (after, before) = test_snapshots_after(&["", &many]);

        let lines = restored(
            (&after.engine_state, &after.stack),
            (&before.engine_state, &before.stack),
        );

        assert_eq!(lines.len(), RESTORED + 1);
        assert_eq!(lines[RESTORED], "3 more changed.");
    }

    #[test]
    fn a_module_lists_with_its_description() {
        let (after, _) = test_snapshots_after(&["# Tools for tests\nmodule jake_tools { }"]);

        let items = items(&after.engine_state, &after.stack, None);

        let module = find(&items, Section::Modules, "jake_tools");
        assert_eq!(module.detail, "Tools for tests");
        assert_eq!(module.insertion(), "jake_tools");
    }

    #[test]
    fn env_names_insert_as_cell_paths() {
        let item = Item {
            section: Section::Environment,
            name: "MY VAR".into(),
            detail: String::new(),
            preview: String::new(),
            change: None,
        };

        assert_eq!(item.insertion(), "$env.\"MY VAR\"");
        assert!(item.matches("my v"));
        assert!(!item.matches("path"));
    }

    #[test]
    fn previews_fit_one_line() {
        let long = "x".repeat(PREVIEW_CHARS + 10);

        assert_eq!(one_line("a\nb\tc"), "a b c");
        assert_eq!(one_line(&long), format!("{}...", "x".repeat(PREVIEW_CHARS)));
    }
}
