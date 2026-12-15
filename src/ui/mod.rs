//! The window: menus, toolbar, transcript, prompt editor and status bar.

pub mod actions;
mod ask;
mod cards;
mod chart;
mod chips;
mod code_view;
mod command_search;
pub mod docking;
mod editor;
mod effects;
mod history_search;
mod inspector;
mod join;
mod loaded;
pub mod palette;
mod picture;
mod scope;
mod script_debugger;
mod script_graph;
mod side;
mod sources;
mod strings;
mod table;
mod terminal;
mod text;
mod trace;
mod tutorial;
mod workspace;
pub mod writes;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, Div, ElementId, EntityId, Font, FontFallbacks, FontFeatures, Global, Hsla,
    InteractiveElement, IntoElement, ListOffset, ListState, ParentElement, Pixels, Point,
    ScrollEvent, ScrollHandle, SharedString, Styled, UniformListScrollHandle, Window, canvas, div,
    fill, font, linear_color_stop, linear_gradient, point, px, size,
};
use nu_protocol::TableMode;

pub mod designer;
pub use palette::Palette;
pub use terminal::TERMINAL_CONTEXT;
pub use workspace::Workspace;

/// Height of the title bar that holds the toolbar.
pub(crate) const TITLE_BAR_HEIGHT: f32 = 44.;

/// How big a new window opens.
const WINDOW_SIZE: (f32, f32) = (1180., 780.);

/// The options every jake window opens with.
///
/// # Arguments
///
/// * `bounds` - Where it opens, or `None` for the middle of the screen.
/// * `focus` - Whether it takes the keyboard when it opens.
/// * `cx` - The app.
///
/// # Returns
///
/// The window's options: size, title bar and app id.
pub fn window_options(
    bounds: Option<gpui::Bounds<gpui::Pixels>>,
    focus: bool,
    cx: &gpui::App,
) -> gpui::WindowOptions {
    let (width, height) = WINDOW_SIZE;
    let bounds = bounds.map_or_else(
        || gpui::WindowBounds::centered(None, gpui::size(px(width), px(height)), cx),
        gpui::WindowBounds::Windowed,
    );
    gpui::WindowOptions {
        focus,
        window_bounds: Some(bounds),
        window_min_size: Some(gpui::size(px(560.), px(360.))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("jake".into()),
            traffic_light_position: Some(gpui::point(px(12.), px(14.))),
            ..gpui::component::TitleBar::title_bar_options()
        }),
        app_id: Some(crate::icon::APP_ID.into()),
        #[cfg(target_os = "linux")]
        icon: crate::icon::window_icon(),
        ..gpui::component::TitleBar::window_options()
    }
}

use crate::model::{BlockId, Line};
use crate::settings::{NestedDoubleClick, Settings, TableStyle};

/// Hands out ids for the Blocks jake makes itself, such as a nested value or
/// a comparison. They count down from the top, away from the engine's ids,
/// and every view that makes Blocks shares one counter.
#[derive(Clone, Debug)]
pub(crate) struct LocalIds(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl Default for LocalIds {
    fn default() -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
            u64::MAX,
        )))
    }
}

