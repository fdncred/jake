//! The Pipeline Designer: a pipeline's Stages as boxes on a canvas, joined
//! in order from left to right. Boxes can be dragged, added from a palette
//! by a click or a drag, edited and removed. Run steps a Probe through
//! them, a dot carrying the data along each line, and each box says what it
//! passed on. Open Script switches to a whole script, drawn and debugged by
//! the script debugger.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::assets::IconName;
use gpui::base::input::InputEvent;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::dock::PanelState;
use gpui::component::input::{Textarea, TextareaState};
use gpui::component::status_bar::StatusBar;
use gpui::component::{Disableable as _, Icon, Sizable as _, TitleBar};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, PathBuilder, PathPromptOptions, Pixels, Point, PromptLevel, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task, Window, canvas, div,
    point, px,
};
use nu_protocol::engine::{Command, CommandType, EngineState};

mod palette;

use palette::{Entry, Palette};

use super::cards::{self, Face};
use super::docking::{self, Docked, Docking, column, pane, panes_button, row};
use super::script_debugger::{ScriptDebugger, script_in};
use super::script_graph::CARD_HEIGHT;
use super::table::TableView;
use super::{Look, MonoText as _, icon_button};
use crate::engine::Snapshot;
use crate::model::{BlockId, Body};
use crate::script::Kind;
use crate::stages::{self, Output, Pipeline, Probe, StageError};

const NODE_WIDTH: f32 = 184.;
/// Room between boxes laid out in a row.
const GAP: f32 = 44.;
const MARGIN: f32 = 28.;
/// The most words a command's name has.
const NAME_WORDS: usize = 4;
/// The least time each Stage shows its data moving, so the flow can be
/// followed even when a Stage takes no time.
const PACE: Duration = Duration::from_millis(450);
/// How long the dot takes along a line.
const TRIP: Duration = Duration::from_millis(700);

/// The panes of the pipeline mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    /// The boxes.
    Canvas,
    /// The palette.
    Commands,
    /// The box picked, to edit.
    Stage,
    /// What the box picked passed on.
    Data,
}

impl docking::Pane for Pane {
    const ALL: &'static [Self] = &[Self::Canvas, Self::Commands, Self::Stage, Self::Data];

    fn key(self) -> &'static str {
        match self {
            Self::Canvas => "designer.canvas",
            Self::Commands => "designer.commands",
            Self::Stage => "designer.stage",
            Self::Data => "designer.data",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Canvas => "Pipeline",
            Self::Commands => "Commands",
            Self::Stage => "Stage",
            Self::Data => "Data",
        }
    }

    fn hides(self) -> bool {
        self != Self::Canvas
    }
}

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
    /// Its top left corner on the canvas, at the standard text size; see
    /// [`cards::scale`].
    at: Point<Pixels>,
    state: NodeState,
}

/// A Stage's text as its box shows it.
struct Reading<'a> {
    /// The command it calls, such as `math sum`, or its first word.
    name: &'a str,
    /// What follows the name.
    rest: &'a str,
    kind: Kind,
    /// The command, when the Session knows it.
    command: Option<&'a dyn Command>,
}

/// Reads a Stage's command off the front of its text. A command's name can
/// be several words, so the longest one the Session knows is taken.
fn read_stage<'a>(engine_state: &'a EngineState, text: &'a str) -> Reading<'a> {
    let text = text.trim();
    let words = || {
        text.char_indices()
            .filter(|(_, letter)| letter.is_whitespace())
            .map(|(at, _)| at)
            .chain([text.len()])
            .take(NAME_WORDS)
    };
    let known = words()
        .filter_map(|end| Some((end, engine_state.find_decl(&text.as_bytes()[..end], &[])?)))
        .last();
    let end = known.map_or_else(|| words().next().unwrap_or_default(), |(end, _)| end);
    let command = known.map(|(_, id)| engine_state.get_decl(id));
    let kind = match command.map(|command| command.command_type()) {
        Some(CommandType::Custom) => Kind::Custom,
        Some(CommandType::External) => Kind::External,
        Some(_) => Kind::Command,
        None if text.starts_with(|first: char| first.is_alphabetic() || first == '^') => {
            Kind::External
        }
        None => Kind::Expression,
    };
    Reading {
        name: &text[..end],
        rest: text[end..].trim_start(),
        kind,
        command,
    }
}

