//! History Search: every command in history that holds the words typed,
//! newest first, each once, put in the prompt with Enter or a click. It can
//! keep to the commands run in this folder, or to those that succeeded.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::base::input::{Escape, InputEvent, MoveDown, MoveUp};
use gpui::component::input::{Input, InputState};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled, StyledText,
    Subscription, UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};

use super::editor::highlight_lines;
use super::{Look, MonoText as _};
use crate::engine::Snapshot;
use crate::history::{self, History, Scope};

/// How wide the search is.
const WIDTH: f32 = 760.;
/// The most commands shown at once; more scroll.
const VISIBLE: usize = 12;
/// The most commands listed. Typing more words finds older ones.
const LIMIT: usize = 1000;

/// What History Search tells the workspace.
#[derive(Clone, Debug)]
pub enum HistorySearchEvent {
    /// Put this command in the prompt.
    Chosen(String),
    /// Close without choosing.
    Dismissed,
}

/// The History Search view.
pub struct HistorySearch {
    history: Rc<RefCell<History>>,
    snapshot: Option<Snapshot>,
    /// The directory "This folder" keeps to.
    cwd: String,
    /// The home directory, written as `~`.
    home: Option<String>,
    /// Only commands run in `cwd`.
    this_folder: bool,
    /// Only commands that exited with 0.
    succeeded: bool,
    /// The Records that match, newest first.
    shown: Vec<usize>,
    /// The highlighted row of `shown`.
    cursor: usize,
    /// When it opened, in milliseconds since the Unix epoch, for how long
    /// ago each command ran.
    now: i64,
    field: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HistorySearchEvent> for HistorySearch {}

impl HistorySearch {
    /// A search over `history`, starting from `query`.
    ///
    /// # Arguments
    ///
    /// * `history` - The Prompt Editor's history.
    /// * `query` - What the prompt holds, to search for at first.
    /// * `cwd` - The current directory, for "This folder".
    /// * `snapshot` - The Session, to highlight commands with.
    /// * `window` - The window, for the search field.
    /// * `cx` - The view's context.
    pub fn new(
        history: Rc<RefCell<History>>,
        query: &str,
        cwd: String,
        snapshot: Option<Snapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = query.to_string();
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search history")
                .default_value(query)
        });
        let subscription = cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.refilter(cx),
            InputEvent::PressEnter { .. } => this.choose(this.cursor, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        let mut search = Self {
            history,
            snapshot,
            cwd,
            home: dirs::home_dir().map(|home| home.to_string_lossy().into_owned()),
            this_folder: false,
            succeeded: false,
            shown: Vec::new(),
            cursor: 0,
            now: reedline::HistoryTimestamp::now().to_millis(),
            field,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: vec![subscription],
        };
        search.refilter(cx);
        search
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.field.read(cx).value();
        let scope = Scope {
            folder: self.this_folder.then_some(self.cwd.as_str()),
            succeeded: self.succeeded,
        };
        self.shown = self.history.borrow().search(&query, scope, LIMIT);
        self.cursor = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Chooses the command on row `row` of what is shown.
    fn choose(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(&index) = self.shown.get(row) else {
            return;
        };
        let command = self
            .history
            .borrow()
            .get(index)
            .map(|record| record.command.clone());
        if let Some(command) = command {
            cx.emit(HistorySearchEvent::Chosen(command));
        }
    }

    fn toggle_folder(&mut self, cx: &mut Context<Self>) {
        self.this_folder = !self.this_folder;
        self.refilter(cx);
    }

    fn toggle_succeeded(&mut self, cx: &mut Context<Self>) {
        self.succeeded = !self.succeeded;
        self.refilter(cx);
    }

    fn move_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        let last = self.shown.len() - 1;
        self.cursor = match (down, self.cursor) {
            (true, cursor) if cursor >= last => 0,
            (true, cursor) => cursor + 1,
            (false, 0) => last,
            (false, cursor) => cursor - 1,
        };
        self.scroll
            .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_move_up(&mut self, _: &MoveUp, _window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.move_cursor(false, cx);
    }

    fn on_move_down(&mut self, _: &MoveDown, _window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.move_cursor(true, cx);
    }

    fn on_escape(&mut self, _: &Escape, _window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(HistorySearchEvent::Dismissed);
    }

    /// cmd-1 and cmd-2, ctrl- off macOS, switch the two filters.
    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if !modifiers.secondary(cx) || modifiers.shift || modifiers.alt {
            return;
        }
        match keystroke.key.as_str() {
            "1" => self.toggle_folder(cx),
            "2" => self.toggle_succeeded(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// A directory as the row shows it: `~` for home, and only its last
    /// two folders when it is long.
    fn folder_label(&self, cwd: &str) -> String {
        folder_label(cwd, self.home.as_deref())
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = &look.palette;
        let history = self.history.clone();
        let history = history.borrow();
        range
            .filter_map(|row| {
                let record = history.get(*self.shown.get(row)?)?;
                let first = record.command.lines().next().unwrap_or_default();
                let more = record.command.lines().count().saturating_sub(1);
                let (text, highlights) = match self.snapshot.as_ref() {
                    Some(snapshot) => {
                        let lines = highlight_lines(snapshot, first);
                        lines
                            .first()
                            .map(|line| super::text::styled_line(line, look))
                            .unwrap_or_default()
                    }
                    None => (first.to_string(), Vec::new()),
                };
                let failed = record.exit_status.filter(|status| *status != 0);
                let folder = record.cwd.as_deref().map(|cwd| self.folder_label(cwd));
                let ago = record
                    .started
                    .map(|started| history::ago(started, self.now));
                Some(
                    div()
                        .id(("history", row))
                        .w_full()
                        .h(look.line_height() + px(8.))
                        .px_3()
                        .flex()
                        .items_center()
                        .gap_3()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(row == self.cursor, |this| this.bg(palette.accent_soft))
                        .hover(|this| this.bg(palette.band))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .mono_text(look)
                                .text_color(palette.ink)
                                .child(StyledText::new(text).with_highlights(highlights)),
                        )
                        .when(more > 0, |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.faint)
                                    .child(match more {
                                        1 => "+1 line".to_string(),
                                        more => format!("+{more} lines"),
                                    }),
                            )
                        })
                        .when_some(failed, |this, status| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.danger)
                                    .child(format!("exit {status}")),
                            )
                        })
                        .when_some(folder, |this, folder| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(220.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.muted)
                                    .child(folder),
                            )
                        })
                        .when_some(ago, |this, ago| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(32.))
                                    .flex()
                                    .justify_end()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.faint)
                                    .child(ago),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(row, cx)))
                        .into_any_element(),
                )
            })
            .collect()
    }

    /// A filter that a click switches on and off.
    fn render_filter(
        &self,
        id: &'static str,
        label: &'static str,
        key: SharedString,
        on: bool,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = &look.palette;
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(2.))
            .rounded(px(10.))
            .border_1()
            .cursor_pointer()
            .map(|this| match on {
                true => this
                    .bg(palette.accent_soft)
                    .border_color(palette.accent)
                    .text_color(palette.accent),
                false => this
                    .border_color(palette.border)
                    .text_color(palette.muted)
                    .hover(|this| this.bg(palette.band)),
            })
            .child(label)
            .child(
                div()
                    .text_size(look.font_size * 0.7)
                    .text_color(palette.faint)
                    .child(key),
            )
            .on_click(cx.listener(move |this, _, _, cx| match id {
                "this-folder" => this.toggle_folder(cx),
                _ => this.toggle_succeeded(cx),
            }))
    }
}