impl LocalIds {
    /// A fresh id.
    pub(crate) fn next(&self) -> BlockId {
        BlockId(self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Lines of styled text, one selectable line each, whose element ids start
/// with `id`.
pub(crate) fn lines_element(
    id: impl Into<SharedString>,
    lines: &[Line],
    look: &Look,
) -> gpui::AnyElement {
    lines_column(id.into(), lines, look, false)
}

/// Lines of styled text, one under another, each wrapping at the width it
/// is given rather than running past it, as a long pipeline does.
///
/// # Arguments
///
/// * `id` - Prefix for each line's element id.
/// * `lines` - The lines to show.
/// * `look` - The colors and fonts to draw with.
pub(crate) fn wrapped_lines_element(
    id: impl Into<SharedString>,
    lines: &[Line],
    look: &Look,
) -> gpui::AnyElement {
    lines_column(id.into(), lines, look, true)
}

/// The column [`lines_element`] and [`wrapped_lines_element`] build.
fn lines_column(id: SharedString, lines: &[Line], look: &Look, wrap: bool) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_col()
        .children(lines.iter().enumerate().map(|(index, line)| {
            let (text, highlights) = text::styled_line(line, look);
            gpui::div()
                .when(!wrap, |line| line.whitespace_nowrap())
                .child(
                    gpui::base::SelectableText::new((id.clone(), index), text)
                        .highlights(highlights),
                )
        }))
        .into_any_element()
}

/// The button under a capped block that grows it to the viewport, or
/// shrinks it back.
fn expand_button(block: BlockId, expanded: bool) -> Button {
    let (icon, label) = if expanded {
        (IconName::Minimize2, "Collapse")
    } else {
        (IconName::Maximize2, "Expand")
    };
    icon_button(("expand", block.0), icon).label(label)
}

/// The footer button that switches a table Block between Drawn and Text.
///
/// # Arguments
///
/// * `block` - The block, for the button's id.
/// * `showing_text` - Whether the block shows Text now, so the button
///   offers Drawn.
fn view_button(block: BlockId, showing_text: bool) -> Button {
    let (icon, label) = if showing_text {
        (IconName::LayoutDashboard, "Drawn")
    } else {
        (IconName::SquareTerminal, "Text")
    };
    icon_button(("view", block.0), icon).label(label)
}

/// A small button with an icon and no frame.
fn icon_button(id: impl Into<ElementId>, icon: IconName) -> Button {
    Button::new(id).ghost().xsmall().icon(Icon::new(icon))
}

/// The small button that closes or removes what it sits on.
fn close_button(id: impl Into<ElementId>, tooltip: &'static str) -> Button {
    icon_button(id, IconName::Close).tooltip(tooltip)
}

/// A framed panel under a Block or an Entry, headed by its icon, its title
/// and the button that closes it.
fn panel(icon: Icon, title: impl Into<SharedString>, close: Button, look: &Look) -> Div {
    let palette = &look.palette;
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_2()
        .rounded(px(6.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.surface)
        .text_size(look.font_size * 0.86)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icon.xsmall())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(palette.ink)
                        .child(title.into()),
                )
                .child(close),
        )
}

/// How many lines tall the fade at a scrolling block's edge is.
const FADE_LINES: f32 = 1.5;

/// The scrolling content of a capped block, read each time its edge fades
/// paint, so they follow the scroll. Both kinds are handles to shared state,
/// so a clone scrolls the same rows.
#[derive(Clone)]
pub(super) enum Scroller {
    /// A `uniform_list` or a scrolling `div`.
    Handle(ScrollHandle),
    /// A `list` whose rows have their own heights.
    List(ListState),
}

impl From<&UniformListScrollHandle> for Scroller {
    fn from(handle: &UniformListScrollHandle) -> Self {
        Self::Handle(handle.0.borrow().base_handle.clone())
    }
}

/// Where a Block's rows were scrolled to, to put them back.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Top {
    /// A [`ScrollHandle`]'s vertical offset.
    Offset(Pixels),
    /// A `list`'s first row, and how far into it.
    Row(ListOffset),
}

/// A Block's rows as last painted.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Painted {
    /// The visible area.
    viewport: Bounds<Pixels>,
    /// How much content lies above it.
    above: Pixels,
    /// How much content lies below it.
    below: Pixels,
    /// Where the rows were scrolled to.
    top: Top,
}

impl Painted {
    /// Whether the rows can move for a wheel event's vertical delta, which
    /// is positive toward the top.
    fn can_scroll(&self, delta_y: Pixels) -> bool {
        match delta_y > Pixels::ZERO {
            true => self.above > Pixels::ZERO,
            false => self.below > Pixels::ZERO,
        }
    }
}

