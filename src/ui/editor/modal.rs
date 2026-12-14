//! The Prompt Editor's keys as `$env.config.edit_mode` and
//! `$env.config.keybindings` ask for them. reedline's own parser reads the
//! keys and reedline's line editor carries out the edits, so vi and helix
//! motions, counts, operators, text objects, the cut buffer and every
//! keybinding's event behave exactly as they do in `nu`. The Prompt Editor
//! keeps the text; this module only says what a key does to it.

use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use gpui::Keystroke;
use reedline::{
    EditCommand, EditMode, PromptEditMode, PromptHelixMode, PromptViMode, Reedline, ReedlineEvent,
    ReedlineRawEvent,
};
use unicode_segmentation::UnicodeSegmentation as _;

use super::keymap::Keymap;

/// Which keymap the config asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// The editor's own keys, and the keys the config binds.
    Emacs,
    Vi,
    Helix,
}

/// The state a keymap is in, which picks the prompt's indicator. Emacs is
/// always inserting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModalState {
    /// Typing inserts text.
    Insert,
    /// Keys are commands; the caret rests on a character.
    Normal,
    /// Motions grow a selection: vi's visual mode, helix's select mode.
    Visual,
}

/// The prompt's text, as the editor holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Buffer {
    /// The whole prompt.
    pub text: String,
    /// Where the caret is, in bytes.
    pub caret: usize,
    /// The selected bytes, in visual and select mode.
    pub selection: Option<Range<usize>>,
}

/// What the editor offers that a key's events may ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Context {
    /// Whether the completion menu is open.
    pub menu_open: bool,
    /// Whether a History Hint shows after the caret.
    pub hint: bool,
}

/// What a key asks of the editor beyond changing its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Request {
    /// Run the pipeline, or start a new line when it is unfinished.
    Submit,
    /// Close the completion menu.
    Escape,
    Undo,
    Redo,
    /// Show the next older command in history.
    HistoryPrevious,
    /// Show the next newer command in history.
    HistoryNext,
    /// Open the completion menu.
    Complete,
    MenuNext,
    MenuPrevious,
    /// Take the completion picked in the menu.
    MenuAccept,
    /// Take the History Hint, or its next word.
    AcceptHint {
        whole: bool,
    },
    /// Run a keybinding's `executehostcommand`, with the prompt's text and
    /// caret as `commandline` reads them.
    HostCommand(String),
    /// Open the config's menu `name`, whose `source` closure gives its
    /// items for the line as the events before it in the key left it.
    SourceMenu {
        name: String,
        text: String,
        caret: usize,
    },
    /// Search history, as `history_menu` does in `nu`.
    SearchHistory,
    /// Search commands, as `help_menu` does in `nu`.
    SearchCommands,
    /// Clear the Transcript, as clearing the screen does in `nu`.
    ClearTranscript,
}

/// What a key did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Outcome {
    /// Whether the key was the keymap's, so nothing else should act on it.
    pub consumed: bool,
    /// The text, caret and selection afterwards, when any changed.
    pub buffer: Option<Buffer>,
    pub requests: Vec<Request>,
}

/// A keymap and the line editor that carries out its edits.
pub(super) struct Modal {
    keymap: Rc<Keymap>,
    parser: Box<dyn EditMode>,
    /// Carries out edits and keeps the cut buffer. It never draws.
    line: Reedline,
    /// The state `line` resolves edits under, which the parser decides.
    mirrored: Arc<Mutex<PromptEditMode>>,
    /// What the last key left in the editor.
    last: Option<Buffer>,
}

/// Tells the line editor which state the parser is in, since how a motion
/// lands depends on it: in normal mode the caret rests on a character.
struct Mirror(Arc<Mutex<PromptEditMode>>);

impl EditMode for Mirror {
    fn parse_event(&mut self, _event: ReedlineRawEvent) -> ReedlineEvent {
        ReedlineEvent::None
    }

