//! The main view: toolbar, transcript, prompt editor and status bar, and the
//! loop that turns engine events into Entries.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::base::{Scrollbar, TextSelection};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::Copy;
use gpui::component::menu::DropdownMenu as _;
use gpui::component::notification::Notification;
use gpui::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, Theme, ThemeMode, TitleBar,
    WindowExt as _,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable as _,
    FollowMode, FontWeight, InteractiveElement as _, IntoElement, ListAlignment, ListState,
    ParentElement, PathPromptOptions, Render, SharedString, Styled, Subscription, Task, Window,
    WindowAppearance, div, list, px,
};
use nu_protocol::Value;

use super::actions::{self, CONTEXT};
use super::ask::{AskEvent, AskView};
use super::chart::{ChartEvent, ChartView};
use super::editor::{PromptEditor, PromptEvent, highlight_lines};
use super::effects::EffectsView;
use super::inspector::{StageStrip, StripEvent, StripMode};
use super::join::JoinView;
use super::table::{TableEvent, TableView};
use super::terminal::{TerminalEvent, TerminalView};
use super::text::{TextEvent, TextKind, TextView};
use super::trace::{TraceEvent, TraceView};
use super::{Look, MonoFonts, MonoText as _, TableLines};
use crate::chart::ChartRequest;
use crate::copy::{self, Conversion};
use crate::engine::{
    self, BootOptions, EngineEvent, EngineHandle, Finished, Prompt, Ready, Snapshot, Status,
};
use crate::live::Trigger;
use crate::model::{
    Block, BlockId, Body, EntryId, ExploreRequest, Line, Span, Table, TableRequest, TextStyle,
    plain_text,
};
use crate::origin::Origin;
use crate::refine::{self, Refinement};
use crate::settings::{
    CopyFormat, FONT_SIZE_RANGE, Feature, Settings, TABLE_WIDTHS, TableStyle, TableViewChoice,
    ThemeChoice, table_width_label,
};
use crate::stages::{self, Output, Pipeline};
use crate::trace::TraceRequest;

mod agents;
mod branch;
mod command_search;
mod compare;
mod effects_panel;
mod join;
mod live;
mod notebook;
mod rewind;
mod save_png;
mod scope_panel;
mod sources_panel;

/// Height of the status bar.
const STATUS_BAR_HEIGHT: f32 = 28.;
/// Horizontal space around the transcript's content.
const GUTTER: f32 = 24.;
/// Vertical space a terminal block and its Entry take beyond the grid.
const TERMINAL_CHROME: f32 = 32.;
/// How long typing pauses before the pipeline being typed is previewed.
const ANALYSIS_DELAY: Duration = Duration::from_millis(250);

/// One output block as the transcript shows it.
enum BlockView {
    Table(Entity<TableView>),
    Text(Entity<TextView>),
    Terminal(Entity<TerminalView>),
    Chart(Entity<ChartView>),
    Ask(Entity<AskView>),
    Note(SharedString),
}

impl BlockView {
    /// The value the Block shows, once known.
    fn value(&self, cx: &App) -> Option<Arc<Value>> {
        match self {
            Self::Table(view) => view.read(cx).value().cloned(),
            Self::Text(view) => view.read(cx).value().cloned(),
            Self::Chart(view) => view.read(cx).table().read(cx).value().cloned(),
            Self::Terminal(_) | Self::Ask(_) | Self::Note(_) => None,
        }
    }
}

/// Where an Entry stands.
#[derive(Clone, Copy, Debug)]
enum EntryState {
    Running(Instant),
    Done {
        status: Status,
        exit_code: i64,
        duration: Duration,
    },
}

/// What made an Entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum EntryKind {
    /// A pipeline that was run.
    #[default]
    Pipeline,
    /// Two results compared. Nothing ran, so it is no history and nothing
    /// can run it again.
    Comparison,
    /// The first Entry of a branch's window: the pipeline in the other
    /// window whose Session, as it was before the pipeline ran, this
    /// window's started from.
    Branch,
    /// The Session made as it was before an Entry ran. Its snapshot is the
    /// Session as it was before the rewind, until the rewind is undone.
    Rewind,
}

/// An engine thread a workspace takes over.
struct Started {
    engine: EngineHandle,
    events: async_channel::Receiver<EngineEvent>,
    /// Whether it runs a branch of another window's Session.
    branched: bool,
}

/// One submitted pipeline and its output.
struct Entry {
    id: EntryId,
    kind: EntryKind,
    source: Vec<Line>,
    source_text: SharedString,
    prompt: Prompt,
    blocks: Vec<BlockView>,
    /// The other view of each table Block that has been both Drawn and
    /// Text, kept so switching back is instant.
    alternates: Vec<BlockView>,
    state: EntryState,
    /// The Session as it was when the Entry was submitted, which its
    /// Stages run again on.
    snapshot: Option<Snapshot>,
    /// Its source split into Stages, when it has more than one.
    pipeline: Option<Arc<Pipeline>>,
    /// The Block that shows its result.
    result: Option<BlockId>,
    /// The open Stage strip.
    stages: Option<Entity<StageStrip>>,
    /// The Block that shows one Stage's output in place of the result,
    /// which stays among the Blocks, out of sight.
    stage_output: Option<StageOutput>,
    /// Whether it can run again on its own: it has a result and asks for
    /// no input.
    watchable: bool,
    /// Set while it runs again on its own.
    live: Option<live::Live>,
    /// Set when its output may not be what its source gives now.
    outdated: Option<notebook::Outdated>,
    /// Whether its source changes things outside jake, such as files, so
    /// it offers an Effects panel.
    has_effects: bool,
    /// The open Effects panel.
    effects: Option<Entity<EffectsView>>,
    /// The open Row Trace.
    trace: Option<Entity<TraceView>>,
    /// The open Join Builder, joining an Entry picked before with this one.
    join: Option<Entity<JoinView>>,
    /// Where its source sits among the Session's spans, once it has run.
    source_span: Option<std::ops::Range<usize>>,
    /// The Session as it was when it finished, whose files its values'
    /// spans point into, whatever Session comes later.
    ran_in: Option<Snapshot>,
    /// The code that made the value of the cell alt-hovered in its result.
    origin: Option<Origin>,
    /// Whether it goes Live, watching its directory, once it has run, as a
    /// file opened from outside jake does.
    watch_when_done: bool,
    /// Whether an agent sent it.
    from_agent: bool,
    /// Whether its tables show nested values inside their cells, once the
    /// user has chosen with Nested; the choice holds as Stages are picked.
    nesting: Option<bool>,
}

/// The Block that shows what one Stage of an Entry passed on.
struct StageOutput {
    block: BlockId,
    /// Which Stage, counting from 0.
    stage: usize,
    /// The line above it, such as `Stage 2 of 3: where size > 1kb`.
    caption: SharedString,
}

impl Entry {
    /// An Entry with no Blocks yet.
    fn new(id: EntryId, source: Vec<Line>, source_text: SharedString, state: EntryState) -> Self {
        Self {
            id,
            kind: EntryKind::Pipeline,
            source,
            source_text,
            prompt: Prompt::default(),
            blocks: Vec::new(),
            alternates: Vec::new(),
            state,
            snapshot: None,
            pipeline: None,
            result: None,
            stages: None,
            stage_output: None,
            watchable: false,
            live: None,
            outdated: None,
            has_effects: false,
            effects: None,
            trace: None,
            join: None,
            source_span: None,
            ran_in: None,
            origin: None,
            watch_when_done: false,
            from_agent: false,
            nesting: None,
        }
    }

    /// The Blocks in sight: all of them but the result while a Stage's
    /// output stands in its place.
    fn shown_blocks<'a>(&'a self, cx: &'a App) -> impl DoubleEndedIterator<Item = &'a BlockView> {
        let hidden = self.stage_output.as_ref().and(self.result);
        self.blocks
            .iter()
            .filter(move |view| hidden.is_none() || view_id(view, cx) != hidden)
    }
}

/// Where a Stage's output goes among an Entry's Blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StageSlot {
    /// In place of the Stage output shown before, at this index.
    Replace(usize),
    /// At this index: right after the result it hides, or first when the
    /// Entry has no result.
    Insert(usize),
}

/// Finds where a Stage's output goes.
///
/// # Arguments
///
/// * `ids` - The id of each of the Entry's Blocks, in order.
/// * `shown` - The Block of the Stage output shown now, if any.
/// * `result` - The Block of the Entry's result, if any.
///
/// # Returns
///
/// The shown Stage output's place when it is among the Blocks, else the
/// place right after the result, else the first.
fn stage_slot(
    ids: impl Iterator<Item = Option<BlockId>>,
    shown: Option<BlockId>,
    result: Option<BlockId>,
) -> StageSlot {
    let mut after_result = None;
    for (at, id) in ids.enumerate() {
        if id.is_some() && id == shown {
            return StageSlot::Replace(at);
        }
        if id.is_some() && id == result {
            after_result = Some(at + 1);
        }
    }
    StageSlot::Insert(after_result.unwrap_or(0))
}

/// What the engine is doing.
#[derive(Clone, Debug)]
enum Phase {
    Booting,
    Idle,
    Failed(SharedString),
}

