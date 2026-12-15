//! The main view: toolbar, transcript, prompt editor and status bar, and the
//! loop that turns engine events into Entries.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::assets::IconName;
use gpui::base::{Scrollbar, TextSelection};
#[cfg(not(target_os = "macos"))]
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

use super::actions::{self, CONTEXT, Choose};
use super::ask::{AskEvent, AskView};
use super::chart::{ChartEvent, ChartView};
use super::editor::{ModalState, PromptEditor, PromptEvent, highlight_lines};
use super::effects::EffectsView;
use super::inspector::{StageStrip, StripEvent, StripMode};
use super::join::JoinView;
use super::side::SidePane;
use super::table::{TableEvent, TableView};
use super::terminal::{TerminalEvent, TerminalView};
use super::text::{TextEvent, TextKind, TextView};
use super::trace::{TraceEvent, TraceView};
use super::tutorial::TutorialView;
use super::{Look, MonoFonts, MonoText as _, TableLines, icon_button};
use crate::chart::{ChartRequest, ResultView, ViewChoice};
use crate::copy::{self, Conversion};
use crate::engine::{
    self, BootOptions, Commandline, EngineEvent, EngineHandle, Finished, Prompt, Ready, Snapshot,
    Status,
};
use crate::frame::Frame;
use crate::live::Trigger;
use crate::model::{
    Block, BlockId, Body, EntryId, ExploreRequest, Line, Span, Table, TableRequest, TextStyle,
    plain_text,
};
use crate::origin::Origin;
use crate::refine::{self, Refinement};
use crate::settings::{CopyFormat, FONT_SIZE_RANGE, Settings, TableViewChoice, ThemeChoice};
use crate::stages::{self, Output, Pipeline};
use crate::trace::TraceRequest;

mod agents;
mod bash;
mod branch;
mod command_search;
mod compare;
mod effects_panel;
mod history_search;
mod join;
mod live;
mod new_window;
mod notebook;
mod rewind;
mod save_png;
mod settings_dialog;
mod settings_file;
mod side_panels;
mod tutorial;

