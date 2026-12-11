//! Docking: the panes of a window, which the person can drag beside, above
//! or onto one another, resize, hide and zoom. A window starts as it was
//! last left.
//!
//! A view with panes implements [`Docked`] and draws each pane itself, from
//! its own state. It holds a [`Docking`], which arranges them.

use std::cell::Cell;
use std::fmt::Debug;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::assets::IconName;
use gpui::component::dock::{
    BasePanel, BasePanelView, DockArea, DockAreaState, DockEvent, DockLayout, DockPlacement,
    DockSkin, PaneNode, PaneRef, Panel, PanelControl, PanelEvent, PanelId, PanelInfo, PanelState,
    PanelStyle, panel_handle,
};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Axis, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement, Pixels, Render, Size, Styled,
    Subscription, Task, WeakEntity, Window, canvas, div, px,
};

mod saved;

use super::Look;

/// How long after a change the arrangement is saved. By then it has been
/// drawn, so the sizes saved are those on screen.
const SAVE_AFTER: Duration = Duration::from_millis(400);

/// The least of a row or column its parts of no set size get between them.
const LEAST_REST: f32 = 0.4;

/// The least of a row or column the parts showing keep when the hidden ones
/// in it are shown. Those can want it all once the window has got smaller.
const LEAST_SHOWN: f32 = 0.1;

/// One of the panes of a window.
pub trait Pane: Copy + Debug + PartialEq + 'static {
    /// Every pane of the window, in the order menus list them.
    const ALL: &'static [Self];

    /// The name saved arrangements know it by. It must never change.
    fn key(self) -> &'static str;

    /// What menus call it.
    fn name(self) -> &'static str;

    /// Whether it can be hidden. The pane a window is about can't.
    fn hides(self) -> bool {
        true
    }
}

/// A view whose parts are panes.
pub trait Docked: Render {
    /// Its panes.
    type Pane: Pane;

    /// The name its arrangement is saved under. It must never change.
    const WINDOW: &'static str;

    /// How the panes start, made with [`row()`], [`column()`], [`tabs`] and
    /// [`pane`].
    fn arrangement() -> PanelState;

    /// Draws what a pane holds.
    ///
    /// # Arguments
    ///
    /// * `pane` - Which one.
    /// * `window`, `cx` - The window, and this view's context.
    fn render_pane(
        &mut self,
        pane: Self::Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement;
}

/// What the panes tell the view they belong to.
#[derive(Clone, Copy, Debug)]
pub enum DockingEvent {
    /// Nothing in the panes needs the keyboard: a pane took it, as when the
    /// space around its tabs is clicked, or the pane that had it, or a field
    /// in it, was hidden. A field in a pane that takes it doesn't count.
    /// Comes again each time the panes are drawn until something takes the
    /// keyboard from them.
    KeyboardFree,
}

/// The room in `window` for panes that fill it, less a title bar, and a
/// toolbar and status bar that are together about as tall.
pub fn below_bars(window: &Window) -> Size<Pixels> {
    let mut room = window.viewport_size();
    room.height -= px(super::TITLE_BAR_HEIGHT * 2.);
    room
}

/// A pane by itself in an arrangement.
pub fn pane(key: &str) -> PanelState {
    PanelState::new(key)
}

/// Panes in one place, behind tabs, the first one showing.
pub fn tabs<'a>(keys: impl IntoIterator<Item = &'a str>) -> PanelState {
    let mut tabs = PanelState::new("TabPanel");
    tabs.info = PanelInfo::tabs(0);
    tabs.children = keys.into_iter().map(pane).collect();
    tabs
}

/// Parts side by side, each with its width, or 0 for what is left over.
pub fn row(parts: impl IntoIterator<Item = (PanelState, f32)>) -> PanelState {
    split(Axis::Horizontal, parts)
}

/// Parts one above another, each with its height, or 0 for what is left
/// over.
pub fn column(parts: impl IntoIterator<Item = (PanelState, f32)>) -> PanelState {
    split(Axis::Vertical, parts)
}

/// `part`, hidden until it is asked for.
pub fn hidden(mut part: PanelState) -> PanelState {
    match part.info {
        PanelInfo::Panel(_) => part.info = visibility(true),
        PanelInfo::Stack { .. } | PanelInfo::Tabs { .. } => {
            part.children = part.children.into_iter().map(hidden).collect();
        }
    }
    part
}

