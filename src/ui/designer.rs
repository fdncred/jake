//! The Pipeline Designer: a pipeline's Stages as boxes on a canvas, joined
//! in order from left to right. Boxes can be dragged, added from a palette
//! by a click or a drag, edited and removed. Run steps a Probe through
//! them, a dot carrying the data along each line, and the line out of each
//! box says what it passed on. Open Script switches to a whole script,
//! drawn and debugged by the script debugger.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::assets::IconName;
use gpui::base::input::InputEvent;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui::component::{Icon, Sizable as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, PathBuilder, PathPromptOptions, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Task, Window, canvas, div, point, px,
};

use super::script_debugger::{DebuggerEvent, ScriptDebugger, script_in};
use super::table::TableView;
use super::{Look, MonoText as _};
use crate::engine::Snapshot;
use crate::model::{BlockId, Body};
use crate::stages::{self, Output, Pipeline, Probe, StageError};

const NODE_WIDTH: f32 = 200.;
const NODE_HEIGHT: f32 = 64.;
/// Room between boxes laid out in a row, where the line's label sits.
const GAP: f32 = 76.;
const MARGIN: f32 = 24.;
const CANVAS_HEIGHT: f32 = 230.;
/// The least time each Stage shows its data moving, so the flow can be
/// followed even when a Stage takes no time.
const PACE: Duration = Duration::from_millis(450);
/// How long the dot takes along a line.
const TRIP: Duration = Duration::from_millis(700);

/// Commands the palette offers, with the text a new box starts with.
const PALETTE: &[(&str, &str)] = &[
    ("ls", "ls"),
    ("open", "open "),
    ("where", "where "),
    ("select", "select "),
    ("reject", "reject "),
    ("get", "get "),
    ("sort-by", "sort-by "),
    ("first", "first 10"),
    ("last", "last 10"),
    ("uniq", "uniq"),
    ("group-by", "group-by "),
    ("each", "each {|row| $row }"),
    ("update", "update "),
    ("insert", "insert "),
    ("rename", "rename "),
    ("flatten", "flatten"),
    ("length", "length"),
    ("math sum", "math sum"),
    ("histogram", "histogram "),
    ("to json", "to json"),
];

/// What the designer tells whoever opened it.
#[derive(Clone, Debug)]
pub enum DesignerEvent {
    /// Put this pipeline in the Prompt Editor.
    Apply(String),
}

/// What is known of one box's Stage.
#[derive(Clone, Debug)]
enum NodeState {
    /// Not run since the pipeline last changed.
    Idle,
    /// Running, since then.
    Running(Instant),
    /// What it passed on.
    Passed(Output),
    /// Why it failed.
    Failed(SharedString),
    /// Why it waits to be run on purpose.
    Held(SharedString),
}

/// One Stage on the canvas.
#[derive(Clone, Debug)]
struct Node {
    text: String,
    /// Its top left corner on the canvas.
    at: Point<Pixels>,
    state: NodeState,
}

/// A box being dragged, and where in it the pointer took hold.
struct Grab {
    node: usize,
    offset: Point<Pixels>,
}

/// A palette command being dragged onto the canvas.
#[derive(Clone)]
struct PaletteDrag {
    label: &'static str,
    template: &'static str,
}

impl Render for PaletteDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        div()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_color(look.palette.accent)
            .bg(look.palette.surface)
            .mono_text(look)
            .text_color(look.palette.ink)
            .child(self.label)
    }
}

/// What a box or junction picked shows: a table, or text.
pub(super) enum Preview {
    Table(Entity<TableView>),
    Text(SharedString),
}

