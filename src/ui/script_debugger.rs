//! The Pipeline Designer's script mode: a Nushell script as a graph of
//! cards, each pipeline's from left to right, each body in a frame, with
//! wires from variables to what reads them and from calls to their `def`s;
//! the properties of the card picked, which can be changed; and a debugger
//! that runs the script and waits at the junctions between cards. Each part
//! is a pane that can be moved.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::assets::IconName;
use gpui::base::input::InputEvent;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::dock::PanelState;
use gpui::component::input::{Input, InputState};
use gpui::component::status_bar::StatusBar;
use gpui::component::tooltip::Tooltip;
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Div, ElementId, Entity, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement, PathBuilder, Pixels, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task,
    UniformListScrollHandle, Window, canvas, div, point, px,
};
use nu_protocol::Value;

use super::cards::{self, Face};
use super::code_view::Code;
use super::designer::{self, Preview};
use super::docking::{self, Docked, Docking, column, pane, row, tabs};
use super::script_graph::{
    self, Card, DETAIL_SCALE, DOT_RADIUS, Dot, FRAME_TITLE, FrameBox, Graph, Note, Pill, Rect, Wire,
};
use super::table::TableView;
use super::{Look, MonoText as _, Palette};
use crate::engine::{Ending, EngineEvent, Snapshot};
use crate::model::{BlockId, Body, plain_text};
use crate::script::{self, Action, Controller, Element, Kind, Point, Script, Status};
use crate::stages::Output;

mod code;
mod variables;

use variables::Node;

/// How often the view looks at a running script.
const POLL: Duration = Duration::from_millis(50);
/// How far past the canvas's edges the graph is still built, so that a
/// card's shadow at the edge doesn't pop in as it scrolls into view.
const VIEW_MARGIN: f32 = 16.;
/// The id the Data pane's table goes by.
const DATA_TABLE: BlockId = BlockId(u64::MAX - 1);

/// The debugger's panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    /// The script as cards and wires.
    Graph,
    /// The script's text.
    Code,
    /// The card picked.
    Properties,
    /// The script's variables where it waits.
    Variables,
    /// What passed the junction picked, or a variable's value.
    Data,
    /// What the script printed, its errors and its result.
    Output,
}

impl docking::Pane for Pane {
    const ALL: &'static [Self] = &[
        Self::Graph,
        Self::Code,
        Self::Properties,
        Self::Variables,
        Self::Data,
        Self::Output,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Graph => "debugger.graph",
            Self::Code => "debugger.code",
            Self::Properties => "debugger.properties",
            Self::Variables => "debugger.variables",
            Self::Data => "debugger.data",
            Self::Output => "debugger.output",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Graph => "Graph",
            Self::Code => "Code",
            Self::Properties => "Properties",
            Self::Variables => "Variables",
            Self::Data => "Data",
            Self::Output => "Output",
        }
    }

    fn hides(self) -> bool {
        self != Self::Graph
    }
}

/// What the Data pane shows.
#[derive(Clone, Debug, PartialEq)]
enum Picked {
    /// What last passed a junction.
    Junction(Point),
    /// A variable's value, or a value nested in it, where the script waits.
    Variable(Node),
}

/// Something the script showed, which the Output pane lists.
enum Shown {
    Text {
        id: BlockId,
        text: String,
        error: bool,
    },
    Table(Entity<TableView>),
}

impl Shown {
    fn id(&self, cx: &gpui::App) -> BlockId {
        match self {
            Shown::Text { id, .. } => *id,
            Shown::Table(table) => table.read(cx).id(),
        }
    }
}

/// One of the Properties pane's fields, which changes the script's text at
/// `range` when its edit is taken in.
struct Field {
    /// Which of the element's properties it is; `None` for its whole text.
    property: Option<usize>,
    range: Range<usize>,
    input: Entity<InputState>,
    /// Why the edit wasn't taken in, when the script no longer parses.
    error: Option<SharedString>,
    _changed: Subscription,
}

/// A script, drawn as a graph, and its runs under the debugger.
pub struct ScriptDebugger {
    snapshot: Snapshot,
    path: PathBuf,
    /// The script, as edited when `edited`.
    source: String,
    script: Script,
    /// Whether `source` holds edits not saved to the file.
    edited: bool,
    /// Why the script can't run, when it doesn't parse or can't start.
    problem: Option<SharedString>,
    /// What follows `main` on the command line.
    arguments: Entity<InputState>,
    controller: Option<Arc<Controller>>,
    /// The run's status when last looked at; `None` before the first run.
    status: Option<Status>,
    summaries: HashMap<Point, String>,
    /// Pipelines with a breakpoint, kept here so they last from one run to
    /// the next.
    breakpoints: HashSet<usize>,
    variables: Vec<(String, Value)>,
    /// The values opened in the Variables pane, which stay open from one
    /// step and one run to the next.
    open_variables: HashSet<Node>,
    variable_rows: Vec<variables::Row>,
    variables_scroll: UniformListScrollHandle,
    /// The script highlighted, until its text changes.
    code: Option<Rc<Code>>,
    code_scroll: UniformListScrollHandle,
    picked: Option<Picked>,
    preview: Option<Preview>,
    shown: Vec<Shown>,
    /// The graph, and the font size it was laid out for.
    graph: Option<(f32, Rc<Graph>)>,
    /// The card in the Properties pane: its pipeline and element.
    selected: Option<(usize, usize)>,
    fields: Vec<Field>,
    scroll: ScrollHandle,
    docking: Entity<Docking<Self>>,
    focus: FocusHandle,
    _poll: Task<()>,
    _enter: Subscription,
    /// Takes the keyboard back for the keys above when a pane leaves it.
    _keyboard: Subscription,
}

impl Drop for ScriptDebugger {
    fn drop(&mut self) {
        // Otherwise a run waiting at a junction would wait for good.
        if let Some(controller) = &self.controller {
            controller.act(Action::Stop);
        }
    }
}