impl Scroller {
    /// The rows as laid out now.
    fn painted(&self) -> Painted {
        // Scroll offsets are zero or negative: content moves up as it scrolls.
        let (viewport, above, max, top) = match self {
            Self::Handle(handle) => (
                handle.bounds(),
                -handle.offset().y,
                handle.max_offset().y,
                Top::Offset(handle.offset().y),
            ),
            Self::List(list) => (
                list.viewport_bounds(),
                -list.scroll_px_offset_for_scrollbar().y,
                list.max_offset_for_scrollbar().y,
                Top::Row(list.logical_scroll_top()),
            ),
        };
        Painted {
            viewport,
            above,
            below: max - above,
            top,
        }
    }

    /// Puts the rows back where `top`, from [`Self::painted`], says they were.
    fn scroll_back(&self, top: Top) {
        match (self, top) {
            (Self::Handle(handle), Top::Offset(y)) => {
                handle.set_offset(point(handle.offset().x, y));
            }
            (Self::List(list), Top::Row(row)) => list.scroll_to(row),
            // Each Scroller records its own kind of top.
            (Self::Handle(_), Top::Row(_)) | (Self::List(_), Top::Offset(_)) => {}
        }
    }
}

/// How strongly an edge fades when `hidden` of the content lies past it:
/// not at all when nothing does, deepening over the first `depth` of it so
/// the fade doesn't pop in at the first pixel scrolled.
fn fade_strength(hidden: Pixels, depth: Pixels) -> f32 {
    if hidden <= Pixels::ZERO || depth <= Pixels::ZERO {
        return 0.;
    }
    (hidden / depth).min(1.)
}

/// How long after a wheel event the gesture it belongs to still counts as
/// under way. A trackpad sends events many times a second, momentum included,
/// and so does a wheel turned steadily.
const GESTURE_GAP: Duration = Duration::from_millis(300);

/// What a wheel gesture scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelOwner {
    /// The Transcript, the whole window's Entries.
    Transcript,
    /// One Block's rows.
    Block(EntityId),
}

/// What the wheel gesture under way scrolls, and when its last event came.
///
/// A gesture stays with what it started on. Content moves under a pointer
/// that stays put, so otherwise a Block sliding under the pointer would take
/// over a fling of the Transcript, and a fling of a Block's rows would carry
/// on into the Transcript at the last row.
#[derive(Debug, Default)]
struct WheelLatch(Option<(WheelOwner, Instant)>);

impl Global for WheelLatch {}

impl WheelLatch {
    /// What the event at `now` scrolls: the gesture under way's owner, or
    /// `new` when none is under way.
    fn claim(&mut self, now: Instant, new: WheelOwner) -> WheelOwner {
        let owner = match self.0 {
            Some((owner, last)) if now.duration_since(last) < GESTURE_GAP => owner,
            _ => new,
        };
        self.0 = Some((owner, now));
        owner
    }
}

/// A wheel event's vertical delta, positive toward the top, when it leads:
/// only such an event scrolls the Transcript or decides a gesture. An empty
/// one, such as a trackpad sends as fingers land or lift, or a sideways one
/// gives `None`.
fn leading_vertical(event: &ScrollEvent, window: &Window) -> Option<Pixels> {
    vertical_lead(event.delta.pixel_delta(window.line_height()))
}

/// The vertical part of `delta` when it is larger than the sideways part.
fn vertical_lead(delta: Point<Pixels>) -> Option<Pixels> {
    (delta.y.abs() > delta.x.abs()).then_some(delta.y)
}

/// Records that the Transcript scrolled on a wheel event no Block kept, so
/// the rest of the gesture scrolls the Transcript too.
///
/// # Arguments
///
/// * `event` - The wheel event.
/// * `window` - The window, for its line height.
/// * `cx` - The app, which holds the gesture under way.
// `&mut Window` because GPUI hands every wheel listener one.
pub(super) fn transcript_scrolled(event: &ScrollEvent, window: &mut Window, cx: &mut App) {
    if leading_vertical(event, window).is_some() {
        cx.default_global::<WheelLatch>().0 = Some((WheelOwner::Transcript, Instant::now()));
    }
}

