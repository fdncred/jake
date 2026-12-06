//! Ask Blocks: a question a running pipeline asks, answered in the
//! Transcript as `input` and `input list` are answered in a terminal.

use std::ops::Range;

use gpui::base::input::{Escape, IndentInline, InputEvent, MoveDown, MoveUp};
use gpui::component::Sizable as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, UniformListScrollHandle,
    Window, div, px, uniform_list,
};

use super::Look;
use crate::ask::{Aligned, Answer, LineQuestion, PickQuestion, Question};
use crate::engine::Reply;
use crate::model::BlockId;

/// The most choices shown at once; more scroll.
const VISIBLE_CHOICES: usize = 12;
/// The most picked choices an answered Block names.
const NAMED_PICKS: usize = 5;
/// The widest an answer field grows.
const FIELD_WIDTH: f32 = 480.;

/// What an Ask Block tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskEvent {
    /// The question was answered; the keyboard can go back to the prompt.
    Answered,
}

/// Where an Ask Block stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Asking,
    /// Answered, with what it says now.
    Answered(SharedString),
    /// The Entry ended unanswered.
    Unanswered,
}

/// A question in the Transcript.
pub struct AskView {
    id: BlockId,
    question: Question,
    reply: Option<Reply>,
    state: State,
    focus: FocusHandle,
    /// The answer to a line, or the filter of a fuzzy pick. Dropped once
    /// answered, so a hidden answer is kept nowhere.
    field: Option<Entity<InputState>>,
    /// A pick's choices as lines.
    aligned: Aligned,
    /// The choices the filter keeps, in the order shown.
    shown: Vec<usize>,
    /// Where the highlight is, as a position in `shown`.
    cursor: usize,
    /// Which choices are picked, for a pick of several.
    picked: Vec<bool>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AskEvent> for AskView {}

impl AskView {
    /// An Ask Block waiting for its answer.
    ///
    /// # Arguments
    ///
    /// * `id` - The Block's id.
    /// * `question` - What it asks.
    /// * `reply` - Where the answer goes.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    pub fn new(
        id: BlockId,
        question: Question,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match &question {
            Question::Line(LineQuestion {
                default: Some(default),
                ..
            }) => format!("Press Enter for {default}"),
            Question::Line(_) => "Type an answer and press Enter".to_string(),
            Question::Pick(_) => "Type to narrow the list".to_string(),
        };
        let field = match &question {
            Question::Line(line) => {
                let hidden = line.hidden;
                Some(cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(hidden)
                        .placeholder(placeholder)
                }))
            }
            Question::Pick(pick) if pick.fuzzy => {
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(placeholder)))
            }
            Question::Pick(_) => None,
        };
        let subscriptions = field
            .iter()
            .map(|field| cx.subscribe_in(field, window, Self::on_field))
            .collect();
        let (aligned, shown, picked) = match &question {
            Question::Pick(pick) => (
                pick.choices.aligned(),
                (0..pick.choices.len()).collect(),
                vec![false; pick.choices.len()],
            ),
            Question::Line(_) => (Aligned::default(), Vec::new(), Vec::new()),
        };
        Self {
            id,
            question,
            reply: Some(reply),
            state: State::Asking,
            focus: cx.focus_handle(),
            field,
            aligned,
            shown,
            cursor: 0,
            picked,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The Block's id.
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// Whether it still waits for an answer.
    pub fn asking(&self) -> bool {
        self.state == State::Asking
    }

    /// The Block as text: the prompt, then the answer as it is shown.
    pub fn plain_text(&self) -> String {
        let prompt = self.question.prompt();
        let answer = match &self.state {
            State::Asking => "",
            State::Answered(answer) => answer.as_ref(),
            State::Unanswered => "not answered",
        };
        match (prompt.is_empty(), answer.is_empty()) {
            (true, _) => answer.to_string(),
            (false, true) => prompt.to_string(),
            (false, false) => format!("{prompt} {answer}"),
        }
    }

    /// Stops waiting, as when its Entry ends unanswered.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.reply.take().is_some() {
            self.state = State::Unanswered;
            self.field = None;
            cx.notify();
        }
    }

    fn pick_question(&self) -> Option<&PickQuestion> {
        match &self.question {
            Question::Pick(pick) => Some(pick),
            Question::Line(_) => None,
        }
    }

    fn on_field(
        &mut self,
        field: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = field.read(cx).value();
        match (event, &self.question) {
            (InputEvent::PressEnter { .. }, Question::Line(_)) => self.answer_line(&typed, cx),
            (InputEvent::Change, Question::Line(line)) if line.complete(&typed) => {
                self.answer_line(&typed, cx)
            }
            (InputEvent::PressEnter { .. }, Question::Pick(_)) => self.finish_pick(cx),
            (InputEvent::Change, Question::Pick(pick)) => {
                self.shown = pick.choices.matching(&typed, pick.case, pick.per_column);
                self.cursor = 0;
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
            (InputEvent::Change | InputEvent::Focus | InputEvent::Blur, Question::Line(_))
            | (InputEvent::Focus | InputEvent::Blur, Question::Pick(_)) => {}
        }
    }

    /// Sends the answer and shows `said` in place of the question.
    fn answer(&mut self, answer: Answer, said: String, cx: &mut Context<Self>) {
        let Some(reply) = self.reply.take() else {
            return;
        };
        reply.send(answer);
        self.state = State::Answered(said.into());
        self.field = None;
        cx.emit(AskEvent::Answered);
        cx.notify();
    }

    fn answer_line(&mut self, typed: &str, cx: &mut Context<Self>) {
        let Question::Line(line) = &self.question else {
            return;
        };
        let said = if line.hidden {
            "(hidden)".to_string()
        } else {
            line.answer(typed)
        };
        self.answer(Answer::Line(typed.to_string()), said, cx);
    }

    /// Answers a pick with `rows`, the choices picked in order.
    fn answer_pick(&mut self, rows: Vec<usize>, cx: &mut Context<Self>) {
        let Some(pick) = self.pick_question() else {
            return;
        };
        let named: Vec<&str> = rows
            .iter()
            .take(NAMED_PICKS)
            .map(|&row| pick.choices.text(row))
            .collect();
        let said = match rows.len().checked_sub(NAMED_PICKS) {
            _ if rows.is_empty() => "nothing picked".to_string(),
            Some(more) if more > 0 => format!("{} and {more} more", named.join(", ")),
            Some(_) | None => named.join(", "),
        };
        self.answer(Answer::Picked(rows), said, cx);
    }

    /// Enter: the highlighted choice, or every picked one for a pick of
    /// several.
    fn finish_pick(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.pick_question() else {
            return;
        };
        if pick.multi {
            let rows = self
                .picked
                .iter()
                .enumerate()
                .filter_map(|(row, &picked)| picked.then_some(row))
                .collect();
            self.answer_pick(rows, cx);
        } else if let Some(&row) = self.shown.get(self.cursor) {
            self.answer_pick(vec![row], cx);
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.pick_question().is_some() && self.reply.is_some() {
            self.answer(Answer::Cancelled, "nothing picked".to_string(), cx);
        }
    }

    /// A click on a choice: picks it, or for a pick of several, toggles it.
    fn click(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(&row) = self.shown.get(position) else {
            return;
        };
        self.cursor = position;
        match self.pick_question().map(|pick| pick.multi) {
            Some(true) => self.toggle(row, cx),
            Some(false) => self.answer_pick(vec![row], cx),
            None => {}
        }
    }

    fn toggle(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(picked) = self.picked.get_mut(row) {
            *picked = !*picked;
            cx.notify();
        }
    }

    /// Picks every shown choice, or none when all of them already are.
    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let all = self.shown.iter().all(|&row| self.picked[row]);
        for &row in &self.shown {
            self.picked[row] = !all;
        }
        cx.notify();
    }

    fn move_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(last) = self.shown.len().checked_sub(1) else {
            return;
        };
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
        if self.pick_question().is_some() {
            cx.stop_propagation();
            self.move_cursor(false, cx);
        }
    }

    fn on_move_down(&mut self, _: &MoveDown, _window: &mut Window, cx: &mut Context<Self>) {
        if self.pick_question().is_some() {
            cx.stop_propagation();
            self.move_cursor(true, cx);
        }
    }

    fn on_escape(&mut self, _: &Escape, _window: &mut Window, cx: &mut Context<Self>) {
        if self.pick_question().is_some() {
            cx.stop_propagation();
            self.cancel(cx);
        }
    }

    /// Tab in a fuzzy pick of several toggles the highlighted choice.
    fn on_tab(&mut self, _: &IndentInline, _window: &mut Window, cx: &mut Context<Self>) {
        if self.pick_question().is_some_and(|pick| pick.multi) {
            cx.stop_propagation();
            if let Some(&row) = self.shown.get(self.cursor) {
                self.toggle(row, cx);
            }
        }
    }

    /// Keys for a pick without a filter, which has no field to take them.
    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let multi = self.pick_question().is_some_and(|pick| pick.multi);
        match event.keystroke.key.as_str() {
            "up" => self.move_cursor(false, cx),
            "down" => self.move_cursor(true, cx),
            "enter" => self.finish_pick(cx),
            "escape" => self.cancel(cx),
            "space" if multi => {
                if let Some(&row) = self.shown.get(self.cursor) {
                    self.toggle(row, cx);
                }
            }
            "a" if multi => self.toggle_all(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_choices(
        &mut self,
        range: Range<usize>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = &look.palette;
        let multi = self.pick_question().is_some_and(|pick| pick.multi);
        range
            .filter_map(|position| {
                let row = *self.shown.get(position)?;
                let line = self.aligned.lines.get(row)?.clone();
                let mark = match (multi, self.picked[row]) {
                    (true, true) => "[x] ",
                    (true, false) => "[ ] ",
                    (false, _) => "",
                };
                Some(
                    div()
                        .id(("choice", position))
                        .h(look.line_height() + px(4.))
                        .px_2()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .rounded(px(4.))
                        .when(position == self.cursor, |this| this.bg(palette.accent_soft))
                        .hover(|this| this.bg(palette.band))
                        .child(format!("{mark}{line}"))
                        .on_click(cx.listener(move |this, _, _, cx| this.click(position, cx)))
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_pick(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let Some(pick) = self.pick_question() else {
            return div().into_any_element();
        };
        let palette = &look.palette;
        let row_height = look.line_height() + px(4.);
        let visible = self.shown.len().clamp(1, VISIBLE_CHOICES);
        let picked = self.picked.iter().filter(|&&picked| picked).count();
        let footer = if pick.multi {
            format!(
                "{} of {} \u{00b7} {picked} picked \u{00b7} Space or click picks \u{00b7} \
                 Enter answers \u{00b7} Esc answers nothing",
                self.shown.len(),
                pick.choices.len()
            )
        } else {
            format!(
                "{} of {} \u{00b7} Enter or click picks \u{00b7} Esc picks nothing",
                self.shown.len(),
                pick.choices.len()
            )
        };
        let multi = pick.multi;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when_some(self.field.clone(), |this, field| {
                this.child(
                    div()
                        .max_w(px(FIELD_WIDTH))
                        .child(Input::new(&field).small()),
                )
            })
            .when_some(self.aligned.header.clone(), |this, header| {
                this.child(
                    div()
                        .px_2()
                        .when(multi, |this| this.pl(px(8.) + look.cell_width * 4.))
                        .whitespace_nowrap()
                        .text_color(palette.muted)
                        .child(header),
                )
            })
            .child(
                uniform_list(
                    ("choices", self.id.0),
                    self.shown.len(),
                    cx.processor(|this: &mut Self, range: Range<usize>, _window, cx| {
                        let look = cx.global::<Look>().clone();
                        this.render_choices(range, &look, cx)
                    }),
                )
                .track_scroll(&self.scroll)
                .h(row_height * visible as f32)
                .w_full(),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_family(look.ui_font.clone())
                    .text_size(look.font_size * 0.8)
                    .text_color(palette.faint)
                    .when(pick.footer, |this| this.child(footer))
                    .when(multi, |this| {
                        this.child(
                            Button::new(("ask-done", self.id.0))
                                .xsmall()
                                .primary()
                                .label("Answer")
                                .on_click(cx.listener(|this, _, _, cx| this.finish_pick(cx))),
                        )
                    })
                    .child(
                        Button::new(("ask-cancel", self.id.0))
                            .xsmall()
                            .ghost()
                            .label("Pick nothing")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for AskView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.field {
            Some(field) => field.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Render for AskView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let prompt = self.question.prompt().to_string();
        let frame = div()
            .id(("ask", self.id.0))
            .flex()
            .flex_col()
            .gap_1()
            .font_family(look.mono_font.clone())
            .text_size(look.font_size)
            .text_color(palette.ink);
        let said = match &self.state {
            State::Asking => None,
            State::Answered(said) => Some((said.clone(), palette.ink)),
            State::Unanswered => Some(("not answered".into(), palette.faint)),
        };
        if let Some((said, color)) = said {
            return frame
                .flex_row()
                .gap_2()
                .when(!prompt.is_empty(), |this| {
                    this.child(div().text_color(palette.muted).child(prompt))
                })
                .child(div().text_color(color).child(said))
                .into_any_element();
        }
        let body = match (&self.question, &self.field) {
            (Question::Line(_), Some(field)) => div()
                .max_w(px(FIELD_WIDTH))
                .child(Input::new(field).small())
                .into_any_element(),
            (Question::Line(_), None) => div().into_any_element(),
            (Question::Pick(_), _) => self.render_pick(&look, cx),
        };
        frame
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.accent)
            .bg(palette.surface)
            .capture_action(cx.listener(Self::on_move_up))
            .capture_action(cx.listener(Self::on_move_down))
            .capture_action(cx.listener(Self::on_escape))
            .capture_action(cx.listener(Self::on_tab))
            .when(self.field.is_none(), |this| {
                this.track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
            })
            .when(!prompt.is_empty(), |this| {
                this.child(div().text_color(palette.accent).child(prompt))
            })
            .child(body)
            .into_any_element()
    }
}
