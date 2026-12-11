//! The panels beside the Transcript, as panes: the Scope Panel, the Sources
//! Panel, and the Loaded Files Panel with the source picked in it. They
//! share the window's right side, which a drag on its border widens and
//! which is gone while they are all hidden.

use gpui::component::dock::PanelState;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, DragMoveEvent, Empty, Entity, EventEmitter,
    InteractiveElement as _, IntoElement, ParentElement, Pixels, Render,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, px,
};

use super::Look;
use super::docking::{self, Docked, Docking, DockingEvent, column, hidden, tabs};
use super::loaded::{LoadedEvent, LoadedPanel};
use super::scope::ScopePanel;
use super::sources::SourcesPanel;

/// How wide the side is until the person drags its border.
const WIDTH: f32 = 400.;

/// The narrowest it gets.
const LEAST_WIDTH: f32 = 220.;

/// The narrowest it leaves the Transcript.
const LEAST_TRANSCRIPT: f32 = 300.;

/// How far to each side of the border a drag takes hold of it.
const GRIP: f32 = 3.;

/// The panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidePane {
    /// What the Session holds.
    Scope,
    /// Where data lives.
    Sources,
    /// What nushell has loaded.
    Loaded,
    /// The source of the file picked there.
    Code,
}

impl docking::Pane for SidePane {
    const ALL: &'static [Self] = &[Self::Scope, Self::Sources, Self::Loaded, Self::Code];

    fn key(self) -> &'static str {
        match self {
            Self::Scope => "scope",
            Self::Sources => "sources",
            Self::Loaded => "loaded",
            Self::Code => "code",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Scope => "Scope",
            Self::Sources => "Sources",
            Self::Loaded => "Loaded Files",
            Self::Code => "Code",
        }
    }
}

/// What the side tells the workspace.
#[derive(Clone, Copy, Debug)]
pub enum SideEvent {
    /// Nothing in the panels needs the keyboard.
    KeyboardFree,
}

/// The panels beside the Transcript.
pub struct SidePanels {
    docking: Entity<Docking<Self>>,
    scope: Entity<ScopePanel>,
    sources: Entity<SourcesPanel>,
    loaded: Entity<LoadedPanel>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<SideEvent> for SidePanels {}

impl SidePanels {
    /// The panels, empty, where they were last left.
    ///
    /// # Arguments
    ///
    /// * `window` - The window they are in.
    /// * `cx` - The view's context.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut room = docking::below_bars(window);
        room.width = px(WIDTH);
        let docking = Docking::open(room, window, cx);
        let loaded = cx.new(|cx| LoadedPanel::new(window, cx));
        let subscriptions = [
            // However a pane was hidden, the Code pane may be left with
            // nothing to show.
            cx.observe_in(&docking, window, |this, _, window, cx| {
                this.hide_idle_code(window, cx);
                cx.notify();
            }),
            cx.subscribe(&docking, |_, _, event, cx| match event {
                DockingEvent::KeyboardFree => cx.emit(SideEvent::KeyboardFree),
            }),
            cx.subscribe_in(&loaded, window, |this, _, event, window, cx| match event {
                LoadedEvent::Picked => this.docking.update(cx, |docking, cx| {
                    docking.show(SidePane::Code, window, cx);
                }),
            }),
        ];
        let panels = Self {
            docking,
            scope: cx.new(|cx| ScopePanel::new(window, cx)),
            sources: cx.new(|_| SourcesPanel::default()),
            loaded,
            _subscriptions: subscriptions,
        };
        panels.hide_idle_code(window, cx);
        panels
    }

    /// Whether a file is picked in the Loaded Files Panel.
    fn has_picked(&self, cx: &App) -> bool {
        self.loaded.read(cx).source().read(cx).file().is_some()
    }

    /// Hides the Code pane when it has nothing to show and the panel to pick
    /// something in is hidden too.
    fn hide_idle_code(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_shown(SidePane::Loaded, cx) && !self.has_picked(cx) {
            self.docking
                .update(cx, |docking, cx| docking.hide(SidePane::Code, window, cx));
        }
    }