impl ScriptDebugger {
    /// Draws the script at `path`, ready to debug.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session the script runs on a copy of.
    /// * `(path, source)` - Where the script is, and the script.
    /// * `arguments` - What follows `main` to start with.
    /// * `window`, `cx` - The designer's window, and this view's context.
    pub fn new(
        snapshot: Snapshot,
        (path, source): (PathBuf, String),
        arguments: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (script, problem) = match script::outline(&snapshot.engine_state, &path, &source) {
            Ok(script) => (script, None),
            Err(error) => (Script::default(), Some(plain(&error))),
        };
        let arguments = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("arguments");
            state.set_value(arguments.to_string(), window, cx);
            state
        });
        let enter = cx.subscribe_in(&arguments, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.debug(window, cx);
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let docking = Docking::open(docking::below_bars(window), window, cx);
        Self {
            snapshot,
            path,
            source,
            script,
            edited: false,
            problem,
            arguments,
            controller: None,
            status: None,
            summaries: HashMap::new(),
            breakpoints: HashSet::new(),
            variables: Vec::new(),
            open_variables: HashSet::new(),
            variable_rows: Vec::new(),
            variables_scroll: UniformListScrollHandle::new(),
            code: None,
            code_scroll: UniformListScrollHandle::new(),
            picked: None,
            preview: None,
            shown: Vec::new(),
            graph: None,
            selected: None,
            fields: Vec::new(),
            scroll: ScrollHandle::new(),
            _keyboard: docking::hand_keyboard_to(&docking, focus.clone(), window, cx),
            docking,
            focus,
            _poll: Task::ready(()),
            _enter: enter,
        }
    }

    /// The script's file name.
    pub(super) fn name(&self) -> SharedString {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned().into())
            .unwrap_or_default()
    }

    /// Whether the script holds edits not saved to its file.
    pub(super) fn is_edited(&self) -> bool {
        self.edited
    }

    /// Edits the script as a field would, without parsing it.
    #[cfg(all(test, feature = "snapshot"))]
    pub(super) fn edit_for_test(&mut self, source: &str) {
        self.source = source.to_string();
        self.edited = true;
    }

    /// What the status bar says went wrong.
    #[cfg(all(test, feature = "snapshot"))]
    pub(super) fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    /// Says in the status bar that something went wrong, such as another
    /// script that couldn't be opened.
    ///
    /// # Arguments
    ///
    /// * `problem` - What went wrong.
    /// * `cx` - The view's context.
    pub(super) fn report(&mut self, problem: SharedString, cx: &mut Context<Self>) {
        self.problem = Some(problem);
        cx.notify();
    }

    /// Its panes, for the button that shows and hides them.
    pub(super) fn docking(&self) -> &Entity<Docking<Self>> {
        &self.docking
    }

    /// Runs the script from the start, ending a run still going: as edited,
    /// or else as it is on disk now. Breakpoints clear when the file
    /// changed.
    fn debug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller.take() {
            controller.act(Action::Stop);
        }
        if !self.edited
            && let Ok(source) = std::fs::read_to_string(&self.path)
            && source != self.source
        {
            self.set_source(source);
            self.breakpoints.clear();
        }
        let arguments = self.arguments.read(cx).value().to_string();
        let run = match script::start(&self.snapshot, &self.path, &self.source, &arguments) {
            Ok(run) => run,
            Err(error) => {
                self.problem = Some(plain(&error));
                self.set_script(Script::default());
                self.status = None;
                cx.notify();
                return;
            }
        };
        for pipeline in &self.breakpoints {
            run.controller.toggle_breakpoint(*pipeline);
        }
        if run.script != self.script {
            self.set_script(run.script);
        }
        self.problem = None;
        self.forget_run();
        self.status = Some(Status::Running);
        self.shown.clear();
        self.controller = Some(run.controller.clone());
        self._poll = Self::poll(run.controller, run.events, window, cx);
        self.docking
            .update(cx, |docking, cx| docking.raise(Pane::Data, window, cx));
        cx.notify();
    }

    fn set_script(&mut self, script: Script) {
        if script.pipelines.len() != self.script.pipelines.len() {
            self.breakpoints.clear();
        }
        self.script = script;
        self.selected = self
            .selected
            .filter(|selected| self.element(*selected).is_some());
        self.fields.clear();
        self.graph = None;
    }

    /// Lets go of what the last run recorded.
    fn forget_run(&mut self) {
        self.status = None;
        self.controller = None;
        self.summaries.clear();
        self.variables.clear();
        self.variable_rows.clear();
        self.picked = None;
        self.preview = None;
    }

    /// Looks at the run every [`POLL`] until it ends and everything it
    /// showed is in: one look for many taps, however fast they come.
    fn poll(
        controller: Arc<Controller>,
        events: async_channel::Receiver<EngineEvent>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let received: Vec<EngineEvent> =
                    std::iter::from_fn(|| events.try_recv().ok()).collect();
                let ended = events.is_closed() && events.is_empty();
                let changed = controller.take_changed();
                if !received.is_empty() || changed {
                    let updated = this.update_in(cx, |this, window, cx| {
                        for event in received {
                            this.on_event(event, cx);
                        }
                        if changed {
                            this.refresh(&controller, window, cx);
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                if ended {
                    return;
                }
            }
        })
    }

    /// Takes up where the run is and what it recorded.
    fn refresh(&mut self, controller: &Controller, window: &mut Window, cx: &mut Context<Self>) {
        let status = controller.status();
        let moved = self.status != Some(status);
        self.status = Some(status);
        self.summaries = controller.summaries();
        self.variables = controller.variables();
        self.rebuild_variables();
        match status {
            Status::Paused(point) if moved => {
                self.picked = Some(Picked::Junction(point));
                self.reveal(point);
            }
            // The run is over, so what it showed is all there is to see.
            Status::Finished(ending) if moved => {
                if let Some(point) = self.script.final_point() {
                    self.picked = Some(Picked::Junction(point));
                    self.reveal(point);
                }
                self.docking.update(cx, |docking, cx| match ending {
                    // The status sends the reader of a failed run there.
                    Ending::Failed => docking.show(Pane::Output, window, cx),
                    Ending::Done | Ending::Stopped => docking.raise(Pane::Output, window, cx),
                });
            }
            Status::Paused(_) | Status::Finished(_) | Status::Running => {}
        }
        if moved || self.paused() {
            self.load_picked(cx);
        }
    }

    /// Scrolls the Code pane and the graph to a junction, unless it is in
    /// view.
    fn reveal(&self, junction: Point) {
        if let Some(lines) = self.point_lines(junction) {
            self.reveal_code(lines);
        }
        let Some(dot) = self
            .graph
            .as_ref()
            .and_then(|(_, graph)| graph.dot(junction))
        else {
            return;
        };
        let view = self.scroll.bounds().size;
        let offset = self.scroll.offset();
        let (x, y) = (px(dot.at.0), px(dot.at.1));
        let margin = px(60.);
        let seen_x = x + offset.x > margin && x + offset.x < view.width - margin;
        let seen_y = y + offset.y > margin && y + offset.y < view.height - margin;
        if seen_x && seen_y {
            return;
        }
        let most = self.scroll.max_offset();
        let at = |target: Pixels, most: Pixels| -target.clamp(px(0.), most.max(px(0.)));
        self.scroll.set_offset(point(
            at(x - view.width / 2., most.x),
            at(y - view.height / 2., most.y),
        ));
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(controller) = &self.controller {
            controller.act(action);
            cx.notify();
        }
    }

    fn paused(&self) -> bool {
        matches!(self.status, Some(Status::Paused(_)))
    }

    fn running(&self) -> bool {
        matches!(self.status, Some(Status::Running | Status::Paused(_)))
    }

    fn toggle_breakpoint(&mut self, pipeline: usize, cx: &mut Context<Self>) {
        if !self.breakpoints.remove(&pipeline) {
            self.breakpoints.insert(pipeline);
        }
        if let Some(controller) = &self.controller {
            controller.toggle_breakpoint(pipeline);
        }
        cx.notify();
    }

    /// The pane that shows `picked`: the Output for the last junction, where
    /// the script's output is, or else the Data pane.
    fn pane_showing(&self, picked: &Picked) -> Pane {
        match picked {
            Picked::Junction(point) if self.is_final(*point) => Pane::Output,
            Picked::Junction(_) | Picked::Variable(_) => Pane::Data,
        }
    }

    /// Shows what passed a junction, or a variable's value, in the pane for
    /// it, even a hidden one.
    fn pick(&mut self, picked: Picked, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane_showing(&picked);
        self.picked = Some(picked);
        self.load_picked(cx);
        self.docking
            .update(cx, |docking, cx| docking.show(pane, window, cx));
        cx.notify();
    }

    /// Whether `point` is the last junction of the run.
    fn is_final(&self, point: Point) -> bool {
        self.script.final_point() == Some(point)
    }

    /// Shows a card's properties, and what it passed on, over the tabs
    /// beside them.
    fn inspect(&mut self, card: (usize, usize), window: &mut Window, cx: &mut Context<Self>) {
        self.select(card, window, cx);
        let picked = Picked::Junction(Point {
            pipeline: card.0,
            position: card.1 + 1,
        });
        let pane = self.pane_showing(&picked);
        self.picked = Some(picked);
        self.load_picked(cx);
        self.docking.update(cx, |docking, cx| {
            docking.raise(Pane::Properties, window, cx);
            docking.raise(pane, window, cx);
        });
        cx.notify();
    }

    fn element(&self, (pipeline, element): (usize, usize)) -> Option<&Element> {
        self.script.pipelines.get(pipeline)?.elements.get(element)
    }

    /// Puts a card in the Properties pane, with a field for each property that
    /// can be changed and one for its whole text, when each is on one line.
    fn select(&mut self, selected: (usize, usize), window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(selected);
        self.fields.clear();
        if let Some(lines) = self.selected_lines() {
            self.reveal_code(lines);
        }
        let Some(element) = self.element(selected) else {
            return;
        };
        let wanted: Vec<(Option<usize>, Range<usize>)> = element
            .properties
            .iter()
            .enumerate()
            .filter_map(|(index, property)| Some((Some(index), property.range.clone()?)))
            .chain(element.range.clone().map(|range| (None, range)))
            .filter(|(_, range)| !self.source[range.clone()].contains('\n'))
            .collect();
        for (property, range) in wanted {
            let value = self.source[range.clone()].to_string();
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(value, window, cx);
                state
            });
            let changed = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.change(input, window, cx);
                }
            });
            self.fields.push(Field {
                property,
                range,
                input,
                error: None,
                _changed: changed,
            });
        }
    }

    /// Takes in the edit in `input`'s field, when the script still parses
    /// with it; the run before it is forgotten, since it ran other code.
    fn change(&mut self, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.fields.iter().position(|field| &field.input == input) else {
            return;
        };
        let text = input.read(cx).value().to_string();
        let range = self.fields[index].range.clone();
        if self.running() || self.source.get(range.clone()) == Some(text.as_str()) {
            return;
        }
        let mut source = self.source.clone();
        source.replace_range(range, &text);
        match script::outline(&self.snapshot.engine_state, &self.path, &source) {
            Ok(script) => {
                self.set_source(source);
                self.edited = true;
                self.set_script(script);
                self.forget_run();
                if let Some(selected) = self.selected {
                    self.select(selected, window, cx);
                }
                // The field that had focus was replaced, so the keys go back
                // to the debugger, where F5 runs the edit.
                window.focus(&self.focus, cx);
            }
            Err(error) => self.fields[index].error = Some(plain(&error)),
        }
        cx.notify();
    }

    /// Writes the edited script to its file. On failure it stays edited,
    /// and the status bar says why.
    ///
    /// # Arguments
    ///
    /// * `cx` - The view's context.
    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        match crate::files::write(&self.path, &self.source) {
            Ok(()) => {
                self.edited = false;
                self.problem = None;
            }
            Err(err) => {
                let problem = format!("Could not save {}: {err}", self.path.display());
                self.problem = Some(problem.into());
            }
        }
        cx.notify();
    }

    /// Draws what was picked in the Data pane, off the UI thread.
    fn load_picked(&mut self, cx: &mut Context<Self>) {
        let output = match &self.picked {
            Some(Picked::Junction(point)) => self
                .controller
                .as_ref()
                .and_then(|controller| controller.recording(*point))
                .map(|recording| recording.output),
            Some(Picked::Variable(node)) => node
                .value(&self.variables)
                .map(|value| Output::new(value.clone(), false, None)),
            None => None,
        };
        let Some(output) = output else {
            self.preview = None;
            return;
        };
        let picked = self.picked.clone();
        designer::preview(
            &self.snapshot,
            output,
            DATA_TABLE,
            cx,
            move |this: &mut Self, preview, _| {
                if this.picked == picked {
                    this.preview = Some(preview);
                }
            },
        );
    }

    /// Adds what the script showed to the Output pane.
    fn on_event(&mut self, event: EngineEvent, cx: &mut Context<Self>) {
        match event {
            EngineEvent::Block { block, merge, .. } => self.add_shown(block, merge, cx),
            EngineEvent::AppendRows {
                block,
                columns,
                rows,
                ..
            } => {
                if let Some(table) = self.table(block, cx) {
                    table.update(cx, |table, cx| {
                        table.append(columns, rows);
                        cx.notify();
                    });
                }
            }
            EngineEvent::BlockValue { block, value, .. } => {
                if let Some(table) = self.table(block, cx) {
                    table.update(cx, |table, _| table.set_value(value));
                }
            }
            EngineEvent::AppendLines { block, lines, .. } => {
                let more = plain_text(&lines);
                let found = self.shown.iter_mut().find_map(|shown| match shown {
                    Shown::Text { id, text, .. } if *id == block => Some(text),
                    _ => None,
                });
                if let Some(text) = found {
                    text.push('\n');
                    text.push_str(&more);
                }
            }
            EngineEvent::BlockText { block, lines, .. }
            | EngineEvent::TerminalExited { block, lines, .. } => {
                let text = Shown::Text {
                    id: block,
                    text: plain_text(&lines),
                    error: false,
                };
                if let Some(index) = self.shown.iter().position(|shown| shown.id(cx) == block) {
                    self.shown[index] = text;
                }
            }
            // The reply is dropped with the event, which ends the question
            // as Stop would.
            EngineEvent::Ask { block, .. } => self.shown.push(Shown::Text {
                id: block,
                text: "The script asks for input, which the debugger can't give it".into(),
                error: true,
            }),
            _ => {}
        }
    }

    fn add_shown(&mut self, block: crate::model::Block, merge: bool, cx: &mut Context<Self>) {
        let id = block.id;
        let (text, error) = match block.body {
            Body::Table(table) => {
                let abbreviated = cx.global::<Look>().abbreviated_rows;
                let view = cx.new(|_| TableView::new(id, table, block.value, abbreviated));
                self.shown.push(Shown::Table(view));
                return;
            }
            Body::Text(lines) | Body::Markdown(lines) => (plain_text(&lines), false),
            Body::Error(lines) => (plain_text(&lines), true),
            Body::Note(note) => (note.to_string(), false),
            // Its text comes when the program exits.
            Body::Terminal(_) => (String::new(), false),
        };
        if merge
            && !error
            && let Some(Shown::Text {
                text: last,
                error: false,
                ..
            }) = self.shown.last_mut()
        {
            last.push('\n');
            last.push_str(&text);
            return;
        }
        self.shown.push(Shown::Text { id, text, error });
    }

    fn table(&self, block: BlockId, cx: &gpui::App) -> Option<Entity<TableView>> {
        self.shown.iter().find_map(|shown| match shown {
            Shown::Table(table) if table.read(cx).id() == block => Some(table.clone()),
            _ => None,
        })
    }

    /// F5 debugs or continues, F10 steps over, F11 steps, shift-F11 steps
    /// out, shift-F5 stops and F9 sets a breakpoint, as in most debuggers.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let shift = event.keystroke.modifiers.shift;
        let action = match (event.keystroke.key.as_str(), shift) {
            ("f5", false) => {
                self.go(window, cx);
                cx.stop_propagation();
                return;
            }
            ("f9", false) => {
                if let Some((pipeline, _)) = self.selected {
                    self.toggle_breakpoint(pipeline, cx);
                }
                cx.stop_propagation();
                return;
            }
            ("f5", true) => Action::Stop,
            ("f10", false) => Action::StepOver,
            ("f11", false) => Action::Step,
            ("f11", true) => Action::StepOut,
            _ => return,
        };
        self.act(action, cx);
        cx.stop_propagation();
    }

    /// Starts a run, or goes on with one that waits.
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.paused() {
            self.act(Action::Continue, cx);
        } else if !self.running() {
            self.debug(window, cx);
        }
    }

    fn status_text(&self) -> String {
        match self.status {
            None if self.edited => "Edited: Debug runs it as edited, Save writes it".into(),
            None => "Debug runs the script for real, on a copy of the Session".into(),
            Some(Status::Running) => "Running".into(),
            Some(Status::Paused(point)) => match self.script.element_at(point) {
                Some(element) => {
                    let next = self.element((point.pipeline, point.position));
                    let side = if next.is_some() { "before" } else { "after" };
                    format!("Paused {side} {} (line {})", element.label, element.line)
                }
                None => "Paused".into(),
            },
            Some(Status::Finished(Ending::Done)) => "Finished".into(),
            Some(Status::Finished(Ending::Failed)) => "Failed: the Output pane shows why".into(),
            Some(Status::Finished(Ending::Stopped)) => "Stopped".into(),
        }
    }

    /// What runs the script, in the order of its keys, then what it runs
    /// with.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        let palette = &look.palette;
        let (paused, running) = (self.paused(), self.running());
        let button = |id: &'static str, icon: IconName, tip: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(icon))
                .tooltip(tip)
        };
        let step = |id: &'static str, icon: IconName, tip: &'static str, action: Action| {
            button(id, icon, tip)
                .disabled(!paused)
                .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
        };
        let (go, tip) = match running {
            true => ("Continue", "Run to the next breakpoint, or to the end (F5)"),
            false => (
                "Debug",
                "Run the script for real, waiting at its first junction (F5)",
            ),
        };
        designer::toolbar(look)
            .child(
                Button::new("script-debug")
                    .primary()
                    .small()
                    .icon(Icon::new(IconName::Play))
                    .label(go)
                    .tooltip(tip)
                    .disabled(running && !paused)
                    .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
            )
            .child(designer::divider(look))
            .child(step(
                "script-over",
                IconName::RedoDot,
                "Step Over: run the next box whole, with the closures and commands it calls (F10)",
                Action::StepOver,
            ))
            .child(step(
                "script-step",
                IconName::ArrowDownToDot,
                "Step: wait at the next junction, inside a closure or command too (F11)",
                Action::Step,
            ))
            .child(step(
                "script-out",
                IconName::ArrowUpFromDot,
                "Step Out: run to the end of the closure or command this is in (shift-F11)",
                Action::StepOut,
            ))
            .child(designer::divider(look))
            .child(
                button(
                    "script-restart",
                    IconName::RotateCcw,
                    "Restart from the top",
                )
                .disabled(self.status.is_none())
                .on_click(cx.listener(|this, _, window, cx| this.debug(window, cx))),
            )
            .child(
                button("script-stop", IconName::Square, "Stop the run (shift-F5)")
                    .disabled(!running)
                    .on_click(cx.listener(|this, _, _, cx| this.act(Action::Stop, cx))),
            )
            .child(div().flex_1().min_w_0().flex().items_center().gap_2().when(
                self.script.has_main,
                |this| {
                    this.child(designer::divider(look))
                        .child(
                            div()
                                .mono_text(look)
                                .text_size(look.font_size * 0.86)
                                .text_color(palette.muted)
                                .child("main"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .max_w(look.font_size * 26.)
                                .mono_text(look)
                                .child(Input::new(&self.arguments).small()),
                        )
                },
            ))
            .child(
                Button::new("script-save")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Save))
                    .label("Save")
                    .tooltip("Write the edited script to its file")
                    .disabled(!self.edited)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
    }

    fn render_status(&self, look: &Look) -> StatusBar {
        let palette = &look.palette;
        let color = match self.status {
            _ if self.problem.is_some() => palette.danger,
            None | Some(Status::Finished(Ending::Stopped)) => palette.faint,
            Some(Status::Running | Status::Paused(_)) => palette.accent,
            Some(Status::Finished(Ending::Done)) => palette.success,
            Some(Status::Finished(Ending::Failed)) => palette.danger,
        };
        let text: SharedString = match &self.problem {
            Some(problem) => problem
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()
                .into(),
            None => self.status_text().into(),
        };
        let breakpoints = match self.breakpoints.len() {
            0 => None,
            1 => Some("1 breakpoint".to_string()),
            count => Some(format!("{count} breakpoints")),
        };
        StatusBar::new()
            .child(designer::status(color, text))
            .children(breakpoints.map(SharedString::from))
    }

    /// The graph's canvas, which scrolls both ways.
    fn render_canvas(
        &self,
        graph: &Graph,
        look: &Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        // Only what is in view is built: a big script has a thousand boxes,
        // and building them all takes most of a second each frame. The
        // window holds the canvas, so its size covers the canvas's at any
        // split, even one dragged since the canvas was last painted.
        let (offset, size) = (self.scroll.offset(), window.viewport_size());
        // The offset is how far the graph has moved: negative once scrolled.
        let view = Rect {
            x: -f32::from(offset.x) - VIEW_MARGIN,
            y: -f32::from(offset.y) - VIEW_MARGIN,
            w: f32::from(size.width) + 2. * VIEW_MARGIN,
            h: f32::from(size.height) + 2. * VIEW_MARGIN,
        };
        // A wire across the graph is faint unless it touches the card picked.
        let edges: Vec<(script_graph::Edge, bool)> = graph
            .edges
            .iter()
            .filter(|edge| view.overlaps(&Rect::around(&edge.points)))
            .map(|edge| {
                (
                    edge.clone(),
                    edge.card.is_some() && edge.card == self.selected,
                )
            })
            .collect();
        let colors = palette.clone();
        let wires = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint_wires(&edges, bounds.origin, &colors, window),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .id("script-canvas")
            .size_full()
            .flex()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .relative()
                    .flex_none()
                    .min_w_full()
                    .min_h_full()
                    .w(px(graph.width))
                    .h(px(graph.height))
                    .child(cards::grid(palette.border))
                    .children(
                        graph
                            .frames
                            .iter()
                            .filter(|frame| view.overlaps(&frame.rect))
                            .map(|frame| render_frame(frame, look)),
                    )
                    .child(wires)
                    .children(
                        graph
                            .frames
                            .iter()
                            .filter(|frame| view.overlaps(&frame.rect))
                            .map(|frame| render_title(frame, look)),
                    )
                    .children(
                        graph
                            .notes
                            .iter()
                            .filter(|note| view.overlaps(&note.rect))
                            .map(|note| render_note(note, look)),
                    )
                    .children(
                        graph
                            .cards
                            .iter()
                            .filter(|card| view.overlaps(&card.rect))
                            .map(|card| self.render_card(card, look, cx)),
                    )
                    .children(
                        graph
                            .pills
                            .iter()
                            .enumerate()
                            .filter(|(_, pill)| view.overlaps(&pill.rect))
                            .map(|(index, pill)| self.render_pill(index, pill, look, cx)),
                    )
                    .children(
                        graph
                            .dots
                            .iter()
                            .filter(|dot| view.overlaps(&Rect::around(&[dot.at])))
                            .map(|dot| self.render_dot(dot, look, cx)),
                    ),
            )
            .into_any_element()
    }

    /// One element's card: its kind's stripe, its name, the rest of its
    /// text, and what it last passed on.
    fn render_card(&self, card: &Card, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let element = &self.script.pipelines[card.pipeline].elements[card.element];
        let selection = (card.pipeline, card.element);
        let before = Point {
            pipeline: card.pipeline,
            position: card.element,
        };
        let after = Point {
            position: card.element + 1,
            ..before
        };
        let ring = if self.status == Some(Status::Paused(before)) {
            Some(palette.accent)
        } else if self.selected == Some(selection) {
            Some(palette.ink)
        } else {
            element.changes.then_some(palette.waiting)
        };
        let tip = SharedString::from(match element.changes {
            true => format!(
                "{} (line {}). It changes things outside jake",
                element.label, element.line
            ),
            false => format!("{} (line {})", element.label, element.line),
        });
        let face = Face {
            name: element.name.clone().into(),
            detail: element.detail.clone().into(),
            note: self
                .summaries
                .get(&after)
                .cloned()
                .unwrap_or_default()
                .into(),
            note_color: palette.accent,
            bar: cards::kind_color(element.kind, look),
            ring,
        };
        placed(card.rect)
            .id(point_id("card", after))
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.inspect(selection, window, cx)))
            .child(cards::card(face, look))
            .into_any_element()
    }

    /// A variable's pill: picking it shows the variable's value.
    fn render_pill(
        &self,
        index: usize,
        pill: &Pill,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let picked = match pill.value {
            Some(point) => Picked::Junction(point),
            None => Picked::Variable(Node {
                variable: pill.binding.name.clone(),
                path: Vec::new(),
            }),
        };
        let chosen = self.picked.as_ref() == Some(&picked);
        let tip = SharedString::from(pill.binding.text.clone());
        placed(pill.rect)
            .id(("script-pill", index))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .when(chosen, |this| this.border_2())
            .border_color(palette.success)
            .bg(palette.surface)
            .mono_text(look)
            .text_size(look.font_size * DETAIL_SCALE)
            .text_color(palette.ink)
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.pick(picked.clone(), window, cx);
            }))
            .child(SharedString::from(format!("${}", pill.binding.name)))
            .into_any_element()
    }

    /// A junction's dot: hollow until data passes it, filled once some has,
    /// red at a breakpoint, and large where the run waits.
    fn render_dot(&self, dot: &Dot, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let point = dot.point;
        let pipeline = &self.script.pipelines[point.pipeline];
        let tapped = pipeline.tapped[point.position];
        let paused = self.status == Some(Status::Paused(point));
        // The last dot shows what the script printed and its result, which
        // it can do whether or not a tap watches it.
        let last = self.is_final(point);
        let picked = self.picked == Some(Picked::Junction(point));
        let breakpoint = self.breakpoints.contains(&point.pipeline)
            && pipeline.tapped.iter().position(|tapped| *tapped) == Some(point.position);
        let summary = self.summaries.get(&point).cloned();
        let reached = summary.is_some();
        let tip: SharedString = match (last, tapped, summary) {
            (true, _, _) => {
                "The script's output: what it printed, its errors and its result".into()
            }
            (false, false, _) => "Not watched: a tap here would change what the script does".into(),
            (false, true, Some(summary)) => summary.into(),
            (false, true, None) => "Nothing has passed here yet".into(),
        };
        let radius = match paused {
            true => DOT_RADIUS + 3.,
            false => DOT_RADIUS,
        } * cards::scale(look);
        let fill = if paused {
            palette.accent
        } else if breakpoint {
            palette.danger
        } else if reached {
            palette.muted
        } else {
            palette.canvas
        };
        let border = if picked {
            palette.ink
        } else if tapped {
            palette.faint
        } else {
            palette.border
        };
        div()
            .id(point_id("junction", point))
            .absolute()
            .left(px(dot.at.0 - radius))
            .top(px(dot.at.1 - radius))
            .size(px(radius * 2.))
            .rounded_full()
            .bg(fill)
            .border_2()
            .border_color(border)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(tapped || last, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick(Picked::Junction(point), window, cx);
                    }))
            })
            .into_any_element()
    }

    /// The card picked: what it is, what passed in and out of it, and its
    /// properties, which can be changed while no run is going.
    fn render_properties(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let Some(((pipeline, position), element)) = self
            .selected
            .and_then(|selected| Some((selected, self.element(selected)?)))
        else {
            return cards::empty(
                IconName::SquareMousePointer,
                "Click a box in the graph to see and change its properties",
                look,
            );
        };
        let running = self.running();
        let heading = |text: &'static str| {
            div()
                .mt_1()
                .pt_2()
                .border_t_1()
                .border_color(palette.border)
                .text_size(look.font_size * 0.8)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(palette.ink)
                .child(text)
        };
        let data = |label: &'static str, point: Point| {
            let tapped = self.script.pipelines[point.pipeline].tapped[point.position];
            let summary = match (tapped, self.summaries.get(&point)) {
                (false, _) => "not watched".to_string(),
                (true, Some(summary)) => summary.clone(),
                (true, None) => "nothing yet".to_string(),
            };
            div()
                .id(point_id(label, point))
                .flex()
                .gap_2()
                .px_1()
                .rounded(px(4.))
                .when(tapped, |this| {
                    this.cursor_pointer()
                        .hover(|style| style.bg(palette.band))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pick(Picked::Junction(point), window, cx);
                        }))
                })
                .text_size(look.font_size * 0.86)
                .child(
                    div()
                        .w(look.font_size * 2.6)
                        .flex_none()
                        .text_color(palette.muted)
                        .child(label),
                )
                .child(div().text_color(palette.ink).child(summary))
        };
        let before = Point { pipeline, position };
        let after = Point {
            position: position + 1,
            ..before
        };
        let (data_in, data_out) = (data("In", before), data("Out", after));
        let field_view = |field: &Field| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .mono_text(look)
                        .child(Input::new(&field.input).small().disabled(running)),
                )
                .children(field.error.clone().map(|error| {
                    div()
                        .mono_text(look)
                        .text_size(look.font_size * DETAIL_SCALE)
                        .text_color(palette.danger)
                        .child(error)
                }))
        };
        let properties = element
            .properties
            .iter()
            .enumerate()
            .map(|(index, property)| {
                let field = self
                    .fields
                    .iter()
                    .find(|field| field.property == Some(index));
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .mono_text(look)
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(palette.muted)
                            .child(SharedString::from(property.name.clone())),
                    )
                    .child(match field {
                        Some(field) => field_view(field).into_any_element(),
                        None => div()
                            .mono_text(look)
                            .text_color(palette.ink)
                            .child(SharedString::from(property.value.clone()))
                            .into_any_element(),
                    })
            });
        let source = self.fields.iter().find(|field| field.property.is_none());
        let breakpoint = self.breakpoints.contains(&pipeline);
        let kind = match element.kind {
            Kind::Command => "command",
            Kind::Custom => "custom command",
            Kind::External => "program",
            Kind::Expression => "expression",
        };
        div()
            .id("script-properties")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(cards::kind_color(element.kind, look))
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(cards::kind_color(element.kind, look))
                            .child(kind),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .mono_text(look)
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.ink)
                            .child(SharedString::from(element.name.clone())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(palette.faint)
                            .child(SharedString::from(format!("line {}", element.line))),
                    ),
            )
            .when(element.changes, |this| {
                this.child(
                    div()
                        .text_color(palette.waiting)
                        .child("Changes things outside jake: it runs for real"),
                )
            })
            .child(heading("Data"))
            .child(data_in)
            .child(data_out)
            .when(!element.properties.is_empty(), |this| {
                this.child(heading("Properties")).children(properties)
            })
            .when_some(source, |this, source| {
                this.child(heading("Source")).child(field_view(source))
            })
            .child(
                div()
                    .text_size(look.font_size * 0.8)
                    .text_color(palette.faint)
                    .child(match running {
                        true => "Stop the run to change the script",
                        false => "Enter takes an edit in, and Save writes the file",
                    }),
            )
            .child(heading("Breakpoint"))
            .child(
                Checkbox::new("script-breakpoint")
                    .label("Pause when this pipeline starts (F9)")
                    .checked(breakpoint)
                    .on_change(cx.listener(move |this, _, _, cx| {
                        this.toggle_breakpoint(pipeline, cx);
                    })),
            )
            .into_any_element()
    }

    /// What the script showed, as it ran and once it ended.
    fn render_output(&self, look: &Look) -> AnyElement {
        let palette = &look.palette;
        if self.shown.is_empty() {
            let note = match self.status {
                Some(Status::Finished(_)) => "The script printed nothing and gave no result",
                Some(Status::Running | Status::Paused(_)) | None => {
                    "What the script prints, its errors and its result show here"
                }
            };
            return cards::empty(IconName::SquareTerminal, note, look);
        }
        div()
            .id("script-output")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.shown.iter().map(|shown| {
                match shown {
                    Shown::Text { text, error, .. } => div()
                        .mono_text(look)
                        .text_color(if *error { palette.danger } else { palette.ink })
                        .child(SharedString::from(text.clone()))
                        .into_any_element(),
                    Shown::Table(table) => table.clone().into_any_element(),
                }
            }))
            .into_any_element()
    }

    /// The graph, or why the script can't be drawn as one.
    fn render_graph(&mut self, look: &Look, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(problem) = &self.problem
            && self.script.items.is_empty()
        {
            return div()
                .id("script-problem")
                .size_full()
                .overflow_y_scroll()
                .p_3()
                .mono_text(look)
                .text_color(look.palette.danger)
                .child(problem.clone())
                .into_any_element();
        }
        let graph = self.graph(f32::from(look.font_size));
        self.render_canvas(&graph, look, window, cx)
    }

    /// What the Data pane says over its table.
    fn data_caption(&self) -> Option<SharedString> {
        let caption = match self.picked.as_ref()? {
            Picked::Variable(node) => node.to_string(),
            Picked::Junction(point) => {
                let element = self.script.element_at(*point)?;
                let side = match self.element((point.pipeline, point.position)) {
                    Some(_) => "What reached",
                    None => "What came out of",
                };
                format!("{side} {} (line {})", element.name, element.line)
            }
        };
        Some(caption.into())
    }

    /// The graph, laid out again only when the script or the font size
    /// changed.
    fn graph(&mut self, font_size: f32) -> Rc<Graph> {
        match &self.graph {
            Some((size, graph)) if *size == font_size => graph.clone(),
            _ => {
                let graph = Rc::new(script_graph::layout(&self.script, font_size));
                self.graph = Some((font_size, graph.clone()));
                graph
            }
        }
    }
}

