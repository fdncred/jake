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
    BasePanel, BasePanelView, DockArea, DockAreaState, DockEvent, DockLayout, DockSkin, Panel,
    PanelControl, PanelEvent, PanelId, PanelInfo, PanelState, PanelStyle, panel_handle,
};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::{
    AnyElement, App, AppContext as _, Axis, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement, Pixels, Render, Size, Styled,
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
    _view_changed: Subscription,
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
        div()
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
        if !self.pane.hides() {
            return menu;
        }
        let (docking, pane) = (self.docking.clone(), self.pane);
        menu.item(PopupMenuItem::new("Hide").on_click(move |_, window, cx| {
            let _ = docking.update(cx, |docking, cx| docking.set_hidden(pane, true, window, cx));
        }))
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
    /// Whether the arrangement changed since it was last saved.
    changed: bool,
    saving: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl<V: Docked> Docking<V> {
    /// The panes of the view being made, arranged as they were last left.
    ///
    /// # Arguments
    ///
    /// * `window` - The window they are in.
    /// * `cx` - The context of the view they belong to.
    pub fn open(window: &mut Window, cx: &mut Context<V>) -> Entity<Self> {
        let view = cx.entity();
        cx.new(|cx| Self::new(view, window, cx))
    }

    fn new(view: Entity<V>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let docking = cx.weak_entity();
        let panes = V::Pane::ALL
            .iter()
            .map(|pane| {
                cx.new(|cx| PaneView {
                    view: view.downgrade(),
                    docking: docking.clone(),
                    pane: *pane,
                    hidden: false,
                    focus: cx.focus_handle(),
                    _view_changed: cx.observe(&view, |_, _, cx| cx.notify()),
                })
            })
            .collect();
        let (area, skin) = DockSkin::dock_area(V::WINDOW, Some(saved::VERSION), window, cx);
        // A pane on its own looks like one among tabs, and drags the same.
        skin.set_panel_style(PanelStyle::TabBar, cx);
        let subscriptions = vec![
            cx.subscribe(&area, |this: &mut Self, _, event, cx| {
                if this.room.get().is_some() && matches!(event, DockEvent::LayoutChanged) {
                    this.save_soon(cx);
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
            changed: false,
            saving: Task::ready(()),
            _subscriptions: subscriptions,
        };
        let keys: Vec<&str> = V::Pane::ALL.iter().map(|pane| pane.key()).collect();
        let saved = saved::path().and_then(|path| saved::read(&path, V::WINDOW, &keys));
        let state = saved.unwrap_or_else(|| docking.starting_arrangement(window));
        docking.arrange(state, window, cx);
        docking
    }

    /// The room the panes have, or a guess before they are drawn.
    fn room(&self, window: &Window) -> Size<Pixels> {
        self.room.get().unwrap_or_else(|| {
            let mut room = window.viewport_size();
            // Less the title bar, and a toolbar and status bar that are
            // together about as tall.
            room.height -= px(super::TITLE_BAR_HEIGHT * 2.);
            room
        })
    }

    /// How the panes start, sized for the window.
    fn starting_arrangement(&self, window: &Window) -> PanelState {
        let mut state = V::arrangement();
        fill(&mut state, self.room(window));
        state
    }

    /// Where the panes are now, or `None` before they have been on screen.
    fn arrangement(&self, cx: &App) -> Option<DockAreaState> {
        let room = self.room.get()?;
        let mut state = self.area.read(cx).dump(cx);
        fit(&mut state.center, room, Sharing::All);
        Some(state)
    }

    /// Puts the panes where `state` says.
    fn arrange(&mut self, mut state: PanelState, window: &mut Window, cx: &mut Context<Self>) {
        fit(&mut state, self.room(window), Sharing::Shown);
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
    fn is_shown(&self, pane: V::Pane, cx: &App) -> bool {
        self.pane(pane).is_some_and(|pane| !pane.read(cx).hidden)
    }

    /// Shows a pane where it was last, over the tabs beside it.
    pub fn show(&mut self, pane: V::Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.set_hidden(pane, false, window, cx);
        self.raise(pane, window, cx);
    }

    /// Puts a pane over the tabs beside it, unless it is hidden.
    pub fn raise(&mut self, pane: V::Pane, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.pane(pane).filter(|view| !view.read(cx).hidden) else {
            return;
        };
        let id = PanelId::from(view.entity_id());
        self.area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
    }

    /// Hides or shows a pane. A hidden one keeps its place for later.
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
        let Some(mut state) = self.arrangement(cx) else {
            return;
        };
        set_hidden(&mut state.center, pane.key(), hidden);
        // A pane that fills the window would cover the one shown, or leave
        // the window empty when it is the one hidden.
        self.area
            .update(cx, |area, cx| area.set_zoomed_out(window, cx));
        self.arrange(state.center, window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Puts every pane back where it starts.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.area
            .update(cx, |area, cx| area.set_zoomed_out(window, cx));
        self.arrange(self.starting_arrangement(window), window, cx);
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
        if !std::mem::take(&mut self.changed) {
            return;
        }
        let Some(state) = self.arrangement(cx) else {
            return;
        };
        let saved = saved::path().map(|path| saved::write(&path, V::WINDOW, &state));
        if let Some(Err(err)) = saved {
            log::error!("could not save where the panes are: {err:#}");
        }
    }
}

impl<V: Docked> Render for Docking<V> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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
                            true => docking.set_hidden(pane, true, window, cx),
                            false => docking.show(pane, window, cx),
                        });
                    },
                ))
            });
            let docking = docking.clone();
            menu.separator()
                .item(
                    PopupMenuItem::new("Reset Layout").on_click(move |_, window, cx| {
                        let _ = docking.update(cx, |docking, cx| docking.reset(window, cx));
                    }),
                )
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