fn split(axis: Axis, parts: impl IntoIterator<Item = (PanelState, f32)>) -> PanelState {
    let (children, sizes): (Vec<_>, Vec<_>) = parts
        .into_iter()
        .map(|(part, size)| (part, px(size)))
        .unzip();
    let mut split = PanelState::new("StackPanel");
    split.info = PanelInfo::stack(sizes, axis);
    split.children = children;
    split
}

/// Gives the parts left at 0 an equal share of what the sized ones leave of
/// `room`, and never less than [`LEAST_REST`] of it between them. Without a
/// size of its own a part would be saved with a placeholder for one, should
/// the arrangement be saved before it is drawn.
fn fill(state: &mut PanelState, room: Size<Pixels>) {
    let PanelInfo::Stack { sizes, axis } = &mut state.info else {
        return;
    };
    let across = *axis == 0;
    let total = if across { room.width } else { room.height };
    let taken = sizes.iter().fold(px(0.), |sum, size| sum + *size);
    let unsized_parts = sizes.iter().filter(|size| **size == px(0.)).count().max(1);
    let share = (total - taken).max(total * LEAST_REST) / unsized_parts as f32;
    for (size, child) in sizes.iter_mut().zip(&mut state.children) {
        if *size == px(0.) {
            *size = share;
        }
        let room = match across {
            true => gpui::size(*size, room.height),
            false => gpui::size(room.width, *size),
        };
        fill(child, room);
    }
}

/// Which parts of a split share its room.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sharing {
    /// The ones showing, as on screen.
    Shown,
    /// All of them, as if none were hidden. Arrangements are saved like
    /// this, so that a pane comes back to the room it had.
    All,
}

/// Scales the sizes in `state` to fill `room`, in the same proportions.
///
/// The dock goes by the sizes it is given and the ones it has measured,
/// which stop adding up to the window's as panes are hidden and shown. With
/// [`Sharing::Shown`] a hidden part keeps the size it wants for later.
fn fit(state: &mut PanelState, room: Size<Pixels>, sharing: Sharing) {
    let gone: Vec<bool> = state.children.iter().map(is_hidden).collect();
    let PanelInfo::Stack { sizes, axis } = &mut state.info else {
        return;
    };
    let across = *axis == 0;
    let total = if across { room.width } else { room.height };
    let sum = |sizes: &[Pixels], hidden: bool| {
        sizes
            .iter()
            .zip(&gone)
            .filter(|(_, gone)| **gone == hidden)
            .fold(px(0.), |sum, (size, _)| sum + *size)
    };
    let (shown, away) = (sum(sizes, false), sum(sizes, true));
    let kept = match sharing {
        Sharing::Shown => px(0.),
        Sharing::All => away.min(total * (1. - LEAST_SHOWN)),
    };
    let scale = |room: Pixels, of: Pixels| if of > px(0.) { room / of } else { 1. };
    let shown_scale = scale(total - kept, shown);
    let away_scale = match sharing {
        // A split with nothing showing is itself hidden, sizes and all.
        Sharing::All if shown > px(0.) => scale(kept, away),
        Sharing::All | Sharing::Shown => 1.,
    };
    for ((size, gone), child) in sizes.iter_mut().zip(&gone).zip(&mut state.children) {
        *size *= if *gone { away_scale } else { shown_scale };
        let room = match across {
            true => gpui::size(*size, room.height),
            false => gpui::size(room.width, *size),
        };
        fit(child, room, sharing);
    }
}

/// What an arrangement keeps of a pane itself.
fn visibility(hidden: bool) -> PanelInfo {
    PanelInfo::panel(serde_json::json!({ "hidden": hidden }))
}

/// The keys of the panes an arrangement hides.
fn hidden_in(state: &PanelState) -> Vec<&str> {
    match &state.info {
        PanelInfo::Panel(info) if info["hidden"] == true => vec![&state.panel_name],
        PanelInfo::Panel(_) => Vec::new(),
        PanelInfo::Stack { .. } | PanelInfo::Tabs { .. } => {
            state.children.iter().flat_map(hidden_in).collect()
        }
    }
}

/// Whether every pane in part of an arrangement is hidden.
fn is_hidden(part: &PanelState) -> bool {
    match &part.info {
        PanelInfo::Panel(info) => info["hidden"] == true,
        PanelInfo::Stack { .. } | PanelInfo::Tabs { .. } => part.children.iter().all(is_hidden),
    }
}

