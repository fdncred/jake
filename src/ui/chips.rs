//! The chips the builders pick columns and options with, and the labelled
//! rows they sit in.

use gpui::component::Sizable as _;
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::{AnyElement, App, ElementId, IntoElement, ParentElement, Styled, div, px};

use super::Look;

/// A labelled row of chips.
pub(super) fn chip_row(
    label: &'static str,
    look: &Look,
    chips: Vec<AnyElement>,
) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .gap_2()
        .child(
            div()
                .w(px(72.))
                .flex_none()
                .pt(px(2.))
                .text_color(look.palette.muted)
                .child(label),
        )
        .child(div().flex().flex_wrap().gap_1().children(chips))
}

/// A column or option to pick, in the accent color once picked.
pub(super) fn chip(
    id: impl Into<ElementId>,
    label: &str,
    picked: bool,
    look: &Look,
    cx: &App,
) -> Button {
    let chip = Button::new(id).xsmall().outline().label(label.to_string());
    match picked {
        true => {
            let accent = look.palette.accent;
            chip.custom(
                ButtonCustomVariant::new(cx)
                    .color(accent)
                    .foreground(accent)
                    .hover(accent.opacity(0.3))
                    .active(accent.opacity(0.4)),
            )
        }
        false => chip,
    }
}