/// A box being dragged, and where in it the pointer took hold.
struct Grab {
    node: usize,
    offset: Point<Pixels>,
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
        let mut stack = snapshot.stack.as_ref().clone();
        let (value, frame) =
            match crate::frame::shown(&snapshot.engine_state, &mut stack, &output.value) {
                Ok(Some((base, frame))) => (Arc::new(base), frame),
                Ok(None) | Err(_) => (output.value, None),
            };
        let mut body = crate::format::Formatter::new(
            &snapshot.engine_state,
            &snapshot.stack,
            output.metadata.as_deref(),
        )
        .body(&value);
        if let Some(body) = body.as_mut() {
            crate::frame::attach(body, frame);
        }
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

/// A pane of data: `preview` under `caption`, which says where the data is
/// from, or why there is none.
///
/// # Arguments
///
/// * `preview` - What to show, if anything is picked and has passed on data.
/// * `caption` - What is picked, if anything is.
/// * `hint` - How to get data here, for when nothing is picked.
/// * `look` - The look.
pub(super) fn render_data(
    preview: Option<&Preview>,
    caption: Option<SharedString>,
    hint: &'static str,
    look: &Look,
) -> AnyElement {
    let Some(caption) = caption else {
        return cards::empty(IconName::Table, hint, look);
    };
    let shown = match preview {
        Some(Preview::Table(table)) => table.clone().into_any_element(),
        Some(Preview::Text(text)) => div()
            .mono_text(look)
            .text_color(look.palette.ink)
            .child(text.clone())
            .into_any_element(),
        None => div()
            .text_color(look.palette.faint)
            .child("Nothing yet")
            .into_any_element(),
    };
    div()
        .id("data")
        .size_full()
        .overflow_y_scroll()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex_none()
                .text_size(look.font_size * 0.8)
                .text_color(look.palette.muted)
                .child(caption),
        )
        .child(shown)
        .into_any_element()
}

/// The row under the title bar that holds what can be done.
pub(super) fn toolbar(look: &Look) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .px_3()
        .py_1p5()
        .border_b_1()
        .border_color(look.palette.border)
}

/// A line between groups of buttons.
pub(super) fn divider(look: &Look) -> Div {
    div()
        .flex_none()
        .w(px(1.))
        .h(look.font_size * 1.2)
        .mx_1()
        .bg(look.palette.border)
}

/// How things stand, for the status bar: a dot of `color` before `text`.
pub(super) fn status(color: Hsla, text: SharedString) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_none().size(px(7.)).rounded_full().bg(color))
        .child(div().min_w_0().truncate().child(text))
}