/// Hides or shows the pane `key` in an arrangement.
fn set_hidden(state: &mut PanelState, key: &str, hidden: bool) {
    if state.panel_name == key {
        state.info = visibility(hidden);
    }
    for child in &mut state.children {
        set_hidden(child, key, hidden);
    }
}

/// Builds the layout an arrangement describes, of the panes `find` knows.
fn layout(
    state: &PanelState,
    find: &impl Fn(&str) -> Option<Arc<dyn BasePanelView>>,
    cx: &App,
) -> DockLayout {
    let tabs_of = |panes: &[PanelState]| {
        panes
            .iter()
            .filter_map(|pane| find(&pane.panel_name))
            .fold(DockLayout::tabs(), |tabs, pane| tabs.panel_view(pane, cx))
    };
    match &state.info {
        PanelInfo::Stack { sizes, axis } => {
            let split = match axis {
                0 => DockLayout::h_split(),
                _ => DockLayout::v_split(),
            };
            state
                .children
                .iter()
                .enumerate()
                .fold(split, |split, (index, child)| {
                    let size = sizes.get(index).copied().filter(|size| *size > px(0.));
                    split.child(layout(child, find, cx), size)
                })
        }
        PanelInfo::Tabs { active_index } => tabs_of(&state.children).active_index(*active_index),
        PanelInfo::Panel(_) => tabs_of(std::slice::from_ref(state)),
    }
}

/// One pane as the dock holds it: its title and menu, around what the view
/// it belongs to draws.
struct PaneView<V: Docked> {
    view: WeakEntity<V>,
    docking: WeakEntity<Docking<V>>,
    pane: V::Pane,
    hidden: bool,
    focus: FocusHandle,
    _view: Subscription,
}

impl<V: Docked> PaneView<V> {
    fn new(
        pane: V::Pane,
        view: &Entity<V>,
        docking: WeakEntity<Docking<V>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            view: view.downgrade(),
            docking,
            pane,
            hidden: false,
            focus: cx.focus_handle(),
            _view: cx.observe(view, |_, _, cx| cx.notify()),
        }
    }
}

impl<V: Docked> EventEmitter<PanelEvent> for PaneView<V> {}

impl<V: Docked> Focusable for PaneView<V> {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl<V: Docked> Render for PaneView<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane;
        let content = self
            .view
            .update(cx, |view, cx| view.render_pane(pane, window, cx));
        div()
            .track_focus(&self.focus)
            .size_full()
            .overflow_hidden()
            .children(content.ok())
    }
}

impl<V: Docked> BasePanel for PaneView<V> {
    fn panel_name(&self) -> &'static str {
        self.pane.key()
    }

    /// A pane is hidden rather than closed, so that it keeps its place.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn visible(&self, _: &App) -> bool {
        !self.hidden
    }

    fn dump(&self, _: &App) -> PanelState {
        let mut state = pane(self.pane.key());
        state.info = visibility(self.hidden);
        state
    }
}

impl<V: Docked> Panel for PaneView<V> {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The library's tab takes the keyboard when it is pressed, to move
        // between tabs with the arrow keys, unless something in it has dealt
        // with the press. So the name does, over all of the tab: the negative
        // margin lets its padding cover the tab's own.
        let reach = px(12.);
        div()
            .m(-reach)
            .p(reach)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .text_size(cx.global::<Look>().font_size * 0.86)
            .child(self.pane.name())
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn dropdown_menu(
        &mut self,
        menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> PopupMenu {
        let (docking, pane) = (self.docking.clone(), self.pane);
        let menu = menu.when(pane.hides(), |menu| {
            let docking = docking.clone();
            menu.item(PopupMenuItem::new("Hide").on_click(move |_, window, cx| {
                let _ = docking.update(cx, |docking, cx| docking.hide(pane, window, cx));
            }))
        });
        menu.item(reset_item(docking))
    }
}

/// The panes of one window, as the person has arranged them.
pub struct Docking<V: Docked> {
    area: Entity<DockArea>,
    panes: Vec<Entity<PaneView<V>>>,
    /// The room the panes have, once they have been on screen. Until then
    /// none has a size worth saving, as when a script opens before the
    /// designer's own panes show.
    ///
    /// A `Cell` since it is measured while drawing, when nothing can borrow
    /// this mutably.
    room: Rc<Cell<Option<Size<Pixels>>>>,
    /// The room they should have, for before they are drawn.
    expected_room: Size<Pixels>,
    /// How wide the person made the part of the window the panes are in,
    /// where they don't fill it.
    width: Option<Pixels>,
    /// Whether the arrangement changed since it was last saved.
    changed: bool,
    saving: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl<V: Docked> EventEmitter<DockingEvent> for Docking<V> {}

impl<V: Docked> Docking<V> {
    /// The panes of the view being made, arranged as they were last left.
    ///
    /// # Arguments
    ///
    /// * `room` - About how much room they will have, such as
    ///   [`below_bars`], to size them for before they are drawn.
    /// * `window` - The window they are in.
    /// * `cx` - The context of the view they belong to.
    pub fn open(room: Size<Pixels>, window: &mut Window, cx: &mut Context<V>) -> Entity<Self> {
        let view = cx.entity();
        cx.new(|cx| Self::new(view, room, window, cx))
    }

