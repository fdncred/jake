//! The prompt editor: a multi-line code editor that highlights as nushell
//! does, walks history with the arrows, hints the rest of a command from
//! history, completes with Tab, and submits with Enter once the pipeline is
//! complete. With `$env.config.edit_mode` set to vi or helix, its keys are
//! reedline's modal ones.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyModifiers};
use gpui::base::input::{
    Backspace, CompletionProvider, Delete, EditorState, Enter, Escape, FoldRange,
    HighlightStyleResolver, IndentInline, InputEdit, InputEvent, InputHighlighter, MoveDown,
    MoveEnd, MoveRight, MoveToEnd, MoveToEndOfLine, MoveToNextWord, MoveUp, OutdentInline, Redo,
    Rope, Undo,
};
use gpui::component::Sizable as _;
use gpui::component::input::Editor;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, AvailableSpace, Context, Empty, Entity,
    EntityInputHandler as _, EventEmitter, FocusHandle, Focusable, FontWeight, HighlightStyle,
    Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, KeystrokeEvent,
    MouseButton, ParentElement, Render, SharedString, Styled, Subscription, Task, UnderlineStyle,
    Window, anchored, canvas, div, point, px, size,
};
use lsp_types::{
    CompletionContext, CompletionResponse, InlineCompletionContext, InlineCompletionItem,
    InlineCompletionResponse,
};
use nu_cli::{CompletionEngine, NuHighlighter, NuValidator};
use nu_engine::ClosureEvalOnce;
use nu_protocol::engine::{Closure, Stack};
use nu_protocol::{Config, PipelineData, Value, record};
use reedline::{Highlighter as _, Suggestion, ValidationResult, Validator as _};

mod keymap;
mod modal;
mod scrub;
mod source_menu;

pub use modal::ModalState;

use super::actions::{ClearTranscript, SearchCommands, SearchHistory};
use super::{Look, MonoText as _};
use crate::engine::{Commandline, Snapshot};
use crate::help::{Help, SignatureHelp};
use crate::history::{self, History, Record};
use crate::model::{EntryId, Line, Span, TextStyle};

/// Inputs longer than this are left unhighlighted, so typing stays instant.
const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;
/// The most lines the editor grows to before it scrolls.
const MAX_LINES: usize = 12;
/// How far the smallest editor sets its text in: 4px of padding, and 6px
/// where line numbers would go.
const TEXT_INSET: f32 = 10.;
/// The most completions shown at once.
const MENU_ROWS: usize = 10;

/// What the editor tells the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptEvent {
    /// The user ran a complete pipeline.
    Submit(String),
    /// The text changed.
    Changed,
    /// The keyboard came to the editor.
    Focused,
    /// Esc gave up editing an Entry in place.
    Cancel,
    /// The vi or helix keymap went into another state, or the config
    /// turned one on or off, which changes the prompt's indicator.
    ModeChanged,
    /// A keybinding sent `executehostcommand`.
    HostCommand {
        /// The command.
        command: String,
        /// The prompt's text and caret, which `commandline` reads while the
        /// command runs.
        commandline: Commandline,
    },
    /// `$env.config.keybindings` couldn't be read, so nushell's own keys
    /// are in use. The message says why.
    KeymapError(String),
}

/// The open completion menu.
#[derive(Clone, Debug)]
struct CompletionMenu {
    items: Vec<Suggestion>,
    selected: usize,
}

/// The hint the editor shows after the caret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Hint {
    /// The text it was worked out for.
    line: String,
    /// What it adds.
    text: String,
    /// What accepting one word takes, when a hinter closure said.
    next_token: Option<String>,
}

