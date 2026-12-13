//! The String Builder: pick a column of text, or work on a list of strings
//! or one string, pick what to do with it, and see it done to the first
//! few values. Apply writes the step to the Prompt Editor.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, Focusable as _, IntoElement,
    ParentElement, Render, Styled, Subscription, Task, Window, div, px,
};
use nu_protocol::Value;

use crate::engine::Snapshot;
use crate::refine::Refinement;
use crate::stages;
use crate::strings::{self, Args, Group, NotReady, Preview, Step, Target};
use crate::ui::chips::{chip, chip_row};
use crate::ui::{Look, MonoText as _, close_button, panel};

/// What the builder asks of the Block it sits under.
#[derive(Clone, Debug)]
pub enum StringsEvent {
    /// The person closed it.
    Close,
    /// The person applied a step.
    Refine(Refinement),
}

/// What the preview shows.
enum Shown {
    /// The step ran on the first few values and made these.
    Ran(Preview),
    /// The step failed on them, for this reason.
    Failed(String),
}

/// The String Builder of one Block.
pub struct StringsView {
    /// What the Block shows: a list, or one string.
    value: Arc<Value>,
    /// The Session the preview runs in.
    snapshot: Snapshot,
    /// The columns whose every cell is a string, once read; empty for a
    /// list of strings or one string.
    columns: Option<Vec<String>>,
    /// What the steps work on, once there is something to pick.
    target: Option<Target>,
    step: Option<Step>,
    first: Entity<InputState>,
    second: Entity<InputState>,
    regex: bool,
    all: bool,
    shown: Option<Shown>,
    /// Stops the preview running, when another replaces it.
    cancel: Arc<AtomicBool>,
    _read: Task<()>,
    _preview: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<StringsEvent> for StringsView {}

impl StringsView {
    /// A builder that finds the columns of text off the UI thread.
    ///
    /// # Arguments
    ///
    /// * `value` - What the Block shows: a list, or one string.
    /// * `snapshot` - The Session the preview runs in.
    /// * `first` - A column to start on, such as the header it was opened
    ///   from.
    /// * `window` - For its text boxes.
    /// * `cx` - The builder's context.
    pub fn new(
        value: Arc<Value>,
        snapshot: Snapshot,
        first: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first_box = cx.new(|cx| InputState::new(window, cx));
        let second_box = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = [&first_box, &second_box]
            .map(|input| {
                cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        this.run_preview(cx);
                    }
                })
            })
            .into();
        let reading = {
            let value = value.clone();
            cx.background_spawn(async move { text_columns(&value) })
        };
        let read = cx.spawn_in(window, async move |this, cx| {
            let (target, columns) = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.target = match (&target, first) {
                    (Some(Target::Column(_)), Some(first)) if columns.contains(&first) => {
                        Some(Target::Column(first))
                    }
                    _ => target,
                };
                this.columns = Some(columns);
                cx.notify();
            });
        });
        Self {
            value,
            snapshot,
            columns: None,
            target: None,
            step: None,
            first: first_box,
            second: second_box,
            regex: false,
            all: false,
            shown: None,
            cancel: Arc::new(AtomicBool::new(false)),
            _read: read,
            _preview: None,
            _subscriptions: subscriptions,
        }
    }

    fn args(&self, cx: &Context<Self>) -> Args {
        Args {
            first: self.first.read(cx).value().to_string(),
            second: self.second.read(cx).value().to_string(),
            regex: self.regex,
            all: self.all,
        }
    }

    /// The step's code as its boxes stand, or why it can't be written yet.
    fn code(&self, cx: &Context<Self>) -> Option<Result<String, NotReady>> {
        let (Some(step), Some(target)) = (self.step, &self.target) else {
            return None;
        };
        Some(step.code(&self.args(cx), target))
    }

    fn pick_column(&mut self, name: String, cx: &mut Context<Self>) {
        let target = Target::Column(name);
        if self.step.is_some_and(|step| !step.offered(&target)) {
            self.step = None;
        }
        self.target = Some(target);
        self.run_preview(cx);
    }

    /// Picks a step, labelling its boxes for it, or unpicks it.
    fn pick_step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == Some(step) {
            self.step = None;
            self.run_preview(cx);
            return;
        }
        self.step = Some(step);
        let fields = step.fields();
        for (input, field) in [&self.first, &self.second].into_iter().zip(&fields) {
            let placeholder = field.placeholder;
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
        if let Some(first) = fields.first().map(|_| &self.first) {
            first.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.run_preview(cx);
    }

    fn toggle_regex(&mut self, cx: &mut Context<Self>) {
        self.regex = !self.regex;
        self.run_preview(cx);
    }

    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        self.all = !self.all;
        self.run_preview(cx);
    }

    /// Runs the step on the first few values off the UI thread, dropping
    /// any run it replaces.
    fn run_preview(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self._preview = None;
        self.shown = None;
        cx.notify();
        let (Some(Ok(code)), Some(step), Some(target)) =
            (self.code(cx), self.step, self.target.clone())
        else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let snapshot = self.snapshot.clone();
        let sample = strings::sample(&self.value);
        let running = cx.background_spawn(async move {
            match stages::probe_on(&snapshot, &code, sample.clone(), cancel) {
                Ok(output) => {
                    let config = snapshot.engine_state.get_config();
                    Shown::Ran(strings::preview(
                        step,
                        &target,
                        &sample,
                        &output.value,
                        config,
                    ))
                }
                Err(err) => Shown::Failed(err.to_string()),
            }
        });
        self._preview = Some(cx.spawn(async move |this, cx| {
            let shown = running.await;
            let _ = this.update(cx, |this, cx| {
                this.shown = Some(shown);
                cx.notify();
            });
        }));
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let (Some(Ok(code)), Some(step)) = (self.code(cx), self.step) else {
            return;
        };
        cx.emit(StringsEvent::Refine(Refinement::Strings { step, code }));
        cx.emit(StringsEvent::Close);
    }

    fn column_chips(&self, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.columns
            .iter()
            .flatten()
            .enumerate()
            .map(|(place, name)| {
                let picked = self.target == Some(Target::Column(name.clone()));
                let name = name.clone();
                chip(("strings-column", place), &name, picked, look, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_column(name.clone(), cx)))
                    .into_any_element()
            })
            .collect()
    }

    fn step_rows(&self, target: &Target, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let steps: Vec<Step> = Step::all()
            .into_iter()
            .filter(|step| step.offered(target))
            .collect();
        Group::ALL
            .into_iter()
            .filter_map(|group| {
                let chips: Vec<AnyElement> =
                    steps
                        .iter()
                        .enumerate()
                        .filter(|(_, step)| step.group() == group)
                        .map(|(place, &step)| {
                            chip(
                                ("strings-step", place),
                                step.label(),
                                self.step == Some(step),
                                look,
                                cx,
                            )
                            .tooltip(step.tooltip())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_step(step, window, cx)
                            }))
                            .into_any_element()
                        })
                        .collect();
                (!chips.is_empty()).then(|| chip_row(group.label(), look, chips).into_any_element())
            })
            .collect()
    }

    /// The boxes and switches the picked step needs.
    fn fields_row(&self, step: Step, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let fields = step.fields();
        let (regex, all) = step.switches();
        if fields.is_empty() && !regex && !all {
            return None;
        }
        let boxes = [&self.first, &self.second]
            .into_iter()
            .zip(fields)
            .map(|(input, field)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(look.palette.muted).child(field.label))
                    .child(div().w(px(180.)).child(Input::new(input).xsmall()))
            });
        // A regular expression is what Matches takes, so it has no switch.
        let regex_chip = regex.then(|| {
            chip("strings-regex", "Regex", self.regex, look, cx)
                .tooltip("Read the text as a regular expression")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_regex(cx)))
        });
        let all_chip = all.then(|| {
            chip("strings-all", "All", self.all, look, cx)
                .tooltip("Replace every match, not only the first")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx)))
        });
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .pl(px(80.))
                .children(boxes)
                .children(regex_chip)
                .children(all_chip)
                .into_any_element(),
        )
    }

    fn preview_grid(&self, look: &Look) -> Option<AnyElement> {
        let palette = &look.palette;
        let grid = match self.shown.as_ref()? {
            Shown::Failed(reason) => {
                return Some(
                    div()
                        .pl(px(80.))
                        .text_color(palette.danger)
                        .child(reason.clone())
                        .into_any_element(),
                );
            }
            Shown::Ran(preview) => preview,
        };
        let cell = |text: String| {
            div()
                .w(px(160.))
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text)
        };
        let header = div()
            .flex()
            .gap_2()
            .text_color(palette.muted)
            .children(grid.columns.iter().cloned().map(cell));
        let rows = grid
            .rows
            .iter()
            .map(|row| div().flex().gap_2().children(row.iter().cloned().map(cell)));
        let empty = grid.rows.is_empty().then(|| {
            div()
                .text_color(palette.muted)
                .child("Nothing in the first few values")
        });
        Some(
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .text_color(palette.muted)
                        .child("Preview"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .overflow_hidden()
                        .mono_text(look)
                        .child(header)
                        .children(rows)
                        .children(empty),
                )
                .into_any_element(),
        )
    }
}