/// The main view.
pub struct Workspace {
    engine: EngineHandle,
    _events: Task<()>,
    entries: Vec<Entry>,
    list: ListState,
    editor: Entity<PromptEditor>,
    focus: FocusHandle,
    settings: Settings,
    prompt: Prompt,
    snapshot: Option<Snapshot>,
    cwd: SharedString,
    nu_version: SharedString,
    phase: Phase,
    next_entry: u64,
    selected_table: Option<Entity<TableView>>,
    ticker: Option<Task<()>>,
    /// The terminal grid the viewport holds, as (columns, rows).
    grid: (u16, u16),
    boot: BootOptions,
    /// The Stages of the pipeline being typed.
    live_stages: Option<Entity<StageStrip>>,
    /// Whether the pipeline being typed changes things outside jake.
    prompt_has_effects: bool,
    /// The open Effects panel of the pipeline being typed.
    prompt_effects: Option<Entity<EffectsView>>,
    /// Waits for typing to pause, then reads the pipeline being typed.
    analysis: Option<Task<()>>,
    /// Where the Blocks jake makes itself get their ids.
    local_ids: super::LocalIds,
    /// A result picked to compare, waiting for a second.
    comparing: Option<compare::Pick>,
    /// The Entry picked to join, waiting for the one to join it with.
    joining: Option<EntryId>,
    /// A join applied that waits for the Entry that keeps its second
    /// table in a variable.
    pending_join: Option<join::PendingJoin>,
    /// Entries running again, one at a time.
    reruns: notebook::Reruns,
    /// The Entry whose source the prompt is editing.
    editing: Option<EntryId>,
    /// The open Scope Panel.
    scope: Option<scope_panel::OpenScope>,
    /// The Sources Panel, while it is open.
    sources: Option<sources_panel::OpenSources>,
    /// The open Command Search.
    command_search: Option<command_search::OpenSearch>,
    /// The menus, drawn in the title bar where the OS has no menu bar of
    /// its own to put them in.
    #[cfg(not(target_os = "macos"))]
    menu_bar: Entity<gpui::component::menu::AppMenuBar>,
    /// Whether the Session started from another window's snapshot. Its
    /// engine leaves text written straight to the process's stdout to the
    /// first window's, even after a restart.
    branched: bool,
    /// Agents' calls waiting or running here.
    agents: agents::Agents,
    /// Forwards agents' calls, in the window they go to.
    _agent_events: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// Starts nushell and builds the window's content.
    ///
    /// # Arguments
    ///
    /// * `settings` - The user's settings.
    /// * `boot` - What the first session loads; a restart keeps its history
    ///   setting and picks the startup files anew.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine thread cannot start.
    pub fn new(
        settings: Settings,
        boot: BootOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Self> {
        let (engine, events) = engine::spawn(boot, true)?;
        let started = Started {
            engine,
            events,
            branched: false,
        };
        Ok(Self::with_engine(settings, boot, started, window, cx))
    }

    /// A workspace on an engine thread already started, such as a branch's.
    fn with_engine(
        settings: Settings,
        boot: BootOptions,
        started: Started,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Started {
            engine,
            events,
            branched,
        } = started;
        let editor = cx.new(|cx| PromptEditor::new(window, cx));
        let list = ListState::new(0, ListAlignment::Top, px(1200.));
        list.set_follow_mode(FollowMode::Tail);
        let subscriptions = vec![
            cx.subscribe_in(
                &editor,
                window,
                |this, _, event: &PromptEvent, window, cx| match event {
                    PromptEvent::Submit(source) => {
                        if !this.submit_agent_edit(source, window, cx)
                            && !this.submit_edit(source.clone(), window, cx)
                        {
                            this.run(source.clone(), window, cx);
                        }
                    }
                    PromptEvent::Changed => this.schedule_analysis(cx),
                },
            ),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.settings.theme == ThemeChoice::System {
                    this.apply_look(window, cx);
                }
            }),
        ];
        let mut workspace = Self {
            engine,
            _events: Task::ready(()),
            entries: Vec::new(),
            list,
            editor,
            focus: cx.focus_handle(),
            settings,
            prompt: Prompt::default(),
            snapshot: None,
            cwd: SharedString::default(),
            nu_version: SharedString::default(),
            phase: Phase::Booting,
            next_entry: 1,
            selected_table: None,
            ticker: None,
            grid: (0, 0),
            boot,
            live_stages: None,
            prompt_has_effects: false,
            prompt_effects: None,
            analysis: None,
            local_ids: super::LocalIds::default(),
            comparing: None,
            joining: None,
            pending_join: None,
            reruns: notebook::Reruns::default(),
            editing: None,
            scope: None,
            sources: None,
            command_search: None,
            #[cfg(not(target_os = "macos"))]
            menu_bar: gpui::component::menu::AppMenuBar::new(cx),
            branched,
            agents: agents::Agents::default(),
            _agent_events: Task::ready(()),
            _subscriptions: subscriptions,
        };
        workspace._events = workspace.pump(events, window, cx);
        workspace.apply_look(window, cx);
        if !branched {
            workspace.host_agents(window, cx);
        }
        workspace
            .editor
            .update(cx, |editor, cx| editor.focus(window, cx));
        workspace
    }

    /// Forwards engine events to [`Self::on_event`] until the engine stops.
    fn pump(
        &self,
        events: async_channel::Receiver<EngineEvent>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.on_event(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn on_event(&mut self, event: EngineEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            EngineEvent::Ready(ready) => self.on_ready(*ready, window, cx),
            EngineEvent::Restored(restored) => self.on_restored(*restored, window, cx),
            EngineEvent::Block {
                entry,
                block,
                merge,
            } => self.add_block(entry, block, merge, window, cx),
            EngineEvent::AppendRows {
                entry,
                block,
                columns,
                rows,
            } => {
                if let Some(view) = self.table(entry, block, cx) {
                    view.update(cx, |view, cx| {
                        view.append(columns, rows);
                        cx.notify();
                    });
                    self.remeasure(entry);
                }
            }
            EngineEvent::AppendLines {
                entry,
                block,
                lines,
            } => {
                if let Some(view) = self.text(entry, block, cx) {
                    view.update(cx, |view, cx| {
                        view.append(lines);
                        cx.notify();
                    });
                    self.remeasure(entry);
                }
            }
            EngineEvent::BlockValue {
                entry,
                block,
                value,
            } => {
                if let Some(view) = self.table(entry, block, cx) {
                    view.update(cx, |view, _| view.set_value(value));
                } else if let Some(view) = self.text(entry, block, cx) {
                    view.update(cx, |view, _| view.set_value(value));
                }
            }
            EngineEvent::BlockText {
                entry,
                block,
                lines,
            } => self.put_text(entry, block, lines, cx),
            EngineEvent::TerminalChanged { entry, block } => {
                if let Some(view) = self.terminal(entry, block, cx) {
                    view.update(cx, |view, cx| view.changed(cx));
                }
            }
            EngineEvent::TerminalExited {
                entry,
                block,
                lines,
            } => self.freeze_terminal(entry, block, lines, window, cx),
            EngineEvent::Ask {
                entry,
                block,
                question,
                reply,
            } => self.add_ask(entry, block, *question, reply, window, cx),
            EngineEvent::Finished(finished) => {
                let (entry, status) = (finished.entry, finished.status);
                self.close_asks(entry, window, cx);
                self.on_finished(*finished, cx);
                self.refresh_scope(cx);
                self.refresh_sources(cx);
                // Sent from here, where the Session it finished on is known
                // and nothing is idle in between.
                self.after_rerun(entry, status, window, cx);
                self.after_agent_entry(entry, window, cx);
            }
            EngineEvent::Prompt(prompt) => {
                self.prompt = *prompt;
                cx.notify();
            }
            EngineEvent::Clear => self.clear_transcript(cx),
            // `exit` in a branch closes its window and leaves the rest.
            EngineEvent::Quit(_) if self.branched => window.remove_window(),
            EngineEvent::Quit(code) => {
                cx.quit();
                std::process::exit(code);
            }
            EngineEvent::Failed(message) => {
                self.phase = Phase::Failed(message.clone().into());
                window.push_notification(Notification::error(message), cx);
            }
        }
        cx.notify();
    }

    fn on_ready(&mut self, ready: Ready, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt = ready.prompt;
        self.cwd = ready.cwd.into();
        self.nu_version = ready.nu_version.into();
        self.phase = Phase::Idle;
        self.set_snapshot(ready.snapshot, window, cx);
        self.refresh_scope(cx);
        self.refresh_sources(cx);
        let history = ready.history;
        self.editor
            .update(cx, |editor, _| editor.set_history(history));
        self.next_agent_call(window, cx);
    }

    fn on_finished(&mut self, finished: Finished, cx: &mut Context<Self>) {
        if let Some(index) = self.position(finished.entry) {
            // The engine runs one Entry at a time, so the Session it last
            // sent is the one this Entry ran on, which may be newer than
            // the one it was typed on, if it waited for another.
            if self.snapshot.is_some() {
                self.entries[index].snapshot = self.snapshot.clone();
            }
            self.entries[index].state = EntryState::Done {
                status: finished.status,
                exit_code: finished.exit_code,
                duration: finished.duration,
            };
            self.entries[index].result = finished.result;
            self.entries[index].source_span = finished.source.clone();
            self.entries[index].ran_in = Some(finished.snapshot.clone());
            let entry = &self.entries[index];
            // A program that had a terminal would get none when run again.
            // An Entry with no result, such as `cd`, is watched only when it
            // is a pipeline, such as a filter that found nothing yet.
            self.entries[index].watchable = (finished.result.is_some() || entry.pipeline.is_some())
                && !entry
                    .blocks
                    .iter()
                    .any(|view| matches!(view, BlockView::Terminal(_)))
                && entry.snapshot.as_ref().is_some_and(|snapshot| {
                    !crate::live::asks_for_input(&snapshot.engine_state, &entry.source_text)
                });
            if let Some(result) = finished.result {
                let entry = &self.entries[index];
                let view =
                    entry
                        .blocks
                        .iter()
                        .chain(&entry.alternates)
                        .find_map(|view| match view {
                            BlockView::Table(table) if table.read(cx).id() == result => {
                                Some(BlockView::Table(table.clone()))
                            }
                            BlockView::Table(_)
                            | BlockView::Text(_)
                            | BlockView::Terminal(_)
                            | BlockView::Chart(_)
                            | BlockView::Ask(_)
                            | BlockView::Note(_) => None,
                        });
                if let Some(view) = view {
                    self.set_refinable(&view, cx);
                }
            }
            let entry = &self.entries[index];
            if self.settings.open_stages && entry.pipeline.is_some() && entry.stages.is_none() {
                self.toggle_stages(finished.entry, cx);
            }
            let entry = &self.entries[index];
            if entry.watch_when_done
                && entry.watchable
                && finished.status == Status::Done
                && self.settings.reload_opened_files
            {
                self.start_live(finished.entry, Trigger::FilesChange, cx);
            }
            self.list.remeasure_items(index..index + 1);
        }
        let pending = self
            .pending_join
            .take_if(|pending| pending.prepare == Some(finished.entry));
        self.prompt = finished.prompt;
        self.cwd = finished.cwd.into();
        if !self.running() {
            self.ticker = None;
        }
        let snapshot = finished.snapshot;
        self.update_look_from_config(&snapshot, cx);
        self.snapshot = Some(snapshot.clone());
        self.editor
            .update(cx, |editor, cx| editor.set_snapshot(snapshot, cx));
        // Written now, so the join is parsed where its variable exists.
        if let Some(pending) = pending.filter(|_| finished.status == Status::Done) {
            self.write_join(&pending, cx);
        }
    }

    fn set_snapshot(&mut self, snapshot: Snapshot, _window: &mut Window, cx: &mut Context<Self>) {
        self.update_look_from_config(&snapshot, cx);
        self.snapshot = Some(snapshot.clone());
        self.editor
            .update(cx, |editor, cx| editor.set_snapshot(snapshot, cx));
    }

    /// Reads `table.mode` and `table.abbreviated_row_count` from the config.
    fn update_look_from_config(&self, snapshot: &Snapshot, cx: &mut Context<Self>) {
        let config = snapshot.stack.get_config(&snapshot.engine_state);
        let lines = TableLines::from_mode(config.table.mode);
        let abbreviated = config.table.abbreviated_row_count;
        let look = cx.global::<Look>();
        if look.table_lines != lines || look.abbreviated_rows != abbreviated {
            let mut look = look.clone();
            look.table_lines = lines;
            look.abbreviated_rows = abbreviated;
            cx.set_global(look);
        }
    }

    fn running(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry.state, EntryState::Running(_)))
    }

    fn position(&self, id: EntryId) -> Option<usize> {
        self.entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
    }

    fn remeasure(&self, id: EntryId) {
        if let Some(index) = self.position(id) {
            self.list.remeasure_items(index..index + 1);
        }
    }

    /// A table Block's drawn view, whether it is shown or kept aside while
    /// the Block shows Text.
    fn table(&self, entry: EntryId, block: BlockId, cx: &App) -> Option<Entity<TableView>> {
        let entry = &self.entries[self.position(entry)?];
        entry
            .blocks
            .iter()
            .chain(&entry.alternates)
            .find_map(|view| match view {
                BlockView::Table(table) if table.read(cx).id() == block => Some(table.clone()),
                BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
    }

    fn text(&self, entry: EntryId, block: BlockId, cx: &App) -> Option<Entity<TextView>> {
        let index = self.position(entry)?;
        self.entries[index]
            .blocks
            .iter()
            .find_map(|view| match view {
                BlockView::Text(text) if text.read(cx).id() == block => Some(text.clone()),
                BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
    }

    fn terminal(&self, entry: EntryId, block: BlockId, cx: &App) -> Option<Entity<TerminalView>> {
        let index = self.position(entry)?;
        self.entries[index]
            .blocks
            .iter()
            .find_map(|view| match view {
                BlockView::Terminal(terminal) if terminal.read(cx).id() == block => {
                    Some(terminal.clone())
                }
                BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
    }

    /// Replaces a program's live screen with its final text, or removes it
    /// when the program left nothing behind (as full-screen programs do),
    /// and hands the keyboard back to the prompt.
    fn freeze_terminal(
        &mut self,
        entry: EntryId,
        block: BlockId,
        lines: Vec<Line>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let blocks = &mut self.entries[index].blocks;
        let Some(at) = blocks.iter().position(
            |view| matches!(view, BlockView::Terminal(terminal) if terminal.read(cx).id() == block),
        ) else {
            return;
        };
        let BlockView::Terminal(live) = blocks.remove(at) else {
            return;
        };
        if !lines.is_empty() {
            let frozen = cx.new(|_| TextView::new(block, TextKind::Terminal, lines, None));
            blocks.insert(at, BlockView::Text(frozen));
        }
        if live.read(cx).focus_handle(cx).is_focused(window) {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        self.list.remeasure_items(index..index + 1);
    }

    /// Adds a block to an Entry, or to a startup Entry for output from
    /// config files.
    fn add_block(
        &mut self,
        entry: EntryId,
        block: Block,
        merge: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.entry_index(entry);
        let Block { id, body, value } = block;
        let view = match body {
            Body::Table(table) => self.table_block_view(entry, index, id, table, value, cx),
            Body::Text(lines) => {
                if merge
                    && let Some(BlockView::Text(last)) = self.entries[index].blocks.last()
                    && last.read(cx).kind() == TextKind::Plain
                {
                    last.update(cx, |last, cx| {
                        last.append(lines);
                        cx.notify();
                    });
                    self.list.remeasure_items(index..index + 1);
                    return;
                }
                BlockView::Text(cx.new(|_| TextView::new(id, TextKind::Plain, lines, value)))
            }
            Body::Markdown(lines) => {
                BlockView::Text(cx.new(|_| TextView::new(id, TextKind::Markdown, lines, value)))
            }
            Body::Error(lines) => {
                BlockView::Text(cx.new(|_| TextView::new(id, TextKind::Error, lines, value)))
            }
            Body::Terminal(terminal) => {
                let view = cx.new(|cx| TerminalView::new(id, terminal, cx));
                cx.subscribe(&view, move |this, _, _: &TerminalEvent, _| {
                    this.remeasure(entry)
                })
                .detach();
                // As in a terminal, what is typed while a program runs goes
                // to the program.
                if self
                    .editor
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                {
                    window.focus(&view.focus_handle(cx), cx);
                }
                BlockView::Terminal(view)
            }
            Body::Note(note) => BlockView::Note(note),
        };
        self.entries[index].blocks.push(view);
        self.list.remeasure_items(index..index + 1);
    }

    /// Where `entry` is, adding a startup Entry first for output that came
    /// before any Entry was submitted, such as from config files or after
    /// `clear`.
    fn entry_index(&mut self, entry: EntryId) -> usize {
        if let Some(index) = self.position(entry) {
            return index;
        }
        self.entries.insert(
            0,
            Entry::new(
                entry,
                Vec::new(),
                SharedString::default(),
                EntryState::Done {
                    status: Status::Done,
                    exit_code: 0,
                    duration: Duration::ZERO,
                },
            ),
        );
        self.list.splice(0..0, 1);
        0
    }

    /// Shows a question the running Entry asks, and gives it the keyboard
    /// when the prompt had it, as a terminal does.
    fn add_ask(
        &mut self,
        entry: EntryId,
        block: BlockId,
        question: crate::ask::Question,
        reply: crate::engine::Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.entry_index(entry);
        let view = cx.new(|cx| AskView::new(block, question, reply, window, cx));
        cx.subscribe_in(
            &view,
            window,
            move |this, view, event, window, cx| match event {
                AskEvent::Answered => {
                    this.give_back_keyboard(view, window, cx);
                    this.remeasure(entry);
                }
            },
        )
        .detach();
        if self
            .editor
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            window.focus(&view.focus_handle(cx), cx);
        }
        self.entries[index].blocks.push(BlockView::Ask(view));
        self.list.remeasure_items(index..index + 1);
    }

    /// Moves the keyboard back to the prompt when an Ask Block had it.
    /// An answered Block drops its field, so nothing may hold it any more.
    fn give_back_keyboard(
        &mut self,
        ask: &Entity<AskView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.focused(cx).is_none() || ask.focus_handle(cx).contains_focused(window, cx) {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
    }

    /// Stops the questions an Entry still asks, once it has ended.
    fn close_asks(&mut self, entry: EntryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let asking: Vec<Entity<AskView>> = self.entries[index]
            .blocks
            .iter()
            .filter_map(|view| match view {
                BlockView::Ask(ask) if ask.read(cx).asking() => Some(ask.clone()),
                BlockView::Ask(_)
                | BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Note(_) => None,
            })
            .collect();
        for ask in asking {
            let had_keyboard = ask.focus_handle(cx).contains_focused(window, cx);
            ask.update(cx, |ask, cx| ask.close(cx));
            if had_keyboard {
                self.give_back_keyboard(&ask, window, cx);
            }
        }
    }

    /// The view a table Block opens in: drawn, or as Text with the drawn
    /// view kept aside when its text came with it.
    fn table_block_view(
        &mut self,
        entry: EntryId,
        index: usize,
        id: BlockId,
        mut table: Table,
        value: Option<Arc<Value>>,
        cx: &mut Context<Self>,
    ) -> BlockView {
        let abbreviated = cx.global::<Look>().abbreviated_rows;
        let text = table.text.take();
        let request = table.request.clone();
        let chart = ChartRequest::from_metadata(table.metadata.as_deref());
        let explore = ExploreRequest::from_metadata(table.metadata.as_deref());
        let snapshot = self.snapshot.clone();
        let drawn = cx.new(|_| {
            let mut drawn =
                TableView::new(id, table, value.clone(), abbreviated).with_snapshot(snapshot);
            if let Some(request) = explore {
                drawn.explore(request.tail);
            }
            drawn
        });
        let nesting = self.entries[index].nesting;
        drawn.update(cx, |drawn, cx| drawn.apply_nesting(nesting, cx));
        self.watch_table(&drawn, entry, cx);
        if explore.is_some() {
            return BlockView::Table(drawn);
        }
        if let Some(request) = chart {
            let chart = self.chart_view(entry, &drawn, request, cx);
            self.entries[index].alternates.push(BlockView::Table(drawn));
            return BlockView::Chart(chart);
        }
        match text {
            Some(lines) => {
                self.entries[index].alternates.push(BlockView::Table(drawn));
                BlockView::Text(self.table_text_view(entry, id, lines, value, request, cx))
            }
            None => BlockView::Table(drawn),
        }
    }

    /// A chart of a drawn table's rows, which can switch back to the table.
    fn chart_view(
        &mut self,
        entry: EntryId,
        table: &Entity<TableView>,
        request: ChartRequest,
        cx: &mut Context<Self>,
    ) -> Entity<ChartView> {
        let id = table.read(cx).id();
        let chart = cx.new(|cx| ChartView::new(id, table.clone(), request, cx));
        cx.subscribe(&chart, move |this, _, event: &ChartEvent, cx| match event {
            ChartEvent::ShowTable => {
                this.swap_in(entry, id, |view| matches!(view, BlockView::Table(_)), cx);
            }
        })
        .detach();
        chart
    }

    /// Shows a table Block as a chart: the one kept aside, else a new one
    /// with the kind and columns chosen from the data.
    fn show_chart(&mut self, entry: EntryId, block: BlockId, cx: &mut Context<Self>) {
        if self.swap_in(entry, block, |view| matches!(view, BlockView::Chart(_)), cx) {
            return;
        }
        let (Some(index), Some(table)) = (self.position(entry), self.table(entry, block, cx))
        else {
            return;
        };
        let chart = self.chart_view(entry, &table, ChartRequest::default(), cx);
        let Some(at) = self.entries[index]
            .blocks
            .iter()
            .position(|view| view_id(view, cx) == Some(block))
        else {
            return;
        };
        let shown = std::mem::replace(&mut self.entries[index].blocks[at], BlockView::Chart(chart));
        self.set_aside(index, shown, cx);
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// A fresh id for a Block jake makes itself, such as a nested value.
    fn local_block_id(&mut self) -> BlockId {
        self.local_ids.next()
    }

    /// The value of the Block that shows an Entry's result.
    fn result_value(&self, index: usize, cx: &App) -> Option<Arc<Value>> {
        let entry = &self.entries[index];
        let result = entry.result?;
        entry
            .blocks
            .iter()
            .chain(&entry.alternates)
            .find(|view| view_id(view, cx) == Some(result))
            .and_then(|view| view.value(cx))
    }

    /// Opens or closes an Entry's Stage strip.
    fn toggle_stages(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        if self.entries[index].stages.take().is_some() {
            self.hide_stage_output(index, cx);
            return;
        }
        let result = self.result_value(index, cx);
        let (Some(snapshot), Some(pipeline)) = (
            self.entries[index].snapshot.clone(),
            self.entries[index].pipeline.clone(),
        ) else {
            return;
        };
        let record = self.settings.preview_effects;
        let strip =
            cx.new(|cx| StageStrip::new(&snapshot, pipeline, result, StripMode::Entry, record, cx));
        cx.subscribe(&strip, move |this, _, event: &StripEvent, cx| match event {
            StripEvent::Show(shown) => this.show_stage_output(entry, shown.clone(), cx),
            StripEvent::Resized => this.remeasure(entry),
        })
        .detach();
        self.entries[index].stages = Some(strip);
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Shows what one Stage passed on in place of the Entry's result, or
    /// shows the result again. A Stage output already shown stays until the
    /// next one is drawn, then gives up its place to it.
    ///
    /// # Arguments
    ///
    /// * `entry` - The Entry whose Stage strip asked.
    /// * `shown` - The Stage, counting from 0, and what it passed on; or
    ///   nothing, to show the result again.
    /// * `cx` - The view's context.
    fn show_stage_output(
        &mut self,
        entry: EntryId,
        shown: Option<(usize, Output)>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let asked = &self.entries[index];
        let (Some((stage, output)), Some(snapshot), Some(pipeline)) =
            (shown, asked.snapshot.clone(), asked.pipeline.clone())
        else {
            self.hide_stage_output(index, cx);
            return;
        };
        // The last Stage passed on the result itself, already in its place.
        if asked.result.is_some() && stage + 1 == pipeline.stages.len() {
            self.hide_stage_output(index, cx);
            return;
        }
        let id = self.local_block_id();
        let caption: SharedString = format!(
            "Stage {} of {}: {}",
            stage + 1,
            pipeline.stages.len(),
            pipeline.stages[stage].label
        )
        .into();
        let value = output.value.clone();
        let traceable = stage + 1 < pipeline.stages.len();
        // The metadata names the columns that hold paths, which LS_COLORS
        // colors, as it does in the result.
        let body = cx.background_spawn(async move {
            crate::format::Formatter::new(
                &snapshot.engine_state,
                &snapshot.stack,
                output.metadata.as_deref(),
            )
            .body(&output.value)
        });
        cx.spawn(async move |this, cx| {
            let body = body.await;
            let _ = this.update(cx, |this, cx| {
                let Some(index) = this.position(entry) else {
                    return;
                };
                // Another Stage was picked, or none, while this one was
                // drawn. The strip knows which, even after it was closed
                // and opened again, since a new strip shows none.
                let wanted = this.entries[index]
                    .stages
                    .as_ref()
                    .is_some_and(|strip| strip.read(cx).shown() == Some(stage));
                if !wanted {
                    return;
                }
                let view = match body {
                    Some(Body::Table(table)) => {
                        let view = this.table_block_view(entry, index, id, table, Some(value), cx);
                        this.set_refinable(&view, cx);
                        if let BlockView::Table(table) = &view {
                            table.update(cx, |table, _| table.set_traceable(traceable));
                        }
                        view
                    }
                    Some(Body::Text(lines)) => BlockView::Text(
                        cx.new(|_| TextView::new(id, TextKind::Plain, lines, Some(value))),
                    ),
                    Some(Body::Markdown(lines)) => BlockView::Text(
                        cx.new(|_| TextView::new(id, TextKind::Markdown, lines, Some(value))),
                    ),
                    Some(Body::Error(lines)) => BlockView::Text(
                        cx.new(|_| TextView::new(id, TextKind::Error, lines, Some(value))),
                    ),
                    // A Note has no id to find it by, so it shows as Text.
                    Some(Body::Note(note)) => note_text_view(id, note, value, cx),
                    Some(Body::Terminal(_)) | None => {
                        note_text_view(id, "nothing".into(), value, cx)
                    }
                };
                let output = StageOutput {
                    block: id,
                    stage,
                    caption,
                };
                this.place_stage_output(index, output, view, cx);
            });
        })
        .detach();
    }

    /// Puts a Stage's output where the one shown before was, or else right
    /// after the result, which goes out of sight while it is there.
    fn place_stage_output(
        &mut self,
        index: usize,
        output: StageOutput,
        view: BlockView,
        cx: &mut Context<Self>,
    ) {
        let entry = &mut self.entries[index];
        let old = entry.stage_output.replace(output).map(|old| old.block);
        let result = entry.result;
        let ids = entry.blocks.iter().map(|view| view_id(view, cx));
        let gone = match stage_slot(ids, old, result) {
            StageSlot::Replace(at) => {
                entry
                    .alternates
                    .retain(|alternate| view_id(alternate, cx) != old);
                Some(std::mem::replace(&mut entry.blocks[at], view))
            }
            StageSlot::Insert(at) => {
                entry.blocks.insert(at, view);
                None
            }
        };
        let id = entry.id;
        if let Some(BlockView::Table(table)) = &gone {
            self.forget_selection(table, cx);
        }
        if let Some(table) = result.and_then(|result| self.table(id, result, cx)) {
            self.forget_selection(&table, cx);
        }
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Takes away the Stage output shown in place of an Entry's result, so
    /// the result shows again.
    fn hide_stage_output(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(old) = self.entries[index].stage_output.take() {
            let id = self.entries[index].id;
            if let Some(table) = self.table(id, old.block, cx) {
                self.forget_selection(&table, cx);
            }
            let entry = &mut self.entries[index];
            let gone = Some(old.block);
            entry.blocks.retain(|view| view_id(view, cx) != gone);
            entry.alternates.retain(|view| view_id(view, cx) != gone);
        }
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Reads the pipeline being typed once typing pauses.
    fn schedule_analysis(&mut self, cx: &mut Context<Self>) {
        self.analysis = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANALYSIS_DELAY).await;
            let _ = this.update(cx, |this, cx| this.analyze_prompt(cx));
        }));
    }

    /// Previews the Stages of the pipeline being typed.
    fn analyze_prompt(&mut self, cx: &mut Context<Self>) {
        let source = self.editor.read(cx).text(cx);
        self.prompt_has_effects = self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| stages::changer(&snapshot.engine_state, &source).is_some());
        if self
            .prompt_effects
            .as_ref()
            .is_some_and(|panel| panel.read(cx).source() != source)
        {
            self.prompt_effects = None;
            cx.notify();
        }
        let pipeline = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| stages::split(&snapshot.engine_state, &source));
        let unchanged = match (&pipeline, &self.live_stages) {
            (Some(pipeline), Some(strip)) => strip.read(cx).pipeline() == pipeline,
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        if unchanged {
            return;
        }
        let record = self.settings.preview_effects;
        let earlier = self.live_stages.take();
        self.live_stages = match (pipeline, self.snapshot.clone()) {
            (Some(pipeline), Some(snapshot)) => Some(cx.new(|cx| {
                let pipeline = Arc::new(pipeline);
                match earlier {
                    Some(earlier) => StageStrip::after(&earlier, &snapshot, pipeline, record, cx),
                    None => StageStrip::new(&snapshot, pipeline, None, StripMode::Live, record, cx),
                }
            })),
            (None, _) | (_, None) => None,
        };
        cx.notify();
    }

    /// Marks the code that made the value of a cell in an Entry's result, or
    /// takes the mark away for `None`. A Stage's output was made by a Probe,
    /// whose spans point elsewhere, so it is left out.
    fn show_origin(
        &mut self,
        entry: EntryId,
        block: BlockId,
        span: Option<nu_protocol::Span>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let asked = &self.entries[index];
        let origin = match (span, asked.source_span.clone(), &asked.ran_in) {
            (Some(span), Some(source), Some(snapshot))
                if asked.result == Some(block) && asked.stage_output.is_none() =>
            {
                crate::origin::origin(&snapshot.engine_state, source, span)
            }
            _ => None,
        };
        if self.entries[index].origin != origin {
            self.entries[index].origin = origin;
            self.remeasure(entry);
            cx.notify();
        }
    }

    /// Opens a Row Trace under an Entry: what became of one row of the
    /// Stage output a table shows in the Stages after it.
    fn trace_row(
        &mut self,
        entry: EntryId,
        table: &Entity<TableView>,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let asked = &self.entries[index];
        let table = table.read(cx);
        let (Some(shown), Some(snapshot), Some(pipeline), Some(value)) = (
            asked
                .stage_output
                .as_ref()
                .filter(|shown| shown.block == table.id()),
            asked.snapshot.clone(),
            asked.pipeline.clone(),
            table.value().cloned(),
        ) else {
            return;
        };
        let stage = shown.stage;
        let request = TraceRequest {
            snapshot,
            pipeline,
            from: stage,
            output: value,
            row,
        };
        let view = cx.new(|cx| TraceView::new(request, cx));
        cx.subscribe(&view, move |this, _, event: &TraceEvent, cx| {
            if let TraceEvent::Close = event
                && let Some(index) = this.position(entry)
            {
                this.entries[index].trace = None;
            }
            this.remeasure(entry);
            cx.notify();
        })
        .detach();
        self.entries[index].trace = Some(view);
        self.remeasure(entry);
        cx.notify();
    }

    /// Lets a table Block, shown or kept aside, offer refinements.
    fn set_refinable(&self, view: &BlockView, cx: &mut Context<Self>) {
        if let BlockView::Table(table) = view {
            table.update(cx, |table, cx| table.set_refinable(true, cx));
        }
    }

    /// Puts an Entry's pipeline, with `refinement` added, in the Prompt
    /// Editor. It adds to what the editor holds when that already builds on
    /// the same pipeline.
    fn refine(
        &mut self,
        entry: EntryId,
        block: BlockId,
        refinement: &Refinement,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let entry = &self.entries[index];
        let through = match &entry.stage_output {
            Some(shown) if shown.block == block => Some(shown.stage),
            Some(_) | None if entry.result == Some(block) => None,
            Some(_) | None => return,
        };
        let code = match refinement.code(&snapshot.engine_state) {
            Ok(code) => code,
            Err(err) => {
                log::error!("writing the refinement failed: {err}");
                return;
            }
        };
        let base = refine::base(&entry.source_text, entry.pipeline.as_deref(), through);
        let text = refine::compose(&self.editor.read(cx).text(cx), base, &code);
        self.editor
            .update(cx, |editor, cx| editor.request_text(text, cx));
    }

    fn watch_table(&mut self, view: &Entity<TableView>, entry: EntryId, cx: &mut Context<Self>) {
        let subscription = cx.subscribe(
            view,
            move |this, view, event: &TableEvent, cx| match event {
                TableEvent::Selected => {
                    if let Some(previous) = this.selected_table.replace(view.clone())
                        && previous != view
                    {
                        previous.update(cx, |previous, cx| previous.clear_selection(cx));
                    }
                    cx.notify();
                }
                TableEvent::Open { title, value } => {
                    this.open_nested(entry, &view, title.clone(), value.clone(), cx)
                }
                TableEvent::ShowText => this.show_text(entry, view.read(cx).id(), cx),
                TableEvent::ShowChart => this.show_chart(entry, view.read(cx).id(), cx),
                TableEvent::Refine(refinement) => {
                    this.refine(entry, view.read(cx).id(), refinement, cx)
                }
                TableEvent::TraceRow(row) => this.trace_row(entry, &view, *row, cx),
                TableEvent::Origin(span) => this.show_origin(entry, view.read(cx).id(), *span, cx),
                TableEvent::Nesting(shown) => {
                    if let Some(index) = this.position(entry) {
                        this.entries[index].nesting = Some(*shown);
                    }
                }
            },
        );
        // A detached subscription lives as long as the table does.
        subscription.detach();
    }

    /// A text block for a table as `table` prints it, which can switch back
    /// to the drawn table.
    fn table_text_view(
        &mut self,
        entry: EntryId,
        id: BlockId,
        lines: Vec<Line>,
        value: Option<Arc<Value>>,
        request: Arc<TableRequest>,
        cx: &mut Context<Self>,
    ) -> Entity<TextView> {
        let view = cx.new(|_| TextView::new(id, TextKind::Plain, lines, value).with_table(request));
        cx.subscribe(&view, move |this, _, event: &TextEvent, cx| match event {
            TextEvent::ShowDrawn => this.show_drawn(entry, id, cx),
        })
        .detach();
        view
    }

    /// Shows a table Block as `table` prints it: the kept text when there
    /// is one, else text rendered now from its value in the background.
    fn show_text(&mut self, entry: EntryId, block: BlockId, cx: &mut Context<Self>) {
        if self.swap_in(entry, block, |view| matches!(view, BlockView::Text(_)), cx) {
            return;
        }
        self.render_text(entry, block, cx);
    }

    /// Renders a table Block's text from its value with its flags, at the
    /// Table Width, and shows it.
    fn render_text(&mut self, entry: EntryId, block: BlockId, cx: &mut Context<Self>) {
        let Some(table) = self.table(entry, block, cx) else {
            return;
        };
        let table = table.read(cx);
        let (Some(value), Some(snapshot)) = (table.value().cloned(), self.snapshot.clone()) else {
            return;
        };
        let request = table.table().request.clone();
        let metadata = table.table().metadata.as_deref().cloned();
        let width = engine::table_width(self.settings.table_width);
        let lines = cx.background_spawn(async move {
            copy::table_text(&snapshot, Value::clone(&value), metadata, &request, width)
        });
        cx.spawn(async move |this, cx| {
            let lines = lines.await;
            let _ = this.update(cx, |this, cx| match lines {
                Ok(lines) => this.put_text(entry, block, lines, cx),
                Err(err) => log::error!("drawing the table as text failed: {err}"),
            });
        })
        .detach();
    }

    /// Shows `lines` as a table Block's text, keeping its drawn view aside.
    fn put_text(
        &mut self,
        entry: EntryId,
        block: BlockId,
        lines: Vec<Line>,
        cx: &mut Context<Self>,
    ) {
        let Some(table) = self.table(entry, block, cx) else {
            return;
        };
        let (value, request) = {
            let table = table.read(cx);
            (table.value().cloned(), table.table().request.clone())
        };
        let text = self.table_text_view(entry, block, lines, value, request, cx);
        let Some(index) = self.position(entry) else {
            return;
        };
        let Some(at) = self.entries[index]
            .blocks
            .iter()
            .position(|view| view_id(view, cx) == Some(block))
        else {
            return;
        };
        let shown = std::mem::replace(&mut self.entries[index].blocks[at], BlockView::Text(text));
        if let BlockView::Table(drawn) = shown {
            self.set_aside(index, BlockView::Table(drawn), cx);
        }
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Shows a table Block drawn again.
    fn show_drawn(&mut self, entry: EntryId, block: BlockId, cx: &mut Context<Self>) {
        self.swap_in(entry, block, |view| matches!(view, BlockView::Table(_)), cx);
    }

    /// Swaps the Block's kept view, when it is the kind `wanted` accepts,
    /// with the one shown. Returns whether it did.
    fn swap_in(
        &mut self,
        entry: EntryId,
        block: BlockId,
        wanted: impl Fn(&BlockView) -> bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.position(entry) else {
            return false;
        };
        let entry = &mut self.entries[index];
        let kept = entry
            .alternates
            .iter()
            .position(|view| wanted(view) && view_id(view, cx) == Some(block));
        let shown = entry
            .blocks
            .iter()
            .position(|view| view_id(view, cx) == Some(block));
        let (Some(kept), Some(shown)) = (kept, shown) else {
            return false;
        };
        std::mem::swap(&mut entry.alternates[kept], &mut entry.blocks[shown]);
        if let BlockView::Table(hidden) = &entry.alternates[kept] {
            let hidden = hidden.clone();
            self.forget_selection(&hidden, cx);
        }
        self.list.remeasure_items(index..index + 1);
        cx.notify();
        true
    }

    /// Keeps `view` aside for its Block, in place of any view kept before.
    fn set_aside(&mut self, index: usize, view: BlockView, cx: &mut Context<Self>) {
        if let BlockView::Table(hidden) = &view {
            self.forget_selection(hidden, cx);
        }
        let id = view_id(&view, cx);
        let alternates = &mut self.entries[index].alternates;
        alternates.retain(|kept| view_id(kept, cx) != id);
        alternates.push(view);
    }

    /// Drops the cell selection of a table going out of sight, so Copy
    /// does not take cells nobody can see.
    fn forget_selection(&mut self, table: &Entity<TableView>, cx: &mut Context<Self>) {
        if self.selected_table.as_ref() == Some(table) {
            self.selected_table = None;
            table.update(cx, |table, cx| table.clear_selection(cx));
        }
    }

    /// Switches the last table Block between Drawn and Text.
    fn toggle_last_table_view(&mut self, cx: &mut Context<Self>) {
        let last = self.entries.iter().rev().find_map(|entry| {
            entry.shown_blocks(cx).rev().find_map(|view| match view {
                BlockView::Table(table) if table.read(cx).value().is_some() => {
                    Some((entry.id, table.read(cx).id(), false))
                }
                BlockView::Text(text) if text.read(cx).table_request().is_some() => {
                    Some((entry.id, text.read(cx).id(), true))
                }
                BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
        });
        match last {
            Some((entry, block, true)) => self.show_drawn(entry, block, cx),
            Some((entry, block, false)) => self.show_text(entry, block, cx),
            None => {}
        }
    }

    /// Redraws every table shown as Text, after the Table Width changed.
    /// Kept texts are dropped, to be drawn afresh when next shown.
    fn refresh_table_text(&mut self, cx: &mut Context<Self>) {
        let mut shown = Vec::new();
        for entry in &mut self.entries {
            entry
                .alternates
                .retain(|view| !matches!(view, BlockView::Text(_)));
            shown.extend(entry.blocks.iter().filter_map(|view| match view {
                BlockView::Text(text) if text.read(cx).table_request().is_some() => {
                    Some((entry.id, text.read(cx).id()))
                }
                BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            }));
        }
        for (entry, block) in shown {
            self.render_text(entry, block, cx);
        }
    }

    /// Shows a nested value as its own block, right after the table it
    /// came from.
    fn open_nested(
        &mut self,
        entry: EntryId,
        parent: &Entity<TableView>,
        title: SharedString,
        value: Arc<Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let formatter =
            crate::format::Formatter::new(&snapshot.engine_state, &snapshot.stack, None);
        let Some(Body::Table(table)) = formatter.body(&value) else {
            return;
        };
        if parent.read(cx).exploring() {
            parent.update(cx, |parent, cx| parent.enter(title, table, value, cx));
            self.list.remeasure_items(index..index + 1);
            cx.notify();
            return;
        }
        let abbreviated = cx.global::<Look>().abbreviated_rows;
        let id = self.local_block_id();
        let view = cx.new(|_| {
            TableView::new(id, table, Some(value), abbreviated)
                .with_title(title)
                .with_snapshot(Some(snapshot))
        });
        let nesting = self.entries[index].nesting;
        view.update(cx, |view, cx| view.apply_nesting(nesting, cx));
        self.watch_table(&view, entry, cx);
        let blocks = &mut self.entries[index].blocks;
        let at = blocks
            .iter()
            .position(|block| matches!(block, BlockView::Table(table) if table == parent))
            .map_or(blocks.len(), |position| position + 1);
        blocks.insert(at, BlockView::Table(view));
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Puts `text` in the Prompt Editor and the caret at its end.
    ///
    /// # Arguments
    ///
    /// * `text` - What to put there.
    /// * `window` - The window, to focus the editor.
    /// * `cx` - The view's context.
    pub fn set_prompt(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.focus(window, cx);
        });
    }

    /// Whether nushell has started and nothing is running.
    pub fn idle(&self) -> bool {
        matches!(self.phase, Phase::Idle) && !self.running()
    }

    /// Runs `source` as a new Entry, as pressing Enter does.
    ///
    /// # Arguments
    ///
    /// * `source` - The pipeline.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    ///
    /// # Returns
    ///
    /// The new Entry, or `None` when `source` is blank.
    pub fn run(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<EntryId> {
        if source.trim().is_empty() {
            return None;
        }
        // Every Entry, typed or started from a menu, is history, as the
        // engine's history file records it.
        self.editor
            .update(cx, |editor, _| editor.push_history(&source));
        let id = self.push_entry(&source, false);
        self.engine.eval(id, source);
        self.start_ticker(window, cx);
        cx.notify();
        Some(id)
    }

    /// Adds a running Entry for `source` at the end of the Transcript.
    fn push_entry(&mut self, source: &str, from_agent: bool) -> EntryId {
        let id = EntryId(self.next_entry);
        self.next_entry += 1;
        let lines = match &self.snapshot {
            Some(snapshot) => highlight_lines(snapshot, source),
            None => crate::ansi::parse(source),
        };
        let mut entry = Entry::new(
            id,
            lines,
            source.to_string().into(),
            EntryState::Running(Instant::now()),
        );
        entry.from_agent = from_agent;
        entry.prompt = self.prompt.clone();
        entry.pipeline = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| stages::split(&snapshot.engine_state, source))
            .map(Arc::new);
        entry.has_effects = self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| stages::changer(&snapshot.engine_state, source).is_some());
        entry.snapshot = self.snapshot.clone();
        self.entries.push(entry);
        let count = self.entries.len();
        self.list.splice(count - 1..count - 1, 1);
        self.list.scroll_to_end();
        id
    }

    /// Runs `source` as [`Workspace::run`] does, then, once it has run,
    /// makes its Entry Live, watching its directory, when **Reload Opened
    /// Files** is on. A file opened from outside jake runs this way.
    pub fn run_watched(&mut self, source: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .run(source, window, cx)
            .and_then(|entry| self.position(entry))
        {
            self.entries[index].watch_when_done = true;
        }
    }

    /// Redraws every tenth of a second while something runs, for the timer.
    fn start_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.running()
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        }));
    }

    /// The title bar's menu bar; macOS shows the menus in its own.
    fn menu_bar_element(&self) -> Option<gpui::AnyElement> {
        #[cfg(target_os = "macos")]
        return None;
        #[cfg(not(target_os = "macos"))]
        Some(
            div()
                .h_full()
                .flex_none()
                .child(self.menu_bar.clone())
                .into_any_element(),
        )
    }

    fn interrupt(&mut self, cx: &mut Context<Self>) {
        self.engine.interrupt();
        cx.notify();
    }

    /// Empties the Transcript, forgetting a result picked to compare or
    /// join.
    fn clear_transcript(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.selected_table = None;
        self.comparing = None;
        self.joining = None;
        self.drop_reruns();
        self.list.reset(0);
        cx.notify();
    }

    /// Replaces the Session with a fresh one that starts as `nu`, `nu -n` or
    /// `nu -n --no-std-lib` would.
    ///
    /// # Arguments
    ///
    /// * `boot` - What the new Session loads.
    /// * `window` - The window, for the notification.
    /// * `cx` - The view's context.
    fn restart(&mut self, boot: BootOptions, window: &mut Window, cx: &mut Context<Self>) {
        self.comparing = None;
        self.joining = None;
        self.drop_reruns();
        self.abandon_agent_calls();
        self.engine.interrupt();
        self.engine.shutdown();
        match engine::spawn(boot, !self.branched) {
            Ok((engine, events)) => {
                self.engine = engine;
                self.boot = boot;
                self._events = self.pump(events, window, cx);
                self.phase = Phase::Booting;
                for entry in &mut self.entries {
                    if let EntryState::Running(started) = entry.state {
                        entry.state = EntryState::Done {
                            status: Status::Interrupted,
                            exit_code: 130,
                            duration: started.elapsed(),
                        };
                    }
                }
                self.ticker = None;
                let message = match boot.nu_flags() {
                    Some(flags) => format!("Restarting nushell as nu {flags}"),
                    None => "Restarting nushell".into(),
                };
                window.push_notification(Notification::info(message), cx);
            }
            Err(err) => {
                log::error!("could not restart nushell: {err}");
                window.push_notification(
                    Notification::error(format!("Could not restart: {err}")),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Recomputes the look from settings and the window, and applies it to
    /// the theme, the menus and every view.
    fn apply_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = match self.settings.theme {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );
        self.engine.set_table_display(
            self.settings.table_width,
            self.settings.table_view == TableViewChoice::Text,
        );
        let mono = MonoFonts::installed(&self.settings.mono_font, cx);
        let previous = cx.try_global::<Look>().cloned();
        let mut look = Look::new(&self.settings, dark, &mono);
        if let Some(previous) = previous {
            look.table_lines = previous.table_lines;
            look.abbreviated_rows = previous.abbreviated_rows;
            look.viewport_height = previous.viewport_height;
            look.block_max_height = previous.block_max_height;
        }
        let font_id = window.text_system().resolve_font(&look.mono());
        if let Ok(advance) = window.text_system().em_advance(font_id, look.font_size) {
            look.cell_width = advance;
        }
        let palette = look.palette.clone();
        Theme::update(cx, |theme| {
            theme.font_size = look.font_size;
            theme.mono_font_family = mono.family.clone();
            theme.mono_font_size = look.font_size;
            theme.colors.background = palette.canvas;
            theme.colors.foreground = palette.ink;
            theme.colors.border = palette.border;
            theme.colors.muted_foreground = palette.muted;
            theme.colors.primary = palette.accent;
            theme.colors.ring = palette.accent;
            theme.colors.caret = palette.accent;
            theme.colors.selection = palette.accent_soft;
            theme.colors.title_bar = palette.canvas;
            theme.colors.title_bar_border = palette.border;
            theme.colors.status_bar = palette.canvas;
            theme.colors.status_bar_border = palette.border;
        });
        cx.set_global(look);
        actions::install_menus(&self.settings, &mono.choices, cx);
        #[cfg(not(target_os = "macos"))]
        self.menu_bar.update(cx, |menu_bar, cx| menu_bar.reload(cx));
        self.editor.update(cx, |editor, cx| editor.rehighlight(cx));
        self.list.remeasure();
        cx.notify();
    }

    /// Opens the pipeline being typed, or an empty canvas, in the Pipeline
    /// Designer, whose Apply puts its pipeline back in the Prompt Editor.
    fn open_designer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            window.push_notification(
                Notification::warning("Nushell is still starting; try again in a moment"),
                cx,
            );
            return;
        };
        let source = self.editor.read(cx).text(cx);
        let record = self.settings.preview_effects;
        match crate::ui::designer::open(snapshot, source, record, cx) {
            Ok(designer) => cx
                .subscribe_in(&designer, window, |this, _, event, window, cx| {
                    let crate::ui::designer::DesignerEvent::Apply(source) = event;
                    this.set_prompt(source, window, cx);
                    window.activate_window();
                })
                .detach(),
            Err(err) => {
                log::error!("could not open the Pipeline Designer: {err:#}");
                window.push_notification(Notification::error(err.to_string()), cx);
            }
        }
    }

    /// Takes up the settings as saved, which another window may have
    /// changed, so saving these doesn't undo that.
    fn reload_settings(&mut self) {
        if let Ok(saved) = Settings::load() {
            self.settings = saved;
        }
    }

    fn change_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Settings),
    ) {
        let width = self.settings.table_width;
        self.reload_settings();
        change(&mut self.settings);
        if let Err(err) = self.settings.save() {
            log::error!("{err}");
            window.push_notification(Notification::error(err.to_string()), cx);
        }
        self.apply_agents(window, cx);
        self.apply_look(window, cx);
        if self.settings.table_width != width {
            self.refresh_table_text(cx);
        }
        // A strip made under the old settings may run Stages differently.
        self.live_stages = None;
        self.analyze_prompt(cx);
    }

    /// Keeps the look's sizes and nushell's grid in step with the window.
    fn track_viewport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = window.viewport_size();
        let look = cx.global::<Look>();
        // The transcript's height as last laid out, or before the first
        // layout, the window less the bars and a two-line prompt.
        let measured = self.list.viewport_bounds().size.height;
        let viewport = if measured > px(0.) {
            measured
        } else {
            size.height - px(super::TITLE_BAR_HEIGHT + STATUS_BAR_HEIGHT) - look.line_height() * 3.
        };
        let viewport = viewport.max(px(160.));
        let cap = (viewport * self.settings.block_max_height).max(look.line_height() * 4.);
        // The grid is what fits inside a terminal block: the gutters, the
        // block's padding and rail, and room for the scrollbar.
        let panel = if self.scope.is_some() {
            px(super::scope::WIDTH)
        } else {
            px(0.)
        };
        let cols = ((size.width - panel - px(GUTTER * 2. + 36.)) / look.cell_width).floor();
        // A full-screen program's block, with its padding and the Entry's,
        // fits the transcript whole.
        let rows = ((viewport - px(TERMINAL_CHROME)) / look.line_height()).floor();
        let grid = (cols.clamp(20., 1000.) as u16, rows.clamp(5., 500.) as u16);
        if grid != self.grid {
            self.grid = grid;
            self.engine.set_grid(grid.0, grid.1);
            if let Some(entry) = self.entries.last() {
                for block in &entry.blocks {
                    if let BlockView::Terminal(view) = block {
                        view.read(cx).resize(grid.0, grid.1);
                    }
                }
            }
        }
        if look.viewport_height != viewport || look.block_max_height != cap {
            let mut look = look.clone();
            look.viewport_height = viewport;
            look.block_max_height = cap;
            cx.set_global(look);
            self.list.remeasure();
        }
    }

    /// The table cells selected anywhere, as text in the copy format.
    fn copy(&mut self, _: &Copy, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(table) = self.selected_table.clone()
            && let Some(range) = table.read(cx).selection()
        {
            cx.stop_propagation();
            let view = table.read(cx);
            let format = self.settings.copy_format;
            let value = view.value().cloned();
            match (format, value, self.snapshot.clone()) {
                (CopyFormat::Table, Some(value), Some(snapshot)) => {
                    let table = view.table().clone();
                    let text = cx.background_spawn(async move {
                        copy::table_cells(&snapshot, &value, &table, range)
                    });
                    cx.spawn_in(window, async move |_, cx| match text.await {
                        Ok(text) => {
                            let _ = cx.update(|_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            });
                        }
                        Err(err) => log::error!("copy failed: {err}"),
                    })
                    .detach();
                }
                (CopyFormat::Tsv, _, _) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy::tsv(
                        view.table(),
                        range,
                    )));
                }
                (CopyFormat::Aligned | CopyFormat::Table, _, _) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy::aligned(
                        view.table(),
                        range,
                    )));
                }
            }
            return;
        }
        if !self.editor.read(cx).has_selection(cx) && TextSelection::has_selection(window, cx) {
            cx.stop_propagation();
            let text = TextSelection::selected_text(window, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Whether Copy has something to take: table cells, or text in the
    /// prompt editor or the transcript.
    fn has_selection(&self, window: &mut Window, cx: &mut App) -> bool {
        self.selected_table
            .as_ref()
            .is_some_and(|table| table.read(cx).selection().is_some())
            || self.editor.read(cx).has_selection(cx)
            || TextSelection::has_selection(window, cx)
    }

    /// The value Copy As and Export work on: the selected cells, or else
    /// the last value in the transcript.
    fn target_value(&self, cx: &App) -> Option<Value> {
        if let Some(table) = &self.selected_table {
            let view = table.read(cx);
            if let (Some(range), Some(value)) = (view.selection(), view.value()) {
                return copy::sub_value(value, view.table(), range);
            }
        }
        self.entries.iter().rev().find_map(|entry| {
            entry
                .shown_blocks(cx)
                .rev()
                .find_map(|block| block.value(cx).map(|value| Value::clone(&value)))
        })
    }

    fn copy_as(&mut self, conversion: Conversion, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(value), Some(snapshot)) = (self.target_value(cx), self.snapshot.clone()) else {
            window.push_notification(Notification::warning("There is no result to copy yet"), cx);
            return;
        };
        let text = cx.background_spawn(async move { copy::convert(&snapshot, value, conversion) });
        cx.spawn_in(window, async move |_, cx| {
            let result = text.await;
            let _ = cx.update(|window, cx| match result {
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    window.push_notification(
                        Notification::success(format!("Copied as {}", conversion.label())),
                        cx,
                    );
                }
                Err(err) => window.push_notification(Notification::error(err.to_string()), cx),
            });
        })
        .detach();
    }

    fn open_data_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source = format!("open {}", crate::refine::nu_quote(&path));
            let _ = this.update_in(cx, |this, window, cx| this.run(source, window, cx));
        })
        .detach();
    }

    fn export_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(value), Some(snapshot)) = (self.target_value(cx), self.snapshot.clone()) else {
            window.push_notification(
                Notification::warning("There is no result to export yet"),
                cx,
            );
            return;
        };
        let suggested = if self.picture_is_chart(cx) {
            "result.png"
        } else if copy::is_tabular(&value) {
            "result.csv"
        } else {
            "result.json"
        };
        let path = cx.prompt_for_new_path(&PathBuf::from(self.cwd.as_ref()), Some(suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            // `save` has no PNG format; a picture of the Block is saved.
            if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
            {
                let _ = this.update_in(cx, |this, window, cx| this.save_png_to(path, window, cx));
                return;
            }
            let pipeline = format!("save --force {}", crate::refine::nu_quote(&path));
            let saved = cx
                .background_spawn(async move { copy::run_pipeline(&snapshot, value, &pipeline) })
                .await;
            let _ = cx.update(|window, cx| match saved {
                Ok(_) => window.push_notification(
                    Notification::success(format!("Saved {}", path.display())),
                    cx,
                ),
                Err(err) => window.push_notification(Notification::error(err.to_string()), cx),
            });
        })
        .detach();
    }

    fn save_transcript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.transcript_text(cx);
        let path =
            cx.prompt_for_new_path(&PathBuf::from(self.cwd.as_ref()), Some("transcript.txt"));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let written = std::fs::write(&path, text);
            let _ = cx.update(|window, cx| match written {
                Ok(()) => window.push_notification(
                    Notification::success(format!("Saved {}", path.display())),
                    cx,
                ),
                Err(err) => window.push_notification(Notification::error(err.to_string()), cx),
            });
        })
        .detach();
    }

    /// The whole transcript as plain text: each prompt, command and output.
    fn transcript_text(&self, cx: &App) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            if !entry.source_text.is_empty() {
                match entry.kind {
                    EntryKind::Pipeline => out.push_str(&plain_text(&[indicator(&entry.prompt)])),
                    // Its label, such as `Rewound to before`, so its source
                    // doesn't read as a pipeline that ran.
                    EntryKind::Comparison | EntryKind::Rewind | EntryKind::Branch => {
                        out.push_str(&plain_text(&entry.prompt.left));
                        out.push('\n');
                    }
                }
                out.push_str(&entry.source_text);
                out.push('\n');
            }
            for block in &entry.blocks {
                let whole_table = |view: &Entity<TableView>| copy::whole(view.read(cx).table());
                let text = match block {
                    BlockView::Table(view) => whole_table(view),
                    BlockView::Chart(view) => whole_table(view.read(cx).table()),
                    BlockView::Text(view) => view.read(cx).plain_text(),
                    BlockView::Terminal(view) => view.read(cx).plain_text(),
                    BlockView::Ask(view) => view.read(cx).plain_text(),
                    BlockView::Note(note) => note.to_string(),
                };
                out.push_str(&text);
                out.push('\n');
            }
            out.push('\n');
        }
        out
    }

    fn toggle_last_block(&mut self, cx: &mut Context<Self>) {
        let last = self.entries.iter().rev().find_map(|entry| {
            entry.shown_blocks(cx).rev().find_map(|block| match block {
                BlockView::Table(view) => Some((entry.id, Ok(view.clone()))),
                BlockView::Text(view) => Some((entry.id, Err(view.clone()))),
                BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
        });
        match last {
            Some((id, Ok(view))) => {
                view.update(cx, |view, cx| view.toggle_expanded(cx));
                self.remeasure(id);
            }
            Some((id, Err(view))) => {
                view.update(cx, |view, cx| view.toggle_expanded(cx));
                self.remeasure(id);
            }
            None => {}
        }
    }

    fn open_in_system(&self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if let Some(path) = path {
            cx.open_with_system(&path);
        }
    }

    /// `config.nu`, or `env.nu` with `env`.
    fn config_path(&self, env: bool) -> Option<PathBuf> {
        let dirs = &self.snapshot.as_ref()?.engine_state.config_dirs;
        Some(
            if env {
                &dirs.env_file
            } else {
                &dirs.config_file
            }
            .to_path_buf(),
        )
    }

    fn render_lines(&self, id: impl Into<SharedString>, lines: &[Line], look: &Look) -> AnyElement {
        super::lines_element(id, lines, look)
    }

    fn render_entry(
        &mut self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let Some(entry) = self.entries.get(index) else {
            return div().into_any_element();
        };
        // `Cow` borrows the source unless a Cell Origin marks part of it.
        let (source, made_elsewhere): (std::borrow::Cow<[Line]>, _) = match &entry.origin {
            Some(Origin::Here(range)) => {
                (crate::origin::underline(&entry.source, range).into(), None)
            }
            Some(Origin::Elsewhere { file, code }) => (
                entry.source.as_slice().into(),
                Some(
                    div()
                        .flex_shrink(1.)
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_size(look.font_size * 0.8)
                        .text_color(palette.muted)
                        .child(format!("Made in {file}:"))
                        .child(
                            div()
                                .mono_text(&look)
                                .text_color(palette.ink)
                                .child(code.clone()),
                        ),
                ),
            ),
            None => (entry.source.as_slice().into(), None),
        };
        let (rail, chip): (_, AnyElement) = match entry.state {
            EntryState::Running(started) => (
                palette.accent,
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(palette.accent)
                    .child(Icon::new(gpui::assets::IconName::LoaderCircle).xsmall())
                    .child(format_duration(started.elapsed()))
                    .into_any_element(),
            ),
            EntryState::Done {
                status,
                exit_code,
                duration,
            } => {
                let (color, label) = match status {
                    // A rewind or branch takes no time worth telling.
                    Status::Done if matches!(entry.kind, EntryKind::Rewind | EntryKind::Branch) => {
                        (palette.faint, String::new())
                    }
                    Status::Done if exit_code == 0 => (palette.faint, format_duration(duration)),
                    Status::Done | Status::Failed => (
                        palette.danger,
                        format!("exit {exit_code} \u{00b7} {}", format_duration(duration)),
                    ),
                    Status::Interrupted => (palette.danger, "interrupted".to_string()),
                };
                let rail = if color == palette.faint {
                    palette.border
                } else {
                    color
                };
                (
                    rail,
                    div().text_color(color).child(label).into_any_element(),
                )
            }
        };
        // Output opened from a notebook, or waiting behind an Entry running
        // again, says so in place of how long it took.
        let chip = Self::outdated_label(entry, &look).unwrap_or(chip);
        let notebook_buttons = self.notebook_buttons(entry, cx);
        let rewind_button = self.rewind_button(entry, cx);
        let branch_button = self.branch_button(entry, cx);
        let has_source = !entry.source_text.is_empty();
        let stages_button = (entry.pipeline.is_some()
            && matches!(entry.state, EntryState::Done { .. }))
        .then(|| {
            let id = entry.id;
            Button::new(("stages", id.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::Workflow))
                .label("Stages")
                .selected(entry.stages.is_some())
                .tooltip("Show what each Stage of the pipeline passed on")
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_stages(id, cx)))
        });
        let live_button = self.live_button(entry.id, cx);
        let effects_button = self.effects_button(entry.id, cx);
        let compare_button = self.compare_button(entry.id, cx);
        let join_button = self.join_button(entry.id, cx);
        let live_bar = self.live_bar(entry.id, cx);
        let stage_output = entry.stage_output.as_ref();
        let blocks: Vec<AnyElement> = entry
            .shown_blocks(cx)
            .map(|block| {
                let element = match block {
                    BlockView::Table(view) => view.clone().into_any_element(),
                    BlockView::Text(view) => view.clone().into_any_element(),
                    BlockView::Terminal(view) => view.clone().into_any_element(),
                    BlockView::Chart(view) => view.clone().into_any_element(),
                    BlockView::Ask(view) => view.clone().into_any_element(),
                    BlockView::Note(note) => div()
                        .text_color(palette.faint)
                        .italic()
                        .child(note.clone())
                        .into_any_element(),
                };
                match stage_output {
                    Some(shown) if view_id(block, cx) == Some(shown.block) => div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(look.font_size * 0.8)
                                .text_color(palette.accent)
                                .child(shown.caption.clone()),
                        )
                        .child(element)
                        .into_any_element(),
                    Some(_) | None => element,
                }
            })
            .collect();
        let entry_id = entry.id.0;
        div()
            .id(("entry", entry_id))
            .px(px(GUTTER))
            .pt_3()
            .pb_2()
            .child(
                div()
                    .pl_3()
                    .border_l_2()
                    .border_color(rail)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(has_source, |this| {
                        this.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .mono_text(&look)
                                        .text_size(look.font_size * 0.86)
                                        .text_color(palette.muted)
                                        .when(!entry.prompt.left.is_empty(), |this| {
                                            this.child(self.render_lines(
                                                format!("p{entry_id}"),
                                                &entry.prompt.left,
                                                &look,
                                            ))
                                        }),
                                )
                                // On this line, which is always there, so
                                // the result doesn't move under the pointer.
                                .children(made_elsewhere)
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_size(look.font_size * 0.8)
                                        .children(Self::agent_badge(entry.from_agent, &look))
                                        .children(compare_button)
                                        .children(join_button)
                                        .children(live_button)
                                        .children(effects_button)
                                        .children(stages_button)
                                        .children(notebook_buttons)
                                        .children(rewind_button)
                                        .children(branch_button)
                                        .child(chip),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .mono_text(&look)
                                .text_size(look.font_size)
                                .line_height(look.line_height())
                                .font_weight(FontWeight::MEDIUM)
                                .when(entry.kind == EntryKind::Pipeline, |this| {
                                    this.child(
                                        div().flex_shrink_0().text_color(palette.accent).child(
                                            self.render_lines(
                                                format!("i{entry_id}"),
                                                &[indicator(&entry.prompt)],
                                                &look,
                                            ),
                                        ),
                                    )
                                })
                                .child(self.render_lines(format!("s{entry_id}"), &source, &look)),
                        )
                    })
                    .children(live_bar)
                    .children(entry.stages.clone())
                    .children(entry.effects.clone())
                    .children(entry.trace.clone())
                    .children(entry.join.clone())
                    .children(blocks),
            )
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let running = self.running();
        let dark = palette.dark;
        let controls = || {
            div()
                .flex()
                .items_center()
                .gap_1()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        TitleBar::new()
            .h(px(super::TITLE_BAR_HEIGHT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .flex_1()
                    .child(app_title(&look))
                    .children(self.menu_bar_element())
                    .child(
                        div()
                            .min_w_0()
                            .text_size(look.font_size * 0.85)
                            .text_color(palette.muted)
                            .mono_text(&look)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.cwd.clone()),
                    ),
            )
            .child(
                controls()
                    .pr_3()
                    .child(
                        Button::new("open")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::FolderOpen))
                            .tooltip("Open a data file")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_data_file(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("export")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Download))
                            .tooltip("Export the result")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_result(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("copy-as")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Copy))
                            .tooltip("Copy the result as...")
                            .dropdown_menu(|menu, _, _| {
                                menu.menu("Text", Box::new(actions::CopyAsText))
                                    .menu("JSON", Box::new(actions::CopyAsJson))
                                    .menu("NUON", Box::new(actions::CopyAsNuon))
                                    .menu("CSV", Box::new(actions::CopyAsCsv))
                                    .menu("TSV", Box::new(actions::CopyAsTsv))
                                    .menu("Markdown", Box::new(actions::CopyAsMarkdown))
                            }),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx_1().bg(palette.border))
                    .child(
                        Button::new("stop")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Square))
                            .tooltip("Interrupt (Ctrl+C)")
                            .disabled(!running)
                            .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
                    )
                    .child(
                        Button::new("clear")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Eraser))
                            .tooltip("Clear the transcript")
                            .on_click(cx.listener(|this, _, _, cx| this.clear_transcript(cx))),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx_1().bg(palette.border))
                    .child(
                        Button::new("scope")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::PanelRight))
                            .selected(self.scope.is_some())
                            .tooltip("Show the Session's variables and environment")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_scope(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("sources")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Database))
                            .selected(self.sources.is_some())
                            .tooltip("Show the data files, databases and dataframes at hand")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_sources(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("designer")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Waypoints))
                            .tooltip("Open the pipeline being typed in the Pipeline Designer")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_designer(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("theme")
                            .ghost()
                            .small()
                            .icon(Icon::new(if dark {
                                gpui::assets::IconName::Sun
                            } else {
                                gpui::assets::IconName::Moon
                            }))
                            .tooltip("Toggle light and dark")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_theme(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui::assets::IconName::Settings2))
                            .tooltip("Table style, view, width and copy format")
                            .dropdown_menu({
                                let settings = self.settings.clone();
                                move |menu, _, _| {
                                    let mut menu = menu.label("Table style");
                                    for (style, action) in [
                                        (
                                            TableStyle::Card,
                                            Box::new(actions::TableStyleCard)
                                                as Box<dyn gpui::Action>,
                                        ),
                                        (TableStyle::Lines, Box::new(actions::TableStyleLines)),
                                        (
                                            TableStyle::CardMono,
                                            Box::new(actions::TableStyleCardMono),
                                        ),
                                    ] {
                                        menu = menu.menu_with_check(
                                            style.label(),
                                            settings.table_style == style,
                                            action,
                                        );
                                    }
                                    menu = menu.separator().label("Show tables");
                                    for view in TableViewChoice::ALL {
                                        menu = menu.menu_with_check(
                                            view.label(),
                                            settings.table_view == view,
                                            actions::table_view_action(view),
                                        );
                                    }
                                    menu = menu.separator().menu_with_check(
                                        "Data bars",
                                        settings.data_bars,
                                        Box::new(actions::ToggleDataBars),
                                    );
                                    menu = menu.separator().label("Table width");
                                    for width in TABLE_WIDTHS {
                                        menu = menu.menu_with_check(
                                            table_width_label(width),
                                            settings.table_width == width,
                                            actions::table_width_action(width),
                                        );
                                    }
                                    menu = menu.separator().label("Copy table cells as");
                                    for (format, action) in [
                                        (
                                            CopyFormat::Table,
                                            Box::new(actions::CopyFormatTable)
                                                as Box<dyn gpui::Action>,
                                        ),
                                        (CopyFormat::Aligned, Box::new(actions::CopyFormatAligned)),
                                        (CopyFormat::Tsv, Box::new(actions::CopyFormatTsv)),
                                    ] {
                                        menu = menu.menu_with_check(
                                            format.label(),
                                            settings.copy_format == format,
                                            action,
                                        );
                                    }
                                    let menu = menu
                                        .separator()
                                        .menu_with_check(
                                            "Signature help",
                                            settings.signature_help,
                                            Box::new(actions::ToggleSignatureHelp),
                                        )
                                        .menu_with_check(
                                            "Open Stages after running",
                                            settings.open_stages,
                                            Box::new(actions::ToggleOpenStages),
                                        )
                                        .separator()
                                        .label("Features");
                                    Feature::ALL.into_iter().fold(menu, |menu, feature| {
                                        menu.menu_with_check(
                                            feature.label(),
                                            feature.enabled(&settings),
                                            Box::new(actions::ToggleFeature(feature)),
                                        )
                                    })
                                }
                            }),
                    ),
            )
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = cx.global::<Look>().palette.dark;
        self.change_settings(window, cx, |settings| {
            settings.theme = if dark {
                ThemeChoice::Light
            } else {
                ThemeChoice::Dark
            };
        });
    }

    fn render_prompt(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        div().px(px(GUTTER)).pt_2().pb_3().child(
            div()
                .pl_3()
                .border_l_2()
                .border_color(palette.accent)
                .flex()
                .flex_col()
                .gap_1()
                .children(self.agent_card(window, cx))
                .children(self.comparing_bar(cx))
                .children(self.joining_bar(cx))
                .children(self.editing_bar(cx))
                .children(self.live_stages.clone())
                .children(self.prompt_effects_row(window, cx))
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .mono_text(&look)
                        .text_size(look.font_size * 0.86)
                        .text_color(palette.muted)
                        .child(div().flex_1().min_w_0().child(self.render_lines(
                            "prompt-left",
                            &self.prompt.left,
                            &look,
                        )))
                        .child(self.render_lines("prompt-right", &self.prompt.right, &look)),
                )
                .child(
                    div()
                        .flex()
                        .items_start()
                        .mono_text(&look)
                        .text_size(look.font_size)
                        .line_height(look.line_height())
                        .child(
                            div()
                                .flex_shrink_0()
                                .pt(px(2.))
                                .text_color(palette.accent)
                                .font_weight(FontWeight::MEDIUM)
                                .child(self.render_lines(
                                    "prompt-indicator",
                                    &[indicator(&self.prompt)],
                                    &look,
                                )),
                        )
                        .child(self.editor.clone()),
                ),
        )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let (dot, state): (_, SharedString) = match (&self.phase, self.running()) {
            (Phase::Failed(message), _) => (palette.danger, message.clone()),
            (Phase::Booting, _) => (palette.accent, "Starting nushell".into()),
            (Phase::Idle, true) => {
                let elapsed = self
                    .entries
                    .iter()
                    .rev()
                    .find_map(|entry| match entry.state {
                        EntryState::Running(started) => Some(started.elapsed()),
                        EntryState::Done { .. } => None,
                    })
                    .unwrap_or_default();
                (
                    palette.accent,
                    format!("Running {}", format_duration(elapsed)).into(),
                )
            }
            (Phase::Idle, false) => (palette.success, "Ready".into()),
        };
        let selection = self.selected_table.as_ref().and_then(|table| {
            let range = table.read(cx).selection()?;
            let rows = range.bottom - range.top + 1;
            let cols = range.right - range.left + 1;
            Some(format!("{rows} x {cols} selected"))
        });
        let last = self
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry.state {
                EntryState::Done {
                    exit_code,
                    duration,
                    ..
                } if !entry.source_text.is_empty() => Some(format!(
                    "exit {exit_code} \u{00b7} {}",
                    format_duration(duration)
                )),
                EntryState::Done { .. } | EntryState::Running(_) => None,
            });
        div()
            .h(px(STATUS_BAR_HEIGHT))
            .px_3()
            .flex()
            .items_center()
            .gap_4()
            .border_t_1()
            .border_color(palette.border)
            .bg(palette.canvas)
            .text_size(look.font_size * 0.78)
            .text_color(palette.muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(7.)).rounded_full().bg(dot))
                    .child(state),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .mono_text(&look)
                    .child(self.cwd.clone()),
            )
            .when_some(selection, |this, selection| this.child(selection))
            .when_some(last, |this, last| this.child(last))
            .child(format!(
                "{} \u{00b7} {}",
                self.settings.table_style.label(),
                self.settings.copy_format.label()
            ))
            .child(match self.boot.nu_flags() {
                Some(flags) => format!("nu {} {flags}", self.nu_version),
                None => format!("nu {}", self.nu_version),
            })
    }
}