/// Formats `output` off the UI thread, then hands its preview to `put`.
///
/// # Arguments
///
/// * `snapshot` - The Session, for its config and colors.
/// * `output` - What to show.
/// * `id` - The id the preview's table goes by.
/// * `cx` - The view showing it.
/// * `put` - Takes the preview, unless the view was closed by then.
pub(super) fn preview<V: 'static>(
    snapshot: &Snapshot,
    output: Output,
    id: BlockId,
    cx: &mut Context<V>,
    put: impl FnOnce(&mut V, Preview, &mut Context<V>) + 'static,
) {
    let snapshot = snapshot.clone();
    let session = snapshot.clone();
    let shown = cx.background_spawn(async move {
        // The Stage after it still gets the custom value itself; one that
        // can't convert shows as `table` would leave it, as its name.
        let value = match crate::format::base_value(&output.value) {
            Ok(Some(base)) => Arc::new(base),
            Ok(None) | Err(_) => output.value,
        };
        let body = crate::format::Formatter::new(
            &snapshot.engine_state,
            &snapshot.stack,
            output.metadata.as_deref(),
        )
        .body(&value);
        (body, value)
    });
    cx.spawn(async move |this, cx| {
        let (body, value) = shown.await;
        let _ = this.update(cx, |this, cx| {
            let abbreviated = cx.global::<Look>().abbreviated_rows;
            let preview = match body {
                Some(Body::Table(table)) => {
                    let view = cx.new(|_| {
                        TableView::new(id, table, Some(value), abbreviated)
                            .with_snapshot(Some(session))
                    });
                    view.update(cx, |view, cx| view.apply_nesting(None, cx));
                    Preview::Table(view)
                }
                Some(Body::Text(lines) | Body::Markdown(lines) | Body::Error(lines)) => {
                    Preview::Text(crate::model::plain_text(&lines).into())
                }
                Some(Body::Note(note)) => Preview::Text(note),
                Some(Body::Terminal(_)) | None => Preview::Text("(nothing)".into()),
            };
            put(this, preview, cx);
            cx.notify();
        });
    })
    .detach();
}

/// Draws `preview`, or `empty` in faint text when there is none.
pub(super) fn render_preview(preview: Option<&Preview>, empty: &str, look: &Look) -> AnyElement {
    match preview {
        Some(Preview::Table(table)) => table.clone().into_any_element(),
        Some(Preview::Text(text)) => div()
            .mono_text(look)
            .text_color(look.palette.ink)
            .child(text.clone())
            .into_any_element(),
        None => div()
            .text_color(look.palette.faint)
            .child(SharedString::from(empty.to_string()))
            .into_any_element(),
    }
}