/// A pipeline as boxes on a canvas, run on a copy of the Session.
pub struct DesignerView {
    snapshot: Snapshot,
    /// The statements before the pipeline, such as `let x = 1;`, kept as
    /// they are.
    prelude: String,
    nodes: Vec<Node>,
    selected: Option<usize>,
    input: Entity<TextareaState>,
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
    palette: Palette,
    docking: Entity<Docking<Self>>,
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
    /// row, or for the script it names, as `run build.nu`, to debug.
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
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .submit_on_enter(true)
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            // Shift-Enter starts a new line, so it doesn't end the edit.
            let ends = matches!(
                event,
                InputEvent::PressEnter { shift: false, .. } | InputEvent::Blur
            );
            if ends {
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
        let palette = Palette::new(crate::help::commands(&snapshot.engine_state), window, cx);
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
            palette,
            docking: Docking::open(docking::below_bars(window), window, cx),
            _subscriptions: vec![subscription],
        };
        let keyboard =
            docking::hand_keyboard_to(&designer.docking, designer.focus.clone(), window, cx);
        designer._subscriptions.push(keyboard);
        // Closing the window asks about a script's edits first, as the
        // close button gives no other chance.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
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
                    this.leave_script(
                        move |this, window, cx| this.load_script(path, "", window, cx),
                        window,
                        cx,
                    );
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
                let problem = format!("Could not read {}: {err}", path.display()).into();
                // A script covers the pipeline's status bar, so its own says.
                match &self.script {
                    Some((debugger, _)) => {
                        debugger.update(cx, |debugger, cx| debugger.report(problem, cx));
                    }
                    None => {
                        self.problem = Some(problem);
                        cx.notify();
                    }
                }
                return;
            }
        };
        let snapshot = self.snapshot.clone();
        let debugger =
            cx.new(|cx| ScriptDebugger::new(snapshot, (path, source), arguments, window, cx));
        // The title bar says whether the script was edited.
        let subscription = cx.observe(&debugger, |_, _, cx| cx.notify());
        self.script = Some((debugger, subscription));
        cx.notify();
    }

    /// Runs `then`, which leaves the script, once its edits are saved or
    /// to be dropped. With edits, it asks which first, or whether to stay.
    fn leave_script(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(debugger) = self
            .script
            .as_ref()
            .map(|(debugger, _)| debugger.clone())
            .filter(|debugger| debugger.read(cx).is_edited())
        else {
            then(self, window, cx);
            return;
        };
        let message = format!("Save your changes to {}?", debugger.read(cx).name());
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some("They are lost if you don't save them."),
            &Unsaved::ALL.map(Unsaved::label),
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            // Closing the prompt without an answer stays.
            let answer = answer
                .await
                .ok()
                .and_then(|index| Unsaved::ALL.get(index).copied());
            let _ = this.update_in(cx, |this, window, cx| {
                match answer {
                    Some(Unsaved::Save) => {
                        debugger.update(cx, |debugger, cx| debugger.save(cx));
                        // It couldn't be saved, and the status bar says why.
                        if debugger.read(cx).is_edited() {
                            return;
                        }
                    }
                    Some(Unsaved::Drop) => {}
                    Some(Unsaved::Stay) | None => return,
                }
                then(this, window, cx);
            });
        })
        .detach();
    }

    /// Whether the window may close now. With a script's edits to ask
    /// about, it asks, and closes once they are saved or dropped.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let edited = self
            .script
            .as_ref()
            .is_some_and(|(debugger, _)| debugger.read(cx).is_edited());
        if edited {
            self.leave_script(|_, window, _| window.remove_window(), window, cx);
        }
        !edited
    }

    /// Goes back from the script to the pipeline.
    fn close_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.script = None;
        window.focus(&self.focus, cx);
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
        self.selected = Some(self.nodes.len() - 1);
        self.reorder();
        self.reset();
        if let Some(added) = self.selected {
            self.pick(added, window, cx);
        }
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Removes the picked box. Pressing its close button picked it, after
    /// [`Self::settle`] took in any edit that moved it.
    fn remove_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected.take() else {
            return;
        };
        self.nodes.remove(index);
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
        // With the caret at the end, as what is typed next goes after the
        // command.
        let end = text.len();
        self.input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
        self.show(index, cx);
        // Its field takes what is typed next, so it has to be there.
        self.docking.update(cx, |docking, cx| {
            docking.show(Pane::Stage, window, cx);
            docking.raise(Pane::Data, window, cx);
        });
        cx.notify();
    }

    /// Takes the editor's text into the picked box. Text with pipes in it
    /// becomes a box for each Stage.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let typed = self.input.read(cx).value().trim().to_string();
        if typed == self.nodes[index].text.trim() {
            return;
        }
        if typed.is_empty() {
            self.remove_picked(window, cx);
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
    /// order, with the same box picked.
    fn reorder(&mut self) {
        let order = left_to_right(self.nodes.iter().map(|node| node.at.x));
        self.selected = self
            .selected
            .and_then(|old| order.iter().position(|index| *index == old));
        self.nodes = order
            .into_iter()
            .map(|index| self.nodes[index].clone())
            .collect();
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
                        if this.selected == Some(next) {
                            this.show(next, cx);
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

    /// Draws what box `index` passed on in the Data pane, off the UI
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

    /// Where a point of the window is on the canvas, at the standard text
    /// size.
    fn on_canvas(&self, position: Point<Pixels>, cx: &App) -> Point<Pixels> {
        (position - self.origin.get()) * (1. / cards::scale(cx.global::<Look>()))
    }

    fn take_hold(&mut self, index: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if let Some(node) = self.nodes.get(index) {
            self.grab = Some(Grab {
                node: index,
                offset: self.on_canvas(event.position, cx) - node.at,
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
        let at = self.on_canvas(event.position, cx) - grab.offset;
        if let Some(node) = self.nodes.get_mut(grab.node) {
            node.at = point(at.x.max(px(0.)), at.y.max(px(0.)));
        }
        cx.notify();
    }

    /// Drops the box being dragged; moving it past another changes the
    /// pipeline's order.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.grab.take().is_none() {
            return;
        }
        let before = self.source();
        self.reorder();
        if self.source() != before {
            self.reset();
        }
        cx.notify();
    }

    fn render_toolbar(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        let held = self.probe.is_some();
        toolbar(look)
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
            .child(
                Button::new("designer-stop")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Square))
                    .tooltip("Stop the run")
                    .disabled(self.running.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset();
                        cx.notify();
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
            .child(div().flex_1())
            .child(
                Button::new("designer-apply")
                    .small()
                    .label("Apply to Prompt")
                    .tooltip("Put this pipeline in the Prompt Editor")
                    .disabled(self.nodes.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(window, cx);
                        cx.emit(DesignerEvent::Apply(this.source()));
                    })),
            )
    }

    /// How the last run went, or what to do next.
    fn render_status(&self, look: &Look) -> StatusBar {
        let palette = &look.palette;
        let stands = self.nodes.iter().enumerate().find_map(|(index, node)| {
            let stage = index + 1;
            match &node.state {
                NodeState::Running(_) => Some((palette.accent, format!("Running Stage {stage}"))),
                NodeState::Failed(why) => {
                    Some((palette.danger, format!("Stage {stage} failed: {why}")))
                }
                NodeState::Held(why) => {
                    Some((palette.waiting, format!("Stage {stage} waits: {why}")))
                }
                NodeState::Idle | NodeState::Passed(_) => None,
            }
        });
        let (color, text) = match (&self.problem, stands, self.nodes.last()) {
            (Some(problem), _, _) => (palette.danger, problem.to_string()),
            (None, Some(stands), _) => stands,
            (None, None, None) => (palette.faint, "Add a command to start a pipeline".into()),
            (None, None, Some(last)) => match &last.state {
                NodeState::Passed(output) => {
                    (palette.success, format!("Finished: {}", output.summary()))
                }
                _ => (
                    palette.faint,
                    "Run steps through the Stages on a copy of the Session".into(),
                ),
            },
        };
        let count = match self.nodes.len() {
            1 => "1 Stage".to_string(),
            count => format!("{count} Stages"),
        };
        StatusBar::new()
            .child(status(color, text.into()))
            .right(SharedString::from(count))
    }

    fn render_canvas(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = look.palette.clone();
        if self.nodes.is_empty() {
            return self
                .canvas_surface(cx)
                .child(cards::grid(palette.border))
                .child(div().absolute().inset_0().child(cards::empty(
                    IconName::Workflow,
                    "Click a command, or drag one here, to start a pipeline",
                    look,
                )))
                .into_any_element();
        }
        let scale = cards::scale(look);
        let furthest = |edge: fn(&Node) -> Pixels, size: f32| {
            self.nodes
                .iter()
                .map(|node| (edge(node) + px(size + MARGIN)) * scale)
                .fold(px(0.), Pixels::max)
        };
        let width = furthest(|node| node.at.x, NODE_WIDTH);
        let height = furthest(|node| node.at.y, CARD_HEIGHT);
        let middle = px(CARD_HEIGHT / 2.);
        let lines: Vec<Line> = self
            .nodes
            .windows(2)
            .map(|pair| Line {
                from: (pair[0].at + point(px(NODE_WIDTH), middle)) * scale,
                to: (pair[1].at + point(px(0.), middle)) * scale,
                carrying: match pair[1].state {
                    NodeState::Running(started) => Some(started),
                    _ => None,
                },
            })
            .collect();
        let (line_color, dot_color) = (palette.faint, palette.accent);
        let edges = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                paint_lines(&lines, bounds.origin, (line_color, dot_color), window)
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let boxes = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| self.render_node(index, node, look, cx))
            .collect::<Vec<_>>();
        div()
            .id("designer-canvas")
            .size_full()
            .flex()
            .overflow_scroll()
            .child(
                self.canvas_surface(cx)
                    .flex_none()
                    .w(width)
                    .h(height)
                    .child(cards::grid(palette.border))
                    .child(edges)
                    .children(boxes),
            )
            .into_any_element()
    }

    /// What the boxes are on: it knows where it is drawn, takes commands
    /// dropped on it and moves the box being dragged.
    fn canvas_surface(&self, cx: &mut Context<Self>) -> Div {
        let origin = self.origin.clone();
        let measure = canvas(
            move |bounds, _, _| origin.set(bounds.origin),
            |_, _, _, _| (),
        )
        .absolute()
        .size_full();
        div()
            .relative()
            .min_w_full()
            .min_h_full()
            .drag_over::<Entry>(|style, _, _, _| style.bg(gpui::transparent_black()))
            .on_drop(cx.listener(|this, drag: &Entry, window, cx| {
                let at = this.on_canvas(window.mouse_position(), cx)
                    - point(px(NODE_WIDTH / 2.), px(CARD_HEIGHT / 2.));
                let at = point(at.x.max(px(0.)), at.y.max(px(0.)));
                this.add(&drag.template, Some(at), window, cx);
            }))
            .on_mouse_move(cx.listener(|this, event, _, cx| this.drag_to(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.let_go(cx)),
            )
            .child(measure)
    }

    fn render_node(
        &self,
        index: usize,
        node: &Node,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let scale = cards::scale(look);
        let (note_color, note, ring): (_, SharedString, _) = match &node.state {
            NodeState::Idle => (palette.faint, "".into(), None),
            NodeState::Running(_) => (palette.accent, "running".into(), Some(palette.accent)),
            NodeState::Passed(output) => (palette.accent, output.summary().into(), None),
            NodeState::Failed(why) => (palette.danger, why.clone(), Some(palette.danger)),
            NodeState::Held(why) => (palette.waiting, why.clone(), Some(palette.waiting)),
        };
        let reading = read_stage(&self.snapshot.engine_state, &node.text);
        let face = Face {
            name: reading.name.to_string().into(),
            detail: stages::label(reading.rest).into(),
            note,
            note_color,
            bar: cards::kind_color(reading.kind, look),
            ring: match self.selected == Some(index) {
                true => Some(palette.ink),
                false => ring,
            },
        };
        let group = SharedString::from(format!("node-{index}"));
        div()
            .id(("node", index))
            .group(group.clone())
            .absolute()
            .left(node.at.x * scale)
            .top(node.at.y * scale)
            .w(px(NODE_WIDTH * scale))
            .h(px(CARD_HEIGHT * scale))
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
            .child(cards::card(face, look))
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(4.))
                    .invisible()
                    .group_hover(group, |style| style.visible())
                    .child(
                        super::close_button(("remove", index), "Remove this Stage").on_click(
                            cx.listener(|this, _, window, cx| this.remove_picked(window, cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// The box picked: its text to edit, what its command does, and why it
    /// failed or waits.
    fn render_stage(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let Some((index, node)) = self
            .selected
            .and_then(|index| Some((index, self.nodes.get(index)?)))
        else {
            return cards::empty(
                IconName::SquareMousePointer,
                "Click a box to edit its Stage",
                look,
            );
        };
        let reading = read_stage(&self.snapshot.engine_state, &node.text);
        let about = reading.command.map(|command| command.description());
        let trouble = match &node.state {
            NodeState::Failed(why) => Some((palette.danger, why.clone())),
            NodeState::Held(why) => Some((palette.waiting, why.clone())),
            NodeState::Idle | NodeState::Running(_) | NodeState::Passed(_) => None,
        };
        let small = |text: SharedString, color: Hsla| {
            div()
                .flex_none()
                .text_size(look.font_size * 0.8)
                .text_color(color)
                .child(text)
        };
        div()
            .id("designer-stage")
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
                    .child(
                        small(
                            format!("Stage {} of {}", index + 1, self.nodes.len()).into(),
                            palette.muted,
                        )
                        .flex_1(),
                    )
                    .child(
                        icon_button("designer-remove", IconName::Trash)
                            .tooltip("Remove this Stage")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.remove_picked(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .mono_text(look)
                    .child(Textarea::new(&self.input)),
            )
            .children(trouble.map(|(color, why)| small(why, color)))
            .children(about.map(|about| small(about.to_string().into(), palette.ink)))
            .child(small(
                "Enter keeps a change, and shift-Enter starts a new line".into(),
                palette.faint,
            ))
            .into_any_element()
    }

    /// The title bar: what the window shows, the way to another script, and
    /// the panes to show.
    fn render_title(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &look.palette;
        let title = div()
            .min_w_0()
            .truncate()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(palette.ink);
        let (heading, panes) = match &self.script {
            Some((debugger, _)) => {
                let script = debugger.read(cx);
                let edited = script.is_edited().then(|| {
                    div()
                        .flex_none()
                        .text_color(palette.waiting)
                        .child("edited")
                });
                let heading = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                icon_button("script-back", IconName::ArrowLeft)
                                    .small()
                                    .tooltip("Back to the pipeline")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.leave_script(Self::close_script, window, cx);
                                    })),
                            ),
                    )
                    .child(title.child(script.name()))
                    .children(edited);
                (heading, panes_button(script.docking()).into_any_element())
            }
            None => (
                div().child(title.child("Pipeline Designer")),
                panes_button(&self.docking).into_any_element(),
            ),
        };
        TitleBar::new()
            .h(px(super::TITLE_BAR_HEIGHT))
            // No width of its own, as in the main window's title bar, so a
            // long name can't push the buttons off.
            .child(heading.flex_1().w_0())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pr_3()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("designer-open-script")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::FolderOpen))
                            .label("Open Script...")
                            .tooltip("Draw a Nushell script's pipelines and step through them")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit(window, cx);
                                this.open_script(window, cx);
                            })),
                    )
                    .child(panes),
            )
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
    point(px(MARGIN + (NODE_WIDTH + GAP) * index as f32), px(MARGIN))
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

