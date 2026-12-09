//! The Pipeline Designer's script mode: a Nushell script's pipelines as rows
//! of boxes, each row indented under the `def`, `for` or `if` that holds it,
//! and a debugger that runs the script and waits at the junctions between
//! the boxes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::base::input::InputEvent;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::tooltip::Tooltip;
use gpui::component::{Disableable as _, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, ElementId, Entity, EventEmitter, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ListHorizontalSizingBehavior,
    ParentElement, Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Task, UniformListScrollHandle, Window, div, px, relative, uniform_list,
};
use nu_protocol::Value;

use super::designer::{self, Preview};
use super::table::TableView;
use super::{Look, MonoText as _};
use crate::engine::{Ending, EngineEvent, Snapshot};
use crate::model::{BlockId, Body, plain_text};
use crate::script::{self, Action, Controller, Element, Launch, Point, Row, Script, Status};
use crate::stages::{Output, summarize};

const ROW_HEIGHT: f32 = 48.;
const INDENT: f32 = 22.;
const BOX_MAX_WIDTH: f32 = 260.;
/// How often the view looks at a running script.
const POLL: Duration = Duration::from_millis(50);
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

/// A script, drawn, and its runs under the debugger.
pub struct ScriptDebugger {
    snapshot: Snapshot,
    path: PathBuf,
    source: String,
    script: Script,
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
    scroll: UniformListScrollHandle,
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
        let arguments = arguments.to_string();
        let arguments = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("arguments");
            state.set_value(arguments, window, cx);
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
            scroll: UniformListScrollHandle::new(),
            focus,
            _poll: Task::ready(()),
            _enter: enter,
        }
    }

    /// Runs the script from the start, as it is on disk now, ending a run
    /// still going. Breakpoints clear when the script changed.
    fn debug(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller.take() {
            controller.act(Action::Stop);
        }
        if let Ok(source) = std::fs::read_to_string(&self.path)
            && source != self.source
        {
            self.source = source;
            self.breakpoints.clear();
        }
        let arguments = self.arguments.read(cx).value().to_string();
        let run = match script::start(Launch {
            snapshot: &self.snapshot,
            path: &self.path,
            source: &self.source,
            arguments: &arguments,
        }) {
            Ok(run) => run,
            Err(error) => {
                self.problem = Some(plain(&error));
                self.script = Script::default();
                self.status = None;
                cx.notify();
                return;
            }
        };
        for pipeline in &self.breakpoints {
            run.controller.toggle_breakpoint(*pipeline);
        }
        self.script = run.script;
        self.problem = None;
        self.status = Some(Status::Running);
        self.summaries.clear();
        self.variables.clear();
        self.picked = None;
        self.preview = None;
        self.shown.clear();
        self.controller = Some(run.controller.clone());
        self._poll = Self::poll(run.controller, run.events, cx);
        cx.notify();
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
        if let Status::Paused(point) = status {
            if moved {
                self.picked = Some(Picked::Junction(point));
                if let Some(row) = self.row_of(point.pipeline) {
                    self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                }
            }
            self.show(cx);
        } else if moved {
            self.show(cx);
        }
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

    fn row_of(&self, pipeline: usize) -> Option<usize> {
        self.script
            .rows
            .iter()
            .position(|row| matches!(row, Row::Pipeline { pipeline: p, .. } if *p == pipeline))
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
    /// out and shift-F5 stops, as in most debuggers.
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

    fn render_rows(
        &self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let look = cx.global::<Look>().clone();
        range
            .filter_map(|index| {
                let row = self.script.rows.get(index)?;
                Some(self.render_row(index, row, &look, cx))
            })
            .collect()
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let base = div()
            .id(("script-row", index))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .whitespace_nowrap();
        match row {
            Row::Header { depth, text } => base
                .child(div().w(px(56.)).flex_none())
                .child(
                    div()
                        .pl(px(INDENT * *depth as f32))
                        .mono_text(look)
                        .text_color(palette.muted)
                        .child(SharedString::from(text.clone())),
                )
                .into_any_element(),
            Row::Pipeline {
                depth,
                label,
                pipeline,
            } => {
                let paused_here = matches!(self.status, Some(Status::Paused(point)) if point.pipeline == *pipeline);
                base.when(paused_here, |this| {
                    this.bg(palette.accent_soft.opacity(0.35))
                })
                .child(self.render_gutter(*pipeline, look, cx))
                .child(
                    div()
                        .pl(px(INDENT * *depth as f32))
                        .flex()
                        .items_center()
                        .children(label.as_ref().map(|label| {
                            div()
                                .mr_2()
                                .mono_text(look)
                                .text_color(palette.muted)
                                .child(SharedString::from(label.clone()))
                        }))
                        .children(self.render_pipeline(*pipeline, look, cx)),
                )
                .into_any_element()
            }
        }
    }

    /// The line the pipeline starts on, and its breakpoint.
    fn render_gutter(&self, pipeline: usize, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let line = self.script.pipelines[pipeline]
            .elements
            .first()
            .map(|element| element.line)
            .unwrap_or_default();
        let set = self.breakpoints.contains(&pipeline);
        div()
            .id(("script-gutter", pipeline))
            .w(px(56.))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .pr_2()
            .cursor_pointer()
            .tooltip(move |window, cx| {
                Tooltip::new(if set {
                    "Clear the breakpoint"
                } else {
                    "Wait here each time this pipeline starts"
                })
                .build(window, cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_breakpoint(pipeline, cx)))
            .child(
                div()
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.faint)
                    .child(SharedString::from(line.to_string())),
            )
            .child(
                div()
                    .size(px(10.))
                    .rounded_full()
                    .when(set, |this| this.bg(palette.danger))
                    .when(!set, |this| this.border_1().border_color(palette.border)),
            )
            .into_any_element()
    }

    /// The junctions and boxes of a pipeline, from left to right.
    fn render_pipeline(
        &self,
        pipeline: usize,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let elements = &self.script.pipelines[pipeline].elements;
        let tapped = &self.script.pipelines[pipeline].tapped;
        let mut parts = Vec::with_capacity(elements.len() * 4 + 1);
        for (position, tapped) in tapped.iter().enumerate() {
            let point = Point { pipeline, position };
            parts.push(self.render_junction(point, *tapped, look, cx));
            if let Some(element) = elements.get(position) {
                parts.push(connector(look));
                parts.push(self.render_box(point, element, look, cx));
                parts.push(connector(look));
            }
        }
        parts
    }

    fn render_junction(
        &self,
        point: Point,
        tapped: bool,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let paused = self.status == Some(Status::Paused(point));
        let picked = self.picked == Some(Picked::Junction(point));
        let summary = self.summaries.get(&point).cloned();
        let reached = summary.is_some();
        let tip: SharedString = match (tapped, summary) {
            (false, _) => "Not watched: a tap here would change what the script does".into(),
            (true, Some(summary)) => summary.into(),
            (true, None) => "Nothing has passed here yet".into(),
        };
        let size = if paused { 14. } else { 10. };
        div()
            .id(point_id("junction", point))
            .size(px(size))
            .flex_none()
            .rounded_full()
            .when(!tapped, |this| this.border_1().border_color(palette.border))
            .when(tapped && !reached, |this| {
                this.border_2().border_color(palette.faint)
            })
            .when(tapped && reached, |this| this.bg(palette.muted))
            .when(picked, |this| this.border_2().border_color(palette.ink))
            .when(paused, |this| this.bg(palette.accent))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(tapped, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick(Picked::Junction(point), cx);
                    }))
            })
            .into_any_element()
    }

    /// One element's box. Picking it picks the junction after it, where
    /// what it passed on is.
    fn render_box(
        &self,
        before: Point,
        element: &Element,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let after = Point {
            position: before.position + 1,
            ..before
        };
        let next = self.status == Some(Status::Paused(before));
        let border = match (next, element.changes) {
            (true, _) => palette.accent,
            (false, true) => palette.changed,
            (false, false) => palette.border,
        };
        let summary = self.summaries.get(&after).cloned().unwrap_or_default();
        let tip = SharedString::from(if element.changes {
            format!(
                "Line {}. It changes things outside jake, and runs for real",
                element.line
            )
        } else {
            format!("Line {}", element.line)
        });
        div()
            .id(point_id("box", after))
            .flex_none()
            .max_w(px(BOX_MAX_WIDTH))
            .flex()
            .flex_col()
            .px_2()
            .py_0p5()
            .rounded(px(6.))
            .border_1()
            .border_color(border)
            .bg(if next {
                palette.accent_soft
            } else {
                palette.surface
            })
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick(Picked::Junction(after), cx);
            }))
            .child(
                div()
                    .truncate()
                    .mono_text(look)
                    .text_size(look.font_size * 0.86)
                    .text_color(palette.ink)
                    .child(SharedString::from(element.label.clone())),
            )
            .child(
                div()
                    .h(look.font_size)
                    .truncate()
                    .text_size(look.font_size * 0.7)
                    .text_color(palette.faint)
                    .child(SharedString::from(summary)),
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
}