/// A pipeline as boxes on a canvas, run on a copy of the Session.
pub struct DesignerView {
    snapshot: Snapshot,
    /// The statements before the pipeline, such as `let x = 1;`, kept as
    /// they are.
    prelude: String,
    nodes: Vec<Node>,
    selected: Option<usize>,
    input: Entity<InputState>,
    grab: Option<Grab>,
    /// Where the canvas's top left corner was last drawn in the window,
    /// scrolling included, to turn the pointer's place into the canvas's.
    origin: Rc<Cell<Point<Pixels>>>,
    /// Whether Stages that change things outside jake run with those
    /// changes only recorded, as in an Effect Probe.
    record: bool,
    /// The Probe, kept when it stops at a held Stage, to go on from there.
    probe: Option<(Arc<Pipeline>, Probe)>,
    cancel: Arc<AtomicBool>,
    running: Option<Task<()>>,
    preview: Option<Preview>,
    /// Why the pipeline can't run, when it can't.
    problem: Option<SharedString>,
    /// Takes the keys, such as cmd-w, when the editor doesn't.
    focus: FocusHandle,
    /// The script being debugged, shown instead of the canvas.
    script: Option<(Entity<ScriptDebugger>, Subscription)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DesignerEvent> for DesignerView {}

impl Drop for DesignerView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl DesignerView {
    /// A designer for `source`, its last pipeline's Stages laid out in a
    /// row, or for the script it names, as `nu build.nu`, to debug.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session the pipeline runs in.
    /// * `source` - The pipeline, or nothing to start with an empty canvas.
    /// * `record` - Whether Stages that change things outside jake run
    ///   anyway, recording what they would change.
    /// * `window` - The designer's window.
    /// * `cx` - The view's context.
    pub fn new(
        snapshot: Snapshot,
        source: &str,
        record: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Pick a Stage to edit it"));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit(window, cx);
            }
        });
        let (prelude, texts) = match stages::stages_of(&snapshot.engine_state, source) {
            Some(pipeline) => (
                pipeline.prelude_text().to_string(),
                (0..pipeline.stages.len())
                    .map(|index| pipeline.stage_text(index).to_string())
                    .collect(),
            ),
            None if source.trim().is_empty() => (String::new(), Vec::new()),
            None => (String::new(), vec![source.trim().to_string()]),
        };
        let mut designer = Self {
            snapshot,
            prelude,
            nodes: Vec::new(),
            selected: None,
            input,
            grab: None,
            origin: Rc::default(),
            record,
            probe: None,
            cancel: Arc::new(AtomicBool::new(false)),
            running: None,
            preview: None,
            problem: None,
            focus: cx.focus_handle(),
            script: None,
            _subscriptions: vec![subscription],
        };
        window.focus(&designer.focus, cx);
        let cwd = designer
            .snapshot
            .engine_state
            .cwd(Some(&designer.snapshot.stack))
            .ok();
        if let Some((path, arguments)) = cwd.and_then(|cwd| script_in(source, cwd.as_std_path())) {
            designer.load_script(path, &arguments, window, cx);
            return designer;
        }
        designer.nodes = texts
            .into_iter()
            .enumerate()
            .map(|(index, text)| Node {
                text,
                at: row_place(index),
                state: NodeState::Idle,
            })
            .collect();
        designer
    }

    /// Asks for a script, then shows it to debug.
    fn open_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Debug".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.load_script(path, "", window, cx)
                });
            }
        })
        .detach();
    }

    /// Shows the script at `path`, to debug with `arguments` for its `main`.
    fn load_script(
        &mut self,
        path: PathBuf,
        arguments: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(err) => {
                self.problem = Some(format!("Could not read {}: {err}", path.display()).into());
                cx.notify();
                return;
            }
        };
        let snapshot = self.snapshot.clone();
        let debugger =
            cx.new(|cx| ScriptDebugger::new(snapshot, (path, source), arguments, window, cx));
        let subscription =
            cx.subscribe_in(
                &debugger,
                window,
                |this, _, event, window, cx| match event {
                    DebuggerEvent::Back => {
                        this.script = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                    DebuggerEvent::Open => this.open_script(window, cx),
                },
            );
        self.script = Some((debugger, subscription));
        cx.notify();
    }

    /// The whole source the boxes make, in order.
    fn source(&self) -> String {
        let pipeline: Vec<&str> = self.nodes.iter().map(|node| node.text.trim()).collect();
        format!("{}{}", self.prelude, pipeline.join(" | "))
    }

    /// Forgets what ran, since the pipeline changed.
    fn reset(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = None;
        self.probe = None;
        self.preview = None;
        self.problem = None;
        for node in &mut self.nodes {
            node.state = NodeState::Idle;
        }
    }

    /// Adds a box from the palette: where it was dropped, or after the last
    /// box, and picks it for editing.
    fn add(
        &mut self,
        template: &str,
        dropped: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit(window, cx);
        let at = dropped.unwrap_or_else(|| {
            self.nodes.last().map_or_else(
                || row_place(0),
                |last| point(last.at.x + px(NODE_WIDTH + GAP), last.at.y),
            )
        });
        self.nodes.push(Node {
            text: template.to_string(),
            at,
            state: NodeState::Idle,
        });
        let added = self.nodes.len() - 1;
        let added = self.reorder(Some(added));
        self.reset();
        self.pick(added, window, cx);
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Removes the picked box. Pressing its close button picked it, after
    /// [`Self::settle`] took in any edit that moved it.
    fn remove_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            self.remove(index, window, cx);
        }
    }

    fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.nodes.len() {
            self.nodes.remove(index);
        }
        self.selected = None;
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.reset();
        cx.notify();
    }

    /// Takes the editor's text into the box being edited before a click acts
    /// on another, and says where box `index` is afterwards: the edit can
    /// split its box into several, or take it away when emptied, and `None`
    /// means box `index` was the one taken away.
    fn settle(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let edited = self.selected;
        let before = self.nodes.len();
        self.commit(window, cx);
        shifted(index, edited, before, self.nodes.len())
    }

    /// Picks a box: its text goes in the editor, and what it passed on, if
    /// it ran, shows below.
    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.nodes.get(index) else {
            return;
        };
        let text = node.text.clone();
        self.selected = Some(index);
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        self.show(index, cx);
        cx.notify();
    }

    /// Takes the editor's text into the picked box. Text with pipes in it
    /// becomes a box for each Stage.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected.filter(|index| *index < self.nodes.len()) else {
            return;
        };
        let typed = self.input.read(cx).value().trim().to_string();
        if typed == self.nodes[index].text.trim() {
            return;
        }
        if typed.is_empty() {
            self.remove(index, window, cx);
            return;
        }
        let pieces: Vec<String> = stages::stages_of(
            &self.snapshot.engine_state,
            &format!("{}{typed}", self.prelude),
        )
        .filter(|pipeline| pipeline.prelude_text() == self.prelude)
        .map(|pipeline| {
            (0..pipeline.stages.len())
                .map(|stage| pipeline.stage_text(stage).to_string())
                .collect()
        })
        .unwrap_or_else(|| vec![typed]);
        let at = self.nodes[index].at;
        let replacing: Vec<Node> = pieces
            .into_iter()
            .enumerate()
            .map(|(offset, text)| Node {
                text,
                at: point(at.x + px((NODE_WIDTH + GAP) * offset as f32), at.y),
                state: NodeState::Idle,
            })
            .collect();
        let after = replacing.len() - 1;
        self.nodes.splice(index..=index, replacing);
        // The boxes after it move over to make room.
        for node in &mut self.nodes[index + after + 1..] {
            node.at.x += px((NODE_WIDTH + GAP) * after as f32);
        }
        self.reset();
        self.pick(index, window, cx);
    }

    /// Puts the boxes in order from left to right, which is the pipeline's
    /// order.
    ///
    /// # Returns
    ///
    /// Where box `following` is now.
    fn reorder(&mut self, following: Option<usize>) -> usize {
        let order = left_to_right(self.nodes.iter().map(|node| node.at.x));
        let moved = following.and_then(|old| order.iter().position(|index| *index == old));
        let selected = self
            .selected
            .and_then(|old| order.iter().position(|index| *index == old));
        let changed = order.iter().enumerate().any(|(new, old)| new != *old);
        if changed {
            self.nodes = order
                .iter()
                .map(|index| self.nodes[*index].clone())
                .collect();
            self.selected = selected;
        }
        moved.unwrap_or_default()
    }

    /// Runs the Stages from the first, one at a time, stopping at one that
    /// waits to be run on purpose.
    fn run(&mut self, cx: &mut Context<Self>) {
        self.reset();
        let source = self.source();
        let pipeline = stages::stages_of(&self.snapshot.engine_state, &source)
            .filter(|pipeline| pipeline.stages.len() == self.nodes.len());
        let Some(pipeline) = pipeline.map(Arc::new) else {
            self.problem = Some(match self.nodes.is_empty() {
                true => "Add a command from the palette first".into(),
                false => "The pipeline doesn't parse; pick a box to fix it".into(),
            });
            cx.notify();
            return;
        };
        let probe = Probe::new(
            &self.snapshot,
            pipeline.clone(),
            self.cancel.clone(),
            self.record,
        );
        self.step_through(pipeline, probe, false, cx);
    }

    /// Runs on from the Stage that waits, and every one after it.
    fn run_held(&mut self, cx: &mut Context<Self>) {
        if let Some((pipeline, mut probe)) = self.probe.take() {
            probe.stop_recording();
            self.step_through(pipeline, probe, true, cx);
        }
    }

    fn step_through(
        &mut self,
        pipeline: Arc<Pipeline>,
        mut probe: Probe,
        run_held: bool,
        cx: &mut Context<Self>,
    ) {
        let record = self.record && !run_held;
        self.running = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = probe.next();
                let Some(stage) = pipeline.stages.get(next) else {
                    break;
                };
                let runs = run_held || if record { stage.recordable } else { stage.safe };
                if !runs {
                    let hold = if record {
                        pipeline.record_hold.as_ref()
                    } else {
                        pipeline.hold.as_ref()
                    };
                    let reason: SharedString = hold
                        .map_or_else(|| "waits to run".to_string(), |hold| hold.reason())
                        .into();
                    let _ = this.update(cx, |this, cx| {
                        if let Some(node) = this.nodes.get_mut(next) {
                            node.state = NodeState::Held(reason);
                        }
                        this.probe = Some((pipeline.clone(), probe));
                        this.running = None;
                        cx.notify();
                    });
                    return;
                }
                let started = Instant::now();
                let _ = this.update(cx, |this, cx| {
                    if let Some(node) = this.nodes.get_mut(next) {
                        node.state = NodeState::Running(started);
                    }
                    cx.notify();
                });
                let (returned, step) = cx
                    .background_executor()
                    .spawn(async move {
                        let step = probe.step();
                        (probe, step)
                    })
                    .await;
                probe = returned;
                if let Some(rest) = PACE.checked_sub(started.elapsed()) {
                    cx.background_executor().timer(rest).await;
                }
                let more = this
                    .update(cx, |this, cx| this.finish_stage(step, cx))
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.running = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Keeps what a Stage passed on. Returns whether to run the next.
    fn finish_stage(
        &mut self,
        step: Option<(usize, Result<Output, StageError>)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, result)) = step else {
            return false;
        };
        let more = result.is_ok();
        if let Some(node) = self.nodes.get_mut(index) {
            node.state = match result {
                Ok(output) => NodeState::Passed(output),
                Err(err) => NodeState::Failed(err.to_string().into()),
            };
        }
        if self.selected == Some(index) {
            self.show(index, cx);
        }
        cx.notify();
        more
    }

    /// Draws what box `index` passed on below the canvas, off the UI
    /// thread.
    fn show(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(node) = self.nodes.get(index) else {
            return;
        };
        let output = match &node.state {
            NodeState::Passed(output) => output.clone(),
            NodeState::Failed(why) | NodeState::Held(why) => {
                self.preview = Some(Preview::Text(why.clone()));
                return;
            }
            NodeState::Idle | NodeState::Running(_) => {
                self.preview = None;
                return;
            }
        };
        preview(
            &self.snapshot,
            output,
            BlockId(index as u64),
            cx,
            move |this: &mut Self, preview, _| {
                if this.selected == Some(index) {
                    this.preview = Some(preview);
                }
            },
        );
    }

    /// Where the pointer is on the canvas.
    fn on_canvas(&self, position: Point<Pixels>) -> Point<Pixels> {
        position - self.origin.get()
    }

    fn take_hold(&mut self, index: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if let Some(node) = self.nodes.get(index) {
            self.grab = Some(Grab {
                node: index,
                offset: self.on_canvas(event.position) - node.at,
            });
        }
        cx.stop_propagation();
    }

    fn drag_to(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(grab) = &self.grab else {
            return;
        };
        // The button came up outside the window.
        if event.pressed_button != Some(MouseButton::Left) {
            self.let_go(cx);
            return;
        }
        let at = self.on_canvas(event.position) - grab.offset;
        if let Some(node) = self.nodes.get_mut(grab.node) {
            node.at = point(at.x.max(px(0.)), at.y.max(px(0.)));
        }
        cx.notify();
    }

    /// Drops the box being dragged; moving it past another changes the
    /// pipeline's order.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        let Some(grab) = self.grab.take() else {
            return;
        };
        let before = self.source();
        self.reorder(Some(grab.node));
        if self.source() != before {
            self.reset();
        }
        cx.notify();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        let palette = &look.palette;
        let held = self.probe.is_some();
        let status: SharedString = match (&self.problem, self.running.is_some()) {
            (Some(problem), _) => problem.clone(),
            (None, true) => "Running".into(),
            (None, false) => format!(
                "{} Stage{} \u{00b7} drag boxes to reorder them",
                self.nodes.len(),
                if self.nodes.len() == 1 { "" } else { "s" }
            )
            .into(),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(palette.border)
            .child(
                Button::new("designer-run")
                    .primary()
                    .small()
                    .icon(Icon::new(IconName::Play))
                    .label("Run")
                    .tooltip("Run the Stages one at a time on a copy of the Session")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(window, cx);
                        this.run(cx);
                    })),
            )
            .children(held.then(|| {
                Button::new("designer-run-held")
                    .small()
                    .label("Run Held Stage")
                    .tooltip("Run the Stage that waits, and the rest, for real")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(window, cx);
                        this.run_held(cx);
                    }))
            }))
            .child(
                Button::new("designer-open-script")
                    .ghost()
                    .small()
                    .label("Open Script...")
                    .tooltip("Draw a Nushell script's pipelines and step through them")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(window, cx);
                        this.open_script(window, cx);
                    })),
            )
            .child(
                Button::new("designer-apply")
                    .ghost()
                    .small()
                    .label("Apply to Prompt")
                    .tooltip("Put this pipeline in the Prompt Editor")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(window, cx);
                        cx.emit(DesignerEvent::Apply(this.source()));
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .text_color(if self.problem.is_some() {
                        palette.danger
                    } else {
                        palette.muted
                    })
                    .child(status),
            )
    }

    fn render_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        let palette = &look.palette;
        div()
            .id("designer-palette")
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_r_1()
            .border_color(palette.border)
            .overflow_y_scroll()
            .child(
                div()
                    .text_size(look.font_size * 0.8)
                    .text_color(palette.faint)
                    .child("Click or drag in"),
            )
            .children(
                PALETTE
                    .iter()
                    .enumerate()
                    .map(|(index, (label, template))| {
                        let drag = PaletteDrag { label, template };
                        div()
                            .id(("palette", index))
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .mono_text(look)
                            .text_size(look.font_size * 0.86)
                            .text_color(palette.ink)
                            .cursor_grab()
                            .hover(|style| style.bg(palette.band))
                            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add(template, None, window, cx)
                            }))
                            .child(*label)
                    }),
            )
    }

    fn render_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = look.palette.clone();
        let width = self
            .nodes
            .iter()
            .map(|node| node.at.x + px(NODE_WIDTH + MARGIN))
            .fold(px(0.), Pixels::max);
        let height = self
            .nodes
            .iter()
            .map(|node| node.at.y + px(NODE_HEIGHT + MARGIN))
            .fold(px(CANVAS_HEIGHT), Pixels::max);
        let lines: Vec<Line> = self
            .nodes
            .windows(2)
            .zip(1..)
            .map(|(pair, to)| Line {
                from: pair[0].at + point(px(NODE_WIDTH), px(NODE_HEIGHT / 2.)),
                to: pair[1].at + point(px(0.), px(NODE_HEIGHT / 2.)),
                carrying: match pair[1].state {
                    NodeState::Running(started) if to > 0 => Some(started),
                    _ => None,
                },
            })
            .collect();
        let origin = self.origin.clone();
        let (line_color, dot_color) = (palette.faint, palette.accent);
        let edges = canvas(
            move |bounds, _, _| origin.set(bounds.origin),
            move |bounds, _, window, _| {
                paint_lines(&lines, bounds.origin, (line_color, dot_color), window)
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let labels = self
            .nodes
            .windows(2)
            .enumerate()
            .filter_map(|(index, pair)| {
                let NodeState::Passed(output) = &pair[0].state else {
                    return None;
                };
                let from = pair[0].at + point(px(NODE_WIDTH), px(NODE_HEIGHT / 2.));
                let to = pair[1].at + point(px(0.), px(NODE_HEIGHT / 2.));
                let middle = point((from.x + to.x) / 2., (from.y + to.y) / 2.);
                Some(
                    div()
                        .id(("count", index))
                        .absolute()
                        .left(middle.x - px(GAP / 2.) + px(4.))
                        .top(middle.y - px(22.))
                        .w(px(GAP - 8.))
                        .flex()
                        .justify_center()
                        .text_size(look.font_size * 0.72)
                        .text_color(palette.accent)
                        .child(output.summary()),
                )
            });
        let last = self.nodes.last().and_then(|node| match &node.state {
            NodeState::Passed(output) => Some(
                div()
                    .absolute()
                    .left(node.at.x + px(NODE_WIDTH + 8.))
                    .top(node.at.y + px(NODE_HEIGHT / 2. - 9.))
                    .text_size(look.font_size * 0.72)
                    .text_color(palette.success)
                    .child(format!("\u{2192} {}", output.summary())),
            ),
            _ => None,
        });
        let boxes = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| self.render_node(index, node, &look, cx))
            .collect::<Vec<_>>();
        div()
            .id("designer-canvas")
            .size_full()
            .overflow_scroll()
            .child(
                div()
                    .relative()
                    .min_w_full()
                    .w(width + px(160.))
                    .h(height)
                    .drag_over::<PaletteDrag>(|style, _, _, _| style.bg(gpui::transparent_black()))
                    .on_drop(cx.listener(|this, drag: &PaletteDrag, window, cx| {
                        let at = this.on_canvas(window.mouse_position())
                            - point(px(NODE_WIDTH / 2.), px(NODE_HEIGHT / 2.));
                        let at = point(at.x.max(px(0.)), at.y.max(px(0.)));
                        this.add(drag.template, Some(at), window, cx);
                    }))
                    .on_mouse_move(cx.listener(|this, event, _, cx| this.drag_to(event, cx)))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.let_go(cx)),
                    )
                    .child(edges)
                    .children(labels)
                    .children(last)
                    .children(boxes)
                    .children(self.nodes.is_empty().then(|| {
                        div()
                            .absolute()
                            .left(px(MARGIN))
                            .top(px(MARGIN + 60.))
                            .text_color(palette.faint)
                            .child(
                                "Click a command in the palette, or drag one here, to start a \
                                 pipeline",
                            )
                    })),
            )
    }

    fn render_node(
        &self,
        index: usize,
        node: &Node,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let (border, status): (_, SharedString) = match &node.state {
            NodeState::Idle => (palette.border, "".into()),
            NodeState::Running(_) => (palette.accent, "running".into()),
            NodeState::Passed(output) => (palette.success, output.summary().into()),
            NodeState::Failed(why) => (palette.danger, why.clone()),
            NodeState::Held(why) => (palette.changed, why.clone()),
        };
        let selected = self.selected == Some(index);
        div()
            .id(("node", index))
            .absolute()
            .left(node.at.x)
            .top(node.at.y)
            .w(px(NODE_WIDTH))
            .h(px(NODE_HEIGHT))
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(px(8.))
            .border_2()
            .border_color(if selected { palette.accent } else { border })
            .bg(palette.surface)
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if let Some(index) = this.settle(index, window, cx) {
                        this.take_hold(index, event, cx);
                        this.pick(index, window, cx);
                        this.input.update(cx, |input, cx| input.focus(window, cx));
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(look.font_size * 0.72)
                            .text_color(palette.faint)
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .mono_text(look)
                            .text_size(look.font_size * 0.86)
                            .text_color(palette.ink)
                            .child(node.text.clone()),
                    )
                    .child(
                        Button::new(("remove", index))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Remove this Stage")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.remove_picked(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(look.font_size * 0.72)
                    .text_color(border)
                    .child(status),
            )
            .into_any_element()
    }
}