impl Docked for DesignerView {
    type Pane = Pane;

    const WINDOW: &'static str = "designer";

    fn arrangement() -> PanelState {
        let key = docking::Pane::key;
        row([
            (pane(key(Pane::Commands)), 190.),
            (
                column([
                    (pane(key(Pane::Canvas)), 0.),
                    (
                        row([(pane(key(Pane::Stage)), 340.), (pane(key(Pane::Data)), 0.)]),
                        360.,
                    ),
                ]),
                0.,
            ),
        ])
    }

    fn render_pane(&mut self, pane: Pane, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.global::<Look>().clone();
        match pane {
            Pane::Canvas => self.render_canvas(&look, cx),
            Pane::Commands => self.render_palette(cx).into_any_element(),
            Pane::Stage => self.render_stage(&look, cx),
            Pane::Data => render_data(
                self.preview.as_ref(),
                self.selected
                    .map(|index| format!("What Stage {} passed on", index + 1).into()),
                "Run the pipeline, then click a box to see what it passed on",
                &look,
            ),
        }
    }
}

impl Render for DesignerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let content = div().flex_1().min_h_0();
        let content = match &self.script {
            Some((debugger, _)) => content.child(debugger.clone()),
            None => content
                .flex()
                .flex_col()
                .child(self.render_toolbar(&look, cx))
                .child(div().flex_1().min_h_0().child(self.docking.clone()))
                .child(self.render_status(&look)),
        };
        div()
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &super::actions::CloseWindow, window, cx| {
                    this.leave_script(|_, window, _| window.remove_window(), window, cx);
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(look.palette.canvas)
            .text_size(look.font_size)
            .text_color(look.palette.ink)
            .child(self.render_title(&look, cx))
            .child(content)
    }
}

