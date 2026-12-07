//! A program running in a pseudo-terminal, painted as a grid of mono text
//! inside its Entry. While it runs and has focus, keys go to the program the
//! way a terminal sends them; when it exits the workspace swaps this view
//! for the program's final text.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::base::SelectableText;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, ScrollStrategy,
    StatefulInteractiveElement as _, Styled, Task, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use jake_term::keys::{Key, encode, encode_paste};
use jake_term::{Size, Snapshot};

use super::Look;
use super::text::styled_line;
use crate::model::{BlockId, LiveTerminal, terminal_row};

/// The key context terminal blocks set, so keys a program reads itself
/// (ctrl-c, tab) reach it instead of jake's own bindings.
pub const TERMINAL_CONTEXT: &str = "JakeTerminal";

/// The shortest time between two repaints of a busy program's screen.
const FRAME: Duration = Duration::from_millis(16);

/// What a terminal view tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The screen changed, and with it maybe the block's height.
    Changed,
}

/// One running program's screen.
pub struct TerminalView {
    id: BlockId,
    terminal: Arc<LiveTerminal>,
    screen: Snapshot,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    refresh: Option<Task<()>>,
    /// More output arrived while a refresh was in flight, after it had
    /// cleared the change flag; one more refresh must follow.
    again: bool,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    /// A view of `terminal`, showing its screen as it is now.
    ///
    /// # Arguments
    ///
    /// * `id` - The block's id.
    /// * `terminal` - The running program.
    /// * `cx` - The view's context.
    pub fn new(id: BlockId, terminal: Arc<LiveTerminal>, cx: &mut Context<Self>) -> Self {
        // Output that came before this view existed raised the change flag
        // with nobody to clear it; clearing it here re-arms notifications.
        terminal.take_change();
        let screen = terminal.session().snapshot();
        Self {
            id,
            terminal,
            screen,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            refresh: None,
            again: false,
        }
    }

    /// The block's id.
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// The screen's text, as copying it would give.
    pub fn plain_text(&self) -> String {
        jake_term::plain_text(&self.screen)
    }

    /// Gives the program a new terminal size.
    ///
    /// # Arguments
    ///
    /// * `cols` - Columns.
    /// * `rows` - Rows.
    pub fn resize(&self, cols: u16, rows: u16) {
        self.terminal.session().resize(Size { cols, rows });
    }

    /// Notes that the program drew something, and repaints within a frame.
    /// Bursts of output share one repaint.
    ///
    /// # Arguments
    ///
    /// * `cx` - The view's context.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        if self.refresh.is_some() {
            self.again = true;
            return;
        }
        let terminal = self.terminal.clone();
        self.refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FRAME).await;
            terminal.take_change();
            // Copying the screen out of the emulator grows with the
            // scrollback, so it happens off the UI thread.
            let screen = cx
                .background_spawn(async move { terminal.session().snapshot() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.refresh = None;
                this.show(screen, cx);
                if std::mem::take(&mut this.again) {
                    this.changed(cx);
                }
            });
        }));
    }

    fn show(&mut self, screen: Snapshot, cx: &mut Context<Self>) {
        if screen.generation == self.screen.generation {
            return;
        }
        if !screen.alt_screen {
            self.scroll
                .scroll_to_item(row_count(&screen).saturating_sub(1), ScrollStrategy::Bottom);
        }
        self.screen = screen;
        cx.emit(TerminalEvent::Changed);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let session = self.terminal.session();
        let modes = session.modes();
        // Paste is cmd-v on macOS and, as in Linux terminals, ctrl-shift-v
        // elsewhere: a plain ctrl-v belongs to the program.
        let paste = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control && modifiers.shift
        };
        if paste && keystroke.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let _ = session.write_input(&encode_paste(&text, &modes));
            }
            cx.stop_propagation();
            return;
        }
        let key = Key {
            key: &keystroke.key,
            key_char: keystroke.key_char.as_deref(),
            ctrl: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
            platform: modifiers.platform,
        };
        if let Some(bytes) = encode(&key, &modes)
            && session.write_input(&bytes).is_ok()
        {
            cx.stop_propagation();
        }
    }

    fn render_rows(
        &self,
        range: Range<usize>,
        focused: bool,
        look: &Look,
    ) -> Vec<gpui::AnyElement> {
        let line_height = look.line_height();
        let cursor = self.screen.cursor;
        range
            .map(|index| {
                let (text, highlights) = self
                    .screen
                    .lines
                    .get(index)
                    .map(|row| styled_line(&terminal_row(row), look))
                    .unwrap_or_default();
                let caret = cursor.filter(|cursor| cursor.line == index).map(|cursor| {
                    div()
                        .absolute()
                        .top_0()
                        .left(look.cell_width * cursor.column as f32)
                        .w(look.cell_width)
                        .h(line_height)
                        .border_1()
                        .border_color(look.palette.accent)
                        .when(focused, |caret| caret.bg(look.palette.accent.opacity(0.45)))
                });
                div()
                    .relative()
                    .h(line_height)
                    .whitespace_nowrap()
                    .child(
                        SelectableText::new(index, text)
                            .document_order(index as u64)
                            .highlights(highlights),
                    )
                    .children(caret)
                    .into_any_element()
            })
            .collect()
    }
}

