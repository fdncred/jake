//! What the Session holds: its variables, environment, modules and
//! overlays, and which of them the last Entry added or changed.

use std::collections::{BTreeMap, HashMap};

use nu_engine::scope::ScopeData;
use nu_protocol::engine::{EngineState, Stack};
use nu_protocol::{Span, Value};

/// Environment variables every Entry sets, which would always be marked.
const VOLATILE: [&str; 1] = ["CMD_DURATION_MS"];

/// The most characters of a value an Item shows.
const PREVIEW_CHARS: usize = 120;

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
                    Some(old) if old != &binding.value && !volatile(&binding) => {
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

/// Whether a binding changes with every Entry.
fn volatile(binding: &Binding) -> bool {
    binding.section == Section::Environment && VOLATILE.contains(&binding.name.as_str())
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
    let flat: String = text
        .chars()
        .take(PREVIEW_CHARS + 1)
        .map(|character| match character {
            '\n' | '\r' | '\t' => ' ',
            other => other,
        })
        .collect();
    match flat.char_indices().nth(PREVIEW_CHARS) {
        Some((cut, _)) => format!("{}...", &flat[..cut]),
        None => flat,
    }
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