/// jake's name at the start of the title bar. On macOS the app menu lives in
/// the system's menu bar, so the name is a label; elsewhere it opens the app
/// menu, ahead of the title bar's own menu bar.
fn app_title(look: &Look) -> AnyElement {
    #[cfg(target_os = "macos")]
    return div()
        .font_weight(FontWeight::BOLD)
        .text_color(look.palette.ink)
        .child("jake")
        .into_any_element();
    #[cfg(not(target_os = "macos"))]
    div()
        // Clicks open the menu rather than drag the window.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Button::new("app-menu")
                .ghost()
                .small()
                .compact()
                .label("jake")
                .font_weight(FontWeight::BOLD)
                .text_color(look.palette.ink)
                .dropdown_menu(|menu, _, _| {
                    actions::app_menu()
                        .items
                        .into_iter()
                        .fold(menu, |menu, item| match item {
                            gpui::MenuItem::Action { name, action, .. } => menu.menu(name, action),
                            gpui::MenuItem::Separator => menu.separator(),
                            gpui::MenuItem::Submenu(_) | gpui::MenuItem::SystemMenu(_) => menu,
                        })
                }),
        )
        .into_any_element()
}

/// The prompt indicator, or `> ` before the session has drawn one.
fn indicator(prompt: &Prompt) -> Line {
    if prompt.indicator.iter().all(|span| span.text.is_empty()) {
        vec![Span {
            text: "> ".into(),
            style: TextStyle::default(),
        }]
    } else {
        prompt.indicator.clone()
    }
}