/// Rows to draw: the whole grid on the alternate screen, otherwise the
/// output so far and the cursor's row.
fn row_count(screen: &Snapshot) -> usize {
    if screen.alt_screen {
        return usize::from(screen.size.rows);
    }
    let cursor_rows = screen.cursor.map_or(0, |cursor| cursor.line + 1);
    screen.lines.len().max(cursor_rows).max(1)
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let line_height = look.line_height();
        let rows = row_count(&self.screen);
        let grid = line_height * rows as f32;
        // A full-screen program gets its whole grid; scrolling output is
        // capped like any other block.
        let height = if self.screen.alt_screen {
            grid
        } else {
            grid.min(look.block_max_height)
        };
        let width = look.cell_width * f32::from(self.screen.size.cols);
        let focused = self.focus.is_focused(window);

        let area = div()
            .id(("terminal", self.id.0))
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .w_full()
            .font_family(look.mono_font.clone())
            .text_size(look.font_size)
            .line_height(line_height)
            .text_color(palette.ink)
            .bg(palette.surface)
            .rounded(px(6.))
            .px_3()
            .py_2()
            .border_l_2()
            .border_color(if focused {
                palette.accent
            } else {
                palette.border
            })
            .overflow_x_scroll()
            .child(
                uniform_list(
                    ("rows", self.id.0),
                    rows,
                    cx.processor(move |this: &mut Self, range: Range<usize>, _window, cx| {
                        let look = cx.global::<Look>().clone();
                        this.render_rows(range, focused, &look)
                    }),
                )
                .track_scroll(&self.scroll)
                .h(height)
                .min_w(width),
            );
        super::scroll_area(
            area,
            cx.entity_id(),
            (&self.scroll).into(),
            palette.surface,
            &look,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jake_term::{Cursor, Line};

    fn screen(lines: usize, cursor: Option<usize>, alt_screen: bool) -> Snapshot {
        Snapshot {
            lines: vec![Line::default(); lines],
            cursor: cursor.map(|line| Cursor { line, column: 0 }),
            alt_screen,
            size: Size { cols: 80, rows: 24 },
            generation: 1,
        }
    }

    #[test]
    fn rows_cover_output_and_the_cursor() {
        let cases = [
            (screen(3, Some(5), false), 6),
            (screen(3, None, false), 3),
            (screen(0, None, false), 1),
            (screen(3, Some(1), true), 24),
        ];

        let counts: Vec<usize> = cases.iter().map(|(screen, _)| row_count(screen)).collect();

        assert_eq!(counts, cases.map(|(_, expected)| expected));
    }
}