/// The prompt editor.
pub struct PromptEditor {
    state: Entity<EditorState>,
    snapshot: Rc<RefCell<Option<Snapshot>>>,
    history: Rc<RefCell<History>>,
    /// While walking history, the Record shown.
    walk: Option<usize>,
    /// What was typed before walking history began, which the walk keeps
    /// to the commands that start with it.
    draft: String,
    /// The hint shown after the caret, if any.
    hint: Rc<RefCell<Option<Hint>>>,
    /// Whether the completion menu is open, when no hint is wanted.
    menu_open: Rc<Cell<bool>>,
    menu: Option<CompletionMenu>,
    /// The keymap the config asks for, with its keybindings. `None` while
    /// editing an Entry in place, which keeps the plain keys.
    modal: Option<modal::Modal>,
    /// The config the keymap was last built for.
    keymap_config: Option<Arc<Config>>,
    /// The keybinding error last reported, so each is reported once.
    keymap_error: Option<String>,
    /// Whether the keymap took the key being dispatched before any binding
    /// saw it.
    intercepted: bool,
    /// The keys typed since a keybinding asked for a host command, which
    /// `nu` reads only after the command, or `None` when none runs.
    held: Option<Vec<Keystroke>>,
    /// Whether the held keys are typed again at the next draw, after the
    /// line the command left goes in.
    releasing: bool,
    completing: Option<Task<()>>,
    /// Set to stop the Probe the last completion started for columns.
    probing: Arc<AtomicBool>,
    /// The literal being scrubbed, while alt-dragging one.
    scrub: Option<scrub::Scrub>,
    /// Text asked for where no window was at hand, and the byte offset of
    /// its caret, put in at the next draw.
    requested: Option<(String, usize)>,
    /// Signature Help and the first parse error for the text and caret.
    help: Option<Help>,
    /// The text and caret `help` was worked out for, and whether help was
    /// on.
    helped: Option<(SharedString, usize, bool)>,
    /// The command whose examples are open.
    examples_for: Option<String>,
    /// The bytes the parse error covers, which the highlighter underlines.
    problem: Rc<RefCell<Option<Range<usize>>>>,
    /// Whether it edits an Entry where the Entry stands, instead of being
    /// the prompt.
    in_place: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PromptEvent> for PromptEditor {}

impl Focusable for PromptEditor {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl PromptEditor {
    /// An empty editor.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let snapshot: Rc<RefCell<Option<Snapshot>>> = Rc::default();
        let for_highlighter = snapshot.clone();
        let problem: Rc<RefCell<Option<Range<usize>>>> = Rc::default();
        let problem_for_highlighter = problem.clone();
        let history: Rc<RefCell<History>> = Rc::default();
        let hint: Rc<RefCell<Option<Hint>>> = Rc::default();
        let menu_open: Rc<Cell<bool>> = Rc::default();
        let hints = Rc::new(Hints {
            history: history.clone(),
            snapshot: snapshot.clone(),
            shown: hint.clone(),
            menu_open: menu_open.clone(),
        });
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .line_number(false)
                .folding(false)
                .submit_on_enter(true)
                .soft_wrap(false)
                .placeholder("Type a pipeline and press Enter");
            state.set_searchable(false, cx);
            state.set_highlighter_factory(
                Rc::new(move |_language: &str| {
                    Some(Box::new(NuSyntax {
                        snapshot: for_highlighter.clone(),
                        runs: Vec::new(),
                        problem: problem_for_highlighter.clone(),
                        danger: Hsla::default(),
                    }) as Box<dyn InputHighlighter>)
                }),
                cx,
            );
            state.set_highlighter("nu", cx);
            state.lsp_mut().completion_provider = Some(hints);
            state
        });
        let editor = cx.weak_entity();
        let subscriptions = vec![
            cx.subscribe_in(&state, window, Self::on_input_event),
            // Typing and moving the caret both notify the state.
            cx.observe(&state, |this, _, cx| this.update_help(cx)),
            // Every window's keys come here first; the editor takes only the
            // ones the config binds while it has the keyboard.
            cx.intercept_keystrokes(move |event, window, cx| {
                // Gone with its window, whose keys no longer matter to it.
                let _ = editor.update(cx, |editor, cx| editor.intercept(event, window, cx));
            }),
        ];
        Self {
            state,
            snapshot,
            history,
            walk: None,
            draft: String::new(),
            hint,
            menu_open,
            menu: None,
            modal: None,
            keymap_config: None,
            keymap_error: None,
            intercepted: false,
            held: None,
            releasing: false,
            completing: None,
            probing: Arc::new(AtomicBool::new(false)),
            scrub: None,
            requested: None,
            help: None,
            helped: None,
            examples_for: None,
            problem,
            in_place: false,
            _subscriptions: subscriptions,
        }
    }

    /// An editor that stands in an Entry in place of its source. Its text
    /// stays when Enter submits it, and Esc gives the edit up.
    ///
    /// # Arguments
    ///
    /// * `source` - The Entry's source.
    /// * `snapshot` - The Session it highlights and completes against.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    pub fn in_place(
        source: &str,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor = Self::new(window, cx);
        editor.in_place = true;
        // Scroll bars would lie over the Entry's result, under the line. The
        // text still scrolls to follow the caret. An Entry's source takes no
        // hints from history.
        editor.state.update(cx, |state, _| {
            state.set_scrollbar_renderer(Some(Rc::new(|_, _, _| Empty.into_any_element())));
            state.lsp_mut().completion_provider = None;
        });
        editor.set_snapshot(snapshot, cx);
        editor.set_text(source, window, cx);
        editor
    }

    /// Gives the editor the session it highlights and completes against.
    pub fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        // An Entry edited in place keeps the plain keys, so Esc still gives
        // the edit up.
        if !self.in_place {
            self.update_keymap(snapshot.stack.get_config(&snapshot.engine_state), cx);
        }
        *self.snapshot.borrow_mut() = Some(snapshot);
        // A new definition can change what the text means.
        self.helped = None;
        self.rehighlight(cx);
    }

    /// Builds the keymap `config` asks for, unless it asks for the keys the
    /// keymap has, which then keeps its state and cut buffer. A keybinding
    /// that can't be read is reported once, and nushell's own keys stand in.
    fn update_keymap(&mut self, config: Arc<Config>, cx: &mut Context<Self>) {
        if self
            .keymap_config
            .as_ref()
            .is_some_and(|built| Arc::ptr_eq(built, &config))
        {
            return;
        }
        let keymap = match keymap::Keymap::new(&config) {
            Ok(keymap) => {
                self.keymap_error = None;
                keymap
            }
            Err(err) => {
                let message = keymap::describe(&err);
                if self.keymap_error.as_ref() != Some(&message) {
                    cx.emit(PromptEvent::KeymapError(message.clone()));
                    self.keymap_error = Some(message);
                }
                keymap::Keymap::fallback(&config)
            }
        };
        self.keymap_config = Some(config);
        if self
            .modal
            .as_ref()
            .is_some_and(|modal| modal.keymap().same_as(&keymap))
        {
            return;
        }
        self.modal = Some(modal::Modal::new(Rc::new(keymap)));
        cx.emit(PromptEvent::ModeChanged);
    }

    /// Works out Signature Help and the parse error for the text and caret,
    /// unless they are what it was last worked out for.
    fn update_help(&mut self, cx: &mut Context<Self>) {
        let (text, caret) = {
            let state = self.state.read(cx);
            (state.value(), state.cursor())
        };
        let enabled = cx
            .try_global::<Look>()
            .is_some_and(|look| look.signature_help);
        if caret != text.len() {
            // Moving the caret hides the hint, which a later Right must not
            // take.
            self.hint.borrow_mut().take();
        }
        let asked = (text, caret, enabled);
        if self.helped.as_ref() == Some(&asked) {
            return;
        }
        let help = match self.snapshot.borrow().as_ref() {
            Some(snapshot) if enabled && asked.0.len() <= MAX_HIGHLIGHT_BYTES => {
                Some(Help::at(&snapshot.engine_state, &asked.0, caret))
            }
            Some(_) | None => None,
        };
        self.helped = Some(asked);
        let problem = help
            .as_ref()
            .and_then(|help| help.problem.as_ref())
            .map(|problem| problem.range.clone());
        if *self.problem.borrow() != problem {
            *self.problem.borrow_mut() = problem;
            self.state
                .update(cx, |state, cx| state.set_highlighter("nu", cx));
        }
        self.help = help.filter(|help| help.signature.is_some() || help.problem.is_some());
        cx.notify();
    }

    /// Highlights again, as after the theme changes.
    pub fn rehighlight(&mut self, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.set_highlighter("nu", cx));
        // The setting may have changed with the look.
        self.update_help(cx);
    }

    /// Adds a pipeline that starts running to the end of history.
    ///
    /// # Arguments
    ///
    /// * `entry` - Its Entry, which [`PromptEditor::finish_history`] names.
    /// * `source` - The pipeline.
    /// * `cwd` - The directory it runs in.
    pub fn push_history(&mut self, entry: EntryId, source: &str, cwd: &str) {
        let now = reedline::HistoryTimestamp::now().to_millis();
        let cwd = (!cwd.is_empty()).then_some(cwd);
        self.history.borrow_mut().push(entry.0, source, cwd, now);
    }

    /// Records the exit code of a pipeline [`PromptEditor::push_history`]
    /// added.
    pub fn finish_history(&mut self, entry: EntryId, exit_code: i64) {
        self.history.borrow_mut().finish(entry.0, exit_code);
    }

    /// Takes what a Session read from the history file, keeping what ran
    /// since it started.
    pub fn load_history(&mut self, records: Vec<Record>) {
        self.history.borrow_mut().load(records);
        self.walk = None;
    }

    /// Marks that a new Session starts, whose history file holds everything
    /// run before now.
    pub fn start_session(&mut self) {
        self.history.borrow_mut().start_session();
    }

    /// Types the keys held while a keybinding's host command ran, once the
    /// line it left is in the prompt.
    pub fn release_held_keys(&mut self, cx: &mut Context<Self>) {
        self.releasing = true;
        cx.notify();
    }

    /// The history, for History Search.
    pub fn history(&self) -> Rc<RefCell<History>> {
        self.history.clone()
    }

    /// The state the vi or helix keymap is in, or `None` when the config
    /// asks for neither.
    pub fn modal_state(&self) -> Option<ModalState> {
        self.modal
            .as_ref()
            .filter(|modal| modal.kind() != modal::Kind::Emacs)
            .map(modal::Modal::state)
    }

    /// Replaces the text and puts the caret at its end.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        let end = text.len();
        self.state.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_selected_range(end..end, cx);
        });
        // `set_value` reports no change of its own, and the Stage preview
        // follows the text whoever changed it: emptied on submit, or a
        // pipeline brought back from history.
        cx.emit(PromptEvent::Changed);
    }

    /// Replaces the text and takes the keyboard at the next draw, for
    /// callers without the window, such as a table's menu.
    pub fn request_text(&mut self, text: String, cx: &mut Context<Self>) {
        let end = text.len();
        self.request_text_at(text, end, cx);
    }

    /// [`Self::request_text`] with the caret at `caret`, a byte offset into
    /// `text`, as `commandline set-cursor` leaves it. An offset past the end
    /// or inside a character moves back to the nearest character boundary.
    pub fn request_text_at(&mut self, text: String, caret: usize, cx: &mut Context<Self>) {
        let caret = text.floor_char_boundary(caret);
        self.requested = Some((text, caret));
        cx.notify();
    }

    /// The text being edited.
    pub fn text(&self, cx: &gpui::App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// Inserts text at the caret, as typing does.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text: SharedString = text.to_string().into();
        self.state
            .update(cx, |state, cx| state.insert(text, window, cx));
    }

    /// Puts a command's name at the caret, with a space after it, and one
    /// before it when the caret follows a word, then takes the keyboard.
    ///
    /// # Arguments
    ///
    /// * `name` - The command's name.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    pub fn insert_command(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let follows_word = {
            let state = self.state.read(cx);
            let text = state.value();
            text.get(..state.cursor())
                .and_then(|before| before.chars().next_back())
                .is_some_and(|last| !last.is_whitespace() && !matches!(last, '(' | '{' | '['))
        };
        let gap = if follows_word { " " } else { "" };
        self.insert(&format!("{gap}{name} "), window, cx);
        self.focus(window, cx);
    }

    /// Puts the caret in the editor.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Whether text is selected inside the editor.
    pub fn has_selection(&self, cx: &gpui::App) -> bool {
        !self.state.read(cx).selected_range().is_empty()
    }

    fn on_input_event(
        &mut self,
        _state: &Entity<EditorState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { shift: false, .. } => self.submit(window, cx),
            InputEvent::Change => {
                // Typing starts the next walk afresh, from what is typed then.
                self.walk = None;
                self.menu = None;
                cx.emit(PromptEvent::Changed);
                cx.notify();
            }
            InputEvent::Focus => cx.emit(PromptEvent::Focused),
            InputEvent::PressEnter { shift: true, .. } | InputEvent::Blur => {}
        }
    }

    /// Runs the pipeline when nushell says it is complete; otherwise starts
    /// a new line, as `nu` does for an open bracket or quote.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.state.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        let incomplete = self.snapshot.borrow().as_ref().is_some_and(|snapshot| {
            let engine_state = snapshot.engine_state.clone();
            let verdict = NuValidator { engine_state }.validate(&text);
            matches!(verdict, ValidationResult::Incomplete)
        });
        if incomplete {
            self.insert("\n", window, cx);
            return;
        }
        self.walk = None;
        self.draft.clear();
        self.menu = None;
        // Each prompt starts in insert state, as in `nu`.
        if let Some(modal) = self.modal.as_mut()
            && modal.state() != ModalState::Insert
        {
            modal.reset();
            cx.emit(PromptEvent::ModeChanged);
        }
        if !self.in_place {
            self.set_text("", window, cx);
        }
        cx.emit(PromptEvent::Submit(text));
    }

    /// Shows the next older command that starts with what was typed, as
    /// `nu`'s Up does.
    fn history_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.state.read(cx).value().to_string();
        let before = match self.walk {
            Some(position) => position,
            None => {
                self.draft.clone_from(&shown);
                usize::MAX
            }
        };
        let found = {
            let history = self.history.borrow();
            history
                .previous(before, &self.draft, &shown)
                .and_then(|position| Some((position, history.get(position)?.command.clone())))
        };
        if let Some((position, text)) = found {
            self.walk = Some(position);
            self.set_text(&text, window, cx);
        }
    }

    /// Shows the next newer command that starts with what was typed, and
    /// then what was typed.
    fn history_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.walk else {
            return;
        };
        let shown = self.state.read(cx).value().to_string();
        let found = {
            let history = self.history.borrow();
            history
                .next(position, &self.draft, &shown)
                .and_then(|position| Some((position, history.get(position)?.command.clone())))
        };
        match found {
            Some((position, text)) => {
                self.walk = Some(position);
                self.set_text(&text, window, cx);
            }
            None => {
                self.walk = None;
                let draft = std::mem::take(&mut self.draft);
                self.set_text(&draft, window, cx);
            }
        }
    }

    /// Puts the hint, or its first word, after the caret, when the caret is
    /// at the end of the text the hint was worked out for.
    ///
    /// # Returns
    ///
    /// Whether there was a hint to take.
    fn accept_hint(&mut self, whole: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.menu.is_some() {
            return false;
        }
        let (text, caret) = {
            let state = self.state.read(cx);
            (state.value(), state.cursor())
        };
        let piece = match self.hint.borrow().as_ref() {
            Some(hint) if caret == text.len() && hint.line == text.as_ref() => match whole {
                true => hint.text.clone(),
                false => hint
                    .next_token
                    .clone()
                    .unwrap_or_else(|| history::first_token(&hint.text).to_string()),
            },
            Some(_) | None => return false,
        };
        if piece.is_empty() {
            return false;
        }
        self.hint.borrow_mut().take();
        self.insert(&piece, window, cx);
        true
    }

    fn on_move_right(&mut self, _: &MoveRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.accept_hint(true, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_move_end(&mut self, _: &MoveEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.accept_hint(true, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_move_to_end(&mut self, _: &MoveToEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.accept_hint(true, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_move_to_end_of_line(
        &mut self,
        _: &MoveToEndOfLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.accept_hint(true, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_move_to_next_word(
        &mut self,
        _: &MoveToNextWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.accept_hint(false, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.as_mut() {
            menu.selected = menu.selected.checked_sub(1).unwrap_or(menu.items.len() - 1);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let state = self.state.read(cx);
        let text = state.value();
        let before = text.get(..state.cursor()).unwrap_or_default();
        if !before.contains('\n') {
            cx.stop_propagation();
            self.history_previous(window, cx);
        }
    }

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.as_mut() {
            menu.selected = (menu.selected + 1) % menu.items.len();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let state = self.state.read(cx);
        let text = state.value();
        let after = text.get(state.cursor()..).unwrap_or_default();
        if !after.contains('\n') {
            cx.stop_propagation();
            self.history_next(window, cx);
        }
    }

    fn on_tab(&mut self, _: &IndentInline, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        match self.menu.as_mut() {
            Some(menu) => {
                menu.selected = (menu.selected + 1) % menu.items.len();
                cx.notify();
            }
            None => self.complete(window, cx),
        }
    }

    fn on_shift_tab(&mut self, _: &OutdentInline, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.as_mut() {
            cx.stop_propagation();
            menu.selected = menu.selected.checked_sub(1).unwrap_or(menu.items.len() - 1);
            cx.notify();
        }
    }

    fn on_enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            cx.stop_propagation();
            if let Some(item) = menu.items.get(menu.selected) {
                self.apply(item, window, cx);
            }
            cx.notify();
        } else if self.modal_key_outside_insert(KeyCode::Enter, window, cx) {
            // The keymap goes back to insert state even when the line is
            // empty or unfinished and nothing runs, as in `nu`.
            cx.stop_propagation();
        }
    }

    /// Closes the completion menu, or else gives up an edit in place or
    /// clears the prompt, and Signature Help with it. The clear is an edit,
    /// so cmd-z brings the text back.
    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        // In vi and helix Esc leaves insert state, and never clears.
        if self.modal_state().is_some() {
            cx.stop_propagation();
            self.modal_key(KeyCode::Esc, KeyModifiers::NONE, window, cx);
            return;
        }
        if self.menu.take().is_some() {
            cx.stop_propagation();
            cx.notify();
        } else if self.in_place {
            cx.stop_propagation();
            cx.emit(PromptEvent::Cancel);
        } else if !self.state.read(cx).value().is_empty() {
            cx.stop_propagation();
            self.walk = None;
            self.state
                .update(cx, |state, cx| state.replace_all("", window, cx));
            // The replace reports no change of its own.
            cx.emit(PromptEvent::Changed);
        }
    }

    fn on_backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_key_outside_insert(KeyCode::Backspace, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_key_outside_insert(KeyCode::Delete, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Gives the vi or helix keymap a key the editor binds, such as
    /// Backspace, when the keymap is out of insert state and so means
    /// something else by it.
    fn modal_key_outside_insert(
        &mut self,
        code: KeyCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.modal_state()
            .is_some_and(|state| state != ModalState::Insert)
            && self.modal_key(code, KeyModifiers::NONE, window, cx)
    }

    /// Gives the vi or helix keymap the keys no binding took: letters in
    /// normal state, and chords such as ctrl-w.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // GPUI still hands the first key listener a key an interceptor
        // stopped, and the keymap has read this one already.
        if std::mem::take(&mut self.intercepted) {
            return;
        }
        let Some(state) = self.modal_state() else {
            return;
        };
        // In insert state a key that types text is typed, even with alt or
        // ctrl held: option-s's `ß` on a Mac, or AltGr's `@`, which reedline
        // would read as a command.
        let types_text = event
            .keystroke
            .key_char
            .as_deref()
            .is_some_and(|typed| !typed.is_empty() && !typed.chars().any(char::is_control));
        if state == ModalState::Insert && types_text {
            return;
        }
        let Some((code, modifiers)) = modal::reedline_key(&event.keystroke) else {
            return;
        };
        if self.modal_key(code, modifiers, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Gives the keymap a key the config binds, before jake's and the text
    /// field's own keys see it, while the editor has the keyboard. jake's
    /// shortcuts, such as ctrl-l, stay jake's, and so does a key typed
    /// while an input method composes text. Esc with a menu open only
    /// closes the menu.
    fn intercept(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.intercepted = false;
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let key = modal::reedline_key(&event.keystroke);
        // Esc closes an open menu and does nothing else, whatever the
        // keymap binds it to, so a binding such as `edit: clear` can neither
        // keep the menu open nor clear the line under it.
        if focused && self.menu.is_some() && key == Some((KeyCode::Esc, KeyModifiers::NONE)) {
            self.menu = None;
            self.intercepted = true;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if focused
            && let Some(held) = &mut self.held
            && !jakes_shortcut(event, cx)
        {
            held.push(event.keystroke.clone());
            self.intercepted = true;
            cx.stop_propagation();
            return;
        }
        let Some((code, modifiers)) = key else {
            return;
        };
        if !focused
            || !self
                .modal
                .as_ref()
                .is_some_and(|modal| modal.configured(code, modifiers))
            || jakes_shortcut(event, cx)
        {
            return;
        }
        let composing = self.state.update(cx, |state, cx| {
            state.marked_text_range(window, cx).is_some()
        });
        if !composing && self.modal_key(code, modifiers, window, cx) {
            self.intercepted = true;
            cx.stop_propagation();
        }
    }

    /// Reads a key with the keymap and does what it says.
    ///
    /// # Returns
    ///
    /// Whether the keymap took the key, so nothing else should act on it.
    fn modal_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .modal
            .as_ref()
            .is_some_and(|modal| modal.wants(code, modifiers))
        {
            return false;
        }
        let before = {
            let state = self.state.read(cx);
            let selected = state.selected_range();
            modal::Buffer {
                text: state.value().to_string(),
                caret: state.cursor(),
                selection: (!selected.is_empty()).then_some(selected),
            }
        };
        let context = modal::Context {
            menu_open: self.menu.is_some(),
            hint: self.hint.borrow().is_some(),
        };
        let Some(modal) = self.modal.as_mut() else {
            return false;
        };
        let state_before = modal.state();
        let outcome = modal.key(code, modifiers, &before, context);
        let state_after = modal.state();
        if !outcome.consumed {
            return false;
        }
        let changed = outcome.buffer.is_some();
        if let Some(after) = outcome.buffer {
            self.show_modal_buffer(&before, &after, window, cx);
        }
        if changed && !outcome.requests.is_empty() {
            // A change of text closes the completion menu once the editor
            // hears of it, after this key; a menu the key opens comes later.
            let requests = outcome.requests;
            cx.defer_in(window, move |this, window, cx| {
                for request in requests {
                    this.modal_request(request, window, cx);
                }
                cx.notify();
            });
        } else {
            for request in outcome.requests {
                self.modal_request(request, window, cx);
            }
        }
        // A command brought back from history leaves the caret past its
        // end, where normal state can't rest it.
        if state_after == ModalState::Normal {
            self.state.update(cx, |state, cx| {
                if state.selected_range().is_empty() {
                    let caret = modal::resting_caret(&state.value(), state.cursor());
                    state.set_selected_range(caret..caret, cx);
                }
            });
        }
        if state_before != state_after {
            cx.emit(PromptEvent::ModeChanged);
        }
        cx.notify();
        true
    }

    /// Puts what the keymap left into the editor. A change of text is one
    /// edit over just the bytes that differ, so cmd-z and `u` take it back
    /// as typing would be.
    fn show_modal_buffer(
        &mut self,
        before: &modal::Buffer,
        after: &modal::Buffer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = changed_bytes(&before.text, &after.text);
        self.state.update(cx, |state, cx| {
            if let Some((range, replacement)) = changed {
                state.set_selected_range(range, cx);
                state.replace(replacement.to_string(), window, cx);
            }
            match &after.selection {
                // The editor's caret is an end of the selection; vi's sits on
                // its first or last character.
                Some(selection) => state.set_selected_range_with_direction(
                    selection.clone(),
                    after.caret == selection.start,
                    cx,
                ),
                None => state.set_selected_range(after.caret..after.caret, cx),
            }
        });
    }

    /// Does what the keymap asks of the editor beyond its text.
    fn modal_request(
        &mut self,
        request: modal::Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            modal::Request::Submit => self.submit(window, cx),
            modal::Request::Escape => self.menu = None,
            modal::Request::Undo => self.undo_or_redo(&Undo, window, cx),
            modal::Request::Redo => self.undo_or_redo(&Redo, window, cx),
            modal::Request::HistoryPrevious => self.history_previous(window, cx),
            modal::Request::HistoryNext => self.history_next(window, cx),
            modal::Request::Complete => self.complete(window, cx),
            modal::Request::MenuNext => {
                if let Some(menu) = self.menu.as_mut() {
                    menu.selected = (menu.selected + 1) % menu.items.len();
                }
            }
            modal::Request::MenuPrevious => {
                if let Some(menu) = self.menu.as_mut() {
                    menu.selected = menu.selected.checked_sub(1).unwrap_or(menu.items.len() - 1);
                }
            }
            modal::Request::MenuAccept => {
                if let Some(menu) = self.menu.take()
                    && let Some(item) = menu.items.get(menu.selected)
                {
                    self.apply(item, window, cx);
                }
            }
            modal::Request::AcceptHint { whole } => {
                self.accept_hint(whole, window, cx);
            }
            modal::Request::HostCommand(command) => {
                let state = self.state.read(cx);
                let commandline = Commandline {
                    text: state.value().to_string(),
                    caret: state.cursor(),
                    accept: false,
                };
                self.held.get_or_insert_default();
                cx.emit(PromptEvent::HostCommand {
                    command,
                    commandline,
                });
            }
            modal::Request::SourceMenu { name, text, caret } => {
                self.complete_from_source(&name, text, caret, window, cx);
            }
            modal::Request::SearchHistory => window.dispatch_action(Box::new(SearchHistory), cx),
            modal::Request::SearchCommands => {
                window.dispatch_action(Box::new(SearchCommands), cx);
            }
            modal::Request::ClearTranscript => {
                window.dispatch_action(Box::new(ClearTranscript), cx);
            }
        }
    }

    /// Undoes or redoes with the editor's own history, at once rather than
    /// after the key being read, and leaves the caret where vi does: where
    /// the text changed. The editor's own selection afterwards can be a
    /// character off, so the caret comes from comparing the texts.
    fn undo_or_redo(
        &mut self,
        action: &dyn gpui::Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (focus, before) = {
            let state = self.state.read(cx);
            (state.focus_handle(cx), state.value())
        };
        focus.dispatch_action(action, window, cx);
        self.state.update(cx, |state, cx| {
            let caret = changed_bytes(&before, &state.value())
                .map_or(state.cursor(), |(changed, _)| changed.start);
            state.set_selected_range(caret..caret, cx);
        });
    }

    /// Asks nushell for completions at the caret, off the UI thread.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let state = self.state.read(cx);
        let text = state.value().to_string();
        let cursor = state.cursor();
        let columns = cx.global::<Look>().column_completion;
        self.probing.store(true, Ordering::Relaxed);
        self.probing = Arc::new(AtomicBool::new(false));
        let probing = self.probing.clone();
        let fetch = cx.background_spawn(async move {
            let mut items = match columns {
                true => crate::completion::complete(&snapshot, &text, cursor, probing),
                false => Vec::new(),
            };
            let nushell = CompletionEngine::new(&snapshot.engine_state, &snapshot.stack)
                .fetch_completions_at(&text, cursor)
                .into_iter()
                .map(|semantic| semantic.suggestion);
            // Columns come first; nushell's items join them when they
            // replace the same word, so the menu still shares one prefix.
            let span = items.first().map(|item| item.span);
            let nushell: Vec<Suggestion> = nushell
                .filter(|item| span.is_none_or(|span| item.span == span))
                .filter(|item| !items.iter().any(|column| column.value == item.value))
                .collect();
            items.extend(nushell);
            items
        });
        self.completing = Some(cx.spawn_in(window, async move |this, cx| {
            let items = fetch.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_completions(items, window, cx)
            });
        }));
    }

    /// Runs the `source` of the config's menu `name` off the UI thread and
    /// shows what it gives in the completion menu, unless the text changes
    /// first.
    ///
    /// # Arguments
    ///
    /// * `seen`, `caret` - The line and caret the source reads: as the key's
    ///   events before the menu left them. The editor holds what all of
    ///   them left.
    fn complete_from_source(
        &mut self,
        name: &str,
        seen: String,
        caret: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let config = snapshot.stack.get_config(&snapshot.engine_state);
        let menu = match source_menu::SourceMenu::find(&config, name) {
            Ok(Some(menu)) => menu,
            Ok(None) => return,
            Err(err) => {
                log::error!("$env.config.menus: {name}: {err}");
                return;
            }
        };
        let now = self.state.read(cx).value().to_string();
        let carried_to = now.clone();
        let quick = menu.quick();
        let fetch = cx.background_spawn(async move {
            let items = menu.suggestions(&snapshot, &seen, caret);
            source_menu::carry(items, &seen, caret, &carried_to)
        });
        self.completing = Some(cx.spawn_in(window, async move |this, cx| {
            let items = fetch.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Typing since leaves each item's span on another line.
                if this.state.read(cx).value() != now.as_str() {
                    return;
                }
                match quick {
                    true => this.show_completions(items, window, cx),
                    false => this.show_menu(items, cx),
                }
            });
        }));
    }

    /// Opens the completion menu on `items` as they are, even just one, as
    /// nushell's list and description menus do.
    fn show_menu(&mut self, items: Vec<Suggestion>, cx: &mut Context<Self>) {
        if !items.is_empty() {
            self.menu = Some(CompletionMenu { items, selected: 0 });
        }
        cx.notify();
    }

    fn show_completions(
        &mut self,
        mut items: Vec<Suggestion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match items.len() {
            0 => {}
            1 => self.apply(&items[0], window, cx),
            _ => {
                let text = self.state.read(cx).value().to_string();
                if let Some(prefix) = common_prefix(&items, &text) {
                    let span = items[0].span;
                    let end = span.start + prefix.len();
                    let new_text = format!("{}{prefix}{}", &text[..span.start], &text[span.end..]);
                    self.set_text(&new_text, window, cx);
                    self.state
                        .update(cx, |state, cx| state.set_selected_range(end..end, cx));
                    for item in &mut items {
                        item.span.end = end;
                    }
                }
                self.menu = Some(CompletionMenu { items, selected: 0 });
            }
        }
        cx.notify();
    }

    /// Replaces the suggestion's span with its value. A caret past the span,
    /// where a key's edits after its menu left it, stays after the text that
    /// follows the span; otherwise it goes after the value.
    fn apply(&mut self, item: &Suggestion, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let (text, cursor) = (state.value().to_string(), state.cursor());
        let start = item.span.start.min(text.len());
        let end = item.span.end.clamp(start, text.len());
        let space = if item.append_whitespace { " " } else { "" };
        let new_text = format!("{}{}{space}{}", &text[..start], item.value, &text[end..]);
        let inserted = item.value.len() + space.len();
        let caret = match cursor > end {
            true => cursor - (end - start) + inserted,
            false => start + inserted,
        };
        self.set_text(&new_text, window, cx);
        self.state
            .update(cx, |state, cx| state.set_selected_range(caret..caret, cx));
    }

    fn render_menu(
        &self,
        menu: &CompletionMenu,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let first = menu.selected.saturating_sub(MENU_ROWS - 1);
        let rows = menu
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(MENU_ROWS)
            .map(|(index, item)| {
                let selected = index == menu.selected;
                div()
                    .id(index)
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .h(look.line_height() + px(6.))
                    .rounded(px(4.))
                    .when(selected, |this| this.bg(palette.accent_soft))
                    .cursor_pointer()
                    .child(
                        div()
                            .mono_text(look)
                            .text_color(palette.ink)
                            .whitespace_nowrap()
                            .child(item.display_value().to_string()),
                    )
                    .when_some(item.description.clone(), |this, description| {
                        this.child(
                            div()
                                .text_color(palette.muted)
                                .text_size(look.font_size * 0.85)
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(description.lines().next().unwrap_or("").to_string()),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if let Some(menu) = this.menu.take()
                                && let Some(item) = menu.items.get(index)
                            {
                                this.apply(item, window, cx);
                            }
                            cx.notify();
                        }),
                    )
            });
        div()
            .occlude()
            .min_w(px(280.))
            .max_w(px(720.))
            .p_1()
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .rounded(px(8.))
            .shadow_lg()
            .flex()
            .flex_col()
            .children(rows)
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.faint)
                    .child(format!(
                        "{} of {} \u{00b7} Tab next \u{00b7} Enter accept \u{00b7} Esc close",
                        menu.selected + 1,
                        menu.items.len()
                    )),
            )
            .into_any_element()
    }
}

/// Draws `popup` over the rest of the window, above the editor this is laid
/// over, or under it where there is more room there. An editor scrolled out
/// of sight shows none.
fn floating(popup: AnyElement) -> impl IntoElement {
    canvas(
        // Runs once the editor's place in the window is known, in the part
        // of a frame where drawing can be put off until everything else is
        // drawn. Nothing clips what is drawn then.
        |editor, window, cx| {
            if !window.content_mask().bounds.intersects(&editor) {
                return;
            }
            let mut popup = anchored()
                .anchor(Anchor::BottomLeft)
                .attach(editor, Anchor::TopLeft)
                .offset(point(px(0.), px(-4.)))
                .child(popup)
                .into_any_element();
            let room = size(
                AvailableSpace::Definite(window.viewport_size().width),
                AvailableSpace::MinContent,
            );
            popup.layout_as_root(room, window, cx);
            window.defer_draw(popup, window.element_offset(), 1, None);
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Whether jake binds `event`'s key to one of its own actions where it was
/// pressed, such as ctrl-l to clear the Transcript.
fn jakes_shortcut(event: &KeystrokeEvent, cx: &gpui::App) -> bool {
    let keymap = cx.key_bindings();
    let (bindings, _) = keymap
        .borrow()
        .bindings_for_input(std::slice::from_ref(&event.keystroke), &event.context_stack);
    bindings
        .iter()
        .any(|binding| binding.action().name().starts_with("jake::"))
}

/// The bytes of `before` that `after` replaces, and what replaces them,
/// found by trimming what the two share at each end.
///
/// Where the texts alone can't say, as when `open ` comes back before
/// `orders`, the change is put as far left as it can go, where vi puts
/// the caret.
///
/// # Returns
///
/// `None` when the texts are the same.
fn changed_bytes<'a>(before: &str, after: &'a str) -> Option<(Range<usize>, &'a str)> {
    if before == after {
        return None;
    }
    // Compared by character, so neither end splits one. The end goes
    // first, so what both ends could claim counts as shared at the end.
    let shared = |was: char, now: char| (was == now).then_some(was.len_utf8());
    let suffix: usize = before
        .chars()
        .rev()
        .zip(after.chars().rev())
        .map_while(|(was, now)| shared(was, now))
        .sum();
    let (before_rest, after_rest) = (
        &before[..before.len() - suffix],
        &after[..after.len() - suffix],
    );
    let prefix: usize = before_rest
        .chars()
        .zip(after_rest.chars())
        .map_while(|(was, now)| shared(was, now))
        .sum();
    Some((prefix..before_rest.len(), &after_rest[prefix..]))
}

/// The longest text every suggestion starts with, when it is longer than
/// what is already typed in their shared span.
fn common_prefix(items: &[Suggestion], text: &str) -> Option<String> {
    let first = items.first()?;
    if items.iter().any(|item| item.span != first.span) {
        return None;
    }
    let typed = text.get(first.span.start..first.span.end)?;
    let mut prefix = first.value.as_str();
    for item in &items[1..] {
        let shared = prefix
            .char_indices()
            .zip(item.value.chars())
            .find(|((_, a), b)| a != b)
            .map_or(prefix.len().min(item.value.len()), |((index, _), _)| index);
        prefix = &prefix[..shared];
    }
    (prefix.len() > typed.len() && prefix.starts_with(typed)).then(|| prefix.to_string())
}

impl Render for PromptEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((text, caret)) = self.requested.take() {
            self.set_text(&text, window, cx);
            self.state
                .update(cx, |state, cx| state.set_selected_range(caret..caret, cx));
            self.focus(window, cx);
        }
        // Deferred, so each key goes through the keymap and the text field
        // as if typed now. A key that asks for another host command holds
        // the ones after it again.
        if std::mem::take(&mut self.releasing)
            && let Some(keys) = self.held.take()
            && !keys.is_empty()
        {
            window.defer(cx, move |window, cx| {
                for key in keys {
                    window.dispatch_keystroke(key, cx);
                }
            });
        }
        self.menu_open.set(self.menu.is_some());
        let look = cx.global::<Look>().clone();
        let lines = (self.state.read(cx).value().matches('\n').count() + 1).min(MAX_LINES);
        let editor = Editor::new(&self.state).appearance(false);
        let editor = if self.in_place {
            // Its text stands where the Entry's source stood, line for line.
            editor
                .xsmall()
                .line_height(look.line_height())
                .h(look.line_height() * lines as f32)
        } else {
            editor.h(look.line_height() * lines as f32 + px(4.))
        };
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let popup = match &self.menu {
            Some(menu) => Some(self.render_menu(menu, &look, cx)),
            None if focused => self.render_help(&look, cx),
            None => None,
        };
        div()
            .id("prompt-editor")
            .relative()
            .flex_1()
            .min_w_0()
            .when(self.in_place, |this| this.ml(px(-TEXT_INSET)))
            .capture_action(cx.listener(Self::on_move_up))
            .capture_action(cx.listener(Self::on_move_down))
            .capture_action(cx.listener(Self::on_move_right))
            .capture_action(cx.listener(Self::on_move_end))
            .capture_action(cx.listener(Self::on_move_to_end))
            .capture_action(cx.listener(Self::on_move_to_end_of_line))
            .capture_action(cx.listener(Self::on_move_to_next_word))
            .capture_action(cx.listener(Self::on_tab))
            .capture_action(cx.listener(Self::on_shift_tab))
            .capture_action(cx.listener(Self::on_enter))
            .capture_action(cx.listener(Self::on_escape))
            .capture_action(cx.listener(Self::on_backspace))
            .capture_action(cx.listener(Self::on_delete))
            .capture_key_down(cx.listener(Self::on_key_down))
            .capture_any_mouse_down(cx.listener(Self::on_scrub_down))
            .child(editor)
            .children(self.render_scrub(window, cx))
            .children(popup.map(floating))
    }
}

impl PromptEditor {
    /// The popup by the editor: the parse error, then Signature Help.
    fn render_help(&self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let help = self.help.as_ref()?;
        let palette = &look.palette;
        let problem = help.problem.as_ref().map(|problem| {
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(palette.danger)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Error"),
                )
                .child(div().text_color(palette.ink).child(problem.message.clone()))
        });
        let signature = help
            .signature
            .as_ref()
            .map(|signature| self.render_signature(signature, look, cx));
        Some(
            div()
                .occlude()
                .max_w(px(720.))
                .px_3()
                .py_2()
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .rounded(px(8.))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap_1()
                .font_family(look.ui_font.clone())
                .text_size(look.font_size * 0.86)
                .children(problem)
                .children(signature)
                .into_any_element(),
        )
    }

    /// A command's signature with the parameter being typed marked, what it
    /// does, and its examples, which a click puts in the editor.
    fn render_signature(
        &self,
        signature: &SignatureHelp,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let name = signature.parts.first().cloned().unwrap_or_default();
        let open = self.examples_for.as_deref() == Some(name.as_str());
        let parts = signature.parts.iter().enumerate().map(|(index, part)| {
            let active = signature.active == Some(index);
            div()
                .when(active, |this| {
                    this.text_color(palette.accent)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(part.clone())
        });
        let examples = open.then(|| {
            signature
                .examples
                .iter()
                .enumerate()
                .map(|(index, example)| {
                    let source = example.source.clone();
                    div()
                        .id(("example", index))
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|this| this.bg(palette.band))
                        .child(
                            div()
                                .text_size(look.font_size * 0.78)
                                .text_color(palette.muted)
                                .child(example.description.clone()),
                        )
                        .child(
                            div()
                                .mono_text(look)
                                .text_color(palette.ink)
                                .child(example.source.clone()),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.examples_for = None;
                                this.set_text(&source, window, cx);
                            }),
                        )
                })
                .collect::<Vec<_>>()
        });
        let toggle = (!signature.examples.is_empty()).then(|| {
            let label = if open {
                "Hide examples".to_string()
            } else {
                format!("Examples ({})", signature.examples.len())
            };
            div()
                .id("examples-toggle")
                .flex_shrink_0()
                .cursor_pointer()
                .text_color(palette.accent)
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.examples_for = if open { None } else { Some(name.clone()) };
                        cx.notify();
                    }),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(look.cell_width)
                    .mono_text(look)
                    .text_color(palette.ink)
                    .children(parts),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(palette.muted)
                            .child(signature.description.clone()),
                    )
                    .children(toggle),
            )
            .children(signature.parameter.clone().map(|parameter| {
                div()
                    .mono_text(look)
                    .text_size(look.font_size * 0.8)
                    .text_color(palette.faint)
                    .child(parameter)
            }))
            .when_some(examples, |this, examples| {
                this.child(div().flex().flex_col().children(examples))
            })
            .into_any_element()
    }
}