/// Height of the status bar.
const STATUS_BAR_HEIGHT: f32 = 28.;
/// Horizontal space around the transcript's content.
const GUTTER: f32 = 24.;
/// Vertical space a terminal block and its Entry take beyond the grid.
const TERMINAL_CHROME: f32 = 32.;
/// The toolbar's buttons for the panels beside the Transcript.
const PANEL_BUTTONS: [(SidePane, IconName, &str); 3] = [
    (
        SidePane::Scope,
        IconName::PanelRight,
        "Show the Session's variables and environment",
    ),
    (
        SidePane::Sources,
        IconName::Database,
        "Show the data files, databases and dataframes at hand",
    ),
    (
        SidePane::Loaded,
        IconName::FileCode,
        "Show the files Nushell has loaded, and their source",
    ),
];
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

    /// The polars frame the Block's rows come from, if any.
    fn frame(&self, cx: &App) -> Option<Arc<Frame>> {
        match self {
            Self::Table(view) => view.read(cx).frame().cloned(),
            Self::Chart(view) => view.read(cx).table().read(cx).frame().cloned(),
            Self::Text(_) | Self::Terminal(_) | Self::Ask(_) | Self::Note(_) => None,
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

impl EntryState {
    /// Whether the Entry finished without an error.
    fn went_well(self) -> bool {
        matches!(
            self,
            Self::Done {
                status: Status::Done,
                exit_code: 0,
                ..
            }
        )
    }

    /// Where an Entry stands that went well and took `duration`.
    fn done(duration: Duration) -> Self {
        Self::Done {
            status: Status::Done,
            exit_code: 0,
            duration,
        }
    }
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
}

/// An engine thread a workspace takes over.
/// A keybinding's host command, which has no Entry until it prints
/// something, as `nu` shows a host command only by what it prints.
struct HostCommand {
    /// The command, which its Entry shows.
    source: String,
    /// The prompt's text and caret it ran with.
    handed: Commandline,
    /// The prompt and Session it ran from, for its Entry.
    prompt: Prompt,
    snapshot: Option<Snapshot>,
}

struct Started {
    engine: EngineHandle,
    events: async_channel::Receiver<EngineEvent>,
    /// Whether another window came first. See [`Workspace::secondary`].
    secondary: bool,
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
    /// Set once the Session was rewound to before it ran.
    rewound: Option<rewind::Rewound>,
    /// What its edits replaced, oldest first, which Rewind puts back. `None`
    /// until it is edited, and empty once every edit is taken back.
    edits: Option<Vec<rewind::Edit>>,
    /// The Entry whose edit this one last ran again for while it still went
    /// well, so if it fails now, that edit broke it.
    broken_by: Option<EntryId>,
    /// Whether an agent sent it.
    from_agent: bool,
    /// Whether its tables show nested values inside their cells, once the
    /// user has chosen with Nested; the choice holds as Stages are picked.
    nesting: Option<bool>,
    /// Whether its result and Stage outputs show Drawn or as Text, once
    /// the user has switched one; the choice holds as Stages are picked.
    table_view: Option<TableViewChoice>,
    /// How its result was shown, drawn, as text or as a chart, when it
    /// last ran again, for the first table of the run to be shown the same
    /// way. A run with no table leaves it for the next.
    view_choice: Option<ViewChoice>,
    /// A table Block of this run to show as text once its value is in, as
    /// it was shown before the Entry ran again.
    text_wanted: Option<BlockId>,
    /// Whether its Stage strip was open when it last ran again, so it opens
    /// or stays closed as it was, whatever the setting says.
    stages_open: Option<bool>,
    /// The Nushell for its source, highlighted, when it failed as bash that
    /// Nushell writes another way.
    bash: Option<(SharedString, Vec<Line>)>,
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
            rewound: None,
            edits: None,
            broken_by: None,
            from_agent: false,
            nesting: None,
            table_view: None,
            view_choice: None,
            text_wanted: None,
            stages_open: None,
            bash: None,
        }
    }

    /// Makes it one that was just submitted, on the Session as it is now.
    fn start(&mut self, prompt: Prompt, snapshot: Option<Snapshot>) {
        let source = &self.source_text;
        self.source = match &snapshot {
            Some(snapshot) => highlight_lines(snapshot, source),
            None => crate::ansi::parse(source),
        };
        let engine_state = snapshot.as_ref().map(|snapshot| &snapshot.engine_state);
        self.pipeline = engine_state
            .and_then(|engine_state| stages::split(engine_state, source))
            .map(Arc::new);
        self.has_effects = engine_state
            .is_some_and(|engine_state| stages::changer(engine_state, source).is_some());
        self.prompt = prompt;
        self.snapshot = snapshot;
        self.bash = None;
        self.state = EntryState::Running(Instant::now());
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

/// Whether a table a Stage passed on opens as Text.
///
/// # Arguments
///
/// * `picked` - How the user last switched the Entry's tables, if ever.
/// * `setting` - How the setting says tables open.
/// * `request` - The table's flags, some of which only Text can show.
///
/// # Returns
///
/// `true` when its flags need Text, else when the user's pick, or
/// without one the setting, is Text.
fn stage_opens_as_text(
    picked: Option<TableViewChoice>,
    setting: TableViewChoice,
    request: &TableRequest,
) -> bool {
    request.text_only() || picked.unwrap_or(setting) == TableViewChoice::Text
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
    /// Host commands queued or running, by the id their Entry would have.
    host_commands: HashMap<EntryId, HostCommand>,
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
    /// The Entry being edited where it stands.
    editing: Option<notebook::Editing>,
    /// The notebook file the Transcript is kept in.
    notebook: notebook::NotebookFile,
    /// The Entry the Session was rewound to before, until an Entry runs or
    /// the rewind is undone.
    rewound_to: Option<EntryId>,
    /// The panels beside the Transcript.
    side: side_panels::Side,
    /// The tutorial and its window, which may have closed since.
    tutorial: Option<(gpui::AnyWindowHandle, gpui::WeakEntity<TutorialView>)>,
    /// The open Command Search.
    command_search: Option<command_search::OpenSearch>,
    /// The open History Search.
    history_search: Option<history_search::OpenHistorySearch>,
    /// The menus, drawn in the title bar where the OS has no menu bar of
    /// its own to put them in.
    #[cfg(not(target_os = "macos"))]
    menu_bar: Entity<gpui::component::menu::AppMenuBar>,
    /// Whether another window came first, as a branch's or a new window's
    /// does. It leaves text written straight to the process's stdout, even
    /// after a restart, and agents to the first window, and `exit` closes
    /// only it.
    secondary: bool,
    /// Agents' calls waiting or running here.
    agents: agents::Agents,
    /// Forwards agents' calls, in the window they go to.
    _agent_events: Task<()>,
    /// Puts the settings file into effect when it is saved.
    _settings_watch: Option<settings_file::SettingsWatch>,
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
        let (engine, events) = engine::spawn(boot, true, None)?;
        let started = Started {
            engine,
            events,
            secondary: false,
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
            secondary,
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
                        if !this.submit_agent_edit(source, cx) {
                            this.run(source.clone(), cx);
                        }
                    }
                    PromptEvent::Changed => this.schedule_analysis(cx),
                    PromptEvent::Focused => this.editing_has_caret(false),
                    PromptEvent::ModeChanged => cx.notify(),
                    PromptEvent::Cancel => {}
                    PromptEvent::HostCommand {
                        command,
                        commandline,
                    } => this.run_host_command(command, commandline.clone(), cx),
                    PromptEvent::KeymapError(message) => {
                        window.push_notification(Notification::error(message.clone()), cx);
                    }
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
            host_commands: HashMap::new(),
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
            notebook: notebook::NotebookFile::default(),
            rewound_to: None,
            side: side_panels::Side::new(window, cx),
            tutorial: None,
            command_search: None,
            history_search: None,
            #[cfg(not(target_os = "macos"))]
            menu_bar: gpui::component::menu::AppMenuBar::new(cx),
            secondary,
            agents: agents::Agents::default(),
            _agent_events: Task::ready(()),
            _settings_watch: Self::watch_settings_file(window, cx),
            _subscriptions: subscriptions,
        };
        workspace._events = workspace.pump(events, window, cx);
        workspace.apply_look(window, cx);
        if !secondary {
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
            EngineEvent::Ready(ready) => self.on_ready(*ready, cx),
            EngineEvent::History(records) => self
                .editor
                .update(cx, |editor, _| editor.load_history(records)),
            EngineEvent::Restored(restored) => self.on_restored(*restored, cx),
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
                let host = self.host_commands.remove(&entry);
                self.close_asks(entry, window, cx);
                self.on_finished(*finished, host.as_ref().map(|host| &host.handed), cx);
                if host.is_some() {
                    self.editor
                        .update(cx, |editor, cx| editor.release_held_keys(cx));
                }
                self.refresh_panels(cx);
                // A keybinding's command is no rerun, agent call or answer.
                if host.is_none() {
                    // Sent from here, where the Session it finished on is
                    // known and nothing is idle in between.
                    self.after_rerun(entry, status, cx);
                    self.after_agent_entry(entry, cx);
                    self.check_exercises(entry, status, cx);
                }
            }
            EngineEvent::Prompt(prompt) => {
                self.prompt = *prompt;
            }
            EngineEvent::Clear => self.clear_transcript(window, cx),
            // `exit` in a second window closes it and leaves the rest.
            EngineEvent::Quit(_) if self.secondary => window.remove_window(),
            EngineEvent::Quit(code) => crate::ui::writes::after(cx, move |cx| {
                cx.quit();
                std::process::exit(code);
            }),
            EngineEvent::Failed(message) => {
                self.phase = Phase::Failed(message.clone().into());
                window.push_notification(Notification::error(message), cx);
            }
        }
        cx.notify();
    }

    fn on_ready(&mut self, ready: Ready, cx: &mut Context<Self>) {
        self.prompt = ready.prompt;
        self.cwd = ready.cwd.into();
        self.nu_version = ready.nu_version.into();
        self.phase = Phase::Idle;
        self.set_snapshot(ready.snapshot, cx);
        self.refresh_panels(cx);
        self.next_agent_call(cx);
    }

    /// Brings an Entry, and the prompt, up to date with how it finished.
    ///
    /// # Arguments
    ///
    /// * `finished` - How it finished.
    /// * `handed` - The prompt's line a keybinding's host command ran with.
    ///   The line it leaves goes in the prompt only if the prompt still
    ///   holds that, so typing while the command waited isn't lost.
    /// * `cx` - The view's context.
    fn on_finished(
        &mut self,
        finished: Finished,
        handed: Option<&Commandline>,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, _| {
            editor.finish_history(finished.entry, finished.exit_code)
        });
        if let Some(commandline) = finished.commandline.clone()
            && handed.is_none_or(|handed| self.editor.read(cx).text(cx) == handed.text)
        {
            self.take_commandline(commandline, cx);
        }
        if let Some(index) = self.position(finished.entry) {
            // The engine runs one Entry at a time, so the Session it last
            // sent is the one this Entry ran on, which may be newer than
            // the one it was typed on, if it waited for another.
            self.entries[index].snapshot = self.snapshot.clone();
            self.entries[index].state = EntryState::Done {
                status: finished.status,
                exit_code: finished.exit_code,
                duration: finished.duration,
            };
            self.entries[index].result = finished.result;
            self.entries[index].source_span = finished.source.clone();
            self.entries[index].ran_in = Some(finished.snapshot.clone());
            if finished.status == Status::Failed {
                self.offer_nushell(index, &finished.snapshot);
            }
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
            let result = finished.result;
            if let Some(table) = result.and_then(|result| self.table(finished.entry, result, cx)) {
                table.update(cx, |table, cx| table.set_refinable(cx));
            } else {
                self.offer_strings(index, cx);
            }
            if let Some(block) = self.entries[index].text_wanted.take() {
                self.show_text(finished.entry, block, cx);
            }
            let entry = &mut self.entries[index];
            let open = entry
                .stages_open
                .take()
                .unwrap_or(self.settings.open_stages);
            if open && entry.pipeline.is_some() && entry.stages.is_none() {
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
        self.set_snapshot(finished.snapshot, cx);
        // Written now, so the join is parsed where its variable exists.
        if let Some(pending) = pending.filter(|_| finished.status == Status::Done) {
            self.write_join(&pending, cx);
        }
    }

    fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.update_look_from_config(&snapshot, cx);
        self.snapshot = Some(snapshot.clone());
        if let Some((_, tutorial)) = &self.tutorial {
            let snapshot = snapshot.clone();
            let _ = tutorial.update(cx, |tutorial, cx| tutorial.set_snapshot(snapshot, cx));
        }
        for editor in self.editors() {
            let snapshot = snapshot.clone();
            editor.update(cx, |editor, cx| editor.set_snapshot(snapshot, cx));
        }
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

    /// Whether an Entry, or a key's host command, which may have none, is
    /// running.
    fn running(&self) -> bool {
        !self.host_commands.is_empty()
            || self
                .entries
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
            // A program's screen can freeze after its Entry finished.
            if !matches!(self.entries[index].state, EntryState::Running(_)) {
                self.offer_strings(index, cx);
            }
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
        // A host command's Entry appears with the first Block that shows
        // something. Hooks that only print terminal escapes, such as a
        // title, leave text with nothing in it.
        if self.host_commands.contains_key(&entry) {
            if self.position(entry).is_none() && shows_nothing(&block.body) {
                return;
            }
            self.start_ticker(cx);
        }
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
        if let Some(host) = self.host_commands.get(&entry) {
            // Entries a host command waited behind are shown already, so it
            // goes in at its place by id.
            let index = self.entries.partition_point(|shown| shown.id < entry);
            let mut shown = Entry::new(
                entry,
                Vec::new(),
                host.source.clone().into(),
                EntryState::Running(Instant::now()),
            );
            shown.start(host.prompt.clone(), host.snapshot.clone());
            self.entries.insert(index, shown);
            self.list.splice(index..index, 1);
            return index;
        }
        self.entries.insert(
            0,
            Entry::new(
                entry,
                Vec::new(),
                SharedString::default(),
                EntryState::done(Duration::ZERO),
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
        let asked = match (
            ChartRequest::from_metadata(table.metadata.as_deref()),
            &text,
        ) {
            (Some(chart), _) => ResultView::Chart(chart),
            (None, Some(_)) => ResultView::Text,
            (None, None) => ResultView::Drawn,
        };
        // While an Entry runs again, its first table is shown as its
        // result was before.
        let running = matches!(self.entries[index].state, EntryState::Running(_));
        let (shown, carried) = match running
            .then(|| self.entries[index].view_choice.take())
            .flatten()
        {
            Some(choice) => choice.apply(asked),
            None => (asked, false),
        };
        let explore = ExploreRequest::from_metadata(table.metadata.as_deref());
        let snapshot = self.snapshot.clone();
        let drawn = cx.new(|_| {
            let mut drawn = TableView::new(id, table, value.clone(), abbreviated)
                .with_snapshot(snapshot)
                .with_text_asked(text.is_some());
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
        match (shown, text) {
            (ResultView::Chart(chart), _) => {
                let chart = self.chart_view(entry, &drawn, chart, carried, cx);
                self.entries[index].alternates.push(BlockView::Table(drawn));
                BlockView::Chart(chart)
            }
            (ResultView::Text, Some(lines)) => {
                self.entries[index].alternates.push(BlockView::Table(drawn));
                BlockView::Text(self.table_text_view(entry, id, lines, value, request, cx))
            }
            // Text is rendered from the table's value, which may still be
            // on its way, so it is shown once the Entry finishes.
            (ResultView::Text, None) => {
                self.entries[index].text_wanted = Some(id);
                BlockView::Table(drawn)
            }
            (ResultView::Drawn, Some(lines)) => {
                let text = self.table_text_view(entry, id, lines, value, request, cx);
                self.entries[index].alternates.push(BlockView::Text(text));
                BlockView::Table(drawn)
            }
            (ResultView::Drawn, None) => BlockView::Table(drawn),
        }
    }

    /// A chart of a drawn table's rows, which can switch back to the table.
    ///
    /// # Arguments
    ///
    /// * `entry` - The Entry it belongs to.
    /// * `table` - The drawn table whose rows it plots.
    /// * `request` - The kind and columns to draw.
    /// * `carried` - Whether `request` was carried over from the Entry's
    ///   last run, so columns it names that are gone are chosen again.
    /// * `cx` - The view's context.
    fn chart_view(
        &mut self,
        entry: EntryId,
        table: &Entity<TableView>,
        request: ChartRequest,
        carried: bool,
        cx: &mut Context<Self>,
    ) -> Entity<ChartView> {
        let id = table.read(cx).id();
        let chart =
            cx.new(|cx| ChartView::new(id, table.clone(), request, cx).carried_over(carried));
        cx.subscribe(&chart, move |this, _, event: &ChartEvent, cx| match event {
            ChartEvent::ShowTable => {
                this.swap_in(entry, id, |view| matches!(view, BlockView::Table(_)), cx);
            }
            ChartEvent::Resized => this.remeasure(entry),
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
        let chart = self.chart_view(entry, &table, ChartRequest::default(), false, cx);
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

    /// How the result of the Entry at `index` is shown, drawn, as text or
    /// as a chart, and how its source asked for it, when its result is a
    /// table.
    fn view_choice(&self, index: usize, cx: &App) -> Option<ViewChoice> {
        let entry = &self.entries[index];
        let result = entry.result?;
        let table = self.table(entry.id, result, cx)?;
        let table = table.read(cx);
        let asked = match ChartRequest::from_metadata(table.table().metadata.as_deref()) {
            Some(chart) => ResultView::Chart(chart),
            None if table.asked_for_text() => ResultView::Text,
            None => ResultView::Drawn,
        };
        let shown = entry
            .blocks
            .iter()
            .find_map(|view| match view {
                BlockView::Chart(chart) if chart.read(cx).id() == result => {
                    Some(ResultView::Chart(chart.read(cx).request().clone()))
                }
                BlockView::Text(text) if text.read(cx).id() == result => Some(ResultView::Text),
                BlockView::Chart(_)
                | BlockView::Table(_)
                | BlockView::Text(_)
                | BlockView::Terminal(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
            .unwrap_or(ResultView::Drawn);
        Some(ViewChoice::new(asked, shown))
    }

    /// The value an Entry's result is, as its last Stage passed it on: a
    /// polars frame itself rather than the rows its Block shows.
    fn result_value(&self, index: usize, cx: &App) -> Option<Arc<Value>> {
        let entry = &self.entries[index];
        let result = entry.result?;
        let view = entry
            .blocks
            .iter()
            .chain(&entry.alternates)
            .find(|view| view_id(view, cx) == Some(result))?;
        match view.frame(cx) {
            Some(frame) => Some(Arc::new(frame.value.clone())),
            None => view.value(cx),
        }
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
        let id = self.local_ids.next();
        let caption: SharedString = format!(
            "Stage {} of {}: {}",
            stage + 1,
            pipeline.stages.len(),
            pipeline.stages[stage].label
        )
        .into();
        let value = output.value.clone();
        let traceable = stage + 1 < pipeline.stages.len();
        let picked = asked.table_view;
        let setting = self.settings.table_view;
        let width = engine::table_width(self.settings.table_width);
        // The metadata names the columns that hold paths, which LS_COLORS
        // colors, as it does in the result. A table that opens as Text gets
        // its text here too, so it never shows Drawn first.
        let body = cx.background_spawn(async move {
            let mut body = crate::format::Formatter::new(
                &snapshot.engine_state,
                &snapshot.stack,
                output.metadata.as_deref(),
            )
            .body(&output.value);
            if let Some(Body::Table(table)) = &mut body
                && stage_opens_as_text(picked, setting, &table.request)
            {
                let metadata = table.metadata.as_deref().cloned();
                match copy::table_text(
                    &snapshot,
                    Value::clone(&output.value),
                    metadata,
                    &table.request,
                    width,
                ) {
                    Ok(lines) => table.text = Some(lines),
                    Err(err) => log::error!("drawing the Stage output as text failed: {err}"),
                }
            }
            body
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
                        if let BlockView::Table(table) = &view {
                            table.update(cx, |table, cx| {
                                table.set_refinable(cx);
                                table.set_traceable(traceable);
                            });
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

    /// Puts an Entry's pipeline, with `refinement` added, in the Prompt
    /// Editor. A refinement of a polars frame's rows is written as polars
    /// commands, when polars has them.
    fn refine(
        &mut self,
        entry: EntryId,
        block: BlockId,
        refinement: &Refinement,
        frame: Option<&Frame>,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let code = match frame {
            Some(frame) => crate::polars::code(refinement, frame, &snapshot.engine_state),
            None => refinement.code(&snapshot.engine_state).map(Some),
        };
        let code = match code {
            Ok(Some(code)) => code,
            Ok(None) => {
                log::error!("polars has no command for {}", refinement.label());
                return;
            }
            Err(err) => {
                log::error!("writing the refinement failed: {err}");
                return;
            }
        };
        self.add_step(entry, block, &code, cx);
    }

    /// Puts an Entry's pipeline, up to what `block` shows, with `code`
    /// added, in the Prompt Editor. It adds to what the editor holds when
    /// that already builds on the same pipeline.
    fn add_step(&mut self, entry: EntryId, block: BlockId, code: &str, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let refinable = self.refinable_block(index, cx);
        let entry = &self.entries[index];
        let through = match &entry.stage_output {
            Some(shown) if shown.block == block => Some(shown.stage),
            Some(_) | None if refinable == Some(block) => None,
            Some(_) | None => return,
        };
        let base = refine::base(&entry.source_text, entry.pipeline.as_deref(), through);
        let text = refine::compose(&self.editor.read(cx).text(cx), base, code);
        self.editor
            .update(cx, |editor, cx| editor.request_text(text, cx));
    }

    /// Offers the String Builder on the text that shows what the finished
    /// Entry at `index` passed on, when that is text.
    fn offer_strings(&mut self, index: usize, cx: &mut Context<Self>) {
        let entry = self.entries[index].id;
        let (Some(snapshot), Some(text)) = (
            self.entries[index].ran_in.clone(),
            self.refinable_block(index, cx)
                .and_then(|block| self.text(entry, block, cx)),
        ) else {
            return;
        };
        text.update(cx, |text, cx| text.set_refinable(snapshot, cx));
        self.watch_text(&text, entry, cx);
    }

    /// The Block that shows what the Entry at `index` passed on, which a
    /// refinement adds to: its result, or with none, the last screen of the
    /// program it ran last, whose output a pipeline can take as text.
    fn refinable_block(&self, index: usize, cx: &App) -> Option<BlockId> {
        let entry = &self.entries[index];
        entry.result.or_else(|| {
            entry.blocks.iter().rev().find_map(|view| match view {
                BlockView::Text(text) if text.read(cx).kind() == TextKind::Terminal => {
                    Some(text.read(cx).id())
                }
                BlockView::Text(_)
                | BlockView::Table(_)
                | BlockView::Terminal(_)
                | BlockView::Chart(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            })
        })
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
                TableEvent::ShowText => {
                    this.pick_table_view(entry, view.read(cx).id(), TableViewChoice::Text, cx)
                }
                TableEvent::ShowChart => this.show_chart(entry, view.read(cx).id(), cx),
                TableEvent::Refine(refinement) => {
                    let (id, frame) = {
                        let view = view.read(cx);
                        (view.id(), view.frame().cloned())
                    };
                    this.refine(entry, id, refinement, frame.as_deref(), cx)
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
        self.watch_text(&view, entry, cx);
        view
    }

    /// Acts on what a text Block of an Entry asks.
    fn watch_text(&mut self, view: &Entity<TextView>, entry: EntryId, cx: &mut Context<Self>) {
        cx.subscribe(view, move |this, view, event: &TextEvent, cx| {
            let id = view.read(cx).id();
            match event {
                TextEvent::ShowDrawn => this.pick_table_view(entry, id, TableViewChoice::Drawn, cx),
                TextEvent::Refine(refinement) => this.refine(entry, id, refinement, None, cx),
            }
        })
        .detach();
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
            Some((entry, block, true)) => {
                self.pick_table_view(entry, block, TableViewChoice::Drawn, cx)
            }
            Some((entry, block, false)) => {
                self.pick_table_view(entry, block, TableViewChoice::Text, cx)
            }
            None => {}
        }
    }

    /// Switches a table Block to `view`, as the user asked. On the result
    /// or a Stage's output the pick holds for every Stage picked after it,
    /// and a result shown as a table follows it, out of sight, so picking
    /// the last Stage shows the result the same way.
    fn pick_table_view(
        &mut self,
        entry: EntryId,
        block: BlockId,
        view: TableViewChoice,
        cx: &mut Context<Self>,
    ) {
        self.show_table_view(entry, block, view, cx);
        let Some(index) = self.position(entry) else {
            return;
        };
        let picked = &mut self.entries[index];
        let stage = picked.stage_output.as_ref().map(|output| output.block);
        // A nested table opened from a cell keeps its own view.
        if picked.result != Some(block) && stage != Some(block) {
            return;
        }
        picked.table_view = Some(view);
        let Some(result) = picked.result.filter(|result| *result != block) else {
            return;
        };
        let shown = picked
            .blocks
            .iter()
            .find(|shown| view_id(shown, cx) == Some(result))
            .and_then(|shown| match shown {
                BlockView::Table(_) => Some(TableViewChoice::Drawn),
                BlockView::Text(text) if text.read(cx).table_request().is_some() => {
                    Some(TableViewChoice::Text)
                }
                BlockView::Text(_)
                | BlockView::Chart(_)
                | BlockView::Terminal(_)
                | BlockView::Ask(_)
                | BlockView::Note(_) => None,
            });
        if shown.is_some_and(|shown| shown != view) {
            self.show_table_view(entry, result, view, cx);
        }
    }

    /// Shows a table Block Drawn or as Text.
    fn show_table_view(
        &mut self,
        entry: EntryId,
        block: BlockId,
        view: TableViewChoice,
        cx: &mut Context<Self>,
    ) {
        match view {
            TableViewChoice::Drawn => self.show_drawn(entry, block, cx),
            TableViewChoice::Text => self.show_text(entry, block, cx),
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
        let id = self.local_ids.next();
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

    /// Puts the line `commandline edit` left in the Prompt Editor, or runs
    /// it when `--accept` asked, as `nu` does at its next prompt.
    fn take_commandline(&mut self, commandline: Commandline, cx: &mut Context<Self>) {
        let Commandline {
            text,
            caret,
            accept,
        } = commandline;
        if accept {
            self.run(text, cx);
            return;
        }
        self.editor
            .update(cx, |editor, cx| editor.request_text_at(text, caret, cx));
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
    /// * `cx` - The view's context.
    ///
    /// # Returns
    ///
    /// The new Entry, or `None` when `source` is blank.
    pub fn run(&mut self, source: String, cx: &mut Context<Self>) -> Option<EntryId> {
        if source.trim().is_empty() {
            return None;
        }
        let id = self.push_entry(&source, false);
        // Every Entry, typed or started from a menu, is history, as the
        // engine's history file records it.
        let cwd = self.cwd.clone();
        self.editor
            .update(cx, |editor, _| editor.push_history(id, &source, &cwd));
        self.engine.eval(id, source);
        self.start_ticker(cx);
        cx.notify();
        Some(id)
    }

    /// Runs a keybinding's `executehostcommand`, as `nu` runs one: kept out
    /// of history, with the prompt's text and caret in `commandline`. Its
    /// Entry appears only if it prints something or fails.
    fn run_host_command(&mut self, command: &str, handed: Commandline, cx: &mut Context<Self>) {
        let id = EntryId(self.next_entry);
        self.next_entry += 1;
        self.engine
            .eval_host_command(id, command.to_string(), handed.clone());
        self.host_commands.insert(
            id,
            HostCommand {
                source: command.to_string(),
                handed,
                prompt: self.prompt.clone(),
                snapshot: self.snapshot.clone(),
            },
        );
        cx.notify();
    }

    /// Adds an Entry with no Blocks yet at the end of the Transcript.
    fn append(
        &mut self,
        source: Vec<Line>,
        source_text: SharedString,
        state: EntryState,
    ) -> &mut Entry {
        let id = EntryId(self.next_entry);
        self.next_entry += 1;
        let index = self.entries.len();
        self.entries
            .push(Entry::new(id, source, source_text, state));
        self.list.splice(index..index, 1);
        &mut self.entries[index]
    }

    /// Adds a running Entry for `source` at the end of the Transcript.
    fn push_entry(&mut self, source: &str, from_agent: bool) -> EntryId {
        let (prompt, snapshot) = (self.prompt.clone(), self.snapshot.clone());
        let state = EntryState::Running(Instant::now());
        let entry = self.append(Vec::new(), source.to_string().into(), state);
        entry.start(prompt, snapshot);
        entry.from_agent = from_agent;
        let id = entry.id;
        self.rewound_to = None;
        self.list.scroll_to_end();
        id
    }

    /// Runs `source` as [`Workspace::run`] does, then, once it has run,
    /// makes its Entry Live, watching its directory, when **Reload Opened
    /// Files** is on. A file opened from outside jake runs this way.
    pub fn run_watched(&mut self, source: String, cx: &mut Context<Self>) {
        if let Some(index) = self.run(source, cx).and_then(|entry| self.position(entry)) {
            self.entries[index].watch_when_done = true;
        }
    }

    /// Redraws every tenth of a second while something runs, for the timer.
    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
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
    /// join, and the notebook it was kept in, so that saving what comes next
    /// doesn't replace what was cleared.
    fn clear_transcript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_reruns(window, cx);
        self.entries.clear();
        self.selected_table = None;
        self.comparing = None;
        self.joining = None;
        self.notebook.forget();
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
        self.drop_reruns(window, cx);
        self.abandon_agent_calls();
        self.host_commands.clear();
        self.engine.interrupt();
        self.engine.shutdown();
        match engine::spawn(boot, !self.secondary, None) {
            Ok((engine, events)) => {
                self.engine = engine;
                self.editor.update(cx, |editor, cx| {
                    editor.start_session();
                    // A host command that was running never finishes.
                    editor.release_held_keys(cx);
                });
                self.boot = boot;
                self._events = self.pump(events, window, cx);
                self.phase = Phase::Booting;
                for entry in &mut self.entries {
                    // The Session each edit would put back is replaced.
                    for edit in entry.edits.iter_mut().flatten() {
                        edit.before = None;
                    }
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
        self.engine.set_always_trash(self.settings.rm_to_trash);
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
            theme.colors.sidebar = palette.surface;
            theme.colors.sidebar_foreground = palette.ink;
            theme.colors.sidebar_border = palette.border;
            theme.colors.sidebar_accent = palette.accent_soft;
            theme.colors.sidebar_accent_foreground = palette.ink;
            theme.colors.group_box = palette.surface;
            theme.colors.group_box_foreground = palette.ink;
            theme.colors.popover = palette.surface;
            theme.colors.popover_foreground = palette.ink;
            theme.colors.accent = palette.band;
            theme.colors.accent_foreground = palette.ink;
            theme.colors.tab_bar = palette.band;
            theme.colors.tab_active = palette.canvas;
            theme.colors.tab_foreground = palette.muted;
            theme.colors.tab_active_foreground = palette.ink;
            theme.colors.drag_border = palette.accent;
            theme.colors.drop_target = palette.accent_soft;
        });
        cx.set_global(look);
        actions::install_menus(&self.settings, &mono.choices, cx);
        #[cfg(not(target_os = "macos"))]
        self.menu_bar.update(cx, |menu_bar, cx| menu_bar.reload(cx));
        for editor in self.editors() {
            editor.update(cx, |editor, cx| editor.rehighlight(cx));
        }
        self.list.remeasure();
        cx.notify();
    }

    /// Opens the pipeline being typed, or an empty canvas, in the Pipeline
    /// Designer, whose Apply puts its pipeline back in the editor.
    fn open_designer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.started(window, cx) else {
            return;
        };
        let source = self.caret().read(cx).text(cx);
        let record = self.settings.preview_effects;
        match crate::ui::designer::open(snapshot, source, record, cx) {
            Ok(designer) => cx
                .subscribe_in(&designer, window, |this, _, event, window, cx| {
                    let crate::ui::designer::DesignerEvent::Apply(source) = event;
                    this.caret().update(cx, |editor, cx| {
                        editor.set_text(source, window, cx);
                        editor.focus(window, cx);
                    });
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
        self.apply_settings(width, window, cx);
    }

    /// Puts `self.settings` into effect.
    ///
    /// # Arguments
    ///
    /// * `width` - The Table Width before them, so tables shown as text
    ///   are redrawn only when it changed.
    /// * `window` - The window.
    /// * `cx` - The view's context.
    fn apply_settings(&mut self, width: u32, window: &mut Window, cx: &mut Context<Self>) {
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
        let side = self.side.panels().read(cx).width(window, cx);
        let cols = ((size.width - side.unwrap_or_default() - px(GUTTER * 2. + 36.))
            / look.cell_width)
            .floor();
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
        if !self.caret().read(cx).has_selection(cx) && TextSelection::has_selection(window, cx) {
            cx.stop_propagation();
            let text = TextSelection::selected_text(window, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Whether Copy has something to take: table cells, or text in an
    /// editor or the transcript.
    fn has_selection(&self, window: &mut Window, cx: &mut App) -> bool {
        self.selected_table
            .as_ref()
            .is_some_and(|table| table.read(cx).selection().is_some())
            || self.caret().read(cx).has_selection(cx)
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

    /// The polars frame Export saves whole: the last value's, unless cells
    /// are selected.
    fn target_frame(&self, cx: &App) -> Option<Arc<Frame>> {
        if let Some(table) = &self.selected_table
            && table.read(cx).selection().is_some()
        {
            return None;
        }
        self.entries.iter().rev().find_map(|entry| {
            entry
                .shown_blocks(cx)
                .rev()
                .find(|block| block.value(cx).is_some())
                .map(|block| block.frame(cx))
        })?
    }

    fn copy_as(&mut self, conversion: Conversion, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(value), Some(snapshot)) = (self.target_value(cx), self.snapshot.clone()) else {
            window.push_notification(Notification::warning("There is no result to copy yet"), cx);
            return;
        };
        // Copy As copies a dataframe's rows as its Block shows them.
        let copied = match self
            .target_frame(cx)
            .filter(|frame| frame.partial(crate::frame::PREVIEW_ROWS))
        {
            Some(_) => format!(
                "Copied the first {} rows as {}",
                crate::frame::PREVIEW_ROWS,
                conversion.label()
            ),
            None => format!("Copied as {}", conversion.label()),
        };
        let text = cx.background_spawn(async move { copy::convert(&snapshot, value, conversion) });
        cx.spawn_in(window, async move |_, cx| {
            let result = text.await;
            let _ = cx.update(|window, cx| match result {
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    window.push_notification(Notification::success(copied), cx);
                }
                Err(err) => window.push_notification(Notification::error(err.to_string()), cx),
            });
        })
        .detach();
    }

    fn open_data_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source = format!("open {}", crate::refine::nu_quote(&path));
            let _ = this.update(cx, |this, cx| this.run(source, cx));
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
        // A polars frame is saved whole by polars, not as the rows shown.
        let frame = self.target_frame(cx);
        let suggested = if self.picture_is_chart(cx) {
            "result.png"
        } else if frame.is_some() {
            "result.parquet"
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
            let quoted = crate::refine::nu_quote(&path);
            let (value, pipeline) = match frame {
                Some(frame) => (frame.value.clone(), format!("polars save {quoted}")),
                None => (value, format!("save --force {quoted}")),
            };
            let saved = cx
                .background_spawn(async move { copy::run_pipeline(&snapshot, value, &pipeline) })
                .await;
            let saved = saved.map(|_| path).map_err(anyhow::Error::from);
            let _ = cx.update(|window, cx| Self::report_saved(saved, window, cx));
        })
        .detach();
    }

    /// Writes the Transcript as plain text at `path`.
    ///
    /// # Arguments
    ///
    /// * `path` - Where to write it.
    /// * `window` - The window, for the notification.
    /// * `cx` - The view's context.
    pub fn export_text_to(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.transcript_text(cx);
        self.write_in_background(path, move || Ok(text), window, cx);
    }

    /// The whole transcript as plain text: each prompt, command and output.
    fn transcript_text(&self, cx: &App) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            if !entry.source_text.is_empty() {
                match entry.kind {
                    EntryKind::Pipeline => out.push_str(&plain_text(&[indicator(&entry.prompt)])),
                    // Its label, such as `Branched from before`, so its
                    // source doesn't read as a pipeline that ran.
                    EntryKind::Comparison | EntryKind::Branch => {
                        out.push_str(&plain_text(&entry.prompt.left));
                        out.push('\n');
                    }
                }
                out.push_str(&entry.source_text);
                out.push('\n');
            }
            if let Some(rewound) = &entry.rewound {
                out.push_str(&rewound.plain_text());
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

    fn render_lines(&self, id: impl Into<SharedString>, lines: &[Line], look: &Look) -> AnyElement {
        super::lines_element(id, lines, look)
    }

    fn render_entry(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(Icon::new(IconName::LoaderCircle).xsmall())
                    .child(format_duration(started.elapsed()))
                    .into_any_element(),
            ),
            EntryState::Done {
                status,
                exit_code,
                duration,
            } => {
                let (color, label) = match status {
                    // A branch takes no time worth telling.
                    Status::Done if entry.kind == EntryKind::Branch => {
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
        let delete_button = self.delete_button(entry, cx);
        let has_source = !entry.source_text.is_empty();
        let stages_button = (entry.pipeline.is_some()
            && matches!(entry.state, EntryState::Done { .. }))
        .then(|| {
            let id = entry.id;
            icon_button(("stages", id.0), IconName::Workflow)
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
        let rewound_strip = self.rewound_strip(entry, cx);
        let bash_card = self.bash_card(entry, cx);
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
        let editing = self.editing_of(entry.id);
        // As the prompt's, since typing goes here.
        let rail = if editing.is_some() {
            palette.accent
        } else {
            rail
        };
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
                                        .map(|this| match editing {
                                            Some(_) => this.child(self.editing_hint(entry.id, cx)),
                                            None => this
                                                .children(compare_button)
                                                .children(join_button)
                                                .children(live_button)
                                                .children(effects_button)
                                                .children(stages_button)
                                                .children(notebook_buttons)
                                                .children(rewind_button)
                                                .children(branch_button)
                                                .children(delete_button)
                                                .child(chip),
                                        }),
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
                                .child(match editing {
                                    Some(editing) => editing.editor(),
                                    // `min_w_0` lets the row narrow it below
                                    // its text's width, so long source wraps.
                                    None => div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(super::wrapped_lines_element(
                                            format!("s{entry_id}"),
                                            &source,
                                            &look,
                                        ))
                                        .into_any_element(),
                                }),
                        )
                    })
                    .children(rewound_strip)
                    .children(live_bar)
                    .children(entry.stages.clone())
                    .children(entry.effects.clone())
                    .children(entry.trace.clone())
                    .children(entry.join.clone())
                    .children(blocks)
                    .children(bash_card),
            )
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let running = self.running();
        let dark = palette.dark;
        let panels = self.side.panels().read(cx);
        let panel_buttons = PANEL_BUTTONS.map(|(pane, icon, tooltip)| {
            icon_button(tooltip, icon)
                .small()
                .selected(panels.is_in_front(pane, cx))
                .tooltip(tooltip)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_panel(pane, window, cx)),
                )
        });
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
                        // No width of its own, only what is left over: the
                        // title bar is as wide as what it holds, so a long
                        // path would push the buttons off the window.
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .flex_1()
                            .w_0()
                            .text_size(look.font_size * 0.85)
                            .whitespace_nowrap()
                            .children(
                                self.notebook
                                    .name()
                                    .map(|name| div().min_w_0().text_ellipsis().child(name)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .text_color(palette.muted)
                                    .mono_text(&look)
                                    .text_ellipsis()
                                    .child(self.cwd.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .pr_3()
                    .child(
                        icon_button("open", IconName::FolderOpen)
                            .small()
                            .tooltip("Open a data file")
                            .on_click(cx.listener(|this, _, _, cx| this.open_data_file(cx))),
                    )
                    .child(
                        icon_button("export", IconName::Download)
                            .small()
                            .tooltip("Export the result")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_result(window, cx)),
                            ),
                    )
                    .child(
                        icon_button("copy-as", IconName::Copy)
                            .small()
                            .tooltip("Copy the result as...")
                            .dropdown_menu(|menu, _, _| {
                                Conversion::ALL.into_iter().fold(menu, |menu, format| {
                                    menu.menu(format.label(), Box::new(actions::CopyAs(format)))
                                })
                            }),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx_1().bg(palette.border))
                    .child(
                        icon_button("stop", IconName::Square)
                            .small()
                            .tooltip("Interrupt (Ctrl+C)")
                            .disabled(!running)
                            .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
                    )
                    .child(
                        icon_button("clear", IconName::Eraser)
                            .small()
                            .tooltip("Clear the transcript")
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.clear_transcript(window, cx)
                                }),
                            ),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx_1().bg(palette.border))
                    .children(panel_buttons)
                    .child(
                        icon_button("designer", IconName::Waypoints)
                            .small()
                            .tooltip("Open the pipeline being typed in the Pipeline Designer")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_designer(window, cx)),
                            ),
                    )
                    .child(
                        icon_button("tutorial", IconName::BookOpen)
                            .small()
                            .tooltip("Learn jake and Nushell in a tutorial beside this window")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_tutorial(window, cx)),
                            ),
                    )
                    .child(
                        icon_button("theme", if dark { IconName::Sun } else { IconName::Moon })
                            .small()
                            .tooltip("Toggle light and dark")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_theme(window, cx)),
                            ),
                    )
                    .child(
                        icon_button("settings", IconName::Settings2)
                            .small()
                            .tooltip("Settings")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                            ),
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
                                    &[current_indicator(
                                        &self.prompt,
                                        self.editor.read(cx).modal_state(),
                                    )],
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
        let started = self
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry.state {
                EntryState::Running(started) => Some(started),
                EntryState::Done { .. } => None,
            });
        let (dot, state): (_, SharedString) = match (&self.phase, started) {
            (Phase::Failed(message), _) => (palette.danger, message.clone()),
            (Phase::Booting, _) => (palette.accent, "Starting nushell".into()),
            (Phase::Idle, Some(started)) => (
                palette.accent,
                format!("Running {}", format_duration(started.elapsed())).into(),
            ),
            (Phase::Idle, None) => (palette.success, "Ready".into()),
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
    current_indicator(prompt, None)
}

/// The indicator before the Prompt Editor, which follows the state of the
/// vi or helix keymap when the config turns one on, or `> ` before the
/// session has drawn one.
fn current_indicator(prompt: &Prompt, modal: Option<ModalState>) -> Line {
    let line = match modal {
        None => &prompt.indicator,
        Some(ModalState::Insert) => &prompt.modal.insert,
        Some(ModalState::Normal) => &prompt.modal.normal,
        Some(ModalState::Visual) => &prompt.modal.visual,
    };
    if line.iter().all(|span| span.text.is_empty()) {
        vec![Span {
            text: "> ".into(),
            style: TextStyle::default(),
        }]
    } else {
        line.clone()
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
        let side = self.side.panels();
        let side = side.read(cx).width(window, cx).map(|_| side.clone());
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
            // focuses the editor typed in last, so typing goes on at once.
            // Views that keep focus, such as a Terminal Block, prevent default
            // first; preventing it here stops the workspace taking focus.
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                if !window.default_prevented() {
                    window.prevent_default();
                    this.caret()
                        .update(cx, |editor, cx| editor.focus(window, cx));
                }
            }))
            .on_action(|_: &actions::CloseWindow, window, _| window.remove_window())
            .on_action(
                cx.listener(|this, _: &actions::NewWindow, window, cx| this.new_window(window, cx)),
            )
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
            .on_action(
                cx.listener(|this, _: &actions::OpenDataFile, _, cx| this.open_data_file(cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ExportResult, window, cx| {
                this.export_result(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::SavePng, window, cx| {
                this.ask_for_new_path("result.png", window, cx, Self::save_png_to)
            }))
            .on_action(cx.listener(|this, _: &actions::OpenNotebook, window, cx| {
                this.open_notebook(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::SaveNotebook, window, cx| {
                this.save_notebook(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::SaveNotebookAs, window, cx| {
                    this.save_notebook_as(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::ExportText, window, cx| {
                this.ask_for_new_path("transcript.txt", window, cx, Self::export_text_to)
            }))
            .on_action(cx.listener(|this, _: &actions::ExportScript, window, cx| {
                this.ask_for_new_path("transcript.nu", window, cx, Self::export_script_to)
            }))
            .on_action(
                cx.listener(|this, _: &actions::ExportMarkdown, window, cx| {
                    this.ask_for_new_path("transcript.md", window, cx, Self::export_markdown_to)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::RerunAll, _, cx| this.rerun_all(cx)))
            .on_action(cx.listener(|this, _: &actions::ToggleScope, window, cx| {
                this.toggle_panel(SidePane::Scope, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::OpenDesigner, window, cx| {
                this.open_designer(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::OpenTutorial, window, cx| {
                this.open_tutorial(window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleSources, window, cx| {
                this.toggle_panel(SidePane::Sources, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleLoaded, window, cx| {
                this.toggle_panel(SidePane::Loaded, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::SearchHistory, window, cx| {
                this.toggle_history_search(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::SearchCommands, window, cx| {
                    this.toggle_command_search(window, cx)
                }),
            )
            .on_action(cx.listener(|this, format: &actions::CopyAs, window, cx| {
                this.copy_as(format.0, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::Interrupt, _, cx| this.interrupt(cx)))
            .on_action(
                cx.listener(|this, _: &actions::CopyOrInterrupt, window, cx| {
                    if this.has_selection(window, cx) {
                        // From the focused element, so an editor copies its
                        // own selection and the transcript its.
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
                cx.listener(|this, _: &actions::ClearTranscript, window, cx| {
                    this.clear_transcript(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::ToggleTheme, window, cx| {
                this.toggle_theme(window, cx)
            }))
            .on_action(cx.listener(|this, choice: &actions::Choose, window, cx| {
                this.change_settings(window, cx, |s| match choice {
                    Choose::Theme(theme) => s.theme = *theme,
                    Choose::TableStyle(style) => s.table_style = *style,
                    Choose::CopyFormat(format) => s.copy_format = *format,
                    Choose::TableView(view) => s.table_view = *view,
                    Choose::TableWidth(width) => s.table_width = *width,
                    Choose::NestedDoubleClick(choice) => s.nested_double_click = *choice,
                    Choose::MonoFont(font) => s.mono_font = font.to_string(),
                })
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
            .on_action(cx.listener(|this, _: &actions::FocusEditor, window, cx| {
                this.editor
                    .update(cx, |editor, cx| editor.focus(window, cx))
            }))
            .on_action(cx.listener(|this, _: &actions::OpenConfig, _, cx| {
                if let Some(snapshot) = &this.snapshot {
                    cx.open_with_system(snapshot.engine_state.config_dirs.config_file.as_path());
                }
            }))
            .on_action(cx.listener(|this, _: &actions::OpenEnvConfig, _, cx| {
                if let Some(snapshot) = &this.snapshot {
                    cx.open_with_system(snapshot.engine_state.config_dirs.env_file.as_path());
                }
            }))
            .on_action(
                cx.listener(|this, open: &actions::OpenSettingsFile, window, cx| {
                    this.open_settings_file(open.0, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::OpenSettings, window, cx| {
                this.open_settings(window, cx)
            }))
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
                                            cx.processor(|this: &mut Self, index: usize, _, cx| {
                                                this.render_entry(index, cx)
                                            }),
                                        )
                                        .size_full(),
                                    )
                                    .child(Scrollbar::vertical(&self.list)),
                            )
                            .child(self.render_prompt(window, cx)),
                    )
                    .children(side),
            )
            .child(self.render_status(cx))
            .children(self.render_command_search(cx))
            .children(self.render_history_search(cx))
    }
}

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

/// The Block a view shows, or `None` for a note.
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

/// Whether `body` is text with nothing to read in it, which an Entry of
/// its own would show as an empty space.
fn shows_nothing(body: &Body) -> bool {
    match body {
        Body::Text(lines) => lines
            .iter()
            .all(|line| line.iter().all(|span| span.text.trim().is_empty())),
        Body::Table(_) | Body::Markdown(_) | Body::Error(_) | Body::Terminal(_) | Body::Note(_) => {
            false
        }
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
        let normal = current_indicator(&Prompt::default(), Some(ModalState::Normal));
        assert_eq!(plain_text(&[normal]), "> ");
    }

    #[test]
    fn the_indicator_follows_the_keymap_state() {
        let line = |text: &str| {
            vec![Span {
                text: text.into(),
                style: TextStyle::default(),
            }]
        };
        let prompt = Prompt {
            indicator: line("> "),
            modal: crate::engine::ModalIndicators {
                insert: line("I "),
                normal: line("N "),
                visual: line("V "),
            },
            ..Prompt::default()
        };

        let shown = |modal| plain_text(&[current_indicator(&prompt, modal)]);

        assert_eq!(shown(None), "> ");
        assert_eq!(shown(Some(ModalState::Insert)), "I ");
        assert_eq!(shown(Some(ModalState::Normal)), "N ");
        assert_eq!(shown(Some(ModalState::Visual)), "V ");
    }

    #[test]
    fn only_text_with_something_to_read_shows_something() {
        let text = |lines: &[&[&str]]| {
            Body::Text(
                lines
                    .iter()
                    .map(|spans| {
                        spans
                            .iter()
                            .map(|text| Span {
                                text: (*text).into(),
                                style: TextStyle::default(),
                            })
                            .collect()
                    })
                    .collect(),
            )
        };

        assert!(shows_nothing(&text(&[])));
        assert!(shows_nothing(&text(&[&[], &[" ", "\t"]])));
        assert!(!shows_nothing(&text(&[&[" "], &["sudo ls"]])));
        assert!(!shows_nothing(&Body::Note("empty list".into())));
    }

    #[test]
    fn a_stage_output_goes_right_after_the_result_it_hides() {
        // Printed text, then the result, then a nested table.
        let ids = [Some(BlockId(1)), Some(BlockId(2)), Some(BlockId(3))];

        let slot = stage_slot(ids.into_iter(), None, Some(BlockId(2)));

        assert_eq!(slot, StageSlot::Insert(2));
    }

    #[test]
    fn a_stage_output_opens_as_the_user_last_switched_its_tables() {
        let plain = TableRequest::default();
        let narrow = TableRequest {
            width: Some(40),
            ..TableRequest::default()
        };
        let (drawn, text) = (TableViewChoice::Drawn, TableViewChoice::Text);

        assert!(!stage_opens_as_text(None, drawn, &plain));
        assert!(stage_opens_as_text(None, text, &plain));
        assert!(stage_opens_as_text(Some(text), drawn, &plain));
        assert!(!stage_opens_as_text(Some(drawn), text, &plain));
        assert!(stage_opens_as_text(Some(drawn), drawn, &narrow));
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