/// Draws the wires: pipes and variables solid, calls and closures dashed,
/// and an arrow where each but a pipe ends. A variable's or a call's wire
/// is bright when `lit`, and faint otherwise.
fn paint_wires(
    edges: &[(script_graph::Edge, bool)],
    origin: gpui::Point<Pixels>,
    palette: &Palette,
    window: &mut Window,
) {
    let at = |(x, y): (f32, f32)| origin + point(px(x), px(y));
    for (edge, lit) in edges {
        let (strength, width) = if *lit { (1., 2.5) } else { (0.35, 1.5) };
        let (width, color, dashes): (f32, Hsla, &[Pixels]) = match edge.wire {
            Wire::Pipe => (2., palette.faint, &[]),
            Wire::Variable => (width, palette.success.opacity(strength), &[]),
            Wire::Call => (width, palette.accent.opacity(strength), &[px(6.), px(4.)]),
            Wire::Body => (1.5, palette.faint, &[px(3.), px(3.)]),
        };
        let [from, first, second, to] = edge.points;
        let mut path = PathBuilder::stroke(px(width)).dash_array(dashes);
        path.move_to(at(from));
        path.cubic_bezier_to(at(to), at(first), at(second));
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
        if edge.wire == Wire::Pipe {
            continue;
        }
        // An arrowhead, along the curve's last stretch.
        let (dx, dy) = (to.0 - second.0, to.1 - second.1);
        let length = (dx * dx + dy * dy).sqrt().max(f32::EPSILON);
        let (ux, uy) = (dx / length, dy / length);
        let base = (to.0 - ux * 8., to.1 - uy * 8.);
        let mut head = PathBuilder::fill();
        head.add_polygon(
            &[
                at(to),
                at((base.0 - uy * 4., base.1 + ux * 4.)),
                at((base.0 + uy * 4., base.1 - ux * 4.)),
            ],
            true,
        );
        if let Ok(head) = head.build() {
            window.paint_path(head, color);
        }
    }
}