    fn new(
        view: Entity<V>,
        room: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let docking = cx.weak_entity();
        let panes = V::Pane::ALL
            .iter()
            .map(|pane| cx.new(|cx| PaneView::new(*pane, &view, docking.clone(), cx)))
            .collect();
        let (area, skin) = DockSkin::dock_area(V::WINDOW, Some(saved::VERSION), window, cx);
        // A pane on its own looks like one among tabs, and drags the same.
        skin.set_panel_style(PanelStyle::TabBar, cx);
        let subscriptions = vec![
            cx.subscribe(&area, |this: &mut Self, _, event, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    if this.room.get().is_some() {
                        this.save_soon(cx);
                    }
                    cx.notify();
                }
            }),
            // A change made just before the window closes or jake quits is
            // saved then, without the wait.
            cx.on_release(|this, cx| this.save(cx)),
            cx.on_app_quit(|this, cx| {
                this.save(cx);
                std::future::ready(())
            }),
        ];
        let mut docking = Self {
            area,
            panes,
            room: Rc::default(),
            expected_room: room,
            width: None,
            changed: false,
            saving: Task::ready(()),
            _subscriptions: subscriptions,
        };
        let keys: Vec<&str> = V::Pane::ALL.iter().map(|pane| pane.key()).collect();
        let saved = saved::path().and_then(|path| saved::read(&path, V::WINDOW, &keys));
        let state = match saved {
            Some(saved) => {
                docking.width = saved.width.map(px);
                saved.layout.center
            }
            None => docking.starting_arrangement(),
        };
        docking.arrange(state, window, cx);
        docking
    }

    /// The room the panes have, or should have before they are drawn.
    fn room(&self) -> Size<Pixels> {
        self.room.get().unwrap_or(self.expected_room)
    }

    /// How the panes start, sized for the window.
    fn starting_arrangement(&self) -> PanelState {
        let mut state = V::arrangement();
        fill(&mut state, self.room());
        state
    }

    /// Where the panes are now.
    fn arrangement(&self, cx: &App) -> DockAreaState {
        let mut state = self.area.read(cx).dump(cx);
        fit(&mut state.center, self.room(), Sharing::All);
        state
    }

    /// Puts the panes where `state` says.
    fn arrange(&mut self, mut state: PanelState, window: &mut Window, cx: &mut Context<Self>) {
        fit(&mut state, self.room(), Sharing::Shown);
        let hidden = hidden_in(&state);
        for pane in &self.panes {
            pane.update(cx, |pane, cx| {
                pane.hidden = pane.pane.hides() && hidden.contains(&pane.pane.key());
                cx.notify();
            });
        }
        let find = |key: &str| {
            let found = V::Pane::ALL.iter().position(|pane| pane.key() == key)?;
            Some(panel_handle(self.panes[found].clone()))
        };
        let center = layout(&state, &find, cx);
        self.area
            .update(cx, |area, cx| area.set_center(center, window, cx));
    }

    fn pane(&self, pane: V::Pane) -> Option<&Entity<PaneView<V>>> {
        let found = V::Pane::ALL.iter().position(|one| *one == pane)?;
        self.panes.get(found)
    }

    /// Whether a pane is in the window, though another tab may cover it.
    pub fn is_shown(&self, pane: V::Pane, cx: &App) -> bool {
        self.pane(pane).is_some_and(|pane| !pane.read(cx).hidden)
    }