/// Makes `area` a Block's scrolling part: its edges fade where more rows
/// lie past them, and a wheel gesture over it scrolls only the Block while
/// its rows can move that way. A gesture the Transcript started stays with
/// the Transcript.
///
/// # Arguments
///
/// * `area` - The element that holds the scrolling rows and covers them.
/// * `block` - The Block's view, to tell its gestures from others'.
/// * `scroller` - The scrolling rows.
/// * `background` - The color behind the rows, which the fades blend into.
/// * `look` - Sets how tall the fades are.
///
/// # Returns
///
/// `area`, with the wheel handled and the fades painted over the rows.
pub(super) fn scroll_area<E: InteractiveElement + ParentElement>(
    area: E,
    block: EntityId,
    scroller: Scroller,
    background: Hsla,
    look: &Look,
) -> E {
    // `Rc<Cell<_>>` is a shared slot both closures hold: the fades record
    // each paint in it and the wheel listener reads it back.
    let painted = Rc::new(Cell::new(None));
    let wheel = {
        let scroller = scroller.clone();
        let painted = painted.clone();
        move |event: &ScrollEvent, window: &mut Window, cx: &mut App| {
            keep_wheel(event, block, &scroller, painted.get(), window, cx);
        }
    };
    // `area` registers its listener before its children do, so it hears the
    // event after the rows scrolled and before the Transcript does.
    area.on_scroll(wheel)
        .child(edge_fades(scroller, painted, background, look))
}

/// Decides what a wheel event over a Block's rows scrolls, once the rows
/// have scrolled for it: the rows alone, or else the Transcript, with the
/// rows put back.
fn keep_wheel(
    event: &ScrollEvent,
    block: EntityId,
    scroller: &Scroller,
    painted: Option<Painted>,
    window: &Window,
    cx: &mut App,
) {
    let Some(painted) = painted else {
        return;
    };
    // A sideways scroll is the rows' own, and the Transcript has none.
    let Some(delta_y) = leading_vertical(event, window) else {
        return;
    };
    if !painted.viewport.contains(&event.position) {
        return;
    }
    let rows = WheelOwner::Block(block);
    let new = match painted.can_scroll(delta_y) {
        true => rows,
        false => WheelOwner::Transcript,
    };
    let owner = cx.default_global::<WheelLatch>().claim(Instant::now(), new);
    if owner != rows {
        scroller.scroll_back(painted.top);
    }
    if owner != WheelOwner::Transcript {
        cx.stop_propagation();
    }
}

/// Fades the top or bottom edge of a block's scrolling content into its
/// background wherever more content lies past that edge, so a block cut off
/// at its cap shows that it scrolls. Each paint also records the rows in
/// `painted`, for [`keep_wheel`].
fn edge_fades(
    scroller: Scroller,
    painted: Rc<Cell<Option<Painted>>>,
    background: Hsla,
    look: &Look,
) -> impl IntoElement {
    let depth = look.line_height() * FADE_LINES;
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            let now = scroller.painted();
            painted.set(Some(now));
            let viewport = now.viewport;
            let depth = depth.min(viewport.size.height / 3.);
            // A gradient's angle points from its first stop to its last: 0
            // runs up to the top edge, 180 down to the bottom one.
            for (hidden, top, angle) in [
                (now.above, viewport.top(), 0.),
                (now.below, viewport.bottom() - depth, 180.),
            ] {
                let strength = fade_strength(hidden, depth);
                if strength == 0. {
                    continue;
                }
                let band = Bounds::new(
                    point(viewport.left(), top),
                    size(viewport.size.width, depth),
                );
                let gradient = linear_gradient(
                    angle,
                    linear_color_stop(background.opacity(0.), 0.),
                    linear_color_stop(background.opacity(strength), 1.),
                );
                window.paint_quad(fill(band, gradient));
            }
        },
    )
    .absolute()
    .size_0()
}

