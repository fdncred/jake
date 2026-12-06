//! Command Search: every command the Session can run, found by name as
//! you type, and put in the prompt with Enter or a click.

use std::ops::Range;

use gpui::base::input::{Escape, InputEvent, MoveDown, MoveUp};
use gpui::component::input::{Input, InputState};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement, Render, ScrollStrategy,
    StatefulInteractiveElement as _, Styled, Subscription, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use super::Look;
use crate::ask::{Case, Choices};
use crate::help::Command;

/// How wide the search is.
const WIDTH: f32 = 680.;
/// The most commands shown at once; more scroll.
const VISIBLE: usize = 12;

/// What Command Search tells the workspace.
#[derive(Clone, Debug)]
pub enum SearchEvent {
    /// Put this command's name in the prompt.
    Chosen(String),
    /// Close without choosing.
    Dismissed,
}

/// The Command Search view.
pub struct CommandSearch {
    commands: Vec<Command>,
    /// The names, for fuzzy matching.
    names: Choices,
    /// The commands that match, best first.
    shown: Vec<usize>,
    /// The highlighted row of `shown`.
    cursor: usize,
    field: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SearchEvent> for CommandSearch {}

impl CommandSearch {
    /// A search over `commands`, all listed until something is typed.
    ///
    /// # Arguments
    ///
    /// * `commands` - What [`crate::help::commands`] listed.
    /// * `window` - The window, for the search field.
    /// * `cx` - The view's context.
    pub fn new(commands: Vec<Command>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Search commands"));
        let subscription = cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.refilter(cx),
            InputEvent::PressEnter { .. } => this.choose(this.cursor, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        let names = Choices::new(
            Vec::new(),
            commands
                .iter()
                .map(|command| vec![command.name.clone()])
                .collect(),
        );
        Self {
            shown: (0..commands.len()).collect(),
            commands,
            names,
            cursor: 0,
            field,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: vec![subscription],
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let filter = self.field.read(cx).value();
        self.shown = self.names.matching(filter.trim(), Case::Smart, false);
        self.cursor = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Chooses the command on row `row` of what is shown.
    fn choose(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(command) = self
            .shown
            .get(row)
            .and_then(|&index| self.commands.get(index))
        {
            cx.emit(SearchEvent::Chosen(command.name.clone()));
        }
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
        cx.emit(SearchEvent::Dismissed);
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = &look.palette;
        range
            .filter_map(|row| {
                let command = self.commands.get(*self.shown.get(row)?)?;
                Some(
                    div()
                        .id(("command", row))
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
                                .flex_shrink_0()
                                .font_family(look.mono_font.clone())
                                .text_color(palette.ink)
                                .child(command.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(palette.muted)
                                .child(command.description.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(look.font_size * 0.75)
                                .text_color(palette.faint)
                                .child(command.category.clone()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(row, cx)))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl Focusable for CommandSearch {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }
}

impl Render for CommandSearch {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let row_height = look.line_height() + px(8.);
        let visible = self.shown.len().clamp(1, VISIBLE);
        div()
            .id("command-search")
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
            // Clicks inside do not reach the backdrop, which closes it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.field))
            .child(
                uniform_list(
                    "commands",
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
                        "{} of {} commands \u{00b7} Enter puts it in the prompt \u{00b7} Esc closes",
                        self.shown.len(),
                        self.commands.len()
                    )),
            )
    }
}
