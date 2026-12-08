//! The Row Trace panel under an Entry: what became of one row of a Stage's
//! output in each Stage after it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Sizable as _};
use gpui::{
    AnyElement, AppContext as _, Context, EventEmitter, Hsla, IntoElement, ParentElement, Render,
    SharedString, Styled, Task, Window, div, px,
};
use nu_protocol::Value;

use super::{Look, MonoText as _};
use crate::engine::Snapshot;
use crate::stages::Pipeline;
use crate::trace::{self, Fate, Reason, Step};

/// What the panel asks of the workspace.
#[derive(Clone, Debug)]
pub enum TraceEvent {
    /// The person closed it.
    Close,
    /// Its height changed, once the trace finished.
    Resized,
}

/// A Row Trace of one row, run off the UI thread.
pub struct TraceView {
    pipeline: Arc<Pipeline>,
    /// The Stage whose output holds the row.
    from: usize,
    row: usize,
    steps: Option<Vec<Step>>,
    cancel: Arc<AtomicBool>,
    _trace: Task<()>,
}

impl EventEmitter<TraceEvent> for TraceView {}

impl Drop for TraceView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl TraceView {
    /// Starts tracing row `row` of Stage `from`'s output.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session the Entry ran in.
    /// * `pipeline` - The Entry's Stages.
    /// * `from` - The Stage whose output holds the row.
    /// * `output` - That output.
    /// * `row` - The row, counting from 0.
    pub fn new(
        snapshot: Snapshot,
        pipeline: Arc<Pipeline>,
        from: usize,
        output: Arc<Value>,
        row: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let tracing = {
            let (pipeline, cancel) = (pipeline.clone(), cancel.clone());
            cx.background_spawn(async move {
                trace::trace(&snapshot, pipeline, from, output, row, cancel)
            })
        };
        let task = cx.spawn(async move |this, cx| {
            let steps = tracing.await;
            let _ = this.update(cx, |this, cx| {
                this.steps = Some(steps);
                cx.emit(TraceEvent::Resized);
                cx.notify();
            });
        });
        Self {
            pipeline,
            from,
            row,
            steps: None,
            cancel,
            _trace: task,
        }
    }

    /// One Stage's line: its source, then what became of the row there.
    fn render_step(&self, step: &Step, look: &Look) -> AnyElement {
        let palette = &look.palette;
        let (text, color, reasons): (String, Hsla, &[Reason]) = match &step.fate {
            Fate::Kept(row) => (format!("row {row}"), palette.muted, &[]),
            Fate::Grouped { row, column } => (
                format!("in the {column} of row {row}, which it follows from here"),
                palette.muted,
                &[],
            ),
            Fate::Dropped(reasons) => ("dropped".into(), palette.danger, reasons),
            Fate::Folded(summary) => (format!("folded into {summary}"), palette.muted, &[]),
            Fate::Stopped(why) => (format!("not followed: {why}"), palette.faint, &[]),
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(260.))
                            .flex_none()
                            .mono_text(look)
                            .text_color(palette.ink)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.pipeline.stages[step.stage].label.clone()),
                    )
                    .child(div().text_color(color).child(text)),
            )
            .children(reasons.iter().map(|reason| {
                div()
                    .pl(px(272.))
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .children(
                        reason
                            .code
                            .clone()
                            .map(|code| div().mono_text(look).text_color(palette.ink).child(code)),
                    )
                    .child(div().text_color(palette.muted).child(reason.text.clone()))
            }))
            .into_any_element()
    }
}

impl Render for TraceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let title: SharedString = format!(
            "Row {} of Stage {}: {}",
            self.row,
            self.from + 1,
            self.pipeline.stages[self.from].label
        )
        .into();
        let lines: Vec<AnyElement> = match &self.steps {
            None => vec![
                div()
                    .text_color(palette.muted)
                    .child("Following the row...")
                    .into_any_element(),
            ],
            Some(steps) if steps.is_empty() => vec![
                div()
                    .text_color(palette.muted)
                    .child("No Stage comes after it.")
                    .into_any_element(),
            ],
            Some(steps) => steps
                .iter()
                .map(|step| self.render_step(step, &look))
                .collect(),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(px(6.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .text_size(look.font_size * 0.86)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Route)
                            .xsmall()
                            .text_color(palette.accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(palette.ink)
                            .child(title),
                    )
                    .child(
                        Button::new("trace-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TraceEvent::Close))),
                    ),
            )
            .children(lines)
    }
}