impl Render for StringsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let code = self.code(cx);
        let summary = match (&self.columns, &self.target, &code) {
            (None, _, _) => "Reading the text...".to_string(),
            (Some(_), None, _) => "No column holds only text".to_string(),
            (Some(_), Some(_), None) => "Pick what to do".to_string(),
            (Some(_), Some(_), Some(Err(not_ready))) => not_ready.to_string(),
            (Some(_), Some(_), Some(Ok(code))) => code.clone(),
        };
        let ready = matches!(code, Some(Ok(_)));
        let icon = Icon::new(IconName::ALargeSmall).text_color(palette.accent);
        let close = close_button("strings-close", "Close")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(StringsEvent::Close)));
        let target = self.target.clone();
        let columns = self.column_chips(&look, cx);
        panel(icon, "Strings", close, &look)
            .border_color(palette.accent.opacity(0.6))
            .when(!columns.is_empty(), |this| {
                this.child(chip_row("Column", &look, columns))
            })
            .when_some(target, |this, target| {
                this.children(self.step_rows(&target, &look, cx))
            })
            .children(self.step.and_then(|step| self.fields_row(step, &look, cx)))
            .children(self.preview_grid(&look))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(ready, |this| this.mono_text(&look))
                            .text_color(if ready { palette.ink } else { palette.muted })
                            .child(summary),
                    )
                    .child(
                        Button::new("strings-apply")
                            .primary()
                            .xsmall()
                            .label("Apply")
                            .disabled(!ready)
                            .tooltip("Write the step to the Prompt Editor")
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            )
    }
}

