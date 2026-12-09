//! The Effects panel: what a pipeline would change outside jake, found by an
//! Effect Probe, with each file it would write compared with the file on
//! disk.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FontWeight, Hsla, IntoElement,
    ParentElement, Render, SharedString, Styled, Task, Window, div, px,
};

use super::table::TableView;
use super::{LocalIds, Look, MonoText as _, lines_element};
use crate::diff::Comparison;
use crate::effects::{self, EffectKind, Outcome, Report};
use crate::engine::Snapshot;
use crate::model::Line;

/// The most paths an effect lists before saying how many more there are.
const SHOWN_TARGETS: usize = 8;
/// The most lines of a text comparison shown under its write.
const SHOWN_LINES: usize = 40;
/// The rows a table comparison shows before it scrolls, header included.
const SHOWN_ROWS: usize = 9;

/// What the panel tells whoever shows it.
#[derive(Clone, Debug)]
pub enum EffectsEvent {
    /// Its height may have changed.
    Resized,
    /// The person closed it.
    Close,
}

/// How a write's file would change, ready to draw.
enum Shown {
    Table(Entity<TableView>),
    Lines(Vec<Line>, usize),
    Note(SharedString),
}

/// The Effects panel for one source.
pub struct EffectsView {
    source: SharedString,
    report: Option<Report>,
    /// Each write's comparison, by its effect's place.
    shown: Vec<(usize, Shown)>,
    cancel: Arc<AtomicBool>,
    _probe: Task<()>,
}

impl EventEmitter<EffectsEvent> for EffectsView {}

impl Drop for EffectsView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl EffectsView {
    /// A panel that runs `source` as an Effect Probe on a copy of
    /// `snapshot`, off the UI thread, and shows what it finds.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session to copy.
    /// * `source` - The whole source.
    /// * `ids` - Where the comparison tables get their Block ids.
    /// * `cx` - The panel's context.
    pub fn new(
        snapshot: Snapshot,
        source: impl Into<SharedString>,
        ids: LocalIds,
        cx: &mut Context<Self>,
    ) -> Self {
        let source: SharedString = source.into();
        let cancel = Arc::new(AtomicBool::new(false));
        let running = {
            let source = source.clone();
            let cancel = cancel.clone();
            cx.background_spawn(async move { effects::probe(&snapshot, &source, cancel) })
        };
        let probe = cx.spawn(async move |this, cx| {
            let report = running.await;
            let _ = this.update(cx, |this, cx| this.show(report, &ids, cx));
        });
        Self {
            source,
            report: None,
            shown: Vec::new(),
            cancel,
            _probe: probe,
        }
    }

    /// The source it probed.
    pub fn source(&self) -> &str {
        &self.source
    }

    fn show(&mut self, report: Report, ids: &LocalIds, cx: &mut Context<Self>) {
        let look = cx.global::<Look>().clone();
        let abbreviated = look.abbreviated_rows;
        self.shown = report
            .comparisons
            .iter()
            .map(|write| {
                let shown = match &write.comparison {
                    Comparison::Tables(found) if found.is_same() => {
                        Shown::Note("the same rows as now".into())
                    }
                    Comparison::Tables(found) => {
                        let table = found.table.clone();
                        let marks = found.marks.clone();
                        let id = ids.next();
                        Shown::Table(cx.new(|_| {
                            let mut view = TableView::new(id, table, None, abbreviated);
                            view.set_marks(marks);
                            view.cap_rows(SHOWN_ROWS, &look);
                            view
                        }))
                    }
                    Comparison::Texts(found) if found.lines.is_empty() => {
                        Shown::Note("the same text as now".into())
                    }
                    Comparison::Texts(found) => {
                        let hidden = found.lines.len().saturating_sub(SHOWN_LINES);
                        Shown::Lines(
                            found.lines.iter().take(SHOWN_LINES).cloned().collect(),
                            hidden,
                        )
                    }
                };
                (write.effect, shown)
            })
            .collect();
        self.report = Some(report);
        cx.emit(EffectsEvent::Resized);
        cx.notify();
    }

    /// The color an effect's verb is drawn in: red for what can't be
    /// undone from jake, the accent for writes, muted for the rest.
    fn verb_color(kind: EffectKind, look: &Look) -> Hsla {
        match kind {
            EffectKind::Delete | EffectKind::Run | EffectKind::Send => look.palette.danger,
            EffectKind::Write
            | EffectKind::Append
            | EffectKind::Trash
            | EffectKind::Move
            | EffectKind::Copy => look.palette.accent,
            EffectKind::MakeDir | EffectKind::Touch | EffectKind::Store => look.palette.muted,
        }
    }

    fn render_effect(&self, index: usize, look: &Look) -> AnyElement {
        let palette = &look.palette;
        let Some(effect) = self
            .report
            .as_ref()
            .and_then(|report| report.effects.get(index))
        else {
            return div().into_any_element();
        };
        let hidden = effect.targets.len().saturating_sub(SHOWN_TARGETS);
        let targets = effect
            .targets
            .iter()
            .take(SHOWN_TARGETS)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let compared = self
            .shown
            .iter()
            .find(|(effect, _)| *effect == index)
            .map(|(_, shown)| match shown {
                Shown::Table(table) => table.clone().into_any_element(),
                Shown::Lines(lines, more) => div()
                    .flex()
                    .flex_col()
                    .mono_text(look)
                    .text_size(look.font_size * 0.86)
                    .child(lines_element(format!("effect-{index}"), lines, look))
                    .when(*more > 0, |this| {
                        this.child(
                            div()
                                .text_color(palette.faint)
                                .child(format!("... {more} more lines")),
                        )
                    })
                    .into_any_element(),
                Shown::Note(note) => div()
                    .text_color(palette.faint)
                    .italic()
                    .child(note.clone())
                    .into_any_element(),
            });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Self::verb_color(effect.kind, look))
                            .child(effect.kind.verb()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .mono_text(look)
                            .text_color(palette.ink)
                            .child(targets),
                    )
                    .when(hidden > 0, |this| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(palette.muted)
                                .child(format!("and {hidden} more")),
                        )
                    })
                    .when(!effect.detail.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(palette.muted)
                                .child(effect.detail.clone()),
                        )
                    }),
            )
            .children(compared.map(|compared| div().pl_4().child(compared)))
            .into_any_element()
    }
}

impl Render for EffectsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let (icon_color, summary): (Hsla, SharedString) = match &self.report {
            None => (palette.accent, "Looking for what it would change...".into()),
            Some(report) => (
                match &report.outcome {
                    Outcome::Finished if report.effects.is_empty() => palette.success,
                    Outcome::Finished => palette.accent,
                    Outcome::Stopped(_) | Outcome::Held(_) | Outcome::Failed(_) => palette.danger,
                },
                report.summary().into(),
            ),
        };
        let count = self
            .report
            .as_ref()
            .map_or(0, |report| report.effects.len());
        div()
            .flex()
            .flex_col()
            .gap_2()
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
                        Icon::new(match self.report {
                            None => IconName::LoaderCircle,
                            Some(_) => IconName::Zap,
                        })
                        .xsmall()
                        .text_color(icon_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(palette.ink)
                            .child(summary),
                    )
                    .child(
                        Button::new("effects-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(EffectsEvent::Close))),
                    ),
            )
            .children((0..count).map(|index| self.render_effect(index, &look)))
    }
}
