//! The Pipeline Designer's script mode: a Nushell script as a graph of
//! cards, each pipeline's from left to right, each body in a frame, with
//! wires from variables to what reads them and from calls to their `def`s;
//! an inspector for the card picked, whose arguments can be changed; and a
//! debugger that runs the script and waits at the junctions between cards.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::base::input::InputEvent;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui::component::tooltip::Tooltip;
use gpui::component::{Disableable as _, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, ElementId, Entity, EventEmitter, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement, PathBuilder, Pixels, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task,
    Window, canvas, div, point, px,
};
use nu_protocol::Value;

use super::designer::{self, Preview};
use super::script_graph::{
    self, CARD_HEIGHT, Card, DETAIL_SCALE, DOT_RADIUS, Dot, FRAME_TITLE, FrameBox, Graph,
    NAME_SCALE, Note, Pill, Rect, Wire,
};
use super::table::TableView;
use super::{Look, MonoText as _};
use crate::engine::{Ending, EngineEvent, Snapshot};
use crate::model::{BlockId, Body, plain_text};
use crate::script::{self, Action, Controller, Element, Kind, Point, Script, Status};
use crate::stages::{Output, summarize};

/// How often the view looks at a running script.
const POLL: Duration = Duration::from_millis(50);
/// How far past the canvas's edges the graph is still built, so that a
/// card's shadow at the edge doesn't pop in as it scrolls into view.
const VIEW_MARGIN: f32 = 16.;
/// The id the Data pane's table goes by.
const DATA_TABLE: BlockId = BlockId(u64::MAX - 1);

/// What the debugger asks of the designer it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebuggerEvent {
    /// Show the pipeline on the canvas again.
    Back,
    /// Ask for another script to debug.
    Open,
}

/// What the Data pane shows.
#[derive(Clone, Debug, PartialEq)]
enum Picked {
    /// What last passed a junction.
    Junction(Point),
    /// A variable's value where the script waits.
    Variable(String),
}

/// Something the script showed, in the Output pane.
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

/// One of the inspector's fields, which changes the script's text at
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
    picked: Option<Picked>,
    preview: Option<Preview>,
    shown: Vec<Shown>,
    /// The graph, and the font size it was laid out for.
    graph: Option<(f32, Rc<Graph>)>,
    /// The card in the inspector: its pipeline and element.
    selected: Option<(usize, usize)>,
    fields: Vec<Field>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _poll: Task<()>,
    _enter: Subscription,
}