/// A line between two boxes, and when the Stage it feeds started running.
struct Line {
    from: Point<Pixels>,
    to: Point<Pixels>,
    carrying: Option<Instant>,
}

/// Where box `index` is after the edit to box `edited` was taken in, which
/// took the boxes from `before` to `after`: the boxes past an edited one
/// move along by as many as it grew, and `None` means box `index` was the
/// edited one, emptied and taken away.
fn shifted(index: usize, edited: Option<usize>, before: usize, after: usize) -> Option<usize> {
    match edited {
        Some(edited) if edited < index => (index + after).checked_sub(before),
        Some(edited) if edited == index && after < before => None,
        Some(_) | None => Some(index),
    }
}

/// The order of boxes whose left edges are at `lefts`, from left to right;
/// boxes level with each other keep their order.
fn left_to_right(lefts: impl Iterator<Item = Pixels>) -> Vec<usize> {
    let lefts: Vec<f32> = lefts.map(f32::from).collect();
    let mut order: Vec<usize> = (0..lefts.len()).collect();
    // A stable sort, so a box dropped level with another stays after it.
    order.sort_by(|a, b| lefts[*a].total_cmp(&lefts[*b]));
    order
}

/// Where box `index` sits when boxes are laid out in a row.
fn row_place(index: usize) -> Point<Pixels> {
    point(
        px(MARGIN + (NODE_WIDTH + GAP) * index as f32),
        px(MARGIN + 40.),
    )
}

