//! The Transcript as a notebook: an Entry run again in its place, an Entry
//! edited and run again with the ones after it, and notebooks saved, opened
//! and exported.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::component::{Sizable as _, WindowExt as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement,
    PathPromptOptions, SharedString, Styled, Subscription, Window, div,
};
use nu_protocol::Value;
use nu_protocol::engine::StateWorkingSet;
use nuon::ToNuonConfig;

use super::rewind::Edit;
use super::{BlockView, Entry, EntryKind, EntryState, Workspace, highlight_lines};
use crate::copy::{self, Conversion};
use crate::engine::{Snapshot, Status};
use crate::format::Formatter;
use crate::model::{Block, Body, EntryId, Line};
use crate::notebook::{self, Notebook, Output, SavedEntry, Shown};
use crate::ui::editor::{PromptEditor, PromptEvent};
use crate::ui::text::TextKind;
use crate::ui::{Look, icon_button};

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

/// An Entry being edited where it stands.
pub(super) struct Editing {
    entry: EntryId,
    /// Drawn in place of the Entry's source.
    editor: Entity<PromptEditor>,
    /// Whether this editor, not the prompt, had the keyboard last.
    has_caret: bool,
    _events: Subscription,
}

impl Editing {
    /// The editor, to draw in the Entry.
    pub(super) fn editor(&self) -> AnyElement {
        self.editor.clone().into_any_element()
    }
}

/// What Enter will do in an Entry being edited.
///
/// # Arguments
///
/// * `after` - How many Entries come after it, which run again with it.
/// * `idle` - Whether nothing runs, since Enter does nothing until then.
fn enter_hint(after: usize, idle: bool) -> String {
    if !idle {
        return "Enter works once nothing is running".into();
    }
    match after {
        0 => "Enter runs it again in its place".into(),
        1 => "Enter runs it again, then the Entry after it".into(),
        after => format!("Enter runs it again, then the {after} Entries after it"),
    }
}

/// Entries running again, one at a time.
#[derive(Default)]
pub(super) struct Reruns {
    /// The one running now.
    running: Option<EntryId>,
    /// The ones after it, in order.
    queue: VecDeque<EntryId>,
    /// The Entry whose edit they run again for.
    edited: Option<EntryId>,
}

/// The notebook file the Transcript is kept in.
#[derive(Debug, Default)]
pub(super) struct NotebookFile {
    /// Where **Save Notebook** writes: the file last saved to or opened.
    path: Option<PathBuf>,
    /// The file last written or opened, to go back to when saving
    /// elsewhere fails.
    kept: Option<PathBuf>,
    /// How many saves have started.
    saves: u64,
    /// How many had started when the Transcript last started over. Those
    /// were saving another Transcript.
    saves_before: u64,
    /// Closes when the last save ends. The next one waits for that, so a
    /// slow save can't land on top of a newer one.
    saving: Option<async_channel::Receiver<()>>,
}

impl NotebookFile {
    /// The file's name, to show in the title bar.
    pub(super) fn name(&self) -> Option<SharedString> {
        let name = self.path.as_ref()?.file_name()?;
        Some(name.to_string_lossy().into_owned().into())
    }

    /// Goes back to having no file, for a Transcript that starts over.
    pub(super) fn forget(&mut self) {
        self.path = None;
        self.kept = None;
        self.saves_before = self.saves;
    }

    /// Makes `path` the file of a Transcript just read from it.
    fn opened(&mut self, path: PathBuf) {
        self.kept = Some(path.clone());
        self.path = Some(path);
    }

    /// Makes `path` the file as a save to it starts, and returns the save's
    /// number. Waiting for the save to end instead would bring the file back
    /// when the Transcript is cleared in between.
    fn save_started(&mut self, path: &Path) -> u64 {
        self.path = Some(path.to_path_buf());
        self.saves += 1;
        self.saves
    }

    /// Takes in how the save numbered `save` to `path` ended. When the last
    /// one started fails, the file goes back to the last one written, as
    /// saves end in the order they started.
    fn save_ended(&mut self, path: &Path, save: u64, written: bool) {
        if save <= self.saves_before {
            return;
        }
        if written {
            self.kept = Some(path.to_path_buf());
        } else if save == self.saves {
            self.path = self.kept.clone();
        }
    }
}

