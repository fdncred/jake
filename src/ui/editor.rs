//! The prompt editor: a multi-line code editor that highlights as nushell
//! does, walks history with the arrows, completes with Tab, and submits with
//! Enter once the pipeline is complete.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::base::input::{
    EditorState, Enter, Escape, FoldRange, HighlightStyleResolver, IndentInline, InputEdit,
    InputEvent, InputHighlighter, MoveDown, MoveUp, OutdentInline, Rope,
};
use gpui::component::Sizable as _;
use gpui::component::input::Editor;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, AvailableSpace, Context, Empty, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Render, SharedString, Styled, Subscription, Task, UnderlineStyle,
    Window, anchored, canvas, div, point, px, size,
};
use nu_cli::{CompletionEngine, NuHighlighter, NuValidator};
use reedline::{Highlighter as _, Suggestion, ValidationResult, Validator as _};

mod scrub;

use super::{Look, MonoText as _};
use crate::engine::Snapshot;
use crate::help::{Help, SignatureHelp};
use crate::model::{Line, Span, TextStyle};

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
}

/// The open completion menu.
#[derive(Clone, Debug)]
struct CompletionMenu {
    items: Vec<Suggestion>,
    selected: usize,
}

/// The prompt editor.
pub struct PromptEditor {
    state: Entity<EditorState>,
    snapshot: Rc<RefCell<Option<Snapshot>>>,
    history: Vec<String>,
    /// While walking history, the entry shown.
    walk: Option<usize>,
    /// What was typed before walking history began.
    draft: String,
    menu: Option<CompletionMenu>,
    completing: Option<Task<()>>,
    /// Set to stop the Probe the last completion started for columns.
    probing: Arc<AtomicBool>,
    /// The literal being scrubbed, while alt-dragging one.
    scrub: Option<scrub::Scrub>,
    /// Text asked for where no window was at hand, put in at the next draw.
    requested: Option<String>,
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
            state
        });
        let subscriptions = vec![
            cx.subscribe_in(&state, window, Self::on_input_event),
            // Typing and moving the caret both notify the state.
            cx.observe(&state, |this, _, cx| this.update_help(cx)),
        ];
        Self {
            state,
            snapshot,
            history: Vec::new(),
            walk: None,
            draft: String::new(),
            menu: None,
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
        // text still scrolls to follow the caret.
        editor.state.update(cx, |state, _| {
            state.set_scrollbar_renderer(Some(Rc::new(|_, _, _| Empty.into_any_element())));
        });
        editor.set_snapshot(snapshot, cx);
        editor.set_text(source, window, cx);
        editor
    }

    /// Gives the editor the session it highlights and completes against.
    pub fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        *self.snapshot.borrow_mut() = Some(snapshot);
        // A new definition can change what the text means.
        self.helped = None;
        self.rehighlight(cx);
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

    /// Adds a pipeline that ran to the end of history, unless it repeats
    /// the last one.
    ///
    /// # Arguments
    ///
    /// * `source` - The pipeline.
    pub fn push_history(&mut self, source: &str) {
        remember(&mut self.history, source);
    }

    /// Seeds history, oldest first.
    pub fn set_history(&mut self, history: Vec<String>) {
        self.history = history;
        self.walk = None;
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
        self.requested = Some(text);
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
        if !self.in_place {
            self.set_text("", window, cx);
        }
        cx.emit(PromptEvent::Submit(text));
    }

    fn history_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let position = match self.walk {
            Some(0) => return,
            Some(position) => position - 1,
            None if self.history.is_empty() => return,
            None => {
                self.draft = self.state.read(cx).value().to_string();
                self.history.len() - 1
            }
        };
        self.walk = Some(position);
        let text = self.history[position].clone();
        self.set_text(&text, window, cx);
    }

    fn history_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.walk else {
            return;
        };
        if position + 1 < self.history.len() {
            self.walk = Some(position + 1);
            let text = self.history[position + 1].clone();
            self.set_text(&text, window, cx);
        } else {
            self.walk = None;
            let draft = std::mem::take(&mut self.draft);
            self.set_text(&draft, window, cx);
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
        }
    }

    /// Closes the completion menu, or else gives up an edit in place or
    /// clears the prompt, and Signature Help with it. The clear is an edit,
    /// so cmd-z brings the text back.
    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Replaces the suggestion's span with its value.
    fn apply(&mut self, item: &Suggestion, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.state.read(cx).value().to_string();
        let start = item.span.start.min(text.len());
        let end = item.span.end.clamp(start, text.len());
        let space = if item.append_whitespace { " " } else { "" };
        let new_text = format!("{}{}{space}{}", &text[..start], item.value, &text[end..]);
        let caret = start + item.value.len() + space.len();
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
        if let Some(text) = self.requested.take() {
            self.set_text(&text, window, cx);
            self.focus(window, cx);
        }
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
            .capture_action(cx.listener(Self::on_tab))
            .capture_action(cx.listener(Self::on_shift_tab))
            .capture_action(cx.listener(Self::on_enter))
            .capture_action(cx.listener(Self::on_escape))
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

/// Appends `source` to `history` unless it repeats the newest entry.
fn remember(history: &mut Vec<String>, source: &str) {
    if history.last().map(String::as_str) != Some(source) {
        history.push(source.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_skips_an_immediate_repeat_only() {
        let mut history = vec!["ls".to_string()];

        for source in ["ls", "pwd", "ls"] {
            remember(&mut history, source);
        }

        assert_eq!(history, ["ls", "pwd", "ls"]);
    }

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

    fn suggestion(value: &str, start: usize, end: usize) -> Suggestion {
        Suggestion {
            value: value.to_string(),
            span: reedline::Span { start, end },
            ..Suggestion::default()
        }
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
