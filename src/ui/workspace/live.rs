//! Live Entries in the Transcript: the Live menu, the bar under a Live
//! Entry's source, and each rerun's result put in place of the last.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::{Icon, Selectable as _, Sizable as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, SharedString, Styled,
    Task, WeakEntity, div,
};
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use super::{BlockView, Workspace, note_text_view, view_id};
use crate::diff;
use crate::live::{Ran, Rerun, Trigger};
use crate::model::{BlockId, Body, EntryId, plain_text};
use crate::refine;
use crate::stages::StageError;
use crate::ui::Look;
use crate::ui::text::{TextKind, TextView};

/// How long the file watcher waits for a burst of changes to end.
const FILE_SETTLE: Duration = Duration::from_millis(200);
/// How long after a run a Live Entry that watches files ignores changes,
/// so one that writes where it watches does not run again and again.
const FILE_GAP: Duration = Duration::from_millis(500);

/// What a Live Entry's last run found.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    /// It has not run again yet.
    Waiting,
    /// Its result changed in this many places.
    Changed(usize),
    /// Its result is the same.
    Same,
    /// It failed, for this reason; the last result stays.
    Failed(SharedString),
}

/// An Entry that runs again on its own. Dropping it stops it.
pub(super) struct Live {
    trigger: Trigger,
    cancel: Arc<AtomicBool>,
    /// When the last run ended, as the clock read.
    ran_at: Option<SharedString>,
    outcome: Outcome,
    _task: Task<()>,
    _watcher: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        // A run still going on another thread stops at its next check.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Workspace {
    /// Makes an Entry Live: it runs again on a copy of the Session as it
    /// was when submitted, and each result replaces the last.
    pub(super) fn start_live(&mut self, entry: EntryId, trigger: Trigger, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let Some(snapshot) = self.entries[index].snapshot.clone() else {
            return;
        };
        // A trailing `table` would make the result text.
        let source = refine::base(
            &self.entries[index].source_text,
            self.entries[index].pipeline.as_deref(),
            None,
        )
        .to_string();
        // The first result's metadata carries its `table` flags and colors.
        let metadata = self.entries[index]
            .result
            .and_then(|result| self.table(entry, result, cx))
            .and_then(|table| table.read(cx).table().metadata.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let (wake, woken) = async_channel::unbounded::<()>();
        let watcher = match trigger {
            Trigger::Every(_) => None,
            Trigger::FilesChange => {
                let cwd = snapshot.engine_state.cwd(Some(&snapshot.stack));
                let watcher = cwd.map_err(|err| err.to_string()).and_then(|cwd| {
                    let mut watcher =
                        new_debouncer(FILE_SETTLE, None, move |events: DebounceEventResult| {
                            if events.is_ok_and(|events| !events.is_empty()) {
                                let _ = wake.try_send(());
                            }
                        })
                        .map_err(|err| err.to_string())?;
                    watcher
                        .watch(&cwd, RecursiveMode::NonRecursive)
                        .map_err(|err| err.to_string())?;
                    Ok(watcher)
                });
                match watcher {
                    Ok(watcher) => Some(watcher),
                    Err(err) => {
                        log::error!("watching the directory failed: {err}");
                        return;
                    }
                }
            }
        };
        let task = {
            let cancel = cancel.clone();
            cx.spawn(async move |this, cx| {
                let rerun = Rerun::new(&snapshot, &source, cancel.clone()).map(Arc::new);
                let rerun = match rerun {
                    Ok(rerun) => rerun,
                    Err(err) => {
                        let _ = this.update(cx, |this, cx| this.show_live(entry, Err(err), cx));
                        return;
                    }
                };
                loop {
                    match trigger {
                        Trigger::Every(interval) => cx.background_executor().timer(interval).await,
                        Trigger::FilesChange => {
                            if woken.recv().await.is_err() {
                                return;
                            }
                        }
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let job = {
                        let rerun = rerun.clone();
                        let metadata = metadata.clone();
                        cx.background_executor()
                            .spawn(async move { rerun.run(metadata.as_deref()) })
                    };
                    let ran = job.await;
                    if this
                        .update(cx, |this, cx| this.show_live(entry, ran, cx))
                        .is_err()
                    {
                        return;
                    }
                    if trigger == Trigger::FilesChange {
                        // Changes the run made itself arrive within the gap.
                        cx.background_executor().timer(FILE_GAP).await;
                        while woken.try_recv().is_ok() {}
                    }
                }
            })
        };
        self.entries[index].live = Some(Live {
            trigger,
            cancel,
            ran_at: None,
            outcome: Outcome::Waiting,
            _task: task,
            _watcher: watcher,
        });
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Stops a Live Entry, leaving its last result.
    pub(super) fn stop_live(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        if let Some(index) = self.position(entry)
            && self.entries[index].live.take().is_some()
        {
            self.list.remeasure_items(index..index + 1);
            cx.notify();
        }
    }

    /// Puts a rerun's result in place of the Entry's result, or notes why
    /// it failed.
    fn show_live(&mut self, entry: EntryId, ran: Result<Ran, StageError>, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let outcome = match (ran, self.entries[index].result) {
            (Err(err), _) => Outcome::Failed(err.to_string().into()),
            (Ok(ran), Some(result)) => self.put_result(index, result, ran, cx),
            (Ok(Ran { body: None, .. }), None) => Outcome::Same,
            // The first run showed nothing, such as an empty list; this one
            // has a result to show.
            (Ok(ran), None) => {
                let result = self.local_block_id();
                self.entries[index].result = Some(result);
                self.put_result(index, result, ran, cx)
            }
        };
        if let Some(live) = self.entries[index].live.as_mut() {
            live.outcome = outcome;
            live.ran_at = nu_protocol::DateTime::now()
                .format("%H:%M:%S")
                .ok()
                .map(SharedString::from);
        }
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Shows a rerun's result in Block `id` of the Entry at `index`.
    fn put_result(
        &mut self,
        index: usize,
        id: BlockId,
        ran: Ran,
        cx: &mut Context<Self>,
    ) -> Outcome {
        let entry = self.entries[index].id;
        let value = Some(ran.value.clone());
        match ran.body {
            Some(Body::Table(table)) => {
                let Some(drawn) = self.table(entry, id, cx) else {
                    let view = self.table_block_view(entry, index, id, table, value, cx);
                    self.put_view(index, id, view, cx);
                    return Outcome::Changed(1);
                };
                let changed = diff::changed_cells(drawn.read(cx).table(), &table);
                let count = changed.len();
                drawn.update(cx, |drawn, cx| {
                    drawn.replace(table, value, changed);
                    cx.notify();
                });
                // A table shown as text draws its text again from the new
                // value; a chart follows its table on its own.
                self.entries[index].alternates.retain(|view| {
                    !matches!(view, BlockView::Text(_)) || view_id(view, cx) != Some(id)
                });
                let as_text = self.entries[index].blocks.iter().any(|view| {
                    matches!(view, BlockView::Text(text)
                        if text.read(cx).id() == id && text.read(cx).table_request().is_some())
                });
                if as_text {
                    self.render_text(entry, id, cx);
                }
                match count {
                    0 => Outcome::Same,
                    count => Outcome::Changed(count),
                }
            }
            Some(Body::Text(lines)) => {
                self.put_text_result(index, id, TextKind::Plain, lines, value, cx)
            }
            Some(Body::Markdown(lines)) => {
                self.put_text_result(index, id, TextKind::Markdown, lines, value, cx)
            }
            Some(Body::Error(lines)) => {
                self.put_text_result(index, id, TextKind::Error, lines, value, cx)
            }
            Some(Body::Note(note)) => self.put_note(index, id, note, ran.value, cx),
            None => self.put_note(index, id, "nothing".into(), ran.value, cx),
            // A rerun's output is captured, so no program gets a terminal.
            Some(Body::Terminal(_)) => Outcome::Same,
        }
    }

    /// Shows a Note as a rerun's result. It shows as Text, since a Note has
    /// no id to find it by the next time.
    fn put_note(
        &mut self,
        index: usize,
        id: BlockId,
        note: SharedString,
        value: Arc<nu_protocol::Value>,
        cx: &mut Context<Self>,
    ) -> Outcome {
        let blocks = &self.entries[index].blocks;
        let same = blocks.iter().any(|view| match view {
            BlockView::Note(shown) => *shown == note,
            BlockView::Text(text) => {
                text.read(cx).id() == id && text.read(cx).plain_text() == note.as_ref()
            }
            BlockView::Table(_)
            | BlockView::Terminal(_)
            | BlockView::Chart(_)
            | BlockView::Ask(_) => false,
        });
        let view = note_text_view(id, note, value, cx);
        self.put_view(index, id, view, cx);
        if same {
            Outcome::Same
        } else {
            Outcome::Changed(1)
        }
    }

    /// Shows text as a rerun's result, in place when the Block already
    /// shows text of the same kind.
    fn put_text_result(
        &mut self,
        index: usize,
        id: BlockId,
        kind: TextKind,
        lines: Vec<crate::model::Line>,
        value: Option<Arc<nu_protocol::Value>>,
        cx: &mut Context<Self>,
    ) -> Outcome {
        let shown = self.entries[index]
            .blocks
            .iter()
            .find_map(|view| match view {
                BlockView::Text(text)
                    if text.read(cx).id() == id
                        && text.read(cx).kind() == kind
                        && text.read(cx).table_request().is_none() =>
                {
                    Some(text.clone())
                }
                BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            });
        match shown {
            Some(text) => {
                let same = text.read(cx).plain_text() == plain_text(&lines);
                text.update(cx, |text, cx| {
                    text.replace(lines, value);
                    cx.notify();
                });
                if same {
                    Outcome::Same
                } else {
                    Outcome::Changed(1)
                }
            }
            None => {
                let view = BlockView::Text(cx.new(|_| TextView::new(id, kind, lines, value)));
                self.put_view(index, id, view, cx);
                Outcome::Changed(1)
            }
        }
    }

    /// Puts `view` where Block `id` is shown, or, when it is not, such as a
    /// note without an id, in place of the last note or at the end.
    fn put_view(&mut self, index: usize, id: BlockId, view: BlockView, cx: &mut Context<Self>) {
        let entry = &mut self.entries[index];
        entry
            .alternates
            .retain(|alternate| view_id(alternate, cx) != Some(id));
        let at = entry
            .blocks
            .iter()
            .position(|shown| view_id(shown, cx) == Some(id))
            .or_else(|| {
                entry
                    .blocks
                    .iter()
                    .rposition(|shown| matches!(shown, BlockView::Note(_)))
            });
        match at {
            Some(at) => entry.blocks[at] = view,
            None => entry.blocks.push(view),
        }
    }

    /// The Live button: a menu of when to run again, and Stop.
    pub(super) fn live_button(&self, entry: EntryId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let index = self.position(entry)?;
        let shown = &self.entries[index];
        if !shown.watchable {
            return None;
        }
        let current = shown.live.as_ref().map(|live| live.trigger);
        let this: WeakEntity<Self> = cx.entity().downgrade();
        Some(
            Button::new(("live", entry.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::RefreshCw))
                .label("Live")
                .selected(current.is_some())
                .tooltip("Run this again on its own, as it ran first")
                .dropdown_menu(move |menu: PopupMenu, _, _| {
                    let item = |label: String, trigger: Option<Trigger>| {
                        let this = this.clone();
                        PopupMenuItem::new(label)
                            .checked(trigger.is_some() && trigger == current)
                            .on_click(move |_, _, cx: &mut App| {
                                let _ = this.update(cx, |this, cx| match trigger {
                                    Some(trigger) => this.start_live(entry, trigger, cx),
                                    None => this.stop_live(entry, cx),
                                });
                            })
                    };
                    let menu = Trigger::INTERVALS.into_iter().fold(menu, |menu, interval| {
                        let trigger = Trigger::Every(interval);
                        menu.item(item(format!("Run {}", trigger.label()), Some(trigger)))
                    });
                    let menu = menu.item(item(
                        format!("Run {}", Trigger::FilesChange.label()),
                        Some(Trigger::FilesChange),
                    ));
                    match current {
                        Some(_) => menu.separator().item(item("Stop".to_string(), None)),
                        None => menu,
                    }
                })
                .into_any_element(),
        )
    }

    /// The line under a Live Entry's source: when it runs, when it last
    /// ran and what changed, with Stop.
    pub(super) fn live_bar(&self, entry: EntryId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let live = self.entries[self.position(entry)?].live.as_ref()?;
        let look = cx.global::<Look>();
        let palette = &look.palette;
        let ran = match &live.ran_at {
            Some(at) => format!("\u{00b7} ran at {at}"),
            None => String::new(),
        };
        let (outcome, color) = match &live.outcome {
            Outcome::Waiting => (String::new(), palette.muted),
            Outcome::Same => ("\u{00b7} no change".to_string(), palette.muted),
            Outcome::Changed(1) => ("\u{00b7} 1 change".to_string(), palette.ink),
            Outcome::Changed(count) => (format!("\u{00b7} {count} changes"), palette.ink),
            Outcome::Failed(err) => (format!("\u{00b7} failed: {err}"), palette.danger),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_size(look.font_size * 0.8)
                .child(
                    div()
                        .text_color(palette.accent)
                        .child(format!("Live, {}", live.trigger.label())),
                )
                .child(div().text_color(palette.muted).child(ran))
                .child(div().text_color(color).child(outcome))
                .child(
                    Button::new(("live-stop", entry.0))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(gpui::assets::IconName::Square))
                        .label("Stop")
                        .on_click(cx.listener(move |this, _, _, cx| this.stop_live(entry, cx))),
                )
                .into_any_element(),
        )
    }
}