/// A pipeline's text as nushell highlights it, as styled lines.
pub(super) fn highlight_lines(snapshot: &Snapshot, source: &str) -> Vec<Line> {
    // The cursor only picks a bracket pair to mark; one past the end marks
    // none, which suits text that is not being edited.
    let styled = NuHighlighter::new(snapshot.engine_state.clone(), snapshot.stack.clone())
        .highlight(source, source.len() + 1);
    let mut lines: Vec<Line> = vec![Vec::new()];
    for (style, piece) in styled.buffer {
        let style = TextStyle::from_nu(&style);
        for (index, part) in piece.split('\n').enumerate() {
            if index > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty()
                && let Some(line) = lines.last_mut()
            {
                line.push(Span {
                    text: part.to_string().into(),
                    style,
                });
            }
        }
    }
    lines
}

/// Highlights the editor as nushell highlights its command line, with the
/// parse error underlined.
struct NuSyntax {
    snapshot: Rc<RefCell<Option<Snapshot>>>,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    /// The bytes the parse error covers, which the editor sets.
    problem: Rc<RefCell<Option<Range<usize>>>>,
    /// The color of the underline.
    danger: Hsla,
}

impl InputHighlighter for NuSyntax {
    fn language(&self) -> SharedString {
        "nu".into()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.runs.clear();
        if text.len() > MAX_HIGHLIGHT_BYTES {
            return;
        }
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let Some(look) = cx.try_global::<Look>() else {
            return;
        };
        self.danger = look.palette.danger;
        let line = text.to_string();
        let styled =
            NuHighlighter::new(snapshot.engine_state, snapshot.stack).highlight(&line, line.len());
        let mut offset = 0;
        for (style, piece) in styled.buffer {
            let end = offset + piece.len();
            let style = TextStyle::from_nu(&style);
            if style != TextStyle::default() {
                self.runs
                    .push((offset..end, look.palette.highlight(&style)));
            }
            offset = end;
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let pieces = cover(&self.runs, range);
        match self.problem.borrow().as_ref() {
            Some(problem) => underline(
                pieces,
                problem,
                UnderlineStyle {
                    thickness: px(1.5),
                    color: Some(self.danger),
                    wavy: true,
                },
            ),
            None => pieces,
        }
    }

    fn fold_ranges(&self, _text: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

/// The runs that fall in `range`, clipped to it, with unstyled runs filling
/// the gaps so the result covers `range` exactly.
fn cover(
    runs: &[(Range<usize>, HighlightStyle)],
    range: &Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::new();
    let mut position = range.start;
    for (run, style) in runs {
        if run.end <= range.start {
            continue;
        }
        if run.start >= range.end {
            break;
        }
        let start = run.start.max(range.start);
        let end = run.end.min(range.end);
        if start > position {
            out.push((position..start, HighlightStyle::default()));
        }
        out.push((start..end, *style));
        position = end;
    }
    if position < range.end {
        out.push((position..range.end, HighlightStyle::default()));
    }
    out
}

/// `pieces` with the part inside `problem` underlined, split where
/// `problem` starts and ends.
fn underline(
    pieces: Vec<(Range<usize>, HighlightStyle)>,
    problem: &Range<usize>,
    line: UnderlineStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::with_capacity(pieces.len() + 2);
    for (range, style) in pieces {
        let start = problem.start.clamp(range.start, range.end);
        let end = problem.end.clamp(range.start, range.end);
        for (part, inside) in [
            (range.start..start, false),
            (start..end, true),
            (end..range.end, false),
        ] {
            if part.is_empty() {
                continue;
            }
            let mut style = style;
            if inside {
                style.underline = Some(line);
            }
            out.push((part, style));
        }
    }
    out
}

/// Hints the rest of a command as `nu` does: from history, or from the
/// config's `hinter.closure` when it sets one. Off when `show_hints` is.
struct Hints {
    history: Rc<RefCell<History>>,
    snapshot: Rc<RefCell<Option<Snapshot>>>,
    /// Where the hint given goes, for the editor to accept.
    shown: Rc<RefCell<Option<Hint>>>,
    menu_open: Rc<Cell<bool>>,
}

impl CompletionProvider for Hints {
    fn completions(
        &self,
        _text: &Rope,
        _offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        Task::ready(Ok(CompletionResponse::Array(Vec::new())))
    }

    fn inline_completion(
        &self,
        rope: &Rope,
        offset: usize,
        _trigger: InlineCompletionContext,
        _window: &mut Window,
        cx: &mut gpui::App,
    ) -> Task<anyhow::Result<InlineCompletionResponse>> {
        self.shown.borrow_mut().take();
        let line = rope.to_string();
        let snapshot = self.snapshot.borrow().clone();
        let Some(snapshot) = snapshot.filter(|_| offset == line.len() && !self.menu_open.get())
        else {
            return Task::ready(Ok(inline_response(None)));
        };
        let config = snapshot.engine_state.get_config().clone();
        if !config.show_hints || line.is_empty() {
            return Task::ready(Ok(inline_response(None)));
        }
        let cwd = snapshot
            .engine_state
            .cwd(Some(&snapshot.stack))
            .map(|cwd| cwd.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(closure) = config.hinter.closure.clone() else {
            let hint = self
                .history
                .borrow()
                .hint(&line, (!cwd.is_empty()).then_some(cwd.as_str()))
                .map(|text| Hint {
                    line: line.clone(),
                    text: text.to_string(),
                    next_token: None,
                });
            let text = hint.as_ref().map(|hint| hint.text.clone());
            *self.shown.borrow_mut() = hint;
            return Task::ready(Ok(inline_response(text)));
        };
        // A closure may take a while, so it runs off the UI thread.
        let shown = self.shown.clone();
        let asked = line.clone();
        let hinting =
            cx.background_spawn(async move { closure_hint(&snapshot, &closure, &asked, &cwd) });
        cx.spawn(async move |_| {
            let hint = hinting.await.map(|(text, next_token)| Hint {
                line,
                text,
                next_token,
            });
            let text = hint.as_ref().map(|hint| hint.text.clone());
            *shown.borrow_mut() = hint;
            Ok(inline_response(text))
        })
    }

    fn inline_completion_debounce(&self) -> Duration {
        // `nu` hints on every keystroke.
        Duration::ZERO
    }

    fn is_completion_trigger(&self, _offset: usize, _new_text: &str, _cx: &mut gpui::App) -> bool {
        false
    }
}

/// A hint as the editor takes one.
fn inline_response(text: Option<String>) -> InlineCompletionResponse {
    InlineCompletionResponse::Array(
        text.filter(|text| !text.is_empty())
            .map(|insert_text| InlineCompletionItem {
                insert_text,
                filter_text: None,
                range: None,
                command: None,
                insert_text_format: None,
            })
            .into_iter()
            .collect(),
    )
}

/// Runs the config's `hinter.closure` for `line`, as `nu` does: it gets a
/// record of the line, the caret and the directory, and returns the hint as
/// a string, or a record of `hint` and the `next_token` one word takes.
///
/// # Returns
///
/// The hint and its next token, or `None` when the closure gives none or
/// fails, which is logged.
fn closure_hint(
    snapshot: &Snapshot,
    closure: &Closure,
    line: &str,
    cwd: &str,
) -> Option<(String, Option<String>)> {
    let span = nu_protocol::Span::unknown();
    let context = Value::record(
        record! {
            "line" => Value::string(line, span),
            "pos" => Value::int(i64::try_from(line.len()).unwrap_or(i64::MAX), span),
            "cwd" => Value::string(cwd, span),
        },
        span,
    );
    let stack = Stack::with_parent(snapshot.stack.clone())
        .suppress_output()
        .suppress_stdin();
    // jake's `print` would add what the closure prints to the Transcript.
    let result = crate::engine::muted(|| {
        ClosureEvalOnce::try_new(&snapshot.engine_state, &stack, closure.clone(), span)
            .and_then(|eval| eval.add_arg(context))
            .and_then(|eval| eval.run_with_input(PipelineData::empty()))
            .and_then(|data| data.into_value(span))
    });
    match result {
        Ok(Value::String { val, .. }) => Some((val, None)),
        Ok(Value::Record { val, .. }) => {
            let text = |name: &str| val.get(name).and_then(|value| value.as_str().ok());
            match text("hint") {
                Some(hint) => Some((hint.to_string(), text("next_token").map(str::to_string))),
                None => {
                    log::error!("hinter closure: a record it returns needs a `hint` string");
                    None
                }
            }
        }
        Ok(Value::Nothing { .. }) => None,
        Ok(other) => {
            log::error!("hinter closure: can't hint with a {}", other.get_type());
            None
        }
        Err(err) => {
            log::error!("hinter closure failed: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_source_is_split_into_lines_without_bracket_marks() {
        let engine_state = nu_cmd_lang::create_default_context();
        let snapshot = Snapshot {
            engine_state: std::sync::Arc::new(nu_command::add_shell_command_context(engine_state)),
            stack: std::sync::Arc::new(nu_protocol::engine::Stack::new()),
        };

        let lines = highlight_lines(&snapshot, "1\n| append [2 3]");

        assert_eq!(crate::model::plain_text(&lines), "1\n| append [2 3]");
        assert!(lines.iter().flatten().all(|span| !span.style.underline));
    }

    /// The closure `source` makes, in the Session it was made in.
    fn closure(source: &str) -> (Snapshot, Closure) {
        let (snapshot, _) =
            crate::engine::test_snapshots_after(&[&format!("let hinter = {source}")]);
        let value = crate::copy::eval_value(
            &snapshot,
            Value::nothing(nu_protocol::Span::unknown()),
            "$hinter",
        )
        .expect("the variable holds the closure");
        let closure = value.as_closure().expect("a closure").clone();
        (snapshot, closure)
    }

    #[test]
    fn a_hinter_closure_gets_the_line_caret_and_directory() {
        let (snapshot, hinter) = closure("{|ctx| $\"($ctx.pos) in ($ctx.cwd)\" }");

        let hint = closure_hint(&snapshot, &hinter, "ls ", "/tmp");

        assert_eq!(hint, Some(("3 in /tmp".to_string(), None)));
    }

    #[test]
    fn a_hinter_closure_can_name_the_next_token() {
        let (snapshot, hinter) = closure("{|ctx| {hint: 'a/b c', next_token: 'a/'} }");

        let hint = closure_hint(&snapshot, &hinter, "x", "");

        assert_eq!(hint, Some(("a/b c".to_string(), Some("a/".to_string()))));
    }

    #[test]
    fn a_hinter_closure_that_returns_nothing_or_fails_hints_nothing() {
        let (snapshot, nothing) = closure("{|ctx| null }");
        let (failing_snapshot, failing) = closure("{|ctx| error make {msg: 'no'} }");

        assert_eq!(closure_hint(&snapshot, &nothing, "x", ""), None);
        assert_eq!(closure_hint(&failing_snapshot, &failing, "x", ""), None);
    }

    fn suggestion(value: &str, start: usize, end: usize) -> Suggestion {
        Suggestion {
            value: value.to_string(),
            span: reedline::Span { start, end },
            ..Suggestion::default()
        }
    }

    #[test]
    fn changed_bytes_trims_what_both_ends_share() {
        assert_eq!(changed_bytes("ls", "ls"), None);
        assert_eq!(
            changed_bytes("open a | first", "open b | first"),
            Some((5..6, "b"))
        );
        assert_eq!(changed_bytes("aaa", "aa"), Some((0..1, "")));
        assert_eq!(
            changed_bytes("orders.nuon", "open orders.nuon"),
            Some((0..0, "open "))
        );
        assert_eq!(changed_bytes("é x", "é y"), Some((3..4, "y")));
    }

    #[test]
    fn common_prefix_extends_what_was_typed() {
        let items = vec![
            suggestion("src/main.rs", 3, 6),
            suggestion("src/model.rs", 3, 6),
        ];

        assert_eq!(common_prefix(&items, "ls src"), Some("src/m".to_string()));
    }

    #[test]
    fn no_prefix_when_nothing_is_gained() {
        let items = vec![suggestion("abc", 0, 1), suggestion("axe", 0, 1)];

        assert_eq!(common_prefix(&items, "a"), None);
    }

    #[test]
    fn underline_splits_pieces_at_the_problem() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let line = UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: true,
        };
        let pieces = vec![(0..4, HighlightStyle::default()), (4..10, bold)];

        let marked = underline(pieces, &(2..6), line);

        let ranges: Vec<_> = marked
            .iter()
            .map(|(range, style)| (range.clone(), style.underline.is_some()))
            .collect();
        assert_eq!(
            ranges,
            vec![(0..2, false), (2..4, true), (4..6, true), (6..10, false)]
        );
        assert_eq!(marked[2].1.font_weight, Some(FontWeight::BOLD));
    }

    #[test]
    fn cover_fills_gaps_and_clips() {
        let bold = HighlightStyle {
            font_weight: Some(gpui::FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let runs = vec![(2..4, bold), (6..10, bold)];

        let covered = cover(&runs, &(3..8));

        let ranges: Vec<Range<usize>> = covered.iter().map(|(range, _)| range.clone()).collect();
        assert_eq!(ranges, vec![3..4, 4..6, 6..8]);
        assert_eq!(covered[1].1, HighlightStyle::default());
    }
}