/// Monospace fonts to try, best first. Every Nerd Font build comes before
/// any plain font, since nushell prompts often draw their glyphs. Nerd Fonts
/// shortens `... Nerd Font Mono` to `... NFM` on Windows.
const MONO_FONTS: [&str; 16] = [
    "JetBrainsMono Nerd Font Mono",
    "JetBrainsMono NFM",
    "FiraCode Nerd Font Mono",
    "FiraCode NFM",
    "CaskaydiaMono Nerd Font Mono",
    "CaskaydiaMono NFM",
    "Cascadia Mono NF",
    "JetBrains Mono",
    "Fira Code",
    "Cascadia Mono",
    "Monaspace Neon",
    "SF Mono",
    "Menlo",
    "Consolas",
    "DejaVu Sans Mono",
    "Liberation Mono",
];

/// The Nerd Font that holds only the icons, the best to fall back on.
const SYMBOLS_NERD_FONT: &str = "Symbols Nerd Font Mono";

/// The monospace font the OS always has.
#[cfg(target_os = "macos")]
const SYSTEM_MONO_FONT: &str = "Menlo";
#[cfg(windows)]
const SYSTEM_MONO_FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", windows)))]
const SYSTEM_MONO_FONT: &str = "DejaVu Sans Mono";

/// Whether a font family is a Nerd Font build, which draws the icons
/// prompts use.
fn is_nerd_font(family: &str) -> bool {
    family.contains("Nerd Font") || [" NF", " NFM", " NFP"].iter().any(|s| family.ends_with(s))
}

/// Whether a font family is a monospace Nerd Font build worth offering as
/// the font, rather than a proportional or icons-only one.
fn is_nerd_mono(family: &str) -> bool {
    !family.starts_with("Symbols")
        && [" Nerd Font Mono", " NFM", " NF"]
            .iter()
            .any(|s| family.ends_with(s))
}

/// The monospace fonts installed, and the one jake draws code, output and
/// prompts in.
#[derive(Clone, Debug, PartialEq)]
pub struct MonoFonts {
    /// What the Settings menu offers: jake's list, then any other monospace
    /// Nerd Font, then the chosen font, as installed.
    pub choices: Vec<SharedString>,
    /// The font in use.
    pub family: SharedString,
    /// Fonts for the glyphs `family` lacks: an installed Nerd Font, so
    /// prompt icons never draw as boxes, then the system's monospace font.
    pub fallbacks: FontFallbacks,
}

impl MonoFonts {
    /// Reads the installed fonts and picks from them.
    ///
    /// # Arguments
    ///
    /// * `preferred` - The font the user chose, or empty for the best one.
    /// * `cx` - The app, for the installed fonts.
    pub fn installed(preferred: &str, cx: &App) -> Self {
        Self::new(preferred, &cx.text_system().all_font_names())
    }

    /// Picks `preferred` when it is installed, otherwise the first installed
    /// font of jake's list, otherwise the system's.
    ///
    /// # Arguments
    ///
    /// * `preferred` - The font the user chose, or empty for the best one.
    /// * `installed` - The installed font families, in any order.
    pub fn new(preferred: &str, installed: &[String]) -> Self {
        let installed: HashSet<&str> = installed.iter().map(String::as_str).collect();
        let family = std::iter::once(preferred)
            .chain(MONO_FONTS)
            .find(|name| installed.contains(name))
            .unwrap_or(SYSTEM_MONO_FONT);
        let mut nerd_monos: Vec<&str> = installed
            .iter()
            .copied()
            .filter(|name| is_nerd_mono(name) && !MONO_FONTS.contains(name))
            .collect();
        // A `HashSet` iterates in no fixed order; the menu wants one.
        nerd_monos.sort_unstable();
        let mut choices: Vec<SharedString> = MONO_FONTS
            .into_iter()
            .filter(|name| installed.contains(name))
            .chain(nerd_monos)
            .map(|name| SharedString::from(name.to_string()))
            .collect();
        if !choices.iter().any(|choice| choice.as_ref() == family) {
            choices.push(family.to_string().into());
        }
        // The icons-only font, then a monospace build, so icons keep to the
        // grid; by name among equals, for the same pick on every run.
        let nerd = installed
            .iter()
            .copied()
            .filter(|name| is_nerd_font(name))
            .min_by_key(|name| (*name != SYMBOLS_NERD_FONT, !is_nerd_mono(name), *name));
        let fallbacks = nerd
            .into_iter()
            .chain([SYSTEM_MONO_FONT])
            .map(str::to_string)
            .collect();
        Self {
            choices,
            family: family.to_string().into(),
            fallbacks: FontFallbacks::from_fonts(fallbacks),
        }
    }
}

