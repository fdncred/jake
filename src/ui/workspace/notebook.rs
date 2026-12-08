//! The Transcript as a notebook: an Entry run again in its place, an Entry
//! edited and run again with the ones after it, and notebooks saved, opened
//! and exported.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::component::{Icon, Selectable as _, Sizable as _, WindowExt as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, PathPromptOptions,
    SharedString, Styled, Window, div,
};
use nu_protocol::Value;
use nu_protocol::engine::StateWorkingSet;
use nuon::ToNuonConfig;

use super::{BlockView, Entry, EntryKind, EntryState, Workspace, highlight_lines};
use crate::copy::{self, Conversion};
use crate::engine::{Snapshot, Status};
use crate::format::Formatter;
use crate::model::{Block, Body, EntryId, Line};
use crate::notebook::{self, Notebook, Output, SavedEntry, Shown};
use crate::ui::text::TextKind;
use crate::ui::{Look, MonoText as _};

/// Why an Entry's output may not be what its pipeline gives now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outdated {
    /// Opened from a notebook and not run here.
    Opened,
    /// Waiting to run again after the Entries above it.
    Waiting,
    /// Not run again, because an Entry above it failed or was stopped.
    Skipped,
}

impl Outdated {
    fn label(self) -> &'static str {
        match self {
            Self::Opened => "from notebook",
            Self::Waiting => "waiting",
            Self::Skipped => "not run again",
        }
    }
}

/// Entries running again, one at a time.
#[derive(Default)]
pub(super) struct Reruns {
    /// The one running now.
    running: Option<EntryId>,
    /// The ones after it, in order.
    queue: VecDeque<EntryId>,
}

/// A Block as a notebook, Markdown or an agent keeps it, read on the UI
/// thread; values become NUON or Markdown later, off it.
pub(super) enum Kept {
    /// A value, with its text for when it cannot be written as a value.
    Value {
        value: Arc<Value>,
        text: String,
    },
    Text(String),
    Markdown(String),
    Error(String),
    Note(String),
}

impl Kept {
    /// What a Block keeps, or `None` for one that keeps nothing.
    pub(super) fn of(block: &BlockView, cx: &App) -> Option<Self> {
        let table = |view: &gpui::Entity<crate::ui::table::TableView>| {
            let view = view.read(cx);
            let text = copy::whole(view.table());
            Some(match view.value() {
                Some(value) => Self::Value {
                    value: value.clone(),
                    text,
                },
                None => Self::Text(text),
            })
        };
        match block {
            BlockView::Table(view) => table(view),
            BlockView::Chart(view) => table(view.read(cx).table()),
            BlockView::Text(view) => {
                let view = view.read(cx);
                let text = view.plain_text();
                match (view.kind(), view.value()) {
                    (TextKind::Error, _) => Some(Self::Error(text)),
                    (TextKind::Markdown, _) => Some(Self::Markdown(text)),
                    (TextKind::Plain | TextKind::Terminal, Some(value)) => Some(Self::Value {
                        value: value.clone(),
                        text,
                    }),
                    (TextKind::Plain | TextKind::Terminal, None) => Some(Self::Text(text)),
                }
            }
            BlockView::Terminal(view) => Some(Self::Text(view.read(cx).plain_text())),
            BlockView::Ask(view) => Some(Self::Text(view.read(cx).plain_text())),
            BlockView::Note(note) => Some(Self::Note(note.to_string())),
        }
    }

    /// As a notebook saves it: a value as NUON, else its text.
    pub(super) fn into_output(self, snapshot: &Snapshot) -> Output {
        match self {
            Self::Value { value, text } => {
                nuon::to_nuon(&snapshot.engine_state, &value, ToNuonConfig::default())
                    .map_or(Output::Text(text), Output::Value)
            }
            Self::Text(text) => Output::Text(text),
            Self::Markdown(text) => Output::Markdown(text),
            Self::Error(text) => Output::Error(text),
            Self::Note(note) => Output::Note(note),
        }
    }

    /// As Markdown shows it: a table through `to md`, else its text.
    fn into_shown(self, snapshot: &Snapshot) -> Shown {
        match self {
            Self::Value { value, text } if copy::is_tabular(&value) => {
                copy::convert(snapshot, value.as_ref().clone(), Conversion::Markdown)
                    .map_or(Shown::Text(text), Shown::Markdown)
            }
            Self::Value { text, .. } | Self::Text(text) | Self::Error(text) => Shown::Text(text),
            Self::Markdown(text) => Shown::Markdown(text),
            Self::Note(note) => Shown::Note(note),
        }
    }
}

