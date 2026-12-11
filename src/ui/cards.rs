//! What the Pipeline Designer's two canvases draw alike: the card of a
//! Stage or of a script's element, and the grid behind the cards. The empty
//! state of the panes around them is here too.

use std::ops::Range;

use gpui::assets::IconName;
use gpui::component::Icon;
use gpui::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia};
use gpui::{
    AnyElement, Bounds, Div, Hsla, IntoElement, ParentElement, Pixels, Point, SharedString, Styled,
    Window, canvas, div, fill, point, px, size,
};

use super::script_graph::{DETAIL_SCALE, NAME_SCALE, STANDARD_FONT_SIZE};
use super::{Look, MonoText as _};
use crate::script::Kind;

/// How far apart the grid's dots are.
const GRID_STEP: f32 = 24.;
/// How wide a dot of the grid is.
const GRID_DOT: f32 = 1.5;

/// What a card says and how it stands out.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Face {
    /// The command, or an expression's text.
    pub(super) name: SharedString,
    /// The rest of its text.
    pub(super) detail: SharedString,
    /// What it passed on, or how it is doing, in `note_color`.
    pub(super) note: SharedString,
    pub(super) note_color: Hsla,
    /// The color of the bar at its left, which says what kind it is.
    pub(super) bar: Hsla,
    /// The ring around the card, for one picked, running or failed.
    pub(super) ring: Option<Hsla>,
}

/// How much bigger than at the standard text size cards and graphs are
/// drawn, so that they hold their text at any size.
pub(super) fn scale(look: &Look) -> f32 {
    f32::from(look.font_size) / STANDARD_FONT_SIZE
}

/// The color that stands for what a card runs.
pub(super) fn kind_color(kind: Kind, look: &Look) -> Hsla {
    let palette = &look.palette;
    match kind {
        Kind::Command => palette.accent,
        Kind::Custom => palette.success,
        Kind::External => palette.waiting,
        Kind::Expression => palette.faint,
    }
}

/// The card for `face`, which fills whatever is given its size and place.
///
/// # Arguments
///
/// * `face` - What it says.
/// * `look` - The look.
pub(super) fn card(face: Face, look: &Look) -> Div {
    let palette = &look.palette;
    let line = |text: SharedString, scale: f32, color: Hsla| {
        div()
            .truncate()
            .text_size(look.font_size * scale)
            .text_color(color)
            .child(text)
    };
    div()
        .relative()
        .size_full()
        .flex()
        .gap_2()
        .p(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(face.ring.unwrap_or(palette.border))
        .bg(palette.surface)
        .shadow_sm()
        // A second line inside the border rather than a wider border, so
        // that the text stays put as cards are picked.
        .children(face.ring.map(|color| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(7.))
                .border_1()
                .border_color(color)
        }))
        .child(
            div()
                .w(px(3.))
                .h_full()
                .flex_none()
                .rounded_full()
                .bg(face.bar),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    line(face.name, NAME_SCALE, palette.ink)
                        .mono_text(look)
                        .font_weight(gpui::FontWeight::SEMIBOLD),
                )
                .child(line(face.detail, DETAIL_SCALE, palette.muted).mono_text(look))
                .child(line(face.note, DETAIL_SCALE, face.note_color)),
        )
}

/// A grid of dots behind the cards of a canvas that scrolls. It covers the
/// element it is in.
///
/// # Arguments
///
/// * `color` - The dots' color.
pub(super) fn grid(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint_grid(bounds, color, window),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Draws the dots in view, however big the canvas is.
fn paint_grid(canvas: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let view = window.content_mask().bounds.intersect(&canvas);
    let (from, to) = (
        view.origin - canvas.origin,
        view.bottom_right() - canvas.origin,
    );
    for row in steps(from.y, to.y) {
        for column in steps(from.x, to.x) {
            let at: Point<Pixels> =
                canvas.origin + point(px(GRID_STEP * column as f32), px(GRID_STEP * row as f32));
            let dot = Bounds::new(at, size(px(GRID_DOT), px(GRID_DOT)));
            window.paint_quad(fill(dot, color));
        }
    }
}

/// Which dots of a row or column lie between `from` and `to`. The first
/// would be on the canvas's edge, so it is left out.
fn steps(from: Pixels, to: Pixels) -> Range<usize> {
    // A negative number turns into 0 here, as `as` stops at the type's ends.
    let first = (f32::from(from) / GRID_STEP).ceil() as usize;
    let end = (f32::from(to) / GRID_STEP).ceil() as usize;
    first.max(1)..end
}

/// What a pane shows while it has nothing: an icon over a few words.
///
/// # Arguments
///
/// * `icon` - What the pane is for, as a picture.
/// * `text` - What will show there, and how to get it.
/// * `look` - The look.
pub(super) fn empty(icon: IconName, text: impl Into<SharedString>, look: &Look) -> AnyElement {
    let palette = &look.palette;
    Empty::new()
        .size_full()
        .p_3()
        .header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .child(Icon::new(icon).size(px(22.)).text_color(palette.faint)),
                )
                .description(
                    EmptyDescription::new().child(
                        div()
                            .text_size(look.font_size * 0.86)
                            .text_color(palette.muted)
                            .child(text.into()),
                    ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_draws_only_the_dots_in_view() {
        assert_eq!(steps(px(0.), px(100.)), 1..5);
        assert_eq!(steps(px(240.), px(300.)), 10..13);
        assert_eq!(steps(px(-50.), px(48.)), 1..2);
        assert!(steps(px(300.), px(200.)).is_empty());
    }
}