    fn edit_mode(&self) -> PromptEditMode {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Events that jake's own keys do in their own way, interrupting and
/// quitting, or that jake has nothing for: an external editor, and menus
/// other than nushell's own and the config's with a `source`. A key that
/// the keymap turns into one of these is left for jake's binding.
fn passes_through(event: &ReedlineEvent, keymap: &Keymap) -> bool {
    match event {
        ReedlineEvent::CtrlC | ReedlineEvent::CtrlD | ReedlineEvent::OpenEditor => true,
        ReedlineEvent::Menu(name) => !keymap.sources(name) && menu_request(name).is_none(),
        ReedlineEvent::Multiple(events) | ReedlineEvent::UntilFound(events) => {
            !events.is_empty() && events.iter().all(|event| passes_through(event, keymap))
        }
        ReedlineEvent::None
        | ReedlineEvent::HistoryHintComplete
        | ReedlineEvent::HistoryHintWordComplete
        | ReedlineEvent::Enter
        | ReedlineEvent::Submit
        | ReedlineEvent::SubmitOrNewline
        | ReedlineEvent::Esc
        | ReedlineEvent::Mouse { .. }
        | ReedlineEvent::Resize(..)
        | ReedlineEvent::Edit(_)
        | ReedlineEvent::Repaint
        | ReedlineEvent::PreviousHistory
        | ReedlineEvent::Up
        | ReedlineEvent::Down
        | ReedlineEvent::Right
        | ReedlineEvent::Left
        | ReedlineEvent::ToStart
        | ReedlineEvent::ToEnd
        | ReedlineEvent::NextHistory
        | ReedlineEvent::FirstHistory
        | ReedlineEvent::LeaveHistory
        | ReedlineEvent::MenuAccept
        | ReedlineEvent::MenuCancel
        | ReedlineEvent::MenuNext
        | ReedlineEvent::MenuPrevious
        | ReedlineEvent::MenuUp
        | ReedlineEvent::MenuDown
        | ReedlineEvent::MenuLeft
        | ReedlineEvent::MenuRight
        | ReedlineEvent::MenuPageNext
        | ReedlineEvent::MenuPagePrevious
        | ReedlineEvent::ExecuteHostCommand(_)
        | ReedlineEvent::SwitchMode(_)
        | ReedlineEvent::ClearScreen
        | ReedlineEvent::ClearScrollback
        | ReedlineEvent::SearchHistory => false,
    }
}

/// What jake does for one of nushell's own menus: its completion menu for
/// the completion menus, history search for `history_menu`, and command
/// search for `help_menu`.
fn menu_request(name: &str) -> Option<Request> {
    match name {
        "completion_menu" | "ide_completion_menu" => Some(Request::Complete),
        "history_menu" => Some(Request::SearchHistory),
        "help_menu" => Some(Request::SearchCommands),
        _ => None,
    }
}

impl Modal {
    /// `keymap` in the state a new prompt starts in.
    pub(super) fn new(keymap: Rc<Keymap>) -> Self {
        let parser = keymap.parser();
        let mirrored = Arc::new(Mutex::new(parser.edit_mode()));
        let line = Reedline::create().with_edit_mode(Box::new(Mirror(mirrored.clone())));
        Self {
            keymap,
            parser,
            line,
            mirrored,
            last: None,
        }
    }

    /// Which keymap it is.
    pub(super) fn kind(&self) -> Kind {
        self.keymap.kind()
    }

    /// The tables it reads keys with.
    pub(super) fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// The state it is in.
    pub(super) fn state(&self) -> ModalState {
        match self.parser.edit_mode() {
            PromptEditMode::Vi(PromptViMode::Normal)
            | PromptEditMode::Helix(PromptHelixMode::Normal) => ModalState::Normal,
            PromptEditMode::Vi(PromptViMode::Visual)
            | PromptEditMode::Helix(PromptHelixMode::Select) => ModalState::Visual,
            PromptEditMode::Vi(PromptViMode::Insert)
            | PromptEditMode::Helix(PromptHelixMode::Insert)
            | PromptEditMode::Default
            | PromptEditMode::Emacs
            | PromptEditMode::Custom(_) => ModalState::Insert,
        }
    }

    /// Goes back to the state a new prompt starts in, keeping the cut
    /// buffer, as `nu` does after each pipeline.
    pub(super) fn reset(&mut self) {
        self.parser = self.keymap.parser();
        self.mirror();
    }

    fn mirror(&self) {
        *self.mirrored.lock().unwrap_or_else(PoisonError::into_inner) = self.parser.edit_mode();
    }

    /// Whether the config binds a key differently from nushell's defaults
    /// in the state the keymap is in, so it goes to the keymap before
    /// jake's own keys.
    pub(super) fn configured(&self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        self.keymap.changed(self.state(), code, modifiers)
    }

    /// Whether the keymap reads a key: one the config binds, and in vi and
    /// helix any key outside insert state. In insert state only Esc and
    /// keys with ctrl or alt are vi's and helix's; the editor types the
    /// rest itself, and in emacs it does everything the config doesn't
    /// bind.
    pub(super) fn wants(&self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        self.configured(code, modifiers)
            || match self.kind() {
                Kind::Emacs => false,
                Kind::Vi | Kind::Helix => {
                    self.state() != ModalState::Insert
                        || code == KeyCode::Esc
                        || modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                }
            }
    }

    /// Reads a key.
    ///
    /// # Arguments
    ///
    /// * `code`, `modifiers` - The key, as reedline names keys.
    /// * `buffer` - The text, caret and selection before it.
    /// * `context` - What the editor shows, which some events depend on.
    ///
    /// # Returns
    ///
    /// Whether the keymap took the key, the text afterwards when it
    /// changed, and what else the editor should do. See [`Self::wants`]
    /// for the keys it leaves to the editor.
    pub(super) fn key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        buffer: &Buffer,
        context: Context,
    ) -> Outcome {
        if !self.wants(code, modifiers) {
            return Outcome::default();
        }
        let inserting = self.state() == ModalState::Insert;
        let Ok(raw) = ReedlineRawEvent::try_from(Event::Key(KeyEvent::new(code, modifiers))) else {
            return Outcome::default();
        };
        // Loaded under the state before the key, so a caret past the end of
        // the line isn't pulled back twice by a key that leaves insert state.
        self.load(buffer);
        let event = self.parser.parse_event(raw);
        self.mirror();
        if passes_through(&event, &self.keymap) || (inserting && event == ReedlineEvent::None) {
            return Outcome::default();
        }
        let mut requests = Vec::new();
        self.run(event, context, &mut requests);
        self.rest();
        let after = self.buffer();
        self.last = Some(after.clone());
        Outcome {
            consumed: true,
            buffer: (after != *buffer).then_some(after),
            requests,
        }
    }

    /// Makes the line editor hold `buffer`, leaving its cut buffer alone.
    ///
    /// When the editor still shows what the last key left, the line editor
    /// keeps its own caret and selection, whose anchor the editor can't
    /// report back.
    fn load(&mut self, buffer: &Buffer) {
        let unchanged = self.last.as_ref().is_some_and(|last| {
            last.text == buffer.text
                && match (&last.selection, &buffer.selection) {
                    (Some(was), Some(now)) => was == now,
                    (None, None) => last.caret == buffer.caret,
                    (Some(_), None) | (None, Some(_)) => false,
                }
        });
        if unchanged {
            return;
        }
        if self.line.current_buffer_contents() != buffer.text {
            self.line.run_edit_commands(&[
                EditCommand::Clear,
                EditCommand::InsertString(buffer.text.clone()),
            ]);
        }
        // In emacs the editor's own selection is the line editor's, for a
        // binding such as `cutselection`. vi and helix keep theirs.
        let anchor = match (&buffer.selection, self.kind()) {
            (Some(selection), Kind::Emacs) if selection.start == buffer.caret => selection.end,
            (Some(selection), Kind::Emacs) => selection.start,
            (Some(_) | None, Kind::Emacs | Kind::Vi | Kind::Helix) => buffer.caret,
        };
        self.line.run_edit_commands(&[
            EditCommand::MoveToPosition {
                position: anchor,
                select: false,
            },
            EditCommand::MoveToPosition {
                position: buffer.caret,
                select: anchor != buffer.caret,
            },
        ]);
    }

    /// What the line editor holds now.
    fn buffer(&self) -> Buffer {
        let selection = match (self.state(), self.kind()) {
            (ModalState::Visual, _) | (_, Kind::Emacs) => {
                self.line.current_selection().map(|(start, end)| start..end)
            }
            (ModalState::Insert | ModalState::Normal, Kind::Vi | Kind::Helix) => None,
        };
        Buffer {
            text: self.line.current_buffer_contents().to_string(),
            caret: self.line.current_insertion_point(),
            selection,
        }
    }

    /// Puts the caret where normal state rests it, as the line editor's own
    /// drawing would. See [`resting_caret`].
    fn rest(&mut self) {
        if self.state() != ModalState::Normal {
            return;
        }
        let caret = self.line.current_insertion_point();
        let rested = resting_caret(self.line.current_buffer_contents(), caret);
        if rested != caret {
            self.line.run_edit_commands(&[EditCommand::MoveToPosition {
                position: rested,
                select: false,
            }]);
        }
    }

    /// Carries out `event`.
    ///
    /// # Returns
    ///
    /// Whether it applied, which stops an `UntilFound`.
    fn run(&mut self, event: ReedlineEvent, context: Context, out: &mut Vec<Request>) -> bool {
        match event {
            ReedlineEvent::Edit(commands) => {
                for command in commands {
                    match command {
                        EditCommand::Undo => out.push(Request::Undo),
                        EditCommand::Redo => out.push(Request::Redo),
                        command => self.line.run_edit_commands(&[command]),
                    }
                }
                true
            }
            ReedlineEvent::Multiple(events) => {
                let mut applied = false;
                for event in events {
                    applied |= self.run(event, context, out);
                    // A host command ends the line in reedline, so nothing
                    // after it runs.
                    if matches!(out.last(), Some(Request::HostCommand(_))) {
                        break;
                    }
                }
                applied
            }
            ReedlineEvent::UntilFound(events) => events
                .into_iter()
                .any(|event| self.run(event, context, out)),
            ReedlineEvent::SwitchMode(mode) => {
                self.parser
                    .handle_mode_specific_event(ReedlineEvent::SwitchMode(mode));
                self.mirror();
                true
            }
            ReedlineEvent::Enter | ReedlineEvent::Submit | ReedlineEvent::SubmitOrNewline => {
                ask(out, Request::Submit)
            }
            ReedlineEvent::Esc => ask(out, Request::Escape),
            ReedlineEvent::HistoryHintComplete if context.hint => {
                ask(out, Request::AcceptHint { whole: true })
            }
            ReedlineEvent::HistoryHintWordComplete if context.hint => {
                ask(out, Request::AcceptHint { whole: false })
            }
            ReedlineEvent::Up => self.vertical(true, context, out),
            ReedlineEvent::Down => self.vertical(false, context, out),
            ReedlineEvent::PreviousHistory => ask(out, Request::HistoryPrevious),
            ReedlineEvent::NextHistory => ask(out, Request::HistoryNext),
            ReedlineEvent::Left => self.edit(EditCommand::MoveLeft { select: false }),
            ReedlineEvent::Right => self.edit(EditCommand::MoveRight { select: false }),
            ReedlineEvent::ToStart => self.edit(EditCommand::MoveToStart { select: false }),
            ReedlineEvent::ToEnd => self.edit(EditCommand::MoveToEnd { select: false }),
            // Another menu doesn't open over an open one, as in reedline, so
            // an `until` goes on to `menunext`.
            ReedlineEvent::Menu(_) if context.menu_open => false,
            // The config's own menu of a name comes before nushell's.
            ReedlineEvent::Menu(name) if self.keymap.sources(&name) => {
                let Buffer { text, caret, .. } = self.buffer();
                ask(out, Request::SourceMenu { name, text, caret })
            }
            ReedlineEvent::Menu(name) => {
                menu_request(&name).is_some_and(|request| ask(out, request))
            }
            ReedlineEvent::ExecuteHostCommand(command) => ask(out, Request::HostCommand(command)),
            ReedlineEvent::ClearScreen | ReedlineEvent::ClearScrollback => {
                ask(out, Request::ClearTranscript)
            }
            ReedlineEvent::SearchHistory => ask(out, Request::SearchHistory),
            ReedlineEvent::MenuNext
            | ReedlineEvent::MenuDown
            | ReedlineEvent::MenuRight
            | ReedlineEvent::MenuPageNext => context.menu_open && ask(out, Request::MenuNext),
            ReedlineEvent::MenuPrevious
            | ReedlineEvent::MenuUp
            | ReedlineEvent::MenuLeft
            | ReedlineEvent::MenuPagePrevious => {
                context.menu_open && ask(out, Request::MenuPrevious)
            }
            ReedlineEvent::MenuAccept => context.menu_open && ask(out, Request::MenuAccept),
            // jake's menu leaves the line as it was until an item is taken,
            // so closing it is all reedline's cancel has left to do.
            ReedlineEvent::MenuCancel => context.menu_open && ask(out, Request::Escape),
            ReedlineEvent::Repaint => true,
            ReedlineEvent::None
            | ReedlineEvent::HistoryHintComplete
            | ReedlineEvent::HistoryHintWordComplete
            | ReedlineEvent::CtrlD
            | ReedlineEvent::CtrlC
            | ReedlineEvent::Mouse { .. }
            | ReedlineEvent::Resize(..)
            | ReedlineEvent::FirstHistory
            | ReedlineEvent::LeaveHistory
            | ReedlineEvent::OpenEditor => false,
        }
    }

    fn edit(&mut self, command: EditCommand) -> bool {
        self.line.run_edit_commands(&[command]);
        true
    }

    /// Up or Down: through the menu when it is open, through history from
    /// the first or last line, and otherwise to the line above or below.
    fn vertical(&mut self, up: bool, context: Context, out: &mut Vec<Request>) -> bool {
        if context.menu_open {
            out.push(if up {
                Request::MenuPrevious
            } else {
                Request::MenuNext
            });
            return true;
        }
        let text = self.line.current_buffer_contents();
        let caret = self.line.current_insertion_point();
        let edge = match up {
            true => !text[..caret].contains('\n'),
            false => !text[caret..].contains('\n'),
        };
        match (edge, up) {
            (true, true) => out.push(Request::HistoryPrevious),
            (true, false) => out.push(Request::HistoryNext),
            (false, true) => self
                .line
                .run_edit_commands(&[EditCommand::MoveLineUp { select: false }]),
            (false, false) => self
                .line
                .run_edit_commands(&[EditCommand::MoveLineDown { select: false }]),
        }
        true
    }
}

/// Where normal state rests a caret: on the last character of its line
/// rather than past it, when the line has one.
///
/// # Arguments
///
/// * `text` - The prompt's text.
/// * `caret` - A byte offset in it, on a character boundary.
pub(super) fn resting_caret(text: &str, caret: usize) -> usize {
    let line_start = text[..caret].rfind('\n').map_or(0, |newline| newline + 1);
    let at_line_end = caret == text.len() || text[caret..].starts_with('\n');
    if !at_line_end || caret == line_start {
        return caret;
    }
    // A grapheme, so an accent or a joined emoji isn't split.
    text[line_start..caret]
        .grapheme_indices(true)
        .next_back()
        .map_or(caret, |(index, _)| line_start + index)
}

/// The key `keystroke` is, as reedline names keys.
///
/// # Returns
///
/// `None` for a key with cmd held, which is always jake's, and for keys
/// reedline has no name for.
pub(super) fn reedline_key(keystroke: &Keystroke) -> Option<(KeyCode, KeyModifiers)> {
    let held = keystroke.modifiers;
    if held.platform {
        return None;
    }
    let mut modifiers = KeyModifiers::NONE;
    modifiers.set(KeyModifiers::CONTROL, held.control);
    modifiers.set(KeyModifiers::ALT, held.alt);
    modifiers.set(KeyModifiers::SHIFT, held.shift);
    let code = match keystroke.key.as_str() {
        "escape" => KeyCode::Esc,
        "enter" => KeyCode::Enter,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "tab" if held.shift => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "space" => KeyCode::Char(' '),
        key if function_key(key).is_some() => KeyCode::F(function_key(key)?),
        key => {
            // With ctrl or alt the key's own letter names it: alt-s types
            // `ß` on a Mac, but reedline binds `alt-s`.
            let typed = match held.control || held.alt {
                true => key,
                false => keystroke.key_char.as_deref().unwrap_or(key),
            };
            let mut chars = typed.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => KeyCode::Char(c),
                (Some(_), Some(_)) | (None, _) => return None,
            }
        }
    };
    // vi tells `A` from `a` by the shift reedline sees with it.
    if let KeyCode::Char(c) = code {
        modifiers.set(KeyModifiers::SHIFT, held.shift || c.is_uppercase());
    }
    Some((code, modifiers))
}