/// The point `t` of the way along a line's curve, which leaves and enters
/// its boxes level.
fn along(from: Point<Pixels>, to: Point<Pixels>, t: f32) -> Point<Pixels> {
    let bend = (to.x - from.x).abs().max(px(40.)) / 2.;
    let (a, b) = (point(from.x + bend, from.y), point(to.x - bend, to.y));
    let u = 1. - t;
    let mix = |p0: Pixels, p1: Pixels, p2: Pixels, p3: Pixels| {
        p0 * (u * u * u) + p1 * (3. * u * u * t) + p2 * (3. * u * t * t) + p3 * (t * t * t)
    };
    point(mix(from.x, a.x, b.x, to.x), mix(from.y, a.y, b.y, to.y))
}

/// Draws the lines between boxes, and a dot along each line whose next
/// Stage is running, as the data it carries.
fn paint_lines(
    lines: &[Line],
    origin: Point<Pixels>,
    (line_color, dot_color): (gpui::Hsla, gpui::Hsla),
    window: &mut Window,
) {
    for line in lines {
        let (from, to) = (origin + line.from, origin + line.to);
        let bend = (to.x - from.x).abs().max(px(40.)) / 2.;
        let mut path = PathBuilder::stroke(px(2.));
        path.move_to(from);
        path.cubic_bezier_to(to, point(from.x + bend, from.y), point(to.x - bend, to.y));
        if let Ok(path) = path.build() {
            window.paint_path(path, line_color);
        }
        if let Some(started) = line.carrying {
            let t = (started.elapsed().as_secs_f32() / TRIP.as_secs_f32()).fract();
            let at = along(from, to, t);
            let radius = px(5.);
            window.paint_quad(
                gpui::fill(
                    gpui::Bounds::new(
                        at - point(radius, radius),
                        gpui::size(radius * 2., radius * 2.),
                    ),
                    dot_color,
                )
                .corner_radii(radius),
            );
            window.request_animation_frame();
        }
    }
}

