//! The keys `$env.config.edit_mode` and `$env.config.keybindings` give the
//! Prompt Editor, and the menus in `$env.config.menus` they can open. nu-cli
//! builds the tables, as it does for `nu`'s line editor, so every event a
//! keybinding can send reads the same way here.

use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyModifiers};
use miette::Diagnostic as _;
use nu_cli::{KeybindingsMode, create_keybindings};
use nu_protocol::{Config, ShellError};
use reedline::{EditMode, Emacs, Helix, Keybindings, Vi};

use super::modal::{Kind, ModalState};
use super::source_menu::sourced_names;

/// One `edit_mode`'s keybinding tables, and which keys in them the config
/// binds differently from nushell's own defaults.
pub(super) struct Keymap {
    tables: KeybindingsMode,
    /// The keys the config adds or rebinds, one set per state in
    /// [`ModalState`] order. Emacs has one state, so its three are the same.
    changed: [HashSet<Key>; 3],
    /// The names of the config's menus with a `source` closure.
    sourced: HashSet<String>,
}

/// A key and the modifiers held with it, as reedline's tables key them.
type Key = (KeyModifiers, KeyCode);

impl Keymap {
    /// The keymap `config` asks for.
    ///
    /// # Errors
    ///
    /// Returns nu-cli's error when a keybinding's mode, modifier, key or
    /// event can't be read.
    pub(super) fn new(config: &Config) -> Result<Self, ShellError> {
        let tables = create_keybindings(config)?;
        let defaults = create_keybindings(&nushells_own(config))?;
        let (mine, theirs) = (states(&tables), states(&defaults));
        let changed = std::array::from_fn(|state| changed_keys(mine[state], theirs[state]));
        Ok(Self {
            tables,
            changed,
            sourced: sourced_names(config),
        })
    }

    /// nushell's own keymap for `config`'s `edit_mode`, for when the
    /// config's keybindings can't be read.
    pub(super) fn fallback(config: &Config) -> Self {
        // nushell's defaults always read, so this only fails if nu-cli
        // itself is broken; then no keybinding is the config's.
        Self::new(&nushells_own(config)).unwrap_or_else(|_| Self {
            tables: KeybindingsMode::Emacs(reedline::default_emacs_keybindings()),
            changed: Default::default(),
            sourced: HashSet::new(),
        })
    }

    /// Which keymap it is.
    pub(super) fn kind(&self) -> Kind {
        match self.tables {
            KeybindingsMode::Emacs(_) => Kind::Emacs,
            KeybindingsMode::Vi { .. } => Kind::Vi,
            KeybindingsMode::Helix { .. } => Kind::Helix,
        }
    }

    /// A new parser over these tables, in the state a new prompt starts in,
    /// built as `nu` builds its line editor's.
    pub(super) fn parser(&self) -> Box<dyn EditMode> {
        match self.tables.clone() {
            KeybindingsMode::Emacs(keybindings) => Box::new(Emacs::new(keybindings)),
            KeybindingsMode::Vi {
                insert_keybindings,
                normal_keybindings,
                visual_keybindings,
            } => Box::new(Vi::new(
                insert_keybindings,
                normal_keybindings,
                visual_keybindings,
            )),
            KeybindingsMode::Helix {
                insert_keybindings,
                normal_keybindings,
                select_keybindings,
            } => Box::new(
                Helix::default()
                    .with_insert_keybindings(insert_keybindings)
                    .with_normal_keybindings(normal_keybindings)
                    .with_select_keybindings(select_keybindings),
            ),
        }
    }

    /// Whether the config binds the key in `state` differently from
    /// nushell's defaults, which jake's own keys already cover.
    ///
    /// # Arguments
    ///
    /// * `state` - The state the keymap is in.
    /// * `code`, `modifiers` - The key, as reedline names keys.
    pub(super) fn changed(
        &self,
        state: ModalState,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        // reedline looks a letter up in lower case whenever a modifier is
        // held, so `control_shift char_c` is ctrl-shift-c.
        let key_code = match code {
            KeyCode::Char(c) if modifiers != KeyModifiers::NONE => {
                KeyCode::Char(c.to_ascii_lowercase())
            }
            code => code,
        };
        self.changed[state as usize].contains(&(modifiers, key_code))
    }