/// Styles text in jake's monospace font, with the fonts that fill its gaps.
pub trait MonoText: Styled + Sized {
    /// Sets the monospace font and its fallbacks for this element and its
    /// children.
    ///
    /// # Arguments
    ///
    /// * `look` - The look, for the font.
    fn mono_text(mut self, look: &Look) -> Self {
        let style = self.text_style();
        style.font_family = Some(look.mono_font.clone());
        style.font_fallbacks = Some(look.mono_fallbacks.clone());
        self
    }
}

impl<T: Styled> MonoText for T {}

/// The lines of a table drawn in [`TableStyle::Lines`], read from
/// `$env.config.table.mode`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableLines {
    /// A frame around the whole table.
    pub outer: bool,
    /// Lines between columns.
    pub vertical: bool,
    /// A line under the header.
    pub header: bool,
    /// Lines between rows.
    pub rows: bool,
    /// Corner radius of the frame.
    pub radius: f32,
    /// Line thickness.
    pub weight: f32,
}

impl TableLines {
    /// The lines a nushell table mode draws, as near as lines in a GUI get.
    pub fn from_mode(mode: TableMode) -> Self {
        let lines = |outer, vertical, header, rows, radius, weight| Self {
            outer,
            vertical,
            header,
            rows,
            radius,
            weight,
        };
        match mode {
            TableMode::Rounded | TableMode::AsciiRounded => lines(true, true, true, false, 8., 1.),
            TableMode::Single | TableMode::Reinforced => lines(true, true, true, false, 0., 1.),
            TableMode::Heavy => lines(true, true, true, false, 0., 2.),
            TableMode::Double => lines(true, true, true, false, 0., 2.),
            TableMode::Basic | TableMode::Thin | TableMode::Dots => {
                lines(true, true, true, true, 0., 1.)
            }
            TableMode::BasicCompact | TableMode::Markdown => lines(true, true, true, false, 0., 1.),
            TableMode::Compact | TableMode::Frameless | TableMode::Psql | TableMode::WithLove => {
                lines(false, true, true, false, 0., 1.)
            }
            TableMode::CompactDouble => lines(false, true, true, false, 0., 2.),
            TableMode::Light | TableMode::Restructured => lines(false, false, true, false, 0., 1.),
            TableMode::None => lines(false, false, false, false, 0., 1.),
        }
    }
}

/// How everything is drawn right now. Every view reads it; the workspace
/// rewrites it when settings, the appearance or the window size change.
#[derive(Clone, Debug)]
pub struct Look {
    /// Colors.
    pub palette: Palette,
    /// The interface font.
    pub ui_font: SharedString,
    /// The monospace font for code, text output, prompts and monospace
    /// tables.
    pub mono_font: SharedString,
    /// The fonts for glyphs `mono_font` lacks.
    pub mono_fallbacks: FontFallbacks,
    /// Base text size.
    pub font_size: Pixels,
    /// How tables are drawn.
    pub table_style: TableStyle,
    /// The lines of `table.mode`, for [`TableStyle::Lines`].
    pub table_lines: TableLines,
    /// `table.abbreviated_row_count`.
    pub abbreviated_rows: Option<usize>,
    /// Whether number cells get data bars.
    pub data_bars: bool,
    /// What a double-click on a nested list or record does.
    pub nested_double_click: NestedDoubleClick,
    /// Whether a result's headers show a funnel for the Value Checklist.
    pub column_funnels: bool,
    /// Whether Tab offers the columns of the data reaching the caret.
    pub column_completion: bool,
    /// Whether alt-dragging a literal in the Prompt Editor steps it.
    pub scrub: bool,
    /// Whether alt over a cell marks the code that made its value.
    pub cell_origin: bool,
    /// Whether the Prompt Editor shows Signature Help.
    pub signature_help: bool,
    /// The tallest an output block grows before it scrolls on its own.
    pub block_max_height: Pixels,
    /// The transcript's height, which an expanded block fills.
    pub viewport_height: Pixels,
    /// The advance of one monospace character.
    pub cell_width: Pixels,
}

