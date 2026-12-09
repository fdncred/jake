//! The Stage strip: a pipeline's Stages as a row of chips, each saying what
//! it passed on. Under an Entry, clicking a chip shows that Stage's output;
//! under the Prompt Editor, the strip previews the pipeline being typed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::assets::IconName;
use gpui::component::tooltip::Tooltip;
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement as _, Styled, Task, Window, div, px,
};
use nu_protocol::{ShellError, Value};

use super::{Look, MonoText as _};
use crate::engine::Snapshot;
use crate::stages::{self, Output, Pipeline, Probe, Stage, StageError};

/// How long a Probe of the pipeline being typed may run before it stops.
const LIVE_BUDGET: Duration = Duration::from_secs(2);

/// What is known of one Stage's output.
#[derive(Clone, Debug)]
enum StageStatus {
    /// Not run yet.
    Waiting,
    /// Running now.
    Running,
    /// What it passed on.
    Done(Output),
    /// Why it failed.
    Failed(SharedString),
}

/// Where a strip is shown, which decides what it runs on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripMode {
    /// Under an Entry: safe Stages run when it opens, the rest on a click,
    /// and a click on a Stage that ran shows its output.
    Entry,
    /// Under the Prompt Editor: only safe Stages run, for a short while.
    Live,
}

/// What the strip tells the workspace.
#[derive(Clone, Debug)]
pub enum StripEvent {
    /// Show what a Stage passed on, as `(index, output)`, or nothing.
    Show(Option<(usize, Output)>),
    /// The strip's height may have changed.
    Resized,
}

/// A pipeline's Stages, run one at a time on a copy of the Session.
pub struct StageStrip {
    /// The Session the Stages run in.
    snapshot: Snapshot,
    pipeline: Arc<Pipeline>,
    statuses: Vec<StageStatus>,
    /// The Probe, while no Stage runs; a running Stage has it on another
    /// thread.
    probe: Option<Probe>,
    cancel: Arc<AtomicBool>,
    mode: StripMode,
    /// The last Stage to run before stopping.
    target: usize,
    /// The Stage whose output is shown.
    shown: Option<usize>,
    /// A Stage to show once it has run.
    show_when_done: Option<usize>,
    /// Set once a Stage fails: later ones have no input to run on.
    halted: bool,
    /// Whether Stages that change things outside jake run anyway, with
    /// those changes only recorded, as in an Effect Probe.
    record: bool,
    running: Option<Task<()>>,
    _deadline: Option<Task<()>>,
}

impl EventEmitter<StripEvent> for StageStrip {}