/// The most characters a directory takes in a row before it loses its
/// start.
const FOLDER_CHARS: usize = 32;

/// `cwd` with `home` written as `~`, and only its last two folders, after
/// an ellipsis, when it is longer than [`FOLDER_CHARS`].
fn folder_label(cwd: &str, home: Option<&str>) -> String {
    let separator = std::path::MAIN_SEPARATOR;
    let tilded = match home.and_then(|home| cwd.strip_prefix(home)) {
        Some("") => "~".to_string(),
        Some(rest) if rest.starts_with(separator) => format!("~{rest}"),
        Some(_) | None => cwd.to_string(),
    };
    if tilded.chars().count() <= FOLDER_CHARS {
        return tilded;
    }
    let mut parts = tilded.rsplit(separator).filter(|part| !part.is_empty());
    match (parts.next(), parts.next()) {
        (Some(last), Some(parent)) => format!("\u{2026}{separator}{parent}{separator}{last}"),
        (Some(last), None) => last.to_string(),
        (None, _) => tilded,
    }
}

impl Focusable for HistorySearch {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }
}

impl Render for HistorySearch {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let row_height = look.line_height() + px(8.);
        let visible = self.shown.len().clamp(1, VISIBLE);
        let secondary = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let (folder_key, succeeded_key): (SharedString, SharedString) = (
            format!("{secondary}-1").into(),
            format!("{secondary}-2").into(),
        );
        let total = self.history.borrow().len();
        let summary = match (total, self.shown.len()) {
            (0, _) => "No history yet".to_string(),
            (_, 0) => "No command matches".to_string(),
            (_, LIMIT) => format!("The newest {LIMIT} commands that match"),
            (_, 1) => "1 command".to_string(),
            (_, count) => format!("{count} commands"),
        };
        div()
            .id("history-search")
            .w(px(WIDTH))
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .rounded(px(10.))
            .shadow_lg()
            .font_family(look.ui_font.clone())
            .text_size(look.font_size * 0.9)
            .capture_action(cx.listener(Self::on_move_up))
            .capture_action(cx.listener(Self::on_move_down))
            .capture_action(cx.listener(Self::on_escape))
            .capture_key_down(cx.listener(Self::on_key_down))
            // Clicks inside do not reach the backdrop, which closes it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.field))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_size(look.font_size * 0.8)
                    .child(self.render_filter(
                        "this-folder",
                        "This folder",
                        folder_key,
                        self.this_folder,
                        &look,
                        cx,
                    ))
                    .child(self.render_filter(
                        "succeeded",
                        "Succeeded",
                        succeeded_key,
                        self.succeeded,
                        &look,
                        cx,
                    )),
            )
            .child(
                uniform_list(
                    "history",
                    self.shown.len(),
                    cx.processor(|this: &mut Self, range: Range<usize>, _window, cx| {
                        let look = cx.global::<Look>().clone();
                        this.render_rows(range, &look, cx)
                    }),
                )
                .track_scroll(&self.scroll)
                .w_full()
                .h(row_height * visible as f32),
            )
            .child(
                div()
                    .px_1()
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.faint)
                    .child(format!(
                        "{summary} \u{00b7} Enter puts it in the prompt \u{00b7} Esc closes"
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_label_writes_home_as_a_tilde() {
        let home = Some("/Users/me");

        assert_eq!(folder_label("/Users/me", home), "~");
        assert_eq!(folder_label("/Users/me/src", home), "~/src");
        assert_eq!(folder_label("/Users/meg", home), "/Users/meg");
    }

    #[cfg(not(windows))]
    #[test]
    fn folder_label_keeps_the_end_of_a_long_directory() {
        let label = folder_label("/private/tmp/claude-501/s/582477249254/snap", None);

        assert_eq!(label, "\u{2026}/582477249254/snap");
    }
}
