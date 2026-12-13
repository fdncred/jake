//! The String Builder: pick a column of text, or work on a list of strings
//! or one string, pick what to do with it, and see it done to the first
//! few values. Apply writes the step to the Prompt Editor.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::tooltip::Tooltip;
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement, Render, StatefulInteractiveElement as _,
    Styled, Subscription, Task, Window, div, px,
};
use nu_protocol::Value;

use crate::engine::Snapshot;
use crate::refine::Refinement;
use crate::stages;
use crate::strings::{self, Args, Group, NotReady, Preview, SAMPLE_ROWS, Step, Target};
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

/// How long the preview waits after a keystroke before it runs, so it
/// changes once a person pauses rather than at every letter, when a half
/// typed pattern may fail or match nothing.
const TYPING_PAUSE: Duration = Duration::from_millis(300);
/// How strongly a preview that no longer matches the boxes is drawn.
const FADED: f32 = 0.45;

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
    /// The last preview that ran. It stays on screen while the next one
    /// waits or runs, and when that one fails, so the panel keeps its size.
    preview: Option<Preview>,
    /// Why the latest run failed, when it did.
    failed: Option<String>,
    /// Whether `preview` was made before the step or its boxes last
    /// changed, so it is drawn faded.
    stale: bool,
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
                        this.run_preview(TYPING_PAUSE, cx);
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
            preview: None,
            failed: None,
            stale: false,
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
        self.run_preview(Duration::ZERO, cx);
    }

    /// Picks a step, labelling its boxes for it, or unpicks it.
    fn pick_step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == Some(step) {
            self.step = None;
            self.run_preview(Duration::ZERO, cx);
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
        self.run_preview(Duration::ZERO, cx);
    }

    fn toggle_regex(&mut self, cx: &mut Context<Self>) {
        self.regex = !self.regex;
        self.run_preview(Duration::ZERO, cx);
    }

    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        self.all = !self.all;
        self.run_preview(Duration::ZERO, cx);
    }

    /// Runs the step on the first few values off the UI thread, dropping
    /// any run it replaces. The last preview stays until the new one is
    /// ready, faded once it no longer matches the boxes.
    ///
    /// # Arguments
    ///
    /// * `after` - How long to wait first: [`TYPING_PAUSE`] after a
    ///   keystroke, nothing after a click.
    /// * `cx` - The builder's context.
    fn run_preview(&mut self, after: Duration, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        // Dropping a task that hasn't finished stops it, timer and all.
        self._preview = None;
        self.failed = None;
        if self.step.is_none() {
            self.preview = None;
        }
        cx.notify();
        let (Some(Ok(code)), Some(step), Some(target)) =
            (self.code(cx), self.step, self.target.clone())
        else {
            // Typing keeps the last preview while a box is half done. A
            // click to another step or column drops it, as it no longer
            // says anything about what is picked.
            if after.is_zero() {
                self.preview = None;
            }
            self.stale = true;
            return;
        };
        // A click's preview comes back at once, so the old one isn't faded
        // for the moment between, which would flicker.
        if !after.is_zero() {
            self.stale = true;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let snapshot = self.snapshot.clone();
        let sample = strings::sample(&self.value);
        self._preview = Some(cx.spawn(async move |this, cx| {
            if !after.is_zero() {
                cx.background_executor().timer(after).await;
            }
            let running = cx.background_spawn(async move {
                let output = stages::probe_on(&snapshot, &code, sample.clone(), cancel)
                    .map_err(|err| err.to_string())?;
                let config = snapshot.engine_state.get_config();
                Ok(strings::preview(
                    step,
                    &target,
                    &sample,
                    &output.value,
                    config,
                ))
            });
            let ran: Result<Preview, String> = running.await;
            let _ = this.update(cx, |this, cx| {
                match ran {
                    Ok(preview) => {
                        this.preview = Some(preview);
                        this.stale = false;
                    }
                    Err(reason) => {
                        this.failed = Some(reason);
                        this.stale = true;
                    }
                }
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

    /// The preview: a header line and room for [`SAMPLE_ROWS`] rows,
    /// whatever is in them, so the panel stays the same height as the
    /// preview changes. It is there once a step is picked, blank until a
    /// preview has run.
    fn preview_grid(&self, look: &Look) -> Option<AnyElement> {
        // `?` on an `Option` returns `None` from here when no step is picked.
        self.step?;
        let palette = &look.palette;
        let line = || div().flex().gap_2().overflow_hidden().whitespace_nowrap();
        // An empty line has no height, so a blank one holds a space.
        let blank = || line().child(" ");
        let cell = |text: String| {
            div()
                .w(px(160.))
                .flex_none()
                .overflow_hidden()
                .text_ellipsis()
                .child(text)
        };
        let header = match (&self.failed, &self.preview) {
            (Some(reason), _) => line()
                .text_color(palette.danger)
                .text_ellipsis()
                .child(reason.lines().next().unwrap_or_default().to_string()),
            (None, Some(grid)) => line()
                .text_color(palette.muted)
                .children(grid.columns.iter().cloned().map(cell)),
            (None, None) => blank(),
        };
        let shown = self.preview.as_ref().map_or(&[][..], |grid| &grid.rows[..]);
        let empty = self
            .preview
            .as_ref()
            .is_some_and(|grid| grid.rows.is_empty());
        let rows = (0..SAMPLE_ROWS).map(|place| match shown.get(place) {
            Some(row) => line().children(row.iter().cloned().map(cell)),
            None if place == 0 && empty => line()
                .text_color(palette.muted)
                .child("Nothing in the first few values"),
            None => blank(),
        });
        // The reason a run failed reads at full strength over the faded
        // rows it couldn't replace.
        let header = header.when(self.stale && self.failed.is_none(), |this| {
            this.opacity(FADED)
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
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .when(self.stale, |this| this.opacity(FADED))
                                .children(rows),
                        ),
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
                        // One line, so code that grows as you type never
                        // makes the panel taller; the whole of it is in the
                        // tooltip and goes to the Prompt Editor on Apply.
                        div()
                            .id("strings-code")
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when(ready, |this| this.mono_text(&look))
                            .text_color(if ready { palette.ink } else { palette.muted })
                            .child(summary.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(summary.clone()).build(window, cx)
                            }),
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

/// Tests that open a window, which need gpui's test platform.
#[cfg(all(test, feature = "snapshot"))]
mod window_tests {
    use gpui::{TestAppContext, VisualTestContext};
    use nu_protocol::{Span, record};

    use super::*;
    use crate::settings::Settings;
    use crate::ui::MonoFonts;

    /// A builder on a table of names, with Parse picked.
    fn parsing(cx: &mut TestAppContext) -> (Entity<StringsView>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui::init(cx);
            cx.set_global(Look::new(
                &Settings::default(),
                true,
                &MonoFonts::new("", &[]),
            ));
        });
        let span = Span::test_data();
        let row = |name: &str| Value::record(record! { "name" => Value::string(name, span) }, span);
        let names = Arc::new(Value::list(
            vec![row("Ana Silva"), row("Kofi Mensah")],
            span,
        ));
        let snapshot = crate::engine::test_snapshot();
        let (builder, cx) =
            cx.add_window_view(|window, cx| StringsView::new(names, snapshot, None, window, cx));
        cx.run_until_parked();
        builder.update_in(cx, |builder, window, cx| {
            builder.pick_step(Step::Parse, window, cx);
        });
        cx.run_until_parked();
        (builder, cx)
    }

    /// Types `pattern` in the Pattern box, then lets the pause after typing
    /// go by when `pause` says so.
    fn type_pattern(
        builder: &Entity<StringsView>,
        pattern: &str,
        pause: bool,
        cx: &mut VisualTestContext,
    ) {
        builder.update_in(cx, |builder, window, cx| {
            builder
                .first
                .update(cx, |input, cx| input.set_value(pattern, window, cx));
            builder.run_preview(TYPING_PAUSE, cx);
        });
        if pause {
            cx.executor().advance_clock(TYPING_PAUSE);
        }
        cx.run_until_parked();
    }

    fn columns(builder: &Entity<StringsView>, cx: &VisualTestContext) -> Option<Vec<String>> {
        cx.read(|cx| {
            let builder = builder.read(cx);
            builder.preview.as_ref().map(|grid| grid.columns.clone())
        })
    }

    fn state(builder: &Entity<StringsView>, cx: &VisualTestContext) -> (bool, bool) {
        cx.read(|cx| {
            let builder = builder.read(cx);
            (builder.stale, builder.failed.is_some())
        })
    }

    /// The preview never empties while a pattern is typed: the last one
    /// stays, faded, while a brace is open and until a pause.
    #[gpui::test]
    fn typing_keeps_the_last_preview_until_a_new_one_runs(cx: &mut TestAppContext) {
        let (builder, cx) = parsing(cx);
        let first = || Some(vec!["name".to_string(), "first".to_string()]);

        type_pattern(&builder, "{first}", true, cx);
        assert_eq!(columns(&builder, cx), first());
        assert_eq!(state(&builder, cx), (false, false));

        type_pattern(&builder, "{first} {la", false, cx);
        assert_eq!(state(&builder, cx), (true, false), "faded while it waits");
        assert_eq!(columns(&builder, cx), first());

        // An open brace can't run, so nothing replaces the last preview.
        cx.executor().advance_clock(TYPING_PAUSE);
        cx.run_until_parked();
        assert_eq!(state(&builder, cx), (true, false));
        assert_eq!(columns(&builder, cx), first());

        type_pattern(&builder, "{first} {last}", true, cx);
        assert_eq!(state(&builder, cx), (false, false));
        assert_eq!(
            columns(&builder, cx),
            Some(vec!["name".into(), "first".into(), "last".into()])
        );
    }

    /// A pattern that fails says why over the last preview, which stays.
    #[gpui::test]
    fn a_failure_is_shown_over_the_last_preview(cx: &mut TestAppContext) {
        let (builder, cx) = parsing(cx);
        builder.update(cx, |builder, cx| builder.toggle_regex(cx));
        type_pattern(&builder, "(?<first>\\w+)", true, cx);
        let first = || Some(vec!["name".to_string(), "first".to_string()]);
        assert_eq!(columns(&builder, cx), first());

        type_pattern(&builder, "(?<first>\\w+", true, cx);

        assert_eq!(state(&builder, cx), (true, true));
        assert_eq!(columns(&builder, cx), first());
    }

    /// A click to another step drops a preview that no longer fits it.
    #[gpui::test]
    fn a_click_to_a_step_that_isnt_ready_drops_the_preview(cx: &mut TestAppContext) {
        let (builder, cx) = parsing(cx);
        type_pattern(&builder, "{first}", true, cx);

        builder.update_in(cx, |builder, window, cx| {
            builder.pick_step(Step::Substring, window, cx);
        });
        cx.run_until_parked();

        assert_eq!(columns(&builder, cx), None);
    }
}