    /// Whether the config has a menu named `name` with a `source` closure.
    pub(super) fn sources(&self, name: &str) -> bool {
        self.sourced.contains(name)
    }

    /// Whether `other` has the same tables and menus, so a parser built
    /// from it reads every key the same way.
    pub(super) fn same_as(&self, other: &Self) -> bool {
        let (mine, theirs) = (states(&self.tables), states(&other.tables));
        self.kind() == other.kind()
            && self.sourced == other.sourced
            && mine
                .iter()
                .zip(theirs)
                .all(|(mine, theirs)| mine.get_keybindings() == theirs.get_keybindings())
    }
}

/// nushell's default config with `config`'s `edit_mode`, whose keybindings
/// are nushell's own.
fn nushells_own(config: &Config) -> Config {
    Config {
        edit_mode: config.edit_mode,
        ..Config::default()
    }
}

/// What `err`, from reading `$env.config.keybindings`, says, on one line:
/// its message and its labels, which say what was wrong.
pub(super) fn describe(err: &ShellError) -> String {
    let labels = err
        .labels()
        .into_iter()
        .flatten()
        .filter_map(|label| label.label().map(str::to_string))
        .collect::<Vec<_>>();
    match labels.is_empty() {
        true => format!("$env.config.keybindings: {err}. nushell's own keys are in use."),
        false => format!(
            "$env.config.keybindings: {err}: {}. nushell's own keys are in use.",
            labels.join("; ")
        ),
    }
}

/// The table for each [`ModalState`], in its order.
fn states(tables: &KeybindingsMode) -> [&Keybindings; 3] {
    match tables {
        KeybindingsMode::Emacs(emacs) => [emacs, emacs, emacs],
        KeybindingsMode::Vi {
            insert_keybindings,
            normal_keybindings,
            visual_keybindings,
        } => [insert_keybindings, normal_keybindings, visual_keybindings],
        KeybindingsMode::Helix {
            insert_keybindings,
            normal_keybindings,
            select_keybindings,
        } => [insert_keybindings, normal_keybindings, select_keybindings],
    }
}

/// The keys `mine` binds to something other than what `theirs` binds them
/// to. A key `mine` drops, with a `null` event, isn't one: jake's editor
/// keys don't come from reedline's tables, so there is nothing to take away.
fn changed_keys(mine: &Keybindings, theirs: &Keybindings) -> HashSet<Key> {
    let theirs = theirs.get_keybindings();
    mine.get_keybindings()
        .iter()
        .filter(|(key, event)| theirs.get(*key) != Some(*event))
        .map(|(key, _)| (key.modifier, key.key_code))
        .collect()
}

/// Keymaps built from keybindings, as a config would hold them.
#[cfg(test)]
pub(super) mod testing {
    use std::rc::Rc;

    use nu_protocol::engine::Closure;
    use nu_protocol::{BlockId, Config, EditBindings, ParsedKeybinding, ParsedMenu, Value, record};

    use super::Keymap;

    /// A keybinding as `$env.config.keybindings` holds one.
    pub(in crate::ui::editor) fn binding(
        modifier: &str,
        keycode: &str,
        mode: &str,
        event: Value,
    ) -> ParsedKeybinding {
        ParsedKeybinding {
            name: None,
            modifier: Value::test_string(modifier),
            keycode: Value::test_string(keycode),
            event,
            mode: Value::test_string(mode),
        }
    }

    /// An `executehostcommand` event running `cmd`.
    pub(in crate::ui::editor) fn host_command(cmd: &str) -> Value {
        Value::test_record(record! {
            "send" => Value::test_string("executehostcommand"),
            "cmd" => Value::test_string(cmd),
        })
    }

    /// The keymap for `edit_mode` with `bindings` after nushell's own.
    pub(in crate::ui::editor) fn keymap(
        edit_mode: EditBindings,
        bindings: Vec<ParsedKeybinding>,
    ) -> Rc<Keymap> {
        keymap_with_menus(edit_mode, bindings, Vec::new())
    }