impl DesignerView {
    /// The toolbar, palette, canvas and preview of the pipeline mode.
    fn render_design(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let editing = self.selected.map(|index| format!("Stage {}", index + 1));
        let preview = render_preview(
            self.preview.as_ref(),
            "Run the pipeline, then pick a box to see what it passed on",
            look,
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("designer-columns")
                        .child(
                            resizable_panel()
                                .size(px(150.))
                                .size_range(px(100.)..px(400.))
                                .fixed()
                                .child(self.render_palette(cx)),
                        )
                        .child(
                            resizable_panel().child(
                                v_resizable("designer-rows")
                                    .child(
                                        resizable_panel()
                                            .size(px(CANVAS_HEIGHT + MARGIN))
                                            .child(self.render_canvas(cx)),
                                    )
                                    .child(
                                        resizable_panel().size(px(300.)).child(
                                            div()
                                                .size_full()
                                                .flex()
                                                .flex_col()
                                                .border_t_1()
                                                .border_color(palette.border)
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .px_3()
                                                        .py_2()
                                                        .border_b_1()
                                                        .border_color(palette.border)
                                                        .child(
                                                            div()
                                                                .w(px(64.))
                                                                .text_size(look.font_size * 0.8)
                                                                .text_color(palette.muted)
                                                                .child(editing.unwrap_or_default()),
                                                        )
                                                        .child(
                                                            div().flex_1().mono_text(look).child(
                                                                Input::new(&self.input).small(),
                                                            ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("designer-preview")
                                                        .flex_1()
                                                        .min_h_0()
                                                        .overflow_y_scroll()
                                                        .p_3()
                                                        .child(preview),
                                                ),
                                        ),
                                    ),
                            ),
                        ),
                ),
            )
            .into_any_element()
    }
}