/// A duration as `nu` reports `$env.CMD_DURATION_MS`, rounded for reading.
fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    match millis {
        0..1_000 => format!("{millis}ms"),
        1_000..60_000 => format!("{:.1}s", duration.as_secs_f64()),
        _ => format!("{}m {}s", millis / 60_000, millis % 60_000 / 1_000),
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_viewport(window, cx);
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        div()
            .id("workspace")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas)
            .text_color(palette.ink)
            .text_size(look.font_size)
            .font_family(look.ui_font.clone())
            .capture_action(cx.listener(Self::copy))
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                if let Some(table) = this.selected_table.take() {
                    table.update(cx, |table, cx| table.clear_selection(cx));
                }
            }))
            // A click no view inside takes, which would focus the workspace,
            // focuses the prompt editor instead, so typing starts at once.
            // Views that keep focus, such as a Terminal Block, prevent default
            // first; preventing it here stops the workspace taking focus.
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                if !window.default_prevented() {
                    window.prevent_default();
                    this.editor
                        .update(cx, |editor, cx| editor.focus(window, cx));
                }
            }))
            .on_action(|_: &actions::CloseWindow, window, _| window.remove_window())
            .on_action(|_: &actions::Minimize, window, _| window.minimize_window())
            .on_action(|_: &actions::Zoom, window, _| window.zoom_window())
            .on_action(cx.listener(|this, _: &actions::About, window, cx| {
                let about = format!(
                    "jake {}: a graphical Nushell REPL, with nushell {}",
                    env!("CARGO_PKG_VERSION"),
                    this.nu_version
                );
                window.push_notification(Notification::info(about), cx);
            }))
            .on_action(cx.listener(|this, _: &actions::OpenDataFile, window, cx| {
                this.open_data_file(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ExportResult, window, cx| {
                this.export_result(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::SavePng, window, cx| this.save_png(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::SaveTranscript, window, cx| {
                    this.save_transcript(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::OpenNotebook, window, cx| {
                this.open_notebook(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::SaveNotebook, window, cx| {
                this.save_notebook(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ExportScript, window, cx| {
                this.export_script(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::ExportMarkdown, window, cx| {
                    this.export_markdown(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::RerunAll, window, cx| this.rerun_all(window, cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ToggleScope, window, cx| {
                this.toggle_scope(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::OpenDesigner, window, cx| {
                this.open_designer(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleSources, window, cx| {
                this.toggle_sources(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::SearchCommands, window, cx| {
                    this.toggle_command_search(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::CopyAsText, window, cx| {
                this.copy_as(Conversion::Table, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::CopyAsJson, window, cx| {
                this.copy_as(Conversion::Json, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::CopyAsNuon, window, cx| {
                this.copy_as(Conversion::Nuon, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::CopyAsCsv, window, cx| {
                this.copy_as(Conversion::Csv, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::CopyAsTsv, window, cx| {
                this.copy_as(Conversion::Tsv, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::CopyAsMarkdown, window, cx| {
                    this.copy_as(Conversion::Markdown, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::Interrupt, _, cx| this.interrupt(cx)))
            .on_action(
                cx.listener(|this, _: &actions::CopyOrInterrupt, window, cx| {
                    if this.has_selection(window, cx) {
                        // From the focused element, so the prompt editor
                        // copies its own selection and the transcript its.
                        window.dispatch_action(Box::new(Copy), cx);
                    } else {
                        this.interrupt(cx);
                    }
                }),
            )
            // `..this.boot` copies the fields not named, such as whether a
            // snapshot run may write history.
            .on_action(
                cx.listener(|this, _: &actions::RestartSession, window, cx| {
                    let boot = BootOptions {
                        load_user_config: true,
                        load_std_lib: true,
                        ..this.boot
                    };
                    this.restart(boot, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::RestartWithoutConfig, window, cx| {
                    let boot = BootOptions {
                        load_user_config: false,
                        load_std_lib: true,
                        ..this.boot
                    };
                    this.restart(boot, window, cx)
                }),
            )
            .on_action(cx.listener(
                |this, _: &actions::RestartWithoutConfigOrStdLib, window, cx| {
                    let boot = BootOptions {
                        load_user_config: false,
                        load_std_lib: false,
                        ..this.boot
                    };
                    this.restart(boot, window, cx)
                },
            ))
            .on_action(
                cx.listener(|this, _: &actions::ClearTranscript, _, cx| this.clear_transcript(cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ToggleTheme, window, cx| {
                this.toggle_theme(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ThemeSystem, window, cx| {
                this.change_settings(window, cx, |s| s.theme = ThemeChoice::System)
            }))
            .on_action(cx.listener(|this, _: &actions::ThemeLight, window, cx| {
                this.change_settings(window, cx, |s| s.theme = ThemeChoice::Light)
            }))
            .on_action(cx.listener(|this, _: &actions::ThemeDark, window, cx| {
                this.change_settings(window, cx, |s| s.theme = ThemeChoice::Dark)
            }))
            .on_action(
                cx.listener(|this, _: &actions::TableStyleCard, window, cx| {
                    this.change_settings(window, cx, |s| s.table_style = TableStyle::Card)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::TableStyleLines, window, cx| {
                    this.change_settings(window, cx, |s| s.table_style = TableStyle::Lines)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::TableStyleCardMono, window, cx| {
                    this.change_settings(window, cx, |s| s.table_style = TableStyle::CardMono)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::CopyFormatTable, window, cx| {
                    this.change_settings(window, cx, |s| s.copy_format = CopyFormat::Table)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::CopyFormatAligned, window, cx| {
                    this.change_settings(window, cx, |s| s.copy_format = CopyFormat::Aligned)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::CopyFormatTsv, window, cx| {
                this.change_settings(window, cx, |s| s.copy_format = CopyFormat::Tsv)
            }))
            .on_action(
                cx.listener(|this, _: &actions::IncreaseFontSize, window, cx| {
                    this.change_settings(window, cx, |s| {
                        s.font_size = (s.font_size + 1.).min(FONT_SIZE_RANGE.1)
                    })
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::DecreaseFontSize, window, cx| {
                    this.change_settings(window, cx, |s| {
                        s.font_size = (s.font_size - 1.).max(FONT_SIZE_RANGE.0)
                    })
                }),
            )
            .on_action(cx.listener(|this, _: &actions::ResetFontSize, window, cx| {
                this.change_settings(window, cx, |s| s.font_size = Settings::default().font_size)
            }))
            .on_action(
                cx.listener(|this, _: &actions::ToggleExpand, _, cx| this.toggle_last_block(cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ToggleTableView, _, cx| {
                this.toggle_last_table_view(cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::TableViewDrawn, window, cx| {
                    this.change_settings(window, cx, |s| s.table_view = TableViewChoice::Drawn)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::TableViewText, window, cx| {
                this.change_settings(window, cx, |s| s.table_view = TableViewChoice::Text)
            }))
            .on_action(
                cx.listener(|this, _: &actions::ToggleSignatureHelp, window, cx| {
                    this.change_settings(window, cx, |s| {
                        s.signature_help = !s.signature_help;
                    })
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToggleOpenStages, window, cx| {
                    this.change_settings(window, cx, |s| s.open_stages = !s.open_stages)
                }),
            )
            .on_action(
                cx.listener(|this, toggle: &actions::ToggleFeature, window, cx| {
                    let feature = toggle.0;
                    this.change_settings(window, cx, |s| {
                        let on = feature.enabled(s);
                        feature.set(s, !on);
                    })
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToggleDataBars, window, cx| {
                    this.change_settings(window, cx, |s| s.data_bars = !s.data_bars)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::TableWidthNone, window, cx| {
                    this.change_settings(window, cx, |s| s.table_width = 0)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::TableWidth80, window, cx| {
                this.change_settings(window, cx, |s| s.table_width = 80)
            }))
            .on_action(cx.listener(|this, _: &actions::TableWidth120, window, cx| {
                this.change_settings(window, cx, |s| s.table_width = 120)
            }))
            .on_action(cx.listener(|this, _: &actions::TableWidth200, window, cx| {
                this.change_settings(window, cx, |s| s.table_width = 200)
            }))
            .on_action(cx.listener(|this, _: &actions::FocusEditor, window, cx| {
                this.editor
                    .update(cx, |editor, cx| editor.focus(window, cx))
            }))
            .on_action(cx.listener(|this, _: &actions::OpenConfig, _, cx| {
                let path = this.config_path(false);
                this.open_in_system(path, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::OpenEnvConfig, _, cx| {
                let path = this.config_path(true);
                this.open_in_system(path, cx)
            }))
            .on_action(
                cx.listener(|this, font: &actions::SetMonoFont, window, cx| {
                    this.change_settings(window, cx, |s| s.mono_font = font.0.to_string())
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::OpenSettingsFile, window, cx| {
                    this.reload_settings();
                    if let Err(err) = this.settings.save() {
                        window.push_notification(Notification::error(err.to_string()), cx);
                    }
                    this.open_in_system(Settings::path().ok(), cx)
                }),
            )
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    // Hears only the wheel events no Block kept.
                                    .on_scroll(super::transcript_scrolled)
                                    .child(
                                        list(
                                            self.list.clone(),
                                            cx.processor(
                                                |this: &mut Self, index: usize, window, cx| {
                                                    this.render_entry(index, window, cx)
                                                },
                                            ),
                                        )
                                        .size_full(),
                                    )
                                    .child(Scrollbar::vertical(&self.list)),
                            )
                            .child(self.render_prompt(window, cx)),
                    )
                    .children(self.scope.as_ref().map(scope_panel::OpenScope::panel))
                    .children(self.sources.as_ref().map(sources_panel::OpenSources::panel)),
            )
            .child(self.render_status(cx))
            .children(self.render_command_search(cx))
    }
}

/// The Block a view shows, or `None` for a note.
/// A one-line muted Text Block, for a Note that needs an id.
fn note_text_view(id: BlockId, note: SharedString, value: Arc<Value>, cx: &mut App) -> BlockView {
    let line = vec![Span {
        text: note,
        style: TextStyle {
            italic: true,
            dimmed: true,
            ..TextStyle::default()
        },
    }];
    BlockView::Text(cx.new(|_| TextView::new(id, TextKind::Plain, vec![line], Some(value))))
}

fn view_id(view: &BlockView, cx: &App) -> Option<BlockId> {
    match view {
        BlockView::Table(table) => Some(table.read(cx).id()),
        BlockView::Text(text) => Some(text.read(cx).id()),
        BlockView::Terminal(terminal) => Some(terminal.read(cx).id()),
        BlockView::Chart(chart) => Some(chart.read(cx).id()),
        BlockView::Ask(ask) => Some(ask.read(cx).id()),
        BlockView::Note(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_a_person_would_say_them() {
        assert_eq!(format_duration(Duration::from_millis(42)), "42ms");
        assert_eq!(format_duration(Duration::from_millis(1_520)), "1.5s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2m 5s");
    }

    #[test]
    fn indicator_falls_back_to_an_angle() {
        assert_eq!(plain_text(&[indicator(&Prompt::default())]), "> ");
    }

    #[test]
    fn a_stage_output_goes_right_after_the_result_it_hides() {
        // Printed text, then the result, then a nested table.
        let ids = [Some(BlockId(1)), Some(BlockId(2)), Some(BlockId(3))];

        let slot = stage_slot(ids.into_iter(), None, Some(BlockId(2)));

        assert_eq!(slot, StageSlot::Insert(2));
    }

    #[test]
    fn a_stage_output_takes_the_place_of_the_one_shown_before() {
        let ids = [Some(BlockId(1)), Some(BlockId(2)), Some(BlockId(9))];

        let slot = stage_slot(ids.into_iter(), Some(BlockId(9)), Some(BlockId(1)));

        assert_eq!(slot, StageSlot::Replace(2));
    }

    #[test]
    fn a_stage_output_goes_first_when_there_is_no_result() {
        // A Note has no id, and neither does an absent result.
        let ids = [None, Some(BlockId(1))];

        assert_eq!(
            stage_slot(ids.into_iter(), None, None),
            StageSlot::Insert(0)
        );
        assert_eq!(
            stage_slot(ids.into_iter(), Some(BlockId(9)), Some(BlockId(5))),
            StageSlot::Insert(0)
        );
    }
}