/// What the builder can work on in `value`, and the columns it can pick:
/// one string; a list of strings; or a table's columns whose every cell is
/// a string, starting on the first.
fn text_columns(value: &Value) -> (Option<Target>, Vec<String>) {
    let rows = match value {
        Value::String { .. } => return (Some(Target::Text), Vec::new()),
        Value::List { vals, .. } => vals,
        _ => return (None, Vec::new()),
    };
    if !rows.is_empty() && rows.iter().all(|row| matches!(row, Value::String { .. })) {
        return (Some(Target::Values), Vec::new());
    }
    let Some(first) = rows.first().and_then(|row| row.as_record().ok()) else {
        return (None, Vec::new());
    };
    let columns: Vec<String> = first
        .columns()
        .filter(|name| {
            rows.iter().all(|row| {
                row.as_record()
                    .ok()
                    .and_then(|record| record.get(name.as_str()))
                    .is_some_and(|cell| matches!(cell, Value::String { .. }))
            })
        })
        .cloned()
        .collect();
    let target = columns.first().cloned().map(Target::Column);
    (target, columns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nu_protocol::{Span, record};

    #[test]
    fn only_columns_of_nothing_but_text_are_offered() {
        let span = Span::test_data();
        let row = |name: Value, size: Value| {
            Value::record(record! { "name" => name, "size" => size }, span)
        };
        let table = Value::list(
            vec![
                row(Value::string("a", span), Value::string("1", span)),
                row(Value::string("b", span), Value::nothing(span)),
            ],
            span,
        );
        assert_eq!(
            text_columns(&table),
            (
                Some(Target::Column("name".into())),
                vec!["name".to_string()]
            )
        );
        let list = Value::list(vec![Value::string("a", span)], span);
        assert_eq!(text_columns(&list), (Some(Target::Values), Vec::new()));
        assert_eq!(
            text_columns(&Value::string("a\nb", span)),
            (Some(Target::Text), Vec::new())
        );
        let numbers = Value::list(vec![Value::int(1, span)], span);
        assert_eq!(text_columns(&numbers), (None, Vec::new()));
    }
}