    /// The Scope Panel.
    pub fn scope(&self) -> &Entity<ScopePanel> {
        &self.scope
    }

    /// The Sources Panel.
    pub fn sources(&self) -> &Entity<SourcesPanel> {
        &self.sources
    }

    /// The Loaded Files Panel.
    pub fn loaded(&self) -> &Entity<LoadedPanel> {
        &self.loaded
    }

    /// Whether a pane is in the window, though another tab may cover it.
    pub fn is_shown(&self, pane: SidePane, cx: &App) -> bool {
        self.docking.read(cx).is_shown(pane, cx)
    }

    /// Whether a pane is in the window with no tab over it.
    pub fn is_in_front(&self, pane: SidePane, cx: &App) -> bool {
        self.docking.read(cx).is_in_front(pane, cx)
    }

    /// Hides a pane that is in front, or else brings it there. The Loaded
    /// Files Panel takes the source picked in it along.
    pub fn toggle(&mut self, pane: SidePane, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.has_picked(cx);
        self.docking.update(cx, |docking, cx| {
            if docking.is_in_front(pane, cx) {
                docking.hide(pane, window, cx);
                if pane == SidePane::Loaded {
                    docking.hide(SidePane::Code, window, cx);
                }
                return;
            }
            if pane == SidePane::Loaded && picked {
                docking.show(SidePane::Code, window, cx);
            }
            docking.show(pane, window, cx);
        });
    }

    /// How wide the side is in `window`, or `None` while every pane is
    /// hidden.
    pub fn width(&self, window: &Window, cx: &App) -> Option<Pixels> {
        let docking = self.docking.read(cx);
        let wanted = docking.width().unwrap_or(px(WIDTH));
        (!docking.is_empty(cx)).then(|| allowed(wanted, window))
    }
}

/// The width nearest to `wanted` that leaves the Transcript room in
/// `window`.
fn allowed(wanted: Pixels, window: &Window) -> Pixels {
    let most = window.viewport_size().width - px(LEAST_TRANSCRIPT);
    wanted.min(most).max(px(LEAST_WIDTH))
}

impl Docked for SidePanels {
    type Pane = SidePane;

    const WINDOW: &'static str = "main";

    fn arrangement() -> PanelState {
        let key = docking::Pane::key;
        let panels = [SidePane::Scope, SidePane::Sources, SidePane::Loaded].map(key);
        hidden(column([
            (tabs(panels), 0.),
            (docking::pane(key(SidePane::Code)), 0.),
        ]))
    }

    fn render_pane(
        &mut self,
        pane: SidePane,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match pane {
            SidePane::Scope => self.scope.clone().into_any_element(),
            SidePane::Sources => self.sources.clone().into_any_element(),
            SidePane::Loaded => self.loaded.clone().into_any_element(),
            SidePane::Code => self.loaded.read(cx).source().clone().into_any_element(),
        }
    }
}

/// What a drag on the side's border carries.
struct Border;

impl Render for SidePanels {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &cx.global::<Look>().palette;
        div()
            .relative()
            .h_full()
            .flex_none()
            .when_some(self.width(window, cx), |this, width| this.w(width))
            .border_l_1()
            .border_color(palette.border)
            .child(self.docking.clone())
            .child(
                div()
                    .id("side-border")
                    .absolute()
                    .left(px(-GRIP))
                    .top_0()
                    .bottom_0()
                    .w(px(GRIP * 2.))
                    .cursor_col_resize()
                    .hover(|this| this.bg(palette.accent_soft))
                    .on_drag(Border, |_, _, _, cx| cx.new(|_| Empty)),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<Border>, window, cx| {
                    let wanted = window.viewport_size().width - event.event.position.x;
                    let width = allowed(wanted, window);
                    this.docking
                        .update(cx, |docking, cx| docking.set_width(width, cx));
                }),
            )
    }
}