/// The number of a function key GPUI names, such as 5 for `f5`.
fn function_key(key: &str) -> Option<u8> {
    key.strip_prefix('f')?
        .parse()
        .ok()
        .filter(|number| (1..=35).contains(number))
}

/// Asks the editor for `request`, which always applies.
fn ask(out: &mut Vec<Request>, request: Request) -> bool {
    out.push(request);
    true
}

#[cfg(test)]
mod tests {
    use super::super::keymap::testing::{
        binding, host_command, keymap, keymap_with_menus, sourced_menu,
    };
    use super::*;
    use nu_protocol::{EditBindings, Value, record};

    /// Presses `keys`, each a character or `<esc>`, from `buffer`, the way
    /// the editor would, and returns the text, caret and what was asked.
    fn press(modal: &mut Modal, buffer: &mut Buffer, keys: &str) -> Vec<Request> {
        let mut requests = Vec::new();
        let mut rest = keys;
        while !rest.is_empty() {
            let (code, modifiers, len) = match rest.strip_prefix("<esc>") {
                Some(_) => (KeyCode::Esc, KeyModifiers::NONE, "<esc>".len()),
                None => {
                    let c = rest.chars().next().expect("a key");
                    let shift = c.is_ascii_uppercase() || "$^%&*(){}:\"<>?~|_+!@#".contains(c);
                    let modifiers = match shift {
                        true => KeyModifiers::SHIFT,
                        false => KeyModifiers::NONE,
                    };
                    (KeyCode::Char(c), modifiers, c.len_utf8())
                }
            };
            rest = &rest[len..];
            let outcome = modal.key(code, modifiers, buffer, Context::default());
            if !outcome.consumed {
                // The editor types it.
                if let KeyCode::Char(c) = code {
                    buffer.text.insert(buffer.caret, c);
                    buffer.caret += c.len_utf8();
                }
            }
            if let Some(after) = outcome.buffer {
                *buffer = after;
            }
            requests.extend(outcome.requests);
        }
        requests
    }