impl Global for Look {}

impl Look {
    /// The look for `settings` before the window is measured.
    ///
    /// # Arguments
    ///
    /// * `settings` - The user's settings.
    /// * `dark` - Whether to draw dark.
    /// * `mono` - The monospace font to use.
    pub fn new(settings: &Settings, dark: bool, mono: &MonoFonts) -> Self {
        let font_size = px(settings.font_size);
        Self {
            palette: Palette::for_dark(dark),
            ui_font: ".SystemUIFont".into(),
            mono_font: mono.family.clone(),
            mono_fallbacks: mono.fallbacks.clone(),
            font_size,
            table_style: settings.table_style,
            table_lines: TableLines::from_mode(TableMode::Rounded),
            abbreviated_rows: None,
            data_bars: settings.data_bars,
            nested_double_click: settings.nested_double_click,
            column_funnels: settings.column_funnels,
            column_completion: settings.column_completion,
            scrub: settings.scrub,
            cell_origin: settings.cell_origin,
            signature_help: settings.signature_help,
            block_max_height: px(480.),
            viewport_height: px(720.),
            cell_width: font_size * 0.6,
        }
    }

    /// The height of one line of text.
    pub fn line_height(&self) -> Pixels {
        (self.font_size * 1.45).round()
    }

    /// The monospace font.
    pub fn mono(&self) -> Font {
        Font {
            fallbacks: Some(self.mono_fallbacks.clone()),
            ..font(self.mono_font.clone())
        }
    }

