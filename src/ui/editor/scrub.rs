//! Scrubbing a literal in the Prompt Editor: alt-drag a number, size,
//! duration or date sideways and it steps in its own unit, rewriting the
//! text so the Stage preview reruns from the Stage that holds it.

use std::ops::Range;

use gpui::{
    Context, EntityInputHandler as _, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Styled, Window, anchored, deferred, div,
    point, px,
};

use super::PromptEditor;
use crate::scrub::{self, Scrubbable};
use crate::ui::Look;

/// How far the pointer moves for one step.
const STEP: Pixels = px(8.);

/// A scrub under way.
pub(super) struct Scrub {
    literal: Scrubbable,
    /// Where the literal sits now; its text changes length as it steps.
    range: Range<usize>,
    /// The pointer's x where the drag began.
    origin: Pixels,
    steps: i64,
}

impl PromptEditor {
    /// Starts a scrub when alt is held over a literal; otherwise leaves the
    /// press to the editor, where alt adds a cursor.
    pub(super) fn on_scrub_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left
            || !event.modifiers.alt
            || event.modifiers.shift
            || !cx.global::<Look>().scrub
        {
            return;
        }
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let Some(utf16) = self.state.update(cx, |state, cx| {
            state.character_index_for_point(event.position, window, cx)
        }) else {
            return;
        };
        let text = self.state.read(cx).value().to_string();
        let offset = byte_offset(&text, utf16);
        let Some(literal) = scrub::literal_at(&snapshot.engine_state, &text, offset) else {
            return;
        };
        cx.stop_propagation();
        self.menu = None;
        self.scrub = Some(Scrub {
            range: literal.range.clone(),
            literal,
            origin: event.position.x,
            steps: 0,
        });
        cx.notify();
    }

    fn on_scrub_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_scrub(cx);
            return;
        }
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let Some(scrub) = self.scrub.as_mut() else {
            return;
        };
        // `Pixels / Pixels` is a plain f32; `as` drops the fraction.
        let steps = ((event.position.x - scrub.origin) / STEP).trunc() as i64;
        if steps == scrub.steps {
            return;
        }
        let Some(literal) = scrub.literal.stepped(steps, &snapshot.engine_state) else {
            return;
        };
        scrub.steps = steps;
        let start = scrub.range.start;
        let range = std::mem::replace(&mut scrub.range, start..start + literal.len());
        let text = self.state.read(cx).value().to_string();
        let (Some(before), Some(after)) = (text.get(..range.start), text.get(range.end..)) else {
            return;
        };
        let caret = start + literal.len();
        let text = format!("{before}{literal}{after}");
        self.set_text(&text, window, cx);
        self.state
            .update(cx, |state, cx| state.set_selected_range(caret..caret, cx));
    }

    fn end_scrub(&mut self, cx: &mut Context<Self>) {
        if self.scrub.take().is_some() {
            cx.notify();
        }
    }

    /// While a scrub is under way, a layer over the whole window that
    /// follows the pointer wherever it goes, until the button comes up.
    pub(super) fn render_scrub(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        self.scrub.as_ref()?;
        let viewport = window.viewport_size();
        Some(deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("scrub")
                    .w(viewport.width)
                    .h(viewport.height)
                    .cursor_ew_resize()
                    .on_mouse_move(cx.listener(Self::on_scrub_move))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.end_scrub(cx)),
                    ),
            ),
        ))
    }
}

/// The byte offset of a UTF-16 offset in `text`, as the platform's text
/// input counts.
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += character.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_become_byte_offsets() {
        assert_eq!(byte_offset("ls | first 3", 11), 11);
        assert_eq!(
            byte_offset("é | first 3", 10),
            11,
            "é is two bytes, one unit"
        );
        assert_eq!(
            byte_offset("🦀 1kb", 3),
            5,
            "a crab is four bytes, two units"
        );
        assert_eq!(byte_offset("ab", 9), 2);
    }
}