/// What to do with a script's edits on leaving it, as the prompt's
/// buttons say.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unsaved {
    Save,
    Drop,
    Stay,
}

impl Unsaved {
    /// The buttons, in order.
    const ALL: [Self; 3] = [Self::Save, Self::Drop, Self::Stay];

    fn label(self) -> &'static str {
        match self {
            Self::Save => "Save",
            Self::Drop => "Don't Save",
            // GPUI makes a button with this label the one Escape presses.
            Self::Stay => "Cancel",
        }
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
    let (_, designer) = gpui::open_window(options, cx, |window, cx| {
        cx.new(|cx| DesignerView::new(snapshot, &source, record, window, cx))
    })?;
    Ok(designer)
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
    fn a_stage_is_read_as_its_command_and_the_rest() {
        let snapshot = crate::engine::test_snapshot();
        let read = |text: &'static str| {
            let reading = read_stage(&snapshot.engine_state, text);
            (
                reading.name.to_string(),
                reading.rest.to_string(),
                reading.kind,
                reading.command.is_some(),
            )
        };

        assert_eq!(
            read("where size > 1kb"),
            ("where".into(), "size > 1kb".into(), Kind::Command, true)
        );
        assert_eq!(
            read(" str join , "),
            ("str join".into(), ",".into(), Kind::Command, true)
        );
        assert_eq!(
            read("^git status"),
            ("^git".into(), "status".into(), Kind::External, false)
        );
        assert_eq!(
            read("$files.name"),
            ("$files.name".into(), "".into(), Kind::Expression, false)
        );
        assert_eq!(read(""), ("".into(), "".into(), Kind::Expression, false));
    }

    #[test]
    fn boxes_in_a_row_leave_room_for_the_lines_between() {
        let first = row_place(0);
        let second = row_place(1);

        assert_eq!(second.x - first.x, px(NODE_WIDTH + GAP));
        assert_eq!(second.y, first.y);
    }
}