    /// The font table cells are drawn in: the interface font with tabular
    /// digits for the card, the monospace font otherwise.
    pub fn table_font(&self) -> Font {
        if self.table_style.monospace() {
            return self.mono();
        }
        Font {
            features: FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)])),
            ..font(self.ui_font.clone())
        }
    }

    /// A look for tests, which never touch fonts.
    #[cfg(test)]
    pub fn test() -> Self {
        let mono = MonoFonts {
            choices: Vec::new(),
            family: "Menlo".into(),
            fallbacks: FontFallbacks::default(),
        };
        Self::new(&Settings::default(), false, &mono)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_modes_map_to_lines() {
        let rounded = TableLines::from_mode(TableMode::Rounded);
        let none = TableLines::from_mode(TableMode::None);
        let heavy = TableLines::from_mode(TableMode::Heavy);

        assert!(rounded.outer && rounded.vertical && rounded.radius > 0.);
        assert!(!none.outer && !none.vertical && !none.header);
        assert_eq!(heavy.weight, 2.);
    }

    #[test]
    fn an_edge_fades_only_with_content_past_it_and_deepens_over_its_depth() {
        let depth = px(30.);

        assert_eq!(fade_strength(px(0.), depth), 0.);
        assert_eq!(fade_strength(px(-4.), depth), 0.);
        assert_eq!(fade_strength(px(15.), depth), 0.5);
        assert_eq!(fade_strength(px(300.), depth), 1.);
        assert_eq!(fade_strength(px(10.), Pixels::ZERO), 0.);
    }

    #[test]
    fn a_wheel_gesture_stays_with_what_it_started_on_until_it_pauses() {
        let mut latch = WheelLatch::default();
        let start = Instant::now();
        let block = WheelOwner::Block(EntityId::from(1_u64));

        let first = latch.claim(start, WheelOwner::Transcript);
        let during = latch.claim(start + Duration::from_millis(100), block);
        let still = latch.claim(start + Duration::from_millis(350), block);
        let after_a_pause = latch.claim(start + Duration::from_millis(700), block);

        assert_eq!(first, WheelOwner::Transcript);
        assert_eq!(during, WheelOwner::Transcript);
        assert_eq!(still, WheelOwner::Transcript, "each event keeps it going");
        assert_eq!(after_a_pause, block);
    }

    #[test]
    fn an_empty_or_sideways_wheel_event_decides_nothing() {
        assert_eq!(vertical_lead(point(px(0.), px(0.))), None);
        assert_eq!(vertical_lead(point(px(3.), px(1.))), None);
        assert_eq!(vertical_lead(point(px(2.), px(2.))), None);
        assert_eq!(vertical_lead(point(px(1.), px(-10.))), Some(px(-10.)));
    }

    #[test]
    fn rows_can_scroll_only_toward_content_past_an_edge() {
        let at_top = Painted {
            viewport: Bounds::default(),
            above: Pixels::ZERO,
            below: px(200.),
            top: Top::Offset(Pixels::ZERO),
        };
        let at_bottom = Painted {
            above: px(200.),
            below: Pixels::ZERO,
            ..at_top
        };

        assert!(at_top.can_scroll(px(-10.)), "down, toward the rows below");
        assert!(!at_top.can_scroll(px(10.)));
        assert!(at_bottom.can_scroll(px(10.)));
        assert!(!at_bottom.can_scroll(px(-10.)));
    }

    fn installed(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_nerd_font_wins_over_a_plain_font_listed_before_it() {
        let fonts = installed(&["Arial", "JetBrains Mono", "Cascadia Mono NF", "Consolas"]);

        let mono = MonoFonts::new("", &fonts);

        assert_eq!(mono.family, "Cascadia Mono NF");
        assert_eq!(
            mono.fallbacks.fallback_list(),
            ["Cascadia Mono NF", SYSTEM_MONO_FONT]
        );
    }

    #[test]
    fn the_chosen_font_wins_and_is_offered_when_installed() {
        let fonts = installed(&["Hack", "JetBrains Mono", "Symbols Nerd Font Mono"]);

        let chosen = MonoFonts::new("Hack", &fonts);
        let missing = MonoFonts::new("Iosevka", &fonts);

        assert_eq!(chosen.family, "Hack");
        assert_eq!(chosen.choices, ["JetBrains Mono", "Hack"]);
        assert_eq!(
            chosen.fallbacks.fallback_list(),
            [SYMBOLS_NERD_FONT, SYSTEM_MONO_FONT],
            "the icons-only Nerd Font is the best fallback"
        );
        assert_eq!(missing.family, "JetBrains Mono");
    }

    #[test]
    fn other_monospace_nerd_fonts_are_offered_in_order() {
        let fonts = installed(&[
            "Hack Nerd Font Mono",
            "Hack Nerd Font Propo",
            "FiraCode Nerd Font Mono",
            "Cascadia Code NF",
            "Symbols Nerd Font Mono",
        ]);

        let mono = MonoFonts::new("", &fonts);

        assert_eq!(
            mono.choices,
            [
                "FiraCode Nerd Font Mono",
                "Cascadia Code NF",
                "Hack Nerd Font Mono"
            ]
        );
    }

    #[test]
    fn without_known_fonts_the_system_font_draws() {
        let mono = MonoFonts::new("", &installed(&["Arial"]));

        assert_eq!(mono.family, SYSTEM_MONO_FONT);
        assert_eq!(mono.fallbacks.fallback_list(), [SYSTEM_MONO_FONT]);
    }

    #[test]
    fn nerd_font_names_are_recognized() {
        assert!(is_nerd_font("JetBrainsMono NFM"));
        assert!(is_nerd_font("Hack Nerd Font Propo"));
        assert!(!is_nerd_font("JetBrains Mono"));
        assert!(is_nerd_mono("Cascadia Mono NF"));
        assert!(!is_nerd_mono("Hack Nerd Font Propo"));
        assert!(!is_nerd_mono("Symbols Nerd Font Mono"));
    }
}