impl EventEmitter<DebuggerEvent> for ScriptDebugger {}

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
        let enter = cx.subscribe(&arguments, |this: &mut Self, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.debug(cx);
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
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
            picked: None,
            preview: None,
            shown: Vec::new(),
            graph: None,
            selected: None,
            fields: Vec::new(),
            scroll: ScrollHandle::new(),
            focus,
            _poll: Task::ready(()),
            _enter: enter,
        }
    }

    /// Runs the script from the start, ending a run still going: as edited,
    /// or else as it is on disk now. Breakpoints clear when the file
    /// changed.
    fn debug(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller.take() {
            controller.act(Action::Stop);
        }
        if !self.edited
            && let Ok(source) = std::fs::read_to_string(&self.path)
            && source != self.source
        {
            self.source = source;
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
        self._poll = Self::poll(run.controller, run.events, cx);
        cx.notify();
    }

    fn set_script(&mut self, script: Script) {
        if script.pipelines.len() != self.script.pipelines.len() {
            self.breakpoints.clear();
        }
        let valid = |(pipeline, element): (usize, usize)| {
            script
                .pipelines
                .get(pipeline)
                .is_some_and(|pipeline| element < pipeline.elements.len())
        };
        self.selected = self.selected.filter(|selected| valid(*selected));
        self.fields.clear();
        self.script = script;
        self.graph = None;
    }

    /// Lets go of what the last run recorded.
    fn forget_run(&mut self) {
        self.status = None;
        self.controller = None;
        self.summaries.clear();
        self.variables.clear();
        self.picked = None;
        self.preview = None;
    }

    /// Looks at the run every [`POLL`] until it ends and everything it
    /// showed is in: one look for many taps, however fast they come.
    fn poll(
        controller: Arc<Controller>,
        events: async_channel::Receiver<EngineEvent>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let received: Vec<EngineEvent> =
                    std::iter::from_fn(|| events.try_recv().ok()).collect();
                let ended = events.is_closed() && events.is_empty();
                let changed = controller.take_changed();
                if !received.is_empty() || changed {
                    let updated = this.update(cx, |this, cx| {
                        for event in received {
                            this.on_event(event, cx);
                        }
                        if changed {
                            this.refresh(&controller, cx);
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
    fn refresh(&mut self, controller: &Controller, cx: &mut Context<Self>) {
        let status = controller.status();
        let moved = self.status != Some(status);
        self.status = Some(status);
        self.summaries = controller.summaries();
        self.variables = controller.variables();
        if moved && let Status::Paused(point) = status {
            self.picked = Some(Picked::Junction(point));
            self.reveal(point);
        }
        if moved || self.paused() {
            self.show(cx);
        }
    }

    /// Scrolls the graph to junction `point`, unless it is in view.
    fn reveal(&self, junction: Point) {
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

    fn pick(&mut self, picked: Picked, cx: &mut Context<Self>) {
        self.picked = Some(picked);
        self.show(cx);
        cx.notify();
    }

    fn element(&self, (pipeline, element): (usize, usize)) -> Option<&Element> {
        self.script.pipelines.get(pipeline)?.elements.get(element)
    }

    /// Puts a card in the inspector, with a field for each property that
    /// can be changed and one for its whole text, when each is on one line.
    fn select(&mut self, selected: (usize, usize), window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(selected);
        self.fields.clear();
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
                self.source = source;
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

    /// Writes the edited script to its file.
    fn save(&mut self, cx: &mut Context<Self>) {
        match std::fs::write(&self.path, &self.source) {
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
    fn show(&mut self, cx: &mut Context<Self>) {
        let output = match &self.picked {
            Some(Picked::Junction(point)) => self
                .controller
                .as_ref()
                .and_then(|controller| controller.recording(*point))
                .map(|recording| recording.output),
            Some(Picked::Variable(name)) => self
                .variables
                .iter()
                .find(|(variable, _)| variable == name)
                .map(|(_, value)| Output {
                    value: Arc::new(value.clone()),
                    truncated: false,
                    metadata: None,
                    effects: Arc::default(),
                }),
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
    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let shift = event.keystroke.modifiers.shift;
        let action = match (event.keystroke.key.as_str(), shift) {
            ("f5", false) if self.paused() => Action::Continue,
            ("f5", false) => {
                if !self.running() {
                    self.debug(cx);
                }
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

    fn status_text(&self) -> String {
        match self.status {
            None if self.edited => "Edited: Debug runs it as edited, Save writes it".into(),
            None => "Debug runs the script for real, on a copy of the Session".into(),
            Some(Status::Running) => "Running".into(),
            Some(Status::Paused(point)) => {
                let elements = &self.script.pipelines[point.pipeline].elements;
                match elements.get(point.position) {
                    Some(next) => format!("Paused before {} (line {})", next.label, next.line),
                    None => {
                        let last = &elements[point.position - 1];
                        format!("Paused after {} (line {})", last.label, last.line)
                    }
                }
            }
            Some(Status::Finished(Ending::Done)) => "Finished".into(),
            Some(Status::Finished(Ending::Failed)) => "Failed: see Output".into(),
            Some(Status::Finished(Ending::Stopped)) => "Stopped".into(),
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        let palette = &look.palette;
        let (paused, running) = (self.paused(), self.running());
        let step = |id: &'static str, label: &'static str, tip: &'static str, action: Action| {
            Button::new(id)
                .small()
                .label(label)
                .tooltip(tip)
                .disabled(!paused)
                .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
        };
        let name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let status = self.problem.clone().map_or_else(
            || SharedString::from(self.status_text()),
            |problem| SharedString::from(problem.lines().next().unwrap_or_default().to_string()),
        );
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(palette.border)
            .child(
                Button::new("script-back")
                    .ghost()
                    .small()
                    .label("Pipeline")
                    .tooltip("Back to the pipeline on the canvas")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DebuggerEvent::Back))),
            )
            .child(
                Button::new("script-open")
                    .ghost()
                    .small()
                    .label("Open Script...")
                    .tooltip("Debug another script")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DebuggerEvent::Open))),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(SharedString::from(name)),
            )
            .when(self.edited, |this| {
                this.child(div().text_color(palette.changed).child("edited"))
            })
            .when(self.script.has_main, |this| {
                this.child(
                    div()
                        .mono_text(look)
                        .text_color(palette.muted)
                        .child("main"),
                )
                .child(
                    div()
                        .w(px(180.))
                        .mono_text(look)
                        .child(Input::new(&self.arguments).small()),
                )
            })
            .child(
                Button::new("script-debug")
                    .primary()
                    .small()
                    .label(if running { "Restart" } else { "Debug" })
                    .tooltip("Run the script for real, waiting at its first junction (F5)")
                    .on_click(cx.listener(|this, _, _, cx| this.debug(cx))),
            )
            .child(step(
                "script-step",
                "Step",
                "Wait at the next junction, inside a closure or command too (F11)",
                Action::Step,
            ))
            .child(step(
                "script-over",
                "Step Over",
                "Run the next box whole, closures and commands it calls included (F10)",
                Action::StepOver,
            ))
            .child(step(
                "script-out",
                "Step Out",
                "Run to the end of the closure or command this is in (shift-F11)",
                Action::StepOut,
            ))
            .child(step(
                "script-continue",
                "Continue",
                "Run to the next breakpoint (F5)",
                Action::Continue,
            ))
            .child(
                Button::new("script-stop")
                    .small()
                    .label("Stop")
                    .tooltip("End the run (shift-F5)")
                    .disabled(!running)
                    .on_click(cx.listener(|this, _, _, cx| this.act(Action::Stop, cx))),
            )
            .child(
                Button::new("script-save")
                    .small()
                    .label("Save")
                    .tooltip("Write the edited script to its file")
                    .disabled(!self.edited)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .truncate()
                    .text_color(if self.problem.is_some() {
                        palette.danger
                    } else {
                        palette.muted
                    })
                    .child(status),
            )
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
        let colors = WireColors {
            pipe: palette.faint,
            variable: palette.success,
            call: palette.accent,
        };
        let wires = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint_wires(&edges, bounds.origin, colors, window),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .id("script-canvas")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .relative()
                    .w(px(graph.width))
                    .h(px(graph.height))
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
        let next = self.status == Some(Status::Paused(before));
        let selected = self.selected == Some(selection);
        let border = if next {
            palette.accent
        } else if selected {
            palette.ink
        } else if element.changes {
            palette.changed
        } else {
            palette.border
        };
        let summary = self.summaries.get(&after).cloned().unwrap_or_default();
        let tip = SharedString::from(match element.changes {
            true => format!(
                "{} (line {}). It changes things outside jake",
                element.label, element.line
            ),
            false => format!("{} (line {})", element.label, element.line),
        });
        let rect = card.rect;
        div()
            .id(point_id("card", after))
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w))
            .h(px(CARD_HEIGHT))
            .flex()
            .rounded(px(8.))
            .border_1()
            .when(selected || next, |this| this.border_2())
            .border_color(border)
            .bg(palette.surface)
            .shadow_sm()
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(selection, window, cx);
                this.pick(Picked::Junction(after), cx);
            }))
            .child(
                div()
                    .w(px(4.))
                    .h_full()
                    .flex_none()
                    .rounded_l(px(7.))
                    .bg(kind_color(element.kind, look)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .truncate()
                            .mono_text(look)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(look.font_size * NAME_SCALE)
                            .text_color(if next { palette.accent } else { palette.ink })
                            .child(SharedString::from(element.name.clone())),
                    )
                    .child(
                        div()
                            .truncate()
                            .mono_text(look)
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(palette.muted)
                            .child(SharedString::from(element.detail.clone())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(palette.accent)
                            .child(SharedString::from(summary)),
                    ),
            )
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
        let rect = pill.rect;
        let picked = match pill.value {
            Some(point) => Picked::Junction(point),
            None => Picked::Variable(pill.binding.name.clone()),
        };
        let chosen = self.picked.as_ref() == Some(&picked);
        let tip = SharedString::from(pill.binding.text.clone());
        div()
            .id(("script-pill", index))
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w))
            .h(px(rect.h))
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
            .on_click(cx.listener(move |this, _, _, cx| this.pick(picked.clone(), cx)))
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
        let picked = self.picked == Some(Picked::Junction(point));
        let breakpoint = self.breakpoints.contains(&point.pipeline)
            && pipeline.tapped.iter().position(|tapped| *tapped) == Some(point.position);
        let summary = self.summaries.get(&point).cloned();
        let reached = summary.is_some();
        let tip: SharedString = match (tapped, summary) {
            (false, _) => "Not watched: a tap here would change what the script does".into(),
            (true, Some(summary)) => summary.into(),
            (true, None) => "Nothing has passed here yet".into(),
        };
        let radius = if paused { DOT_RADIUS + 3. } else { DOT_RADIUS };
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
            .when(tapped, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick(Picked::Junction(point), cx);
                    }))
            })
            .into_any_element()
    }

    /// The card picked: what it is, what passed in and out of it, and its
    /// properties, which can be changed while no run is going.
    fn render_inspector(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let Some(((pipeline, position), element)) = self
            .selected
            .and_then(|selected| Some((selected, self.element(selected)?)))
        else {
            return div()
                .p_3()
                .text_color(palette.faint)
                .child("Pick a box to see its properties, or a dot to see the data that passed it")
                .into_any_element();
        };
        let running = self.running();
        let heading = |text: &'static str| {
            div()
                .pt_2()
                .text_size(look.font_size * 0.8)
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(palette.muted)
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
                        .hover(|style| style.bg(palette.accent_soft))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pick(Picked::Junction(point), cx);
                        }))
                })
                .child(div().w(px(36.)).text_color(palette.muted).child(label))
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
            .id("script-inspector")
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
                            .px_1p5()
                            .rounded(px(4.))
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(palette.canvas)
                            .bg(kind_color(element.kind, look))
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
                            .text_size(look.font_size * DETAIL_SCALE)
                            .text_color(palette.faint)
                            .child(SharedString::from(format!("line {}", element.line))),
                    ),
            )
            .when(element.changes, |this| {
                this.child(
                    div()
                        .text_color(palette.changed)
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
            .child(div().pt_2().text_color(palette.faint).child(if running {
                "Stop the run to change the script"
            } else {
                "Enter takes an edit in; Save writes the file"
            }))
            .child(
                Button::new("script-breakpoint")
                    .small()
                    .label(if breakpoint {
                        "Clear the breakpoint (F9)"
                    } else {
                        "Pause each time this pipeline starts (F9)"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_breakpoint(pipeline, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_variables(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        if self.variables.is_empty() {
            return div()
                .text_color(palette.faint)
                .child("The script's variables show here while it waits")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .children(
                self.variables
                    .iter()
                    .enumerate()
                    .map(|(index, (name, value))| {
                        let picked = self.picked == Some(Picked::Variable(name.clone()));
                        let pick = Picked::Variable(name.clone());
                        div()
                            .id(("script-variable", index))
                            .flex()
                            .gap_2()
                            .px_1()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(picked, |this| this.bg(palette.accent_soft))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.pick(pick.clone(), cx)),
                            )
                            .child(
                                div()
                                    .mono_text(look)
                                    .text_color(palette.ink)
                                    .child(SharedString::from(format!("${name}"))),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(palette.muted)
                                    .child(SharedString::from(summarize(value, false))),
                            )
                    }),
            )
            .into_any_element()
    }

    fn render_output(&self, look: &Look) -> AnyElement {
        let palette = &look.palette;
        if self.shown.is_empty() {
            return div()
                .text_color(palette.faint)
                .child("What the script prints, its errors and its result")
                .into_any_element();
        }
        div()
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

/// The colors of the wires.
#[derive(Clone, Copy)]
struct WireColors {
    pipe: Hsla,
    variable: Hsla,
    call: Hsla,
}

/// Draws the wires: pipes and variables solid, calls and closures dashed,
/// and an arrow where each but a pipe ends. A variable's or a call's wire
/// is bright when `lit`, and faint otherwise.
fn paint_wires(
    edges: &[(script_graph::Edge, bool)],
    origin: gpui::Point<Pixels>,
    colors: WireColors,
    window: &mut Window,
) {
    let at = |(x, y): (f32, f32)| origin + point(px(x), px(y));
    for (edge, lit) in edges {
        let (strength, width) = if *lit { (1., 2.5) } else { (0.35, 1.5) };
        let (width, color, dashes): (f32, Hsla, &[Pixels]) = match edge.wire {
            Wire::Pipe => (2., colors.pipe, &[]),
            Wire::Variable => (width, colors.variable.opacity(strength), &[]),
            Wire::Call => (width, colors.call.opacity(strength), &[px(6.), px(4.)]),
            Wire::Body => (1.5, colors.pipe, &[px(3.), px(3.)]),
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

/// A frame round a body of the script.
fn render_frame(frame: &FrameBox, look: &Look) -> AnyElement {
    let palette = &look.palette;
    let rect = frame.rect;
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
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
    let rect = frame.rect;
    div()
        .absolute()
        .left(px(rect.x + 10.))
        .top(px(rect.y + 4.))
        .max_w(px(rect.w - 20.))
        .h(px(FRAME_TITLE - 8.))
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
    let rect = note.rect;
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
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

/// The color of a card's stripe, by what it runs.
fn kind_color(kind: Kind, look: &Look) -> Hsla {
    let palette = &look.palette;
    match kind {
        Kind::Command => palette.accent,
        Kind::Custom => palette.success,
        Kind::External => palette.changed,
        Kind::Expression => palette.faint,
    }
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

/// A pane below the graph: a title over what scrolls.
fn pane(id: &'static str, title: &'static str, body: AnyElement, look: &Look) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_1()
                .text_size(look.font_size * 0.8)
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(look.palette.muted)
                .child(title),
        )
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .pb_2()
                .child(body),
        )
        .into_any_element()
}

/// The script a Prompt holds, as `nu script.nu args` or `script.nu args`,
/// and the arguments after it: what the designer opens to debug when it
/// opens on such a Prompt.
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
    let text = text.strip_prefix("nu ").map_or(text, str::trim_start);
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let first = first.trim_matches(['"', '\'', '`']);
    if !first.ends_with(".nu") {
        return None;
    }
    let path = nu_path::expand_path_with(first, cwd, true);
    path.is_file().then(|| (path, rest.trim().to_string()))
}

impl Render for ScriptDebugger {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let graph = self.graph(f32::from(look.font_size));
        let diagram = match &self.problem {
            Some(problem) if self.script.items.is_empty() => div()
                .id("script-problem")
                .size_full()
                .overflow_y_scroll()
                .p_3()
                .mono_text(&look)
                .text_color(palette.danger)
                .child(problem.clone())
                .into_any_element(),
            _ => self.render_canvas(&graph, &look, window, cx),
        };
        let inspector = self.render_inspector(&look, cx);
        let data = designer::render_preview(
            self.preview.as_ref(),
            "Pick a dot, a box or a variable to see the data that passed it",
            &look,
        );
        let variables = self.render_variables(&look, cx);
        let output = self.render_output(&look);
        let top = h_resizable("script-debugger-top")
            .child(resizable_panel().child(diagram))
            .child(
                resizable_panel()
                    .size(px(340.))
                    .size_range(px(220.)..px(720.))
                    .fixed()
                    .child(
                        div()
                            .size_full()
                            .border_l_1()
                            .border_color(palette.border)
                            .child(inspector),
                    ),
            );
        let panes = h_resizable("script-debugger-panes")
            .child(pane("script-data", "Data", data, &look))
            .child(pane("script-variables", "Variables", variables, &look))
            .child(pane("script-output", "Output", output, &look));
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    v_resizable("script-debugger-split")
                        .child(resizable_panel().size(px(520.)).child(top))
                        .child(
                            resizable_panel()
                                .size(px(220.))
                                .size_range(px(80.)..px(2000.))
                                .child(
                                    div()
                                        .size_full()
                                        .border_t_1()
                                        .border_color(palette.border)
                                        .child(panes),
                                ),
                        ),
                ),
            )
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

        let with_nu = script_in("nu build.nu --release fast", &directory);
        let bare = script_in("  './build.nu'  ", &directory);
        let missing = script_in("nu other.nu", &directory);
        let pipeline = script_in("ls | where size > 1kb", &directory);
        std::fs::remove_dir_all(&directory).expect("cleans up");

        let path = directory.join("build.nu");
        assert_eq!(with_nu, Some((path.clone(), "--release fast".into())));
        assert_eq!(bare, Some((path, String::new())));
        assert_eq!(missing, None);
        assert_eq!(pipeline, None);
    }
}