/// Tests that draw a window, which need gpui's test platform.
#[cfg(all(test, feature = "snapshot"))]
mod window_tests {
    use std::path::Path;

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::settings::Settings;
    use crate::ui::{MonoFonts, actions};

    const SAVED: &str = "def main [] { 1 }\n";
    const EDITED: &str = "def main [] { 2 }\n";

    /// A designer showing a script of its own, edited or not, in a window
    /// with the keyboard.
    fn open<'a>(
        cx: &'a mut TestAppContext,
        name: &str,
        edited: bool,
    ) -> (Entity<DesignerView>, PathBuf, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui::init(cx);
            cx.set_global(Look::new(
                &Settings::default(),
                true,
                &MonoFonts::new("", &[]),
            ));
        });
        let folder =
            std::env::temp_dir().join(format!("jake-designer-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a scratch folder");
        let path = folder.join("build.nu");
        std::fs::write(&path, SAVED).expect("a script");
        let snapshot = crate::engine::test_snapshot();
        let (designer, cx) =
            cx.add_window_view(|window, cx| DesignerView::new(snapshot, "", false, window, cx));
        cx.update(|window, _| window.activate_window());
        let script = path.clone();
        designer.update_in(cx, |designer, window, cx| {
            designer.load_script(script, "", window, cx);
        });
        if edited {
            let debugger =
                cx.read(|cx| designer.read(cx).script.as_ref().map(|(it, _)| it.clone()));
            let debugger = debugger.expect("the script is open");
            debugger.update(cx, |debugger, _| debugger.edit_for_test(EDITED));
        }
        (designer, path, cx)
    }

    fn has_script(designer: &Entity<DesignerView>, cx: &VisualTestContext) -> bool {
        cx.read(|cx| designer.read(cx).script.is_some())
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).expect("the script")
    }

    #[gpui::test]
    fn closing_asks_about_edits_and_cancel_stays(cx: &mut TestAppContext) {
        let (designer, path, cx) = open(cx, "cancel", true);

        cx.dispatch_action(actions::CloseWindow);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(has_script(&designer, cx));
        assert_eq!(cx.read(|cx| cx.windows().len()), 1);

        // The close button asks too, and Don't Save closes without writing.
        assert!(!cx.simulate_close());
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| cx.windows().len()), 0);
        assert_eq!(read(&path), SAVED);
        let _ = std::fs::remove_dir_all(path.parent().expect("its folder"));
    }

    #[gpui::test]
    fn save_writes_the_edits_before_going_back(cx: &mut TestAppContext) {
        let (designer, path, cx) = open(cx, "save", true);

        designer.update_in(cx, |designer, window, cx| {
            designer.leave_script(DesignerView::close_script, window, cx);
        });
        cx.run_until_parked();
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();

        assert!(!has_script(&designer, cx));
        assert_eq!(read(&path), EDITED);
        let _ = std::fs::remove_dir_all(path.parent().expect("its folder"));
    }

    #[gpui::test]
    fn a_script_that_cannot_be_read_is_reported_over_the_one_open(cx: &mut TestAppContext) {
        let (designer, path, cx) = open(cx, "unreadable", false);
        let missing = path.with_file_name("missing.nu");

        designer.update_in(cx, |designer, window, cx| {
            designer.load_script(missing, "", window, cx);
        });

        let problem = cx.read(|cx| {
            let (debugger, _) = designer.read(cx).script.as_ref().expect("still open");
            debugger.read(cx).problem().cloned()
        });
        assert!(problem.is_some_and(|problem| problem.contains("missing.nu")));
        let _ = std::fs::remove_dir_all(path.parent().expect("its folder"));
    }

    #[gpui::test]
    fn a_script_without_edits_is_left_at_once(cx: &mut TestAppContext) {
        let (designer, path, cx) = open(cx, "unedited", false);

        designer.update_in(cx, |designer, window, cx| {
            designer.leave_script(DesignerView::close_script, window, cx);
        });

        assert!(!cx.has_pending_prompt());
        assert!(!has_script(&designer, cx));
        assert!(cx.simulate_close());
        let _ = std::fs::remove_dir_all(path.parent().expect("its folder"));
    }
}