/// A notebook Entry ready to show: its source, highlighted, and its Blocks.
struct Opened {
    source: String,
    lines: Vec<Line>,
    blocks: Vec<(Body, Option<Arc<Value>>)>,
}

/// Reads a notebook file and draws its sources and values, off the UI
/// thread.
fn read_notebook(path: &std::path::Path, snapshot: &Snapshot) -> anyhow::Result<Vec<Opened>> {
    let json = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    let notebook = Notebook::from_json(&json)?;
    let formatter = Formatter::new(&snapshot.engine_state, &snapshot.stack, None);
    let lines = |text: &str| crate::ansi::parse(text);
    // Each source is highlighted as parsed after the ones above it, so a
    // variable a `let` above declares is not marked unknown. Parsing runs
    // nothing.
    let mut parsed = snapshot.clone();
    Ok(notebook
        .entries
        .into_iter()
        .map(|saved| {
            let highlighted = highlight_lines(&parsed, &saved.source);
            declare(&mut parsed, &saved.source);
            let blocks = saved
                .outputs
                .into_iter()
                .filter_map(|output| match output {
                    Output::Value(nuon) => match nuon::from_nuon(&nuon, None) {
                        Ok(value) => formatter
                            .body(&value)
                            .map(|body| (body, Some(Arc::new(value)))),
                        Err(_) => Some((Body::Text(lines(&nuon)), None)),
                    },
                    Output::Text(text) => Some((Body::Text(lines(&text)), None)),
                    Output::Markdown(text) => Some((Body::Markdown(lines(&text)), None)),
                    Output::Error(text) => Some((Body::Error(lines(&text)), None)),
                    Output::Note(note) => Some((Body::Note(note.into()), None)),
                })
                .collect();
            Opened {
                source: saved.source,
                lines: highlighted,
                blocks,
            }
        })
        .collect())
}

/// Adds what `source` declares, such as its variables and definitions, to
/// the engine of `parsed`, without running it.
fn declare(parsed: &mut Snapshot, source: &str) {
    let delta = {
        let mut working_set = StateWorkingSet::new(&parsed.engine_state);
        nu_parser::parse(&mut working_set, None, source.as_bytes(), false);
        working_set.render()
    };
    // `make_mut` copies the engine the first time only; after that this
    // copy is the only one.
    if let Err(err) = Arc::make_mut(&mut parsed.engine_state).merge_delta(delta) {
        log::warn!("could not declare a notebook source: {err}");
    }
}