    /// Whether a pane is in the window with no tab over it, and no other
    /// pane zoomed to fill the window.
    pub fn is_in_front(&self, pane: V::Pane, cx: &App) -> bool {
        let Some(id) = self.pane(pane).map(|view| PanelId::from(view.entity_id())) else {
            return false;
        };
        if self.is_covered(id, cx) {
            return false;
        }
        let area = self.area.read(cx);
        let tabs = area
            .layout(DockPlacement::Center)
            .and_then(|tree| tree.find_node(tree.find_panel_node(id)?))
            .map(PaneNode::kind);
        let Some(PaneRef::Tabs { panels, active_ix }) = tabs else {
            return false;
        };
        let shown = |id: &&PanelId| area.panel(**id).is_some_and(|panel| panel.visible(cx));
        // In place of a hidden one the dock shows the first that isn't.
        let front = panels.get(active_ix).filter(shown);
        front.or_else(|| panels.iter().find(shown)) == Some(&id)
    }

    /// Whether a pane other than `id`, or the tabs it is among, is zoomed
    /// to fill the window.
    fn is_covered(&self, id: PanelId, cx: &App) -> bool {
        let area = self.area.read(cx);
        let Some(zoomed) = area.zoomed_group() else {
            return false;
        };
        let node = area
            .layout(DockPlacement::Center)
            .and_then(|tree| tree.find_panel_node(id));
        node != Some(zoomed)
    }

    /// Whether the dock, or a pane rather than something in it, has the
    /// keyboard.
    fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.area.focus_handle(cx).is_focused(window)
            || self
                .panes
                .iter()
                .any(|pane| pane.read(cx).focus.is_focused(window))
    }

    /// Whether every pane is hidden.
    pub fn is_empty(&self, cx: &App) -> bool {
        self.panes.iter().all(|pane| pane.read(cx).hidden)
    }

    /// How wide the person made the part of the window the panes are in, or
    /// `None` when they haven't.
    pub fn width(&self) -> Option<Pixels> {
        self.width
    }

    /// Takes the width the person gives the part of the window the panes
    /// are in, and keeps it with the layout.
    pub fn set_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
        self.width = Some(width);
        self.save_soon(cx);
        cx.notify();
    }

    /// Shows a pane where it was last, over the tabs beside it.
    pub fn show(&mut self, pane: V::Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.set_hidden(pane, false, window, cx);
        self.raise(pane, window, cx);
    }

    /// Puts a pane over the tabs beside it, unless it is hidden. A pane
    /// zoomed over it zooms out.
    pub fn raise(&mut self, pane: V::Pane, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.pane(pane).filter(|view| !view.read(cx).hidden) else {
            return;
        };
        let id = PanelId::from(view.entity_id());
        let covered = self.is_covered(id, cx);
        self.area.update(cx, |area, cx| {
            if covered {
                area.set_zoomed_out(window, cx);
            }
            area.select_panel(id, window, cx);
        });
    }

    /// Hides a pane, which keeps its place for later.
    pub fn hide(&mut self, pane: V::Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.set_hidden(pane, true, window, cx);
    }

    fn set_hidden(
        &mut self,
        pane: V::Pane,
        hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_shown(pane, cx) != hidden || (hidden && !pane.hides()) {
            return;
        }
        // Read before it goes, while the last frame still has it.
        let had_keyboard = hidden
            && self
                .pane(pane)
                .is_some_and(|view| view.read(cx).focus.contains_focused(window, cx));
        let mut state = self.arrangement(cx);
        set_hidden(&mut state.center, pane.key(), hidden);
        // A pane that fills the window would cover the one shown, or leave
        // the window empty when it is the one hidden.
        self.area
            .update(cx, |area, cx| area.set_zoomed_out(window, cx));
        self.arrange(state.center, window, cx);
        if had_keyboard {
            cx.emit(DockingEvent::KeyboardFree);
        }
        self.save_soon(cx);
        cx.notify();
    }

    /// Puts every pane back where it starts. One that starts hidden stays
    /// if it is showing.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.area
            .update(cx, |area, cx| area.set_zoomed_out(window, cx));
        self.width = None;
        let mut state = self.starting_arrangement();
        for &pane in V::Pane::ALL.iter().filter(|pane| self.is_shown(**pane, cx)) {
            set_hidden(&mut state, pane.key(), false);
        }
        self.arrange(state, window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.changed = true;
        self.saving = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| this.save(cx));
        });
    }

    fn save(&mut self, cx: &App) {
        if self.room.get().is_none() || !std::mem::take(&mut self.changed) {
            return;
        }
        let layout = saved::Saved {
            layout: self.arrangement(cx),
            width: self.width.map(f32::from),
        };
        let saved = saved::path().map(|path| saved::write(&path, V::WINDOW, &layout));
        if let Some(Err(err)) = saved {
            log::error!("could not save where the panes are: {err:#}");
        }
    }
}