impl Render for DesignerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let content = match &self.script {
            Some((debugger, _)) => div()
                .flex_1()
                .min_h_0()
                .child(debugger.clone())
                .into_any_element(),
            None => self.render_design(&look, cx),
        };
        div()
            .track_focus(&self.focus)
            .on_action(|_: &super::actions::CloseWindow, window, _| window.remove_window())
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas)
            .text_size(look.font_size)
            .text_color(palette.ink)
            .child(
                gpui::component::TitleBar::new()
                    .h(px(super::TITLE_BAR_HEIGHT))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.ink)
                            .child("Pipeline Designer"),
                    ),
            )
            .child(content)
    }
}

/// Opens a designer for `source` in a window of its own.
///
/// # Arguments
///
/// * `snapshot` - The Session the pipeline runs in.
/// * `source` - The pipeline, or nothing for an empty canvas.
/// * `record` - As for [`DesignerView::new`].
/// * `cx` - The app.
///
/// # Returns
///
/// The designer, to listen for [`DesignerEvent::Apply`].
///
/// # Errors
///
/// Returns an error when the window can't be opened.
pub fn open(
    snapshot: Snapshot,
    source: String,
    record: bool,
    cx: &mut App,
) -> anyhow::Result<Entity<DesignerView>> {
    let mut options = super::window_options(None, true, cx);
    if let Some(titlebar) = &mut options.titlebar {
        titlebar.title = Some("Pipeline Designer".into());
    }
    let made: Rc<Cell<Option<Entity<DesignerView>>>> = Rc::default();
    let keep = made.clone();
    cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| DesignerView::new(snapshot, &source, record, window, cx));
        keep.set(Some(view.clone()));
        cx.new(|cx| gpui::component::Root::new(view, window, cx))
    })?;
    made.take()
        .ok_or_else(|| anyhow::anyhow!("the designer's window opened without it"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_starts_and_ends_at_its_boxes() {
        let (from, to) = (point(px(10.), px(20.)), point(px(110.), px(60.)));

        let start = along(from, to, 0.);
        let end = along(from, to, 1.);
        let middle = along(from, to, 0.5);

        assert_eq!(start, from);
        assert_eq!(end, to);
        assert_eq!(middle, point(px(60.), px(40.)));
    }

    #[test]
    fn a_box_moves_along_by_what_the_edit_before_it_added_or_took() {
        let split_before = shifted(3, Some(1), 4, 6);
        let emptied_before = shifted(3, Some(1), 4, 3);
        let emptied_itself = shifted(1, Some(1), 4, 3);
        let split_itself = shifted(1, Some(1), 4, 5);
        let edited_after = shifted(1, Some(2), 4, 6);
        let none_edited = shifted(2, None, 4, 4);

        assert_eq!(split_before, Some(5));
        assert_eq!(emptied_before, Some(2));
        assert_eq!(emptied_itself, None);
        assert_eq!(split_itself, Some(1));
        assert_eq!(edited_after, Some(1));
        assert_eq!(none_edited, Some(2));
    }

    #[test]
    fn boxes_run_in_order_from_left_to_right() {
        let lefts = [px(300.), px(20.), px(300.), px(150.)];

        let order = left_to_right(lefts.into_iter());

        assert_eq!(order, [1, 3, 0, 2]);
    }

    #[test]
    fn boxes_in_a_row_leave_room_for_their_labels() {
        let first = row_place(0);
        let second = row_place(1);

        assert_eq!(second.x - first.x, px(NODE_WIDTH + GAP));
        assert_eq!(second.y, first.y);
    }
}