/// Builds text with `make` and writes it to `path`, which it returns. A
/// file already there is untouched when `make` fails, or the write does.
fn write_text(
    path: PathBuf,
    make: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<PathBuf> {
    let text = make()?;
    crate::files::write(&path, text)
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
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
        entry.kind == EntryKind::Pipeline && !entry.source_text.is_empty() && self.idle()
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
            icon_button(("edit", id.0), IconName::Pencil)
                .tooltip("Edit here; Enter runs it again with the Entries after it")
                .on_click(cx.listener(move |this, _, window, cx| this.edit_entry(id, window, cx)))
                .into_any_element(),
            icon_button(("rerun", id.0), IconName::RotateCcw)
                .tooltip("Run again in its place")
                .on_click(cx.listener(move |this, _, _, cx| this.rerun_from(id, None, false, cx)))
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

    /// The edit under way in an Entry, if it is the one being edited.
    pub(super) fn editing_of(&self, entry: EntryId) -> Option<&Editing> {
        self.editing
            .as_ref()
            .filter(|editing| editing.entry == entry)
    }

    /// The editor that had the keyboard last, which what is inserted from a
    /// panel goes to: the one in an Entry being edited, or the prompt.
    pub(super) fn caret(&self) -> &Entity<PromptEditor> {
        match &self.editing {
            Some(editing) if editing.has_caret => &editing.editor,
            Some(_) | None => &self.editor,
        }
    }

    /// Every editor: the prompt, and the one in an Entry being edited.
    pub(super) fn editors(&self) -> impl Iterator<Item = &Entity<PromptEditor>> {
        std::iter::once(&self.editor).chain(self.editing.as_ref().map(|editing| &editing.editor))
    }

    /// Notes which editor has the keyboard: the one in an Entry being
    /// edited, or the prompt.
    pub(super) fn editing_has_caret(&mut self, has_caret: bool) {
        if let Some(editing) = &mut self.editing {
            editing.has_caret = has_caret;
        }
    }

    /// Turns an Entry's source into an editor where it stands.
    fn edit_entry(&mut self, entry: EntryId, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_editing(window, cx);
        let (Some(index), Some(snapshot)) = (self.position(entry), self.snapshot.clone()) else {
            return;
        };
        let source = self.entries[index].source_text.clone();
        let editor = cx.new(|cx| PromptEditor::in_place(&source, snapshot, window, cx));
        let events = cx.subscribe_in(
            &editor,
            window,
            move |this, _, event, window, cx| match event {
                PromptEvent::Submit(source) => this.submit_edit(source, window, cx),
                PromptEvent::Changed => this.remeasure(entry),
                PromptEvent::Focused => this.editing_has_caret(true),
                PromptEvent::Cancel => this.stop_editing(window, cx),
                // An Entry edited in place keeps the plain keys, so no
                // keybinding of the config's runs here.
                PromptEvent::ModeChanged
                | PromptEvent::HostCommand { .. }
                | PromptEvent::KeymapError(_) => {}
            },
        );
        // The list drops what scrolls out of sight, and the keyboard with
        // it, unless it knows what can hold the keyboard there.
        let keeps = Some(editor.focus_handle(cx));
        self.list.splice_focusable(index..index + 1, [keeps]);
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        self.editing = Some(Editing {
            entry,
            editor,
            has_caret: true,
            _events: events,
        });
        cx.notify();
    }

    /// Lets go of the Entry being edited, leaving it as it was, and gives
    /// the keyboard back to the prompt when the edit had it.
    fn stop_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        if let Some(index) = self.position(editing.entry) {
            self.list.splice(index..index + 1, 1);
        }
        if editing.has_caret {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        cx.notify();
    }

    /// Runs the Entry being edited with its new source, and the Entries
    /// after it. While something else runs it does nothing, as
    /// [`Self::editing_hint`] says.
    fn submit_edit(&mut self, source: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        if let Some(entry) = self.editing.as_ref().map(|editing| editing.entry) {
            self.stop_editing(window, cx);
            self.rerun_from(entry, Some(source.trim_end().to_string()), true, cx);
        }
    }

    /// Runs every Entry again, from the first.
    pub(super) fn rerun_all(&mut self, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        let first = self.kept_entries().next().map(|entry| entry.id);
        if let Some(first) = first {
            self.rerun_from(first, None, true, cx);
        }
    }

    /// Runs `entry` again in its place, with `source` when it was edited,
    /// then with `and_after` the Entries after it, one at a time.
    pub(super) fn rerun_from(
        &mut self,
        entry: EntryId,
        source: Option<String>,
        and_after: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let now = self.now();
        let first = &mut self.entries[index];
        let source = source.filter(|source| *source != first.source_text);
        self.reruns.edited = source.as_ref().map(|_| entry);
        if let Some(source) = source {
            let replaced = std::mem::replace(&mut first.source_text, source.into());
            first.edits.get_or_insert_default().push(Edit {
                replaced,
                before: now,
            });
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
        self.rerun_next(cx);
    }

    /// Forgets the picks that would outlive the Entry at `index`'s Blocks:
    /// its result picked to compare or join, and its selected table.
    fn let_go_of(&mut self, index: usize) {
        let shown = &self.entries[index];
        let entry = shown.id;
        self.comparing.take_if(|pick| pick.entry == entry);
        self.joining.take_if(|picked| *picked == entry);
        if let Some(selected) = &self.selected_table
            && shown
                .blocks
                .iter()
                .chain(&shown.alternates)
                .any(|view| matches!(view, BlockView::Table(table) if table == selected))
        {
            self.selected_table = None;
        }
    }

    /// Takes an Entry out of the Transcript, unless it is running. The
    /// Session keeps what it did, as Clear leaves it.
    pub(super) fn delete_entry(
        &mut self,
        entry: EntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        if matches!(self.entries[index].state, EntryState::Running(_)) {
            return;
        }
        if self.editing_of(entry).is_some() {
            self.stop_editing(window, cx);
        }
        self.let_go_of(index);
        // A queued id that is gone would stop the queue where it stands.
        self.reruns.queue.retain(|queued| *queued != entry);
        self.reruns.edited.take_if(|edited| *edited == entry);
        self.rewound_to.take_if(|rewound| *rewound == entry);
        self.pending_join.take_if(|pending| pending.involves(entry));
        self.entries.remove(index);
        self.list.splice(index..index + 1, 0);
        cx.notify();
    }

    /// The Delete button of an Entry's header, while it isn't running.
    pub(super) fn delete_button(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if matches!(entry.state, EntryState::Running(_)) {
            return None;
        }
        let id = entry.id;
        Some(
            icon_button(("delete", id.0), IconName::Trash)
                .tooltip("Delete this Entry; the Session keeps what it did")
                .on_click(cx.listener(move |this, _, window, cx| this.delete_entry(id, window, cx)))
                .into_any_element(),
        )
    }

    /// Starts the next Entry waiting to run again.
    fn rerun_next(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.reruns.queue.pop_front() {
            self.rerun_entry(entry, cx);
        }
    }

    /// Empties an Entry and runs its source again, on the Session as it is
    /// now, as if it had just been submitted.
    fn rerun_entry(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        self.let_go_of(index);
        let choice = self.view_choice(index, cx);
        let now = self.now();
        let shown = &mut self.entries[index];
        if choice.is_some() {
            shown.view_choice = choice;
        }
        shown.text_wanted = None;
        shown.stages_open = Some(shown.stages.is_some());
        if shown.outdated == Some(Outdated::Waiting) {
            // What an Entry above changed stays when an edit of this one is
            // taken back.
            for edit in shown.edits.iter_mut().flatten() {
                edit.before.clone_from(&now);
            }
        }
        if shown.state.went_well() || self.reruns.edited == Some(entry) {
            shown.broken_by = self.reruns.edited;
        }
        shown.start(self.prompt.clone(), self.snapshot.clone());
        shown.effects = None;
        shown.live = None;
        shown.stages = None;
        shown.stage_output = None;
        shown.blocks.clear();
        shown.alternates.clear();
        shown.result = None;
        shown.watchable = false;
        shown.outdated = None;
        shown.rewound = None;
        let source = shown.source_text.to_string();
        self.reruns.running = Some(entry);
        self.rewound_to = None;
        self.engine.eval_unrecorded(entry, source);
        self.list.remeasure_items(index..index + 1);
        self.start_ticker(cx);
        cx.notify();
    }

    /// After an Entry finishes: the next one waiting runs, unless this one
    /// failed or was stopped, which leaves the rest as they were.
    pub(super) fn after_rerun(&mut self, entry: EntryId, status: Status, cx: &mut Context<Self>) {
        if self.reruns.running != Some(entry) {
            return;
        }
        self.reruns.running = None;
        match status {
            Status::Done => self.rerun_next(cx),
            Status::Failed | Status::Interrupted => {
                for skipped in std::mem::take(&mut self.reruns.queue) {
                    if let Some(position) = self.position(skipped) {
                        self.entries[position].outdated = Some(Outdated::Skipped);
                    }
                }
            }
        }
    }

    /// Forgets the Entries waiting to run again, the edit under way and the
    /// Entry rewound to, as Clear and Restart do.
    pub(super) fn drop_reruns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reruns = Reruns::default();
        self.rewound_to = None;
        self.stop_editing(window, cx);
    }

    /// What stands in an Entry's header in place of its buttons while it is
    /// edited: what Enter will do, and Cancel.
    pub(super) fn editing_hint(&self, entry: EntryId, cx: &mut Context<Self>) -> AnyElement {
        let after = self.kept_entries().filter(|later| later.id > entry).count();
        let look = cx.global::<Look>();
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(look.palette.muted)
            .child(div().text_color(look.palette.accent).child("Editing"))
            .child(enter_hint(after, self.idle()))
            .child(
                Button::new("edit-cancel")
                    .ghost()
                    .xsmall()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| this.stop_editing(window, cx))),
            )
            .into_any_element()
    }

    /// The Session, or `None` with a warning while nushell starts, since
    /// values need it to be written and drawn.
    pub(super) fn started(&self, window: &mut Window, cx: &mut App) -> Option<Snapshot> {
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
    pub(super) fn report_saved(result: anyhow::Result<PathBuf>, window: &mut Window, cx: &mut App) {
        match result {
            Ok(path) => {
                let saved = SharedString::from(format!("Saved {}", path.display()));
                // Its own id, so saving one file again replaces the notice.
                window
                    .push_notification(Notification::success(saved.clone()).id1::<Self>(saved), cx);
            }
            Err(err) => window.push_notification(Notification::error(format!("{err:#}")), cx),
        }
    }

    /// Writes `text` to `path` off the UI thread, once `make` has built
    /// it there too, and says how it went.
    pub(super) fn write_in_background(
        &self,
        path: PathBuf,
        make: impl FnOnce() -> anyhow::Result<String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Held until the write ends, so that quitting waits for it.
        let done = crate::ui::writes::start(cx);
        let task = cx.background_spawn(async move {
            let written = write_text(path, make);
            drop(done);
            written
        });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| Self::report_saved(result, window, cx));
        })
        .detach();
    }

    /// Saves the Transcript to its notebook file, asking for one first when
    /// it has none.
    pub(super) fn save_notebook(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.notebook.path.clone() {
            Some(path) => self.save_notebook_to(path, window, cx),
            None => self.save_notebook_as(window, cx),
        }
    }

    /// Asks for a notebook file, suggesting the one it has, then saves the
    /// Transcript there.
    pub(super) fn save_notebook_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let suggested = self
            .notebook
            .path
            .clone()
            .unwrap_or_else(|| format!("transcript.{}", notebook::EXTENSION).into());
        self.ask_for_new_path(suggested, window, cx, Self::save_notebook_to);
    }

    /// Saves the Transcript as a notebook at `path`, which becomes the file
    /// **Save Notebook** writes to.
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
        let make = move || {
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
        };
        let save = self.notebook.save_started(&path);
        let (done, saving) = async_channel::bounded::<()>(1);
        // Quitting waits for it too.
        crate::ui::writes::hold(saving.clone(), cx);
        let earlier = self.notebook.saving.replace(saving);
        let to = path.clone();
        let task = cx.background_spawn(async move {
            if let Some(earlier) = earlier {
                // Nothing is sent: the wait ends when the save drops `done`.
                let _ = earlier.recv().await;
            }
            let result = write_text(to, make);
            drop(done);
            result
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.notebook.save_ended(&path, save, result.is_ok());
                Self::report_saved(result, window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
    /// saved without running anything. **Save Notebook** then writes there.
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
        let from = path.clone();
        let task = cx.background_spawn(async move { read_notebook(&from, &snapshot) });
        cx.spawn_in(window, async move |this, cx| {
            let opened = task.await;
            let _ = this.update_in(cx, |this, window, cx| match opened {
                Ok(entries) => {
                    this.show_notebook(entries, window, cx);
                    // After the Transcript it replaced was cleared, which
                    // forgets the file.
                    this.notebook.opened(path);
                }
                Err(err) => {
                    window.push_notification(Notification::error(format!("{err:#}")), cx);
                }
            });
        })
        .detach();
    }

    /// Fills the Transcript with a notebook's Entries.
    fn show_notebook(&mut self, entries: Vec<Opened>, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_transcript(window, cx);
        for Opened {
            source,
            lines,
            blocks,
        } in entries
        {
            let entry = self.append(lines, source.into(), EntryState::done(Duration::ZERO));
            entry.outdated = Some(Outdated::Opened);
            let id = entry.id;
            for (body, value) in blocks {
                let block = self.local_ids.next();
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

    /// Asks for a file to write, then hands it to `then`.
    ///
    /// # Arguments
    ///
    /// * `suggested` - A name, offered in the Session's directory, or a
    ///   whole path.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    /// * `then` - What writes the file picked.
    pub(super) fn ask_for_new_path(
        &mut self,
        suggested: impl AsRef<Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: fn(&mut Self, PathBuf, &mut Window, &mut Context<Self>),
    ) {
        // Joining a whole path replaces the directory.
        let suggested = Path::new(self.cwd.as_ref()).join(suggested);
        let path = cx.prompt_for_new_path(
            suggested.parent().unwrap_or(&suggested),
            suggested.file_name().and_then(|name| name.to_str()),
        );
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

    #[test]
    fn a_failed_save_goes_back_to_the_file_written_before() {
        let (good, bad) = (
            Path::new("/notes/good.jakenb"),
            Path::new("/gone/bad.jakenb"),
        );
        let mut file = NotebookFile::default();

        let save = file.save_started(good);
        assert_eq!(file.name().as_deref(), Some("good.jakenb"));
        file.save_ended(good, save, true);

        let save = file.save_started(bad);
        file.save_ended(bad, save, false);
        assert_eq!(file.path.as_deref(), Some(good));

        // Saving there again and failing keeps it, to try again.
        let save = file.save_started(good);
        file.save_ended(good, save, false);
        assert_eq!(file.path.as_deref(), Some(good));
    }

    #[test]
    fn a_save_that_fails_under_a_newer_one_leaves_the_file_to_it() {
        let (opened, other) = (
            Path::new("/notes/opened.jakenb"),
            Path::new("/notes/other.jakenb"),
        );
        let mut file = NotebookFile::default();
        file.opened(opened.to_path_buf());

        // Save As, then Save before the first has ended.
        let first = file.save_started(other);
        let second = file.save_started(other);
        file.save_ended(other, first, false);
        file.save_ended(other, second, true);

        assert_eq!(file.path.as_deref(), Some(other));
    }

    #[test]
    fn when_every_save_fails_the_opened_file_is_kept() {
        let opened = Path::new("/notes/opened.jakenb");
        let (first_path, second_path) = (Path::new("/gone/a.jakenb"), Path::new("/gone/b.jakenb"));
        let mut file = NotebookFile::default();
        file.opened(opened.to_path_buf());

        let first = file.save_started(first_path);
        let second = file.save_started(second_path);
        file.save_ended(first_path, first, false);
        file.save_ended(second_path, second, false);

        assert_eq!(file.path.as_deref(), Some(opened));
    }

    #[test]
    fn a_transcript_cleared_during_a_save_has_no_file() {
        let path = Path::new("/notes/old.jakenb");
        let mut file = NotebookFile::default();
        let written = file.save_started(path);
        let failed = file.save_started(path);

        file.forget();
        file.save_ended(path, written, true);
        file.save_ended(path, failed, false);

        assert_eq!(file.path, None);
        assert_eq!(file.name(), None);
        // A save after it that fails has no file to go back to.
        let save = file.save_started(path);
        file.save_ended(path, save, false);
        assert_eq!(file.path, None);
    }

    #[test]
    fn a_notebook_that_cannot_be_built_leaves_the_file_alone() {
        let path = std::env::temp_dir().join(format!("jake-write-{}.jakenb", std::process::id()));
        write_text(path.clone(), || Ok("kept".into())).expect("writes");

        let failed = write_text(path.clone(), || anyhow::bail!("no text"));
        let text = std::fs::read_to_string(&path);
        let _ = std::fs::remove_file(&path);

        assert!(failed.is_err());
        assert_eq!(text.ok().as_deref(), Some("kept"));
    }

    #[test]
    fn the_hint_says_what_enter_runs_and_when_it_waits() {
        let hints = [(0, true), (1, true), (3, true), (3, false)]
            .map(|(after, idle)| enter_hint(after, idle));

        assert_eq!(
            hints,
            [
                "Enter runs it again in its place",
                "Enter runs it again, then the Entry after it",
                "Enter runs it again, then the 3 Entries after it",
                "Enter works once nothing is running",
            ]
        );
    }
}