impl Drop for StageStrip {
    fn drop(&mut self) {
        // A Stage still running on another thread stops at its next check.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl StageStrip {
    /// A strip for `pipeline` that starts running its safe Stages.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session the pipeline runs in: as it was when an
    ///   Entry was submitted, or as it is now for the Prompt Editor.
    /// * `pipeline` - The Stages.
    /// * `result` - The Entry's own result, which stands for the last
    ///   Stage so it does not run again.
    /// * `mode` - Where the strip is shown.
    /// * `record` - Whether Stages that change things outside jake run
    ///   unasked, recording what they would change instead.
    /// * `cx` - The strip's context.
    pub fn new(
        snapshot: &Snapshot,
        pipeline: Arc<Pipeline>,
        result: Option<Arc<Value>>,
        mode: StripMode,
        record: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut strip = Self::build(snapshot, pipeline, result, mode, record, cx);
        strip.start(cx);
        strip
    }

    /// A strip under the Prompt Editor that takes the place of `earlier`,
    /// keeping what the Stages it shares with it passed on, so an edit in a
    /// later Stage, as a scrub makes, runs only from there.
    ///
    /// # Arguments
    ///
    /// * `earlier` - The strip the Prompt Editor showed before the edit.
    /// * `snapshot` - The Session the pipeline runs in.
    /// * `pipeline` - The Stages after the edit.
    /// * `record` - As for [`Self::new`].
    /// * `cx` - The strip's context.
    pub fn after(
        earlier: &Entity<Self>,
        snapshot: &Snapshot,
        pipeline: Arc<Pipeline>,
        record: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let kept = earlier.read(cx).kept_for(snapshot, &pipeline, record);
        let mut strip = Self::build(snapshot, pipeline, None, StripMode::Live, record, cx);
        if let (Some(StageStatus::Done(last)), Some(probe)) = (kept.last(), &mut strip.probe) {
            probe.resume_at(kept.len(), last.clone());
            strip.statuses[..kept.len()].clone_from_slice(&kept);
        }
        strip.start(cx);
        strip
    }

    /// What this strip's first Stages passed on that a strip for `pipeline`
    /// in `snapshot` can keep: those that read the same and finished.
    fn kept_for(&self, snapshot: &Snapshot, pipeline: &Pipeline, record: bool) -> Vec<StageStatus> {
        let same_session = Arc::ptr_eq(&self.snapshot.engine_state, &snapshot.engine_state)
            && Arc::ptr_eq(&self.snapshot.stack, &snapshot.stack)
            && self.record == record;
        let shared = match same_session {
            true => stages::shared_stages(pipeline, &self.pipeline),
            false => 0,
        };
        self.statuses[..shared]
            .iter()
            .take_while(|status| matches!(status, StageStatus::Done(_)))
            .cloned()
            .collect()
    }

    fn build(
        snapshot: &Snapshot,
        pipeline: Arc<Pipeline>,
        result: Option<Arc<Value>>,
        mode: StripMode,
        record: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut statuses = vec![StageStatus::Waiting; pipeline.stages.len()];
        if let (Some(value), Some(last)) = (result, statuses.last_mut()) {
            *last = StageStatus::Done(Output {
                value,
                truncated: false,
                metadata: None,
                effects: Arc::default(),
            });
        }
        let deadline = (mode == StripMode::Live).then(|| {
            let cancel = cancel.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(LIVE_BUDGET).await;
                cancel.store(true, Ordering::Relaxed);
            })
        });
        Self {
            snapshot: snapshot.clone(),
            probe: Some(Probe::new(
                snapshot,
                pipeline.clone(),
                cancel.clone(),
                record,
            )),
            pipeline,
            statuses,
            cancel,
            mode,
            target: 0,
            shown: None,
            show_when_done: None,
            halted: false,
            record,
            running: None,
            _deadline: deadline,
        }
    }

    /// Starts running the Stages that run without asking.
    fn start(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.last_safe_waiting() {
            self.run_to(target, cx);
        }
    }

    /// The pipeline the strip shows.
    pub fn pipeline(&self) -> &Pipeline {
        &self.pipeline
    }

    /// The Stage whose output was last asked to be shown, if any.
    pub fn shown(&self) -> Option<usize> {
        self.shown
    }

    /// Whether a Stage runs without a click: it only reads and computes,
    /// or what it changes is recorded instead.
    fn runs_unasked(&self, stage: &Stage) -> bool {
        if self.record {
            stage.recordable
        } else {
            stage.safe
        }
    }

    /// The last Stage that runs unasked and has not run.
    fn last_safe_waiting(&self) -> Option<usize> {
        self.pipeline
            .stages
            .iter()
            .zip(&self.statuses)
            .rposition(|(stage, status)| {
                self.runs_unasked(stage) && matches!(status, StageStatus::Waiting)
            })
    }

    /// Runs the Stages up to `target`, one at a time on another thread.
    fn run_to(&mut self, target: usize, cx: &mut Context<Self>) {
        self.target = self.target.max(target);
        if self.running.is_some() {
            return;
        }
        self.running = Some(cx.spawn(async move |this, cx| {
            loop {
                let probe = this
                    .update(cx, |this, cx| this.take_probe_for_next(cx))
                    .ok()
                    .flatten();
                let Some(mut probe) = probe else {
                    break;
                };
                let (probe, step) = cx
                    .background_executor()
                    .spawn(async move {
                        let step = probe.step();
                        (probe, step)
                    })
                    .await;
                let more = this
                    .update(cx, |this, cx| this.record(probe, step, cx))
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
            let _ = this.update(cx, |this, _| this.running = None);
        }));
    }

    /// Hands out the Probe when the next Stage is within the target, and
    /// marks that Stage running.
    fn take_probe_for_next(&mut self, cx: &mut Context<Self>) -> Option<Probe> {
        let next = self.probe.as_ref()?.next();
        if self.halted || next > self.target || next >= self.statuses.len() {
            return None;
        }
        self.statuses[next] = StageStatus::Running;
        cx.notify();
        let mut probe = self.probe.take()?;
        // A Stage that waits for a click runs for real once clicked, as it
        // would with nothing recorded, and so does every one after it.
        if self.record && !self.runs_unasked(&self.pipeline.stages[next]) {
            self.record = false;
            probe.stop_recording();
        }
        Some(probe)
    }

    /// Keeps what a Stage passed on. Returns whether to run the next.
    fn record(
        &mut self,
        probe: Probe,
        step: Option<(usize, Result<Output, StageError>)>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.probe = Some(probe);
        let Some((index, result)) = step else {
            return false;
        };
        let more = result.is_ok();
        self.halted |= !more;
        self.statuses[index] = match result {
            Ok(output) => StageStatus::Done(output),
            Err(StageError::Shell(ShellError::Interrupted { .. })) => {
                StageStatus::Failed("stopped: it ran too long".into())
            }
            Err(err) => StageStatus::Failed(err.to_string().into()),
        };
        if self.show_when_done == Some(index) {
            self.show_when_done = None;
            self.show(index, cx);
        }
        cx.emit(StripEvent::Resized);
        cx.notify();
        more
    }

    /// Shows Stage `index`'s output, or hides it when it is shown.
    fn show(&mut self, index: usize, cx: &mut Context<Self>) {
        let StageStatus::Done(output) = &self.statuses[index] else {
            return;
        };
        if self.shown == Some(index) {
            self.shown = None;
            cx.emit(StripEvent::Show(None));
        } else {
            self.shown = Some(index);
            cx.emit(StripEvent::Show(Some((index, output.clone()))));
        }
        cx.notify();
    }

    fn click(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.mode == StripMode::Live {
            return;
        }
        match self.statuses[index] {
            StageStatus::Done(_) => self.show(index, cx),
            StageStatus::Waiting if !self.halted => {
                self.show_when_done = Some(index);
                self.run_to(index, cx);
            }
            StageStatus::Waiting | StageStatus::Running | StageStatus::Failed(_) => {}
        }
    }

    /// One Stage's chip.
    fn chip(&self, index: usize, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let stage = &self.pipeline.stages[index];
        let shown = self.shown == Some(index);
        let live = self.mode == StripMode::Live;
        let (status, tip): (AnyElement, Option<SharedString>) = match &self.statuses[index] {
            StageStatus::Done(output) if !output.effects.is_empty() => (
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .text_color(palette.accent)
                    .child(Icon::new(IconName::Zap).xsmall())
                    .child(effects_label(&output.effects))
                    .into_any_element(),
                Some(
                    format!(
                        "Recorded, not done: {}",
                        output
                            .effects
                            .iter()
                            .map(crate::effects::Effect::summary)
                            .collect::<Vec<_>>()
                            .join("; ")
                    )
                    .into(),
                ),
            ),
            StageStatus::Done(output) => (
                div()
                    .text_color(palette.muted)
                    .child(output.summary())
                    .into_any_element(),
                Some(match live {
                    true => "A preview. To see what this Stage passed on, run the pipeline and \
                             open Stages on its Entry"
                        .into(),
                    false => "Show what this Stage passed on".into(),
                }),
            ),
            StageStatus::Running => (
                Icon::new(IconName::LoaderCircle)
                    .xsmall()
                    .text_color(palette.accent)
                    .into_any_element(),
                None,
            ),
            StageStatus::Failed(message) => (
                div()
                    .text_color(palette.danger)
                    .child("error")
                    .into_any_element(),
                Some(message.clone()),
            ),
            StageStatus::Waiting if self.halted => (
                div()
                    .text_color(palette.faint)
                    .child("-")
                    .into_any_element(),
                Some("An earlier Stage failed".into()),
            ),
            StageStatus::Waiting if self.runs_unasked(stage) => (
                div()
                    .text_color(palette.faint)
                    .child("...")
                    .into_any_element(),
                None,
            ),
            StageStatus::Waiting if live => self.held(stage, look),
            StageStatus::Waiting => (
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .text_color(palette.accent)
                    .child(Icon::new(IconName::Play).xsmall())
                    .child("run")
                    .into_any_element(),
                Some("Runs this Stage and those before it again, with whatever they change".into()),
            ),
        };
        let clickable = !live
            && match self.statuses[index] {
                StageStatus::Done(_) => true,
                StageStatus::Waiting => !self.halted,
                StageStatus::Running | StageStatus::Failed(_) => false,
            };
        let (border, background) = if shown {
            (palette.accent, palette.accent_soft)
        } else {
            (palette.border, palette.surface)
        };
        div()
            .id(("stage", index))
            .flex()
            .items_center()
            .gap_1p5()
            .h(look.line_height())
            .px_2()
            .rounded(px(5.))
            .border_1()
            .border_color(border)
            .bg(background)
            .child(
                div()
                    .mono_text(look)
                    .text_color(palette.ink)
                    .child(stage.label.clone()),
            )
            .child(status)
            .when(clickable, |this| {
                this.cursor_pointer()
                    .hover(|style| style.border_color(palette.accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.click(index, cx)))
            })
            .when_some(tip, |this, tip| {
                this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .into_any_element()
    }
}

impl StageStrip {
    /// The status of a Stage the preview doesn't run, and the tooltip that
    /// says why. The Stage that stops it names what it holds; those after it
    /// point back to that.
    fn held(&self, stage: &Stage, look: &Look) -> (AnyElement, Option<SharedString>) {
        let palette = &look.palette;
        let not_previewed = || {
            div()
                .text_color(palette.faint)
                .child("not previewed")
                .into_any_element()
        };
        let hold = if self.record {
            &self.pipeline.record_hold
        } else {
            &self.pipeline.hold
        };
        match hold {
            Some(hold) if stage.range.contains(&hold.at) => (
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .text_color(palette.muted)
                    .child(Icon::new(IconName::Info).xsmall())
                    .child(hold.kind.label())
                    .into_any_element(),
                Some(
                    format!(
                        "Not previewed: {}. Only commands that read and compute run as you type",
                        hold.reason(),
                    )
                    .into(),
                ),
            ),
            Some(hold) => (
                not_previewed(),
                Some(format!("Not previewed: it comes after `{}`", hold.text).into()),
            ),
            None => (not_previewed(), None),
        }
    }
}

/// A chip's few words for what a Stage would change, such as `would write
/// data.csv` or `would delete 14 paths`.
fn effects_label(effects: &[crate::effects::Effect]) -> String {
    match effects {
        [] => String::new(),
        [only] if only.targets.len() <= 1 => format!("would {}", only.summary()),
        [only] => format!("would {} {} paths", only.kind.verb(), only.targets.len()),
        [first, ..] => format!("would {} and {} more", first.kind.verb(), effects.len() - 1),
    }
}

impl Render for StageStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let count = self.statuses.len();
        let mut children = Vec::with_capacity(count * 2);
        for index in 0..count {
            if index > 0 {
                children.push(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(palette.faint)
                        .into_any_element(),
                );
            }
            children.push(self.chip(index, &look, cx));
        }
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .text_size(look.font_size * 0.8)
            .children(children)
    }
}