/// A box at `rect` on the graph.
fn placed(rect: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

/// A frame round a body of the script.
fn render_frame(frame: &FrameBox, look: &Look) -> AnyElement {
    let palette = &look.palette;
    placed(frame.rect)
        .rounded(px(10.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface.opacity(0.35))
        .into_any_element()
}

/// A frame's title, in its top band. It is drawn over the wires, on a
/// ground of its own, so a wire crossing the frame passes under it.
fn render_title(frame: &FrameBox, look: &Look) -> AnyElement {
    let palette = &look.palette;
    let (rect, scale) = (frame.rect, cards::scale(look));
    div()
        .absolute()
        .left(px(rect.x + 10. * scale))
        .top(px(rect.y + 4. * scale))
        .max_w(px(rect.w - 20. * scale))
        .h(px((FRAME_TITLE - 8.) * scale))
        .px_1p5()
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(palette.surface)
        .truncate()
        .mono_text(look)
        .text_size(look.font_size * DETAIL_SCALE)
        .text_color(palette.muted)
        .child(SharedString::from(frame.title.clone()))
        .into_any_element()
}

/// A declaration, such as `use std/log`.
fn render_note(note: &Note, look: &Look) -> AnyElement {
    placed(note.rect)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(look.palette.border)
        .mono_text(look)
        .text_size(look.font_size * DETAIL_SCALE)
        .text_color(look.palette.muted)
        .child(SharedString::from(note.text.clone()))
        .into_any_element()
}

/// The id of a junction's dot, or of the card before it.
fn point_id(kind: &str, point: Point) -> ElementId {
    ElementId::from(SharedString::from(format!(
        "{kind}-{}-{}",
        point.pipeline, point.position
    )))
}

/// `nu`'s report, colors and all, as plain text.
fn plain(report: &str) -> SharedString {
    plain_text(&crate::ansi::parse(report.trim_end())).into()
}

/// The script a Prompt holds, as `run script.nu args`, `nu script.nu args`
/// or `script.nu args`, and the arguments after it: what the designer opens
/// to debug when it opens on such a Prompt.
///
/// # Arguments
///
/// * `text` - The Prompt's text.
/// * `cwd` - The directory a relative path is in.
///
/// # Returns
///
/// The script's path and the arguments, when the Prompt names a `.nu` file
/// that exists.
pub fn script_in(text: &str, cwd: &Path) -> Option<(PathBuf, String)> {
    let text = text.trim();
    let text = ["run ", "nu "]
        .iter()
        .find_map(|runner| text.strip_prefix(runner))
        .map_or(text, str::trim_start);
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let first = first.trim_matches(['"', '\'', '`']);
    if !first.ends_with(".nu") {
        return None;
    }
    let path = nu_path::expand_path_with(first, cwd, true);
    path.is_file().then(|| (path, rest.trim().to_string()))
}

impl Docked for ScriptDebugger {
    type Pane = Pane;

    const WINDOW: &'static str = "debugger";

    fn arrangement() -> PanelState {
        let key = docking::Pane::key;
        row([
            (
                column([
                    (pane(key(Pane::Graph)), 0.),
                    (
                        row([
                            (pane(key(Pane::Code)), 0.),
                            (tabs([key(Pane::Data), key(Pane::Output)]), 0.),
                        ]),
                        270.,
                    ),
                ]),
                0.,
            ),
            (
                column([
                    (pane(key(Pane::Properties)), 0.),
                    (pane(key(Pane::Variables)), 270.),
                ]),
                320.,
            ),
        ])
    }

    fn render_pane(
        &mut self,
        pane: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let look = cx.global::<Look>().clone();
        match pane {
            Pane::Graph => self.render_graph(&look, window, cx),
            Pane::Code => self.render_code(&look),
            Pane::Properties => self.render_properties(&look, cx),
            Pane::Variables => self.render_variables(&look, cx),
            Pane::Data => designer::render_data(
                self.preview.as_ref(),
                self.data_caption(),
                "Click a dot, a box or a variable to see its data",
                &look,
            ),
            Pane::Output => self.render_output(&look),
        }
    }
}

impl Render for ScriptDebugger {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.render_status(cx.global::<Look>());
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(self.docking.clone()))
            .child(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_naming_a_script_opens_it_with_its_arguments() {
        let directory =
            std::env::temp_dir().join(format!("jake-script-prompt-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("a directory");
        std::fs::write(directory.join("build.nu"), "def main [] {}").expect("writes");

        let with_run = script_in("run build.nu --release fast", &directory);
        let with_nu = script_in("nu build.nu --release fast", &directory);
        let bare = script_in("  './build.nu'  ", &directory);
        let missing = script_in("run other.nu", &directory);
        let pipeline = script_in("ls | where size > 1kb", &directory);
        std::fs::remove_dir_all(&directory).expect("cleans up");

        let path = directory.join("build.nu");
        assert_eq!(with_run, Some((path.clone(), "--release fast".into())));
        assert_eq!(with_nu, with_run);
        assert_eq!(bare, Some((path, String::new())));
        assert_eq!(missing, None);
        assert_eq!(pipeline, None);
    }
}