/// The id of a junction's dot, or of the box before it.
fn point_id(kind: &str, point: Point) -> ElementId {
    ElementId::from(SharedString::from(format!(
        "{kind}-{}-{}",
        point.pipeline, point.position
    )))
}

/// The short line between a junction and a box.
fn connector(look: &Look) -> AnyElement {
    div()
        .w(px(10.))
        .h(px(2.))
        .flex_none()
        .bg(look.palette.faint)
        .into_any_element()
}

/// `nu`'s report, colors and all, as plain text.
fn plain(report: &str) -> SharedString {
    plain_text(&crate::ansi::parse(report.trim_end())).into()
}

/// A pane below the diagram: a title over what scrolls.
fn pane(id: &'static str, title: &'static str, body: AnyElement, look: &Look) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(look.palette.border)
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let diagram = match &self.problem {
            Some(problem) if self.script.rows.is_empty() => div()
                .id("script-problem")
                .size_full()
                .overflow_y_scroll()
                .p_3()
                .mono_text(&look)
                .text_color(palette.danger)
                .child(problem.clone())
                .into_any_element(),
            _ => uniform_list(
                "script-rows",
                self.script.rows.len(),
                cx.processor(|this: &mut Self, range, _window, cx| this.render_rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .size_full()
            .py_2()
            .into_any_element(),
        };
        let data = designer::render_preview(
            self.preview.as_ref(),
            "Pick a junction or a box to see what passed it, or a variable",
            &look,
        );
        let variables = self.render_variables(&look, cx);
        let output = self.render_output(&look);
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(diagram))
            .child(
                div()
                    .h(relative(0.4))
                    .flex_none()
                    .flex()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(pane("script-data", "Data", data, &look))
                    .child(pane("script-variables", "Variables", variables, &look))
                    .child(pane("script-output", "Output", output, &look)),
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