    /// The keymap for `edit_mode` with `bindings` and `menus` after
    /// nushell's own.
    pub(in crate::ui::editor) fn keymap_with_menus(
        edit_mode: EditBindings,
        bindings: Vec<ParsedKeybinding>,
        menus: Vec<ParsedMenu>,
    ) -> Rc<Keymap> {
        let mut config = Config {
            edit_mode,
            ..Config::default()
        };
        config.keybindings.extend(bindings);
        config.menus.extend(menus);
        Rc::new(Keymap::new(&config).expect("the keybindings read"))
    }

    /// An ide menu named `name` with a `source` closure, which is never run.
    pub(in crate::ui::editor) fn sourced_menu(name: &str) -> ParsedMenu {
        ParsedMenu {
            name: Value::test_string(name),
            marker: Value::test_string(""),
            only_buffer_difference: Some(Value::test_bool(false)),
            input_mode: None,
            output_mode: None,
            style: Value::test_record(record! {}),
            r#type: Value::test_record(record! { "layout" => Value::test_string("ide") }),
            source: Some(Closure {
                block_id: BlockId::new(0),
                captures: Vec::new(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{binding, host_command, sourced_menu};
    use super::*;
    use nu_protocol::{EditBindings, Value, record};

    #[test]
    fn only_the_configs_own_keys_are_changed() {
        let mut config = Config::default();
        config
            .keybindings
            .push(binding("none", "f5", "emacs", host_command("source")));
        config.keybindings.push(binding(
            "control_shift",
            "char_c",
            "emacs",
            Value::test_record(record! { "edit" => Value::test_string("copyselection") }),
        ));

        let keymap = Keymap::new(&config).expect("the keybindings read");

        assert_eq!(keymap.kind(), Kind::Emacs);
        assert!(keymap.changed(ModalState::Insert, KeyCode::F(5), KeyModifiers::NONE));
        assert!(keymap.changed(
            ModalState::Insert,
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ));
        // nushell's own Tab binding is jake's Tab already.
        assert!(!keymap.changed(ModalState::Insert, KeyCode::Tab, KeyModifiers::NONE));
        assert!(!keymap.changed(
            ModalState::Insert,
            KeyCode::Char('k'),
            KeyModifiers::CONTROL
        ));
    }

    #[test]
    fn a_vi_binding_belongs_to_its_own_state() {
        let mut config = Config {
            edit_mode: EditBindings::Vi,
            ..Config::default()
        };
        config
            .keybindings
            .push(binding("none", "f5", "vi_normal", host_command("source")));

        let keymap = Keymap::new(&config).expect("the keybindings read");

        assert_eq!(keymap.kind(), Kind::Vi);
        assert!(keymap.changed(ModalState::Normal, KeyCode::F(5), KeyModifiers::NONE));
        assert!(!keymap.changed(ModalState::Insert, KeyCode::F(5), KeyModifiers::NONE));
    }

    #[test]
    fn a_new_binding_changes_the_keymap_and_the_same_config_does_not() {
        let config = Config::default();
        let mut rebound = Config::default();
        rebound
            .keybindings
            .push(binding("none", "f5", "emacs", host_command("source")));

        let keymap = Keymap::new(&config).expect("the defaults read");

        assert!(keymap.same_as(&Keymap::new(&config).expect("the defaults read")));
        assert!(!keymap.same_as(&Keymap::new(&rebound).expect("the keybindings read")));
    }

    #[test]
    fn a_menu_with_a_source_changes_the_keymap() {
        let mut with_menu = Config::default();
        with_menu.menus.push(sourced_menu("mine"));

        let keymap = Keymap::new(&with_menu).expect("the keybindings read");

        assert!(keymap.sources("mine"));
        assert!(!keymap.sources("completion_menu"));
        assert!(!keymap.same_as(&Keymap::new(&Config::default()).expect("the defaults read")));
    }

    #[test]
    fn an_unreadable_binding_is_an_error_and_the_fallback_is_nushells() {
        let mut config = Config::default();
        config.keybindings.push(binding(
            "none",
            "no_such_key",
            "emacs",
            host_command("source"),
        ));

        let read = Keymap::new(&config);
        let fallback = Keymap::fallback(&config);

        let message = describe(&read.err().expect("an unreadable keybinding"));
        assert!(message.contains("but got 'no_such_key'"), "{message}");
        assert!(fallback.same_as(&Keymap::new(&Config::default()).expect("the defaults read")));
    }
}