impl<V: Docked> Render for Docking<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Checked on every draw, as `on_focus` compares one frame with the
        // next. A view that takes the keyboard back from a pane loses it again
        // if the pane takes it twice before the next frame, and that is no
        // change from one to the other. And checked again once the frame is
        // done, as an input event handled with it may have moved the keyboard
        // on, such as into a field.
        if self.has_keyboard(window, cx) {
            cx.defer_in(window, |this, window, cx| {
                if this.has_keyboard(window, cx) {
                    cx.emit(DockingEvent::KeyboardFree);
                }
            });
        }
        let room = self.room.clone();
        let measure = canvas(
            move |bounds, _, _| room.set(Some(bounds.size)),
            |_, _, _, _| (),
        )
        .absolute()
        .size_full();
        div()
            .relative()
            .size_full()
            .child(measure)
            .child(self.area.clone())
    }
}

/// Gives the keyboard to `focus` whenever the panes leave it free, so that
/// a view's keys keep working after the pane that had them is hidden.
///
/// # Arguments
///
/// * `docking` - The view's panes.
/// * `focus` - What takes the keyboard, such as the view's own handle.
/// * `window` - The window they are in.
/// * `cx` - The view's context.
///
/// # Returns
///
/// The subscription, which the view keeps for as long as it should.
pub fn hand_keyboard_to<V: Docked>(
    docking: &Entity<Docking<V>>,
    focus: FocusHandle,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Subscription {
    cx.subscribe_in(
        docking,
        window,
        move |_, _, event, window, cx| match event {
            DockingEvent::KeyboardFree => window.focus(&focus, cx),
        },
    )
}

/// The button whose menu shows, hides and resets a window's panes.
///
/// # Arguments
///
/// * `docking` - The window's panes.
pub fn panes_button<V: Docked>(docking: &Entity<Docking<V>>) -> impl IntoElement + use<V> {
    let docking = docking.downgrade();
    super::icon_button("panes", IconName::PanelsTopLeft)
        .tooltip("Show, hide or reset the panes")
        .dropdown_menu(move |menu, _, cx| {
            let listed = V::Pane::ALL.iter().filter(|pane| pane.hides());
            let menu = listed.fold(menu, |menu, &pane| {
                let shown = docking
                    .read_with(cx, |docking, cx| docking.is_shown(pane, cx))
                    .unwrap_or_default();
                let docking = docking.clone();
                menu.item(PopupMenuItem::new(pane.name()).checked(shown).on_click(
                    move |_, window, cx| {
                        let _ = docking.update(cx, |docking, cx| match shown {
                            true => docking.hide(pane, window, cx),
                            false => docking.show(pane, window, cx),
                        });
                    },
                ))
            });
            menu.separator().item(reset_item(docking.clone()))
        })
}

/// The menu item that puts a window's panes back where they start.
fn reset_item<V: Docked>(docking: WeakEntity<Docking<V>>) -> PopupMenuItem {
    PopupMenuItem::new("Reset Layout").on_click(move |_, window, cx| {
        let _ = docking.update(cx, |docking, cx| docking.reset(window, cx));
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_part_of_an_arrangement_hides_each_pane_in_it() {
        let state = row([
            (pane("graph"), 0.),
            (hidden(column([(tabs(["data", "output"]), 0.)])), 300.),
        ]);

        assert_eq!(hidden_in(&state), ["data", "output"]);
    }

    fn sizes(state: &PanelState) -> Vec<Pixels> {
        match &state.info {
            PanelInfo::Stack { sizes, .. } => sizes.clone(),
            PanelInfo::Tabs { .. } | PanelInfo::Panel(_) => Vec::new(),
        }
    }

    #[test]
    fn a_hidden_part_keeps_the_room_it_comes_back_to() {
        let saved = row([
            (pane("graph"), 200.),
            (hidden(pane("code")), 300.),
            (column([(pane("data"), 100.), (pane("output"), 300.)]), 500.),
        ]);
        let room = gpui::size(px(1000.), px(400.));

        let mut on_screen = saved.clone();
        fit(&mut on_screen, room, Sharing::Shown);
        let mut again = on_screen.clone();
        fit(&mut again, room, Sharing::All);

        let filled = sizes(&on_screen);
        assert_eq!(filled[1], px(300.));
        assert!((filled[0] + filled[2] - px(1000.)).abs() < px(0.01));
        for (again, saved) in sizes(&again).into_iter().zip(sizes(&saved)) {
            assert!((again - saved).abs() < px(0.01), "{again} is not {saved}");
        }
    }

    #[test]
    fn sizes_follow_the_window() {
        let mut state = row([
            (pane("graph"), 600.),
            (column([(pane("data"), 100.), (pane("output"), 300.)]), 200.),
        ]);

        fit(&mut state, gpui::size(px(400.), px(200.)), Sharing::Shown);

        assert_eq!(sizes(&state), [px(300.), px(100.)]);
        assert_eq!(sizes(&state.children[1]), [px(50.), px(150.)]);
    }

    #[test]
    fn a_hidden_part_wanting_everything_leaves_room_for_the_rest() {
        let mut state = row([(pane("graph"), 400.), (hidden(pane("code")), 2000.)]);

        fit(&mut state, gpui::size(px(1000.), px(400.)), Sharing::All);

        assert_eq!(sizes(&state), [px(100.), px(900.)]);
    }

    #[test]
    fn a_pane_is_hidden_and_shown_where_it_is() {
        let mut state = row([(tabs(["data", "output"]), 0.), (pane("graph"), 0.)]);

        set_hidden(&mut state, "data", true);
        assert_eq!(hidden_in(&state), ["data"]);
        assert!(!is_hidden(&state.children[0]));

        set_hidden(&mut state, "output", true);
        assert!(is_hidden(&state.children[0]));

        set_hidden(&mut state, "data", false);
        assert_eq!(hidden_in(&state), ["output"]);
    }

    #[test]
    fn parts_without_a_size_share_what_is_left() {
        let mut state = row([
            (column([(pane("graph"), 0.), (pane("code"), 200.)]), 0.),
            (pane("data"), 0.),
            (pane("output"), 300.),
        ]);

        fill(&mut state, gpui::size(px(1100.), px(700.)));

        assert_eq!(sizes(&state), [px(400.), px(400.), px(300.)]);
        assert_eq!(sizes(&state.children[0]), [px(500.), px(200.)]);
    }

    #[test]
    fn a_small_window_still_leaves_room_for_the_rest() {
        let mut state = row([(pane("graph"), 0.), (pane("output"), 900.)]);

        fill(&mut state, gpui::size(px(1000.), px(700.)));

        assert_eq!(sizes(&state), [px(400.), px(900.)]);
    }
}

/// Tests that draw a window, which need gpui's test platform.
#[cfg(all(test, feature = "snapshot"))]
mod window_tests {
    use gpui::{Modifiers, TestAppContext, point};

    use super::*;
    use crate::settings::Settings;
    use crate::ui::MonoFonts;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Part {
        List,
        Text,
    }

    impl Pane for Part {
        const ALL: &'static [Self] = &[Self::List, Self::Text];

        fn key(self) -> &'static str {
            match self {
                Self::List => "list",
                Self::Text => "text",
            }
        }

        fn name(self) -> &'static str {
            self.key()
        }
    }

    /// A view whose panes all start hidden, and which takes the keyboard
    /// when they leave it free. The text pane has a field.
    struct Parts {
        docking: Entity<Docking<Self>>,
        focus: FocusHandle,
        field: FocusHandle,
        _keyboard: Subscription,
    }

    impl Parts {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            let docking = Docking::open(below_bars(window), window, cx);
            let focus = cx.focus_handle();
            Self {
                _keyboard: hand_keyboard_to(&docking, focus.clone(), window, cx),
                docking,
                focus,
                field: cx.focus_handle(),
            }
        }
    }

    impl Docked for Parts {
        type Pane = Part;

        const WINDOW: &'static str = "test";

        fn arrangement() -> PanelState {
            hidden(column([(pane("list"), 0.), (pane("text"), 0.)]))
        }

        fn render_pane(&mut self, part: Part, _: &mut Window, _: &mut Context<Self>) -> AnyElement {
            let pane = div().size_full();
            match part {
                Part::List => pane,
                Part::Text => pane.child(div().h(px(20.)).track_focus(&self.field)),
            }
            .into_any_element()
        }
    }

    impl Render for Parts {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.docking.clone()
        }
    }

    /// A window of [`Parts`], with the keyboard.
    fn open(cx: &mut TestAppContext) -> (Entity<Parts>, &mut gpui::VisualTestContext) {
        cx.update(|cx| {
            gpui::init(cx);
            let look = Look::new(&Settings::default(), true, &MonoFonts::new("", &[]));
            cx.set_global(look);
        });
        let (parts, cx) = cx.add_window_view(Parts::new);
        // A window without the keyboard never says where in it the focus is.
        cx.update(|window, _| window.activate_window());
        (parts, cx)
    }

    #[gpui::test]
    fn panes_show_before_they_were_drawn_and_hand_back_the_keyboard(cx: &mut TestAppContext) {
        let (parts, cx) = open(cx);
        let docking = cx.read(|cx| parts.read(cx).docking.clone());
        assert!(cx.read(|cx| docking.read(cx).is_empty(cx)));
        let show = |part, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                docking.update(cx, |docking, cx| docking.show(part, window, cx));
            });
            cx.run_until_parked();
        };
        let hide = |part, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                docking.update(cx, |docking, cx| docking.hide(part, window, cx));
            });
            cx.run_until_parked();
        };
        let focus = |handle: &dyn Fn(&Parts) -> FocusHandle, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| handle(parts.read(cx)).focus(window, cx));
            cx.run_until_parked();
        };
        let focused = |handle: &dyn Fn(&Parts) -> FocusHandle, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| handle(parts.read(cx)).is_focused(window))
        };

        show(Part::Text, cx);

        let in_front = |part, cx: &mut gpui::VisualTestContext| {
            cx.read(|cx| docking.read(cx).is_in_front(part, cx))
        };
        assert!(in_front(Part::Text, cx) && !in_front(Part::List, cx));
        assert!(!focused(&|parts| parts.focus.clone(), cx));

        cx.simulate_click(point(px(200.), px(200.)), Modifiers::none());
        cx.run_until_parked();

        assert!(focused(&|parts| parts.focus.clone(), cx));

        focus(&|parts| parts.field.clone(), cx);
        hide(Part::Text, cx);

        assert!(cx.read(|cx| docking.read(cx).is_empty(cx)));
        assert!(focused(&|parts| parts.focus.clone(), cx));

        // Something outside the panes keeps the keyboard.
        show(Part::Text, cx);
        let outside = cx.update(|window, cx| {
            let outside = cx.focus_handle();
            outside.focus(window, cx);
            outside
        });
        hide(Part::Text, cx);

        assert!(cx.update(|window, _| outside.is_focused(window)));
    }

    #[gpui::test]
    fn a_pane_shown_over_a_zoomed_one_zooms_it_out(cx: &mut TestAppContext) {
        let (parts, cx) = open(cx);
        let docking = cx.read(|cx| parts.read(cx).docking.clone());
        cx.update(|window, cx| {
            docking.update(cx, |docking, cx| {
                docking.show(Part::List, window, cx);
                docking.show(Part::Text, window, cx);
            });
        });
        cx.run_until_parked();
        let in_front = |part, cx: &mut gpui::VisualTestContext| {
            cx.read(|cx| docking.read(cx).is_in_front(part, cx))
        };
        assert!(in_front(Part::List, cx) && in_front(Part::Text, cx));

        cx.update(|window, cx| {
            let area = docking.read(cx).area.clone();
            let list = docking
                .read(cx)
                .pane(Part::List)
                .map(|view| view.entity_id());
            let node = area
                .read(cx)
                .layout(DockPlacement::Center)
                .and_then(|tree| tree.find_panel_node(PanelId::from(list.expect("a list pane"))));
            area.update(cx, |area, cx| {
                area.set_zoomed_in(node.expect("the list's tabs"), window, cx);
            });
        });
        cx.run_until_parked();

        assert!(in_front(Part::List, cx) && !in_front(Part::Text, cx));

        cx.update(|window, cx| {
            docking.update(cx, |docking, cx| docking.show(Part::Text, window, cx));
        });
        cx.run_until_parked();

        assert!(cx.read(|cx| !docking.read(cx).area.read(cx).is_zoomed()));
        assert!(in_front(Part::Text, cx));
    }
}