impl Workspace {
    /// The Entries a notebook keeps: pipelines, not Comparisons or output
    /// from before the first Entry.
    fn kept_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::Pipeline && !entry.source_text.is_empty())
    }

    /// Each kept Entry's source and Blocks.
    fn kept(&self, cx: &App) -> Vec<(String, Vec<Kept>)> {
        self.kept_entries()
            .map(|entry| {
                (
                    entry.source_text.to_string(),
                    entry
                        .blocks
                        .iter()
                        .filter_map(|block| Kept::of(block, cx))
                        .collect(),
                )
            })
            .collect()
    }

    /// Whether an Entry offers Rerun and Edit: a pipeline that finished,
    /// while nothing runs.
    fn rerunnable(&self, entry: &Entry) -> bool {
        entry.kind == EntryKind::Pipeline
            && !entry.source_text.is_empty()
            && matches!(entry.state, EntryState::Done { .. })
            && self.idle()
    }

    /// The Edit and Rerun buttons of an Entry's header.
    pub(super) fn notebook_buttons(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !self.rerunnable(entry) {
            return Vec::new();
        }
        let id = entry.id;
        vec![
            Button::new(("edit", id.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::Pencil))
                .selected(self.editing == Some(id))
                .tooltip("Edit in the prompt; Enter runs it again with the Entries after it")
                .on_click(cx.listener(move |this, _, window, cx| this.edit_entry(id, window, cx)))
                .into_any_element(),
            Button::new(("rerun", id.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::RotateCcw))
                .tooltip("Run again in its place")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.rerun_from(id, None, false, window, cx)
                }))
                .into_any_element(),
        ]
    }

    /// The faint word in an Entry's header when its output may be old.
    pub(super) fn outdated_label(entry: &Entry, look: &Look) -> Option<AnyElement> {
        let outdated = entry.outdated?;
        Some(
            div()
                .italic()
                .text_color(look.palette.faint)
                .child(outdated.label())
                .into_any_element(),
        )
    }

    /// Puts an Entry's source in the prompt to edit; Enter runs it again.
    fn edit_entry(&mut self, entry: EntryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let source = self.entries[index].source_text.to_string();
        self.editing = Some(entry);
        self.editor.update(cx, |editor, cx| {
            editor.set_text(&source, window, cx);
            editor.focus(window, cx);
        });
        cx.notify();
    }

    /// Runs the Entry being edited with its new source, and the Entries
    /// after it. Returns `false` when no Entry is being edited.
    pub(super) fn submit_edit(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // An Entry cleared away while it was edited leaves a new pipeline.
        let Some(entry) = self
            .editing
            .take()
            .filter(|entry| self.position(*entry).is_some())
        else {
            return false;
        };
        let source = source.trim_end().to_string();
        self.rerun_from(entry, Some(source), true, window, cx);
        true
    }

    /// Runs every Entry again, from the first.
    pub(super) fn rerun_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        let first = self.kept_entries().next().map(|entry| entry.id);
        if let Some(first) = first {
            self.rerun_from(first, None, true, window, cx);
        }
    }

    /// Runs `entry` again in its place, with `source` when it was edited,
    /// then with `and_after` the Entries after it, one at a time.
    fn rerun_from(
        &mut self,
        entry: EntryId,
        source: Option<String>,
        and_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        if let Some(source) = source {
            self.entries[index].source_text = source.into();
        }
        let queue: VecDeque<EntryId> = if and_after {
            self.entries[index..]
                .iter()
                .filter(|later| later.kind == EntryKind::Pipeline && !later.source_text.is_empty())
                .map(|later| later.id)
                .collect()
        } else {
            VecDeque::from([entry])
        };
        for waiting in queue.iter().skip(1) {
            if let Some(position) = self.position(*waiting) {
                self.entries[position].outdated = Some(Outdated::Waiting);
            }
        }
        self.reruns.queue = queue;
        self.rerun_next(window, cx);
    }

    /// Starts the next Entry waiting to run again.
    fn rerun_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(entry) = self.reruns.queue.pop_front() {
            if self.position(entry).is_some() {
                self.rerun_entry(entry, window, cx);
                return;
            }
        }
        self.reruns.running = None;
    }

    /// Empties an Entry and runs its source again, on the Session as it is
    /// now, as if it had just been submitted.
    fn rerun_entry(&mut self, entry: EntryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        if self
            .comparing
            .as_ref()
            .is_some_and(|pick| pick.entry == entry)
        {
            self.comparing = None;
        }
        if self.joining == Some(entry) {
            self.joining = None;
        }
        let shown = &self.entries[index];
        if let Some(selected) = &self.selected_table
            && shown
                .blocks
                .iter()
                .chain(&shown.alternates)
                .any(|view| matches!(view, BlockView::Table(table) if table == selected))
        {
            self.selected_table = None;
        }
        let source = shown.source_text.to_string();
        let snapshot = self.snapshot.clone();
        let shown = &mut self.entries[index];
        shown.source = match &snapshot {
            Some(snapshot) => highlight_lines(snapshot, &source),
            None => crate::ansi::parse(&source),
        };
        shown.pipeline = snapshot
            .as_ref()
            .and_then(|snapshot| crate::stages::split(&snapshot.engine_state, &source))
            .map(Arc::new);
        shown.has_effects = snapshot.as_ref().is_some_and(|snapshot| {
            crate::stages::changer(&snapshot.engine_state, &source).is_some()
        });
        shown.effects = None;
        shown.snapshot = snapshot;
        shown.prompt = self.prompt.clone();
        shown.state = EntryState::Running(Instant::now());
        shown.live = None;
        shown.stages = None;
        shown.stage_output = None;
        shown.blocks.clear();
        shown.alternates.clear();
        shown.result = None;
        shown.watchable = false;
        shown.outdated = None;
        self.reruns.running = Some(entry);
        self.engine.eval_unrecorded(entry, source);
        self.list.remeasure_items(index..index + 1);
        self.start_ticker(window, cx);
        cx.notify();
    }

    /// After an Entry finishes: the next one waiting runs, unless this one
    /// failed or was stopped, which leaves the rest as they were.
    pub(super) fn after_rerun(
        &mut self,
        entry: EntryId,
        status: Status,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reruns.running != Some(entry) {
            return;
        }
        self.reruns.running = None;
        match status {
            Status::Done => self.rerun_next(window, cx),
            Status::Failed | Status::Interrupted => {
                for skipped in std::mem::take(&mut self.reruns.queue) {
                    if let Some(position) = self.position(skipped) {
                        self.entries[position].outdated = Some(Outdated::Skipped);
                    }
                }
            }
        }
    }

    /// Forgets the Entries waiting to run again and the one being edited,
    /// as Clear and Restart do.
    pub(super) fn drop_reruns(&mut self) {
        self.reruns = Reruns::default();
        self.editing = None;
    }

    /// The line above the prompt while an Entry is being edited.
    pub(super) fn editing_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let index = self.position(self.editing?)?;
        let first_line: SharedString = self.entries[index]
            .source_text
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
            .into();
        let after = self.entries[index + 1..]
            .iter()
            .filter(|later| later.kind == EntryKind::Pipeline && !later.source_text.is_empty())
            .count();
        let then = match after {
            0 => "Enter runs it again in its place".to_string(),
            1 => "Enter runs it again, then the Entry after it".to_string(),
            after => format!("Enter runs it again, then the {after} Entries after it"),
        };
        let look = cx.global::<Look>();
        let palette = &look.palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(look.font_size * 0.8)
                .text_color(palette.muted)
                .child(div().text_color(palette.accent).child("Editing"))
                .child(
                    div()
                        .mono_text(look)
                        .text_color(palette.ink)
                        .child(first_line),
                )
                .child(format!("\u{00b7} {then}"))
                .child(
                    Button::new("edit-cancel")
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.editing = None;
                            this.editor
                                .update(cx, |editor, cx| editor.set_text("", window, cx));
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// The Session, or `None` with a warning while nushell starts, since
    /// values need it to be written and drawn.
    fn started(&self, window: &mut Window, cx: &mut App) -> Option<Snapshot> {
        let snapshot = self.snapshot.clone();
        if snapshot.is_none() {
            window.push_notification(
                Notification::warning("Nushell is still starting; try again in a moment"),
                cx,
            );
        }
        snapshot
    }

    /// Shows a notification for how a file task ended.
    fn report_saved(result: anyhow::Result<PathBuf>, window: &mut Window, cx: &mut App) {
        match result {
            Ok(path) => window.push_notification(
                Notification::success(format!("Saved {}", path.display())),
                cx,
            ),
            Err(err) => window.push_notification(Notification::error(format!("{err:#}")), cx),
        }
    }

    /// Writes `text` to `path` off the UI thread, once `make` has built
    /// it there too, and says how it went.
    fn write_in_background(
        &self,
        path: PathBuf,
        make: impl FnOnce() -> anyhow::Result<String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_spawn(async move {
            let text = make()?;
            std::fs::write(&path, text)
                .with_context(|| format!("could not write {}", path.display()))?;
            Ok(path)
        });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| Self::report_saved(result, window, cx));
        })
        .detach();
    }

    /// Saves the Transcript as a notebook at `path`.
    ///
    /// # Arguments
    ///
    /// * `path` - Where to write it.
    /// * `window` - The window, for the notification.
    /// * `cx` - The view's context.
    pub fn save_notebook_to(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.started(window, cx) else {
            return;
        };
        let kept = self.kept(cx);
        self.write_in_background(
            path,
            move || {
                let entries = kept
                    .into_iter()
                    .map(|(source, blocks)| SavedEntry {
                        source,
                        outputs: blocks
                            .into_iter()
                            .map(|kept| kept.into_output(&snapshot))
                            .collect(),
                    })
                    .collect();
                Ok(Notebook::new(entries).to_json()?)
            },
            window,
            cx,
        );
    }

    /// Writes the Entries' sources as a Nushell script at `path`.
    ///
    /// # Arguments
    ///
    /// * `path` - Where to write it.
    /// * `window` - The window, for the notification.
    /// * `cx` - The view's context.
    pub fn export_script_to(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let script = notebook::script(self.kept_entries().map(|entry| entry.source_text.as_ref()));
        self.write_in_background(path, move || Ok(script), window, cx);
    }

    /// Writes the Transcript as Markdown at `path`: each source as code,
    /// tables as Markdown tables and other output as text.
    ///
    /// # Arguments
    ///
    /// * `path` - Where to write it.
    /// * `window` - The window, for the notification.
    /// * `cx` - The view's context.
    pub fn export_markdown_to(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.started(window, cx) else {
            return;
        };
        let kept = self.kept(cx);
        self.write_in_background(
            path,
            move || {
                let entries: Vec<(String, Vec<Shown>)> = kept
                    .into_iter()
                    .map(|(source, blocks)| {
                        let shown = blocks
                            .into_iter()
                            .map(|kept| kept.into_shown(&snapshot))
                            .collect();
                        (source, shown)
                    })
                    .collect();
                Ok(notebook::markdown(&entries))
            },
            window,
            cx,
        );
    }

    /// Replaces the Transcript with the notebook at `path`, showing what it
    /// saved without running anything.
    ///
    /// # Arguments
    ///
    /// * `path` - The notebook file.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    pub fn open_notebook_from(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.started(window, cx) else {
            return;
        };
        let task = cx.background_spawn(async move { read_notebook(&path, &snapshot) });
        cx.spawn_in(window, async move |this, cx| {
            let opened = task.await;
            let _ = this.update_in(cx, |this, window, cx| match opened {
                Ok(entries) => this.show_notebook(entries, window, cx),
                Err(err) => {
                    window.push_notification(Notification::error(format!("{err:#}")), cx);
                }
            });
        })
        .detach();
    }

    /// Fills the Transcript with a notebook's Entries.
    fn show_notebook(&mut self, entries: Vec<Opened>, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_transcript(cx);
        for Opened {
            source,
            lines,
            blocks,
        } in entries
        {
            let id = EntryId(self.next_entry);
            self.next_entry += 1;
            let mut entry = Entry::new(
                id,
                lines,
                source.into(),
                EntryState::Done {
                    status: Status::Done,
                    exit_code: 0,
                    duration: Duration::ZERO,
                },
            );
            entry.outdated = Some(Outdated::Opened);
            self.entries.push(entry);
            let count = self.entries.len();
            self.list.splice(count - 1..count - 1, 1);
            for (body, value) in blocks {
                let block = self.local_block_id();
                let has_value = value.is_some();
                self.add_block(
                    id,
                    Block {
                        id: block,
                        body,
                        value,
                    },
                    false,
                    window,
                    cx,
                );
                if has_value && let Some(index) = self.position(id) {
                    // The last value shown is what Compare and Copy take.
                    self.entries[index].result = Some(block);
                }
            }
        }
        cx.notify();
    }

    /// Asks where to save the notebook, then saves it.
    pub(super) fn save_notebook(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = format!("transcript.{}", notebook::EXTENSION);
        self.ask_for_new_path(&name, window, cx, Self::save_notebook_to);
    }

    /// Asks where to write the script, then writes it.
    pub(super) fn export_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_for_new_path("transcript.nu", window, cx, Self::export_script_to);
    }

    /// Asks where to write the Markdown, then writes it.
    pub(super) fn export_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_for_new_path("transcript.md", window, cx, Self::export_markdown_to);
    }

    /// Asks for a file to write, suggesting `name`, then hands it to `then`.
    pub(super) fn ask_for_new_path(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: fn(&mut Self, PathBuf, &mut Window, &mut Context<Self>),
    ) {
        let path = cx.prompt_for_new_path(&PathBuf::from(self.cwd.as_ref()), Some(name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| then(this, path, window, cx));
        })
        .detach();
    }

    /// Asks which notebook to open, then opens it.
    pub(super) fn open_notebook(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open Notebook".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_notebook_from(path, window, cx)
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshot;

    #[test]
    fn markdown_is_kept_as_markdown() {
        let snapshot = test_snapshot();
        let kept = || Kept::Markdown("# Title".into());

        let output = kept().into_output(&snapshot);
        let shown = kept().into_shown(&snapshot);

        assert_eq!(output, Output::Markdown("# Title".into()));
        assert_eq!(shown, Shown::Markdown("# Title".into()));
    }
}