    fn buffer(text: &str, caret: usize) -> Buffer {
        Buffer {
            text: text.to_string(),
            caret,
            selection: None,
        }
    }

    #[test]
    fn insert_state_leaves_typing_to_the_editor() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("", 0);

        press(&mut modal, &mut text, "ls");

        assert_eq!(text.text, "ls");
        assert_eq!(modal.state(), ModalState::Insert);
    }

    #[test]
    fn escape_steps_back_onto_the_last_character() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("ls -la", 6);

        press(&mut modal, &mut text, "<esc>");

        assert_eq!(modal.state(), ModalState::Normal);
        assert_eq!(text.caret, 5);
    }

    #[test]
    fn normal_state_motions_and_operators_edit_as_vi_does() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("open orders.nuon | first 3", 26);

        press(&mut modal, &mut text, "<esc>0dw");
        assert_eq!(text.text, "orders.nuon | first 3");

        press(&mut modal, &mut text, "$x");
        assert_eq!(text.text, "orders.nuon | first ");

        press(&mut modal, &mut text, "0cwstock.csv<esc>");
        assert_eq!(text.text, "stock.csv.nuon | first ");
        assert_eq!(modal.state(), ModalState::Normal);
    }

    #[test]
    fn the_cut_buffer_outlives_a_reload() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("ls", 2);
        press(&mut modal, &mut text, "<esc>0dw");
        assert_eq!(text.text, "");

        // The editor typed or cleared on its own meanwhile.
        text = buffer("a", 0);
        press(&mut modal, &mut text, "p");

        assert_eq!(text.text, "als");
    }

    #[test]
    fn undo_and_submit_are_the_editors() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("ls", 2);

        let requests = press(&mut modal, &mut text, "<esc>u");
        assert_eq!(requests, [Request::Escape, Request::Undo]);

        let outcome = modal.key(
            KeyCode::Enter,
            KeyModifiers::NONE,
            &text,
            Context::default(),
        );
        assert!(outcome.requests.contains(&Request::Submit));
        assert_eq!(modal.state(), ModalState::Insert);
    }

    #[test]
    fn k_walks_history_from_the_first_line_only() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("ls\n| length", 11);
        press(&mut modal, &mut text, "<esc>");

        assert!(press(&mut modal, &mut text, "k").is_empty());
        assert_eq!(
            press(&mut modal, &mut text, "k"),
            [Request::HistoryPrevious]
        );
    }

    #[test]
    fn visual_state_selects_what_the_motion_covers() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("abc def", 7);
        press(&mut modal, &mut text, "<esc>0vl");

        assert_eq!(modal.state(), ModalState::Visual);
        assert_eq!(text.selection, Some(0..2));

        press(&mut modal, &mut text, "d");
        assert_eq!(text.text, "c def");
        assert_eq!(modal.state(), ModalState::Normal);
    }

    #[test]
    fn ctrl_c_is_left_for_jake() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let text = buffer("ls", 2);

        let outcome = modal.key(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            &text,
            Context::default(),
        );

        assert!(!outcome.consumed);
    }

    #[test]
    fn reset_returns_to_insert_state() {
        let mut modal = Modal::new(keymap(EditBindings::Vi, Vec::new()));
        let mut text = buffer("ls", 2);
        press(&mut modal, &mut text, "<esc>");

        modal.reset();

        assert_eq!(modal.state(), ModalState::Insert);
    }

    #[test]
    fn the_caret_rests_on_the_last_character_of_its_line() {
        assert_eq!(resting_caret("ls", 2), 1);
        assert_eq!(resting_caret("ls", 1), 1);
        assert_eq!(resting_caret("", 0), 0);
        assert_eq!(resting_caret("ls\n| length", 2), 1);
        assert_eq!(resting_caret("ls\n", 3), 3);
        assert_eq!(resting_caret("cafe\u{301}", 6), 3);
    }

    #[test]
    fn keystrokes_become_the_keys_reedline_binds() {
        let key = |text: &'static str| reedline_key(&Keystroke::parse(text).expect("a keystroke"));

        assert_eq!(key("escape"), Some((KeyCode::Esc, KeyModifiers::NONE)));
        assert_eq!(
            key("ctrl-w"),
            Some((KeyCode::Char('w'), KeyModifiers::CONTROL))
        );
        assert_eq!(key("space"), Some((KeyCode::Char(' '), KeyModifiers::NONE)));
        assert_eq!(key("cmd-z"), None);
        assert_eq!(key("f5"), Some((KeyCode::F(5), KeyModifiers::NONE)));
        assert_eq!(key("f"), Some((KeyCode::Char('f'), KeyModifiers::NONE)));
        let shifted = Keystroke {
            key_char: Some("A".into()),
            ..Keystroke::parse("shift-a").expect("a keystroke")
        };
        assert_eq!(
            reedline_key(&shifted),
            Some((KeyCode::Char('A'), KeyModifiers::SHIFT))
        );
        // A Mac's option key types a character of its own with the key.
        let option = |text: &'static str, typed: &str| Keystroke {
            key_char: Some(typed.into()),
            ..Keystroke::parse(text).expect("a keystroke")
        };
        assert_eq!(
            reedline_key(&option("alt-s", "ß")),
            Some((KeyCode::Char('s'), KeyModifiers::ALT))
        );
        assert_eq!(
            reedline_key(&option("alt-.", "≥")),
            Some((KeyCode::Char('.'), KeyModifiers::ALT))
        );
    }

    /// Reads one key with the editor's menu open or closed.
    fn key_with(
        modal: &mut Modal,
        buffer: &Buffer,
        key: (KeyCode, KeyModifiers),
        menu_open: bool,
    ) -> Outcome {
        let context = Context {
            menu_open,
            hint: false,
        };
        modal.key(key.0, key.1, buffer, context)
    }

    #[test]
    fn emacs_leaves_keys_the_config_does_not_bind_to_the_editor() {
        let mut modal = Modal::new(keymap(EditBindings::Emacs, Vec::new()));

        assert!(!modal.wants(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert!(!modal.wants(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(modal.state(), ModalState::Insert);
        assert_eq!(
            key_with(
                &mut modal,
                &buffer("ls", 2),
                (KeyCode::Esc, KeyModifiers::NONE),
                false
            ),
            Outcome::default()
        );
    }

    #[test]
    fn an_until_goes_on_to_menunext_while_a_menu_is_open() {
        let tab = binding(
            "none",
            "tab",
            "emacs",
            Value::test_record(record! {
                "until" => Value::test_list(vec![
                    Value::test_record(record! {
                        "send" => Value::test_string("menu"),
                        "name" => Value::test_string("ide_completion_menu"),
                    }),
                    Value::test_record(record! { "send" => Value::test_string("menunext") }),
                ]),
            }),
        );
        let mut modal = Modal::new(keymap(EditBindings::Emacs, vec![tab]));
        let line = buffer("ls", 2);

        let closed = key_with(&mut modal, &line, (KeyCode::Tab, KeyModifiers::NONE), false);
        let open = key_with(&mut modal, &line, (KeyCode::Tab, KeyModifiers::NONE), true);

        assert_eq!(closed.requests, vec![Request::Complete]);
        assert_eq!(open.requests, vec![Request::MenuNext]);
        assert!(closed.consumed && open.consumed);
    }

    #[test]
    fn a_menu_with_a_source_opens_and_an_unknown_menu_is_left_for_jake() {
        let menu = |key: &str, name: &str| {
            let event = Value::test_record(record! {
                "send" => Value::test_string("menu"),
                "name" => Value::test_string(name),
            });
            binding("control", key, "emacs", event)
        };
        let bindings = vec![
            menu("char_t", "commands_menu"),
            menu("char_g", "no_such_menu"),
        ];
        let menus = vec![sourced_menu("commands_menu")];
        let mut modal = Modal::new(keymap_with_menus(EditBindings::Emacs, bindings, menus));
        let line = buffer("str", 3);
        let ctrl = |c| (KeyCode::Char(c), KeyModifiers::CONTROL);

        let closed = key_with(&mut modal, &line, ctrl('t'), false);
        let open = key_with(&mut modal, &line, ctrl('t'), true);
        let unknown = key_with(&mut modal, &line, ctrl('g'), false);

        assert_eq!(
            closed.requests,
            vec![Request::SourceMenu {
                name: "commands_menu".to_string(),
                text: "str".to_string(),
                caret: 3,
            }]
        );
        assert!(closed.consumed);
        // Another menu doesn't open over an open one.
        assert!(open.requests.is_empty());
        assert_eq!(unknown, Outcome::default());
    }

    #[test]
    fn a_source_menu_reads_the_line_before_the_edits_after_it() {
        let event = Value::test_list(vec![
            Value::test_record(record! {
                "send" => Value::test_string("menu"),
                "name" => Value::test_string("vars_menu"),
            }),
            Value::test_record(record! {
                "edit" => Value::test_string("insertchar"),
                "value" => Value::test_string(" "),
            }),
        ]);
        let bindings = vec![binding("control", "char_y", "emacs", event)];
        let menus = vec![sourced_menu("vars_menu")];
        let mut modal = Modal::new(keymap_with_menus(EditBindings::Emacs, bindings, menus));

        let outcome = key_with(
            &mut modal,
            &buffer("$x", 2),
            (KeyCode::Char('y'), KeyModifiers::CONTROL),
            false,
        );

        assert_eq!(
            outcome.requests,
            vec![Request::SourceMenu {
                name: "vars_menu".to_string(),
                text: "$x".to_string(),
                caret: 2,
            }]
        );
        assert_eq!(
            outcome.buffer.map(|line| line.text),
            Some("$x ".to_string())
        );
    }

    #[test]
    fn a_host_command_runs_after_the_edits_before_it_and_ends_the_key() {
        let sudo = binding(
            "alt",
            "char_s",
            "emacs",
            Value::test_list(vec![
                Value::test_record(record! { "edit" => Value::test_string("movetostart") }),
                host_command("commandline edit --insert 'sudo '"),
                Value::test_record(record! {
                    "edit" => Value::test_string("insertchar"),
                    "value" => Value::test_string("x"),
                }),
            ]),
        );
        let mut modal = Modal::new(keymap(EditBindings::Emacs, vec![sudo]));

        let outcome = key_with(
            &mut modal,
            &buffer("ls", 2),
            (KeyCode::Char('s'), KeyModifiers::ALT),
            false,
        );

        assert_eq!(outcome.buffer, Some(buffer("ls", 0)));
        assert_eq!(
            outcome.requests,
            vec![Request::HostCommand(
                "commandline edit --insert 'sudo '".into()
            )]
        );
    }

    #[test]
    fn emacs_cuts_the_editors_selection_for_the_configs_key() {
        let cut = binding(
            "control_shift",
            "char_x",
            "emacs",
            Value::test_record(record! { "edit" => Value::test_string("cutselection") }),
        );
        let mut modal = Modal::new(keymap(EditBindings::Emacs, vec![cut]));
        let selected = Buffer {
            text: "ls -l".into(),
            caret: 2,
            selection: Some(0..2),
        };

        let outcome = key_with(
            &mut modal,
            &selected,
            (
                KeyCode::Char('x'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            false,
        );

        assert_eq!(outcome.buffer, Some(buffer(" -l", 0)));
    }

    #[test]
    fn a_vi_binding_from_the_config_runs_in_normal_state() {
        let reload = binding("none", "f5", "vi_normal", host_command("source"));
        let mut modal = Modal::new(keymap(EditBindings::Vi, vec![reload]));
        let mut text = buffer("ls", 2);
        press(&mut modal, &mut text, "<esc>");

        let outcome = key_with(
            &mut modal,
            &text,
            (KeyCode::F(5), KeyModifiers::NONE),
            false,
        );

        assert_eq!(
            outcome.requests,
            vec![Request::HostCommand("source".into())]
        );
    }

    #[test]
    fn helix_starts_in_insert_and_escapes_to_normal() {
        let mut modal = Modal::new(keymap(EditBindings::Helix, Vec::new()));
        let mut text = buffer("ls", 2);

        press(&mut modal, &mut text, "<esc>");

        assert_eq!(modal.kind(), Kind::Helix);
        assert_ne!(modal.state(), ModalState::Insert);
    }
}
