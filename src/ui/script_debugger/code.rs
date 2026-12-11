//! The Code pane: the script's text, highlighted as the prompt highlights
//! nushell, with the lines of the box the run waits at marked and kept in
//! view.

use std::ops::Range;
use std::rc::Rc;

use gpui::{AnyElement, ScrollStrategy};

use super::ScriptDebugger;
use crate::script::{Point, Status};
use crate::ui::Look;
use crate::ui::code_view::{self, Code, Marks};
use crate::ui::editor::highlight_lines;

impl ScriptDebugger {
    /// Takes a changed script's text, so the Code pane draws it again.
    pub(super) fn set_source(&mut self, source: String) {
        self.source = source;
        self.code = None;
    }

    /// The script highlighted, made again only once its text changed.
    fn code(&mut self) -> Rc<Code> {
        if let Some(code) = &self.code {
            return code.clone();
        }
        let code = Rc::new(Code::new(highlight_lines(&self.snapshot, &self.source)));
        self.code = Some(code.clone());
        code
    }

    /// The lines, counted from 0, of the box at junction `point`.
    pub(super) fn point_lines(&self, point: Point) -> Option<Range<usize>> {
        Some(self.script.element_at(point)?.lines(&self.source))
    }

    /// The lines of the box the run waits at, counted from 0.
    fn waiting_lines(&self) -> Option<Range<usize>> {
        let Some(Status::Paused(point)) = self.status else {
            return None;
        };
        self.point_lines(point)
    }

    /// The lines of the box in the Properties pane, counted from 0.
    pub(super) fn selected_lines(&self) -> Option<Range<usize>> {
        let element = self.element(self.selected?)?;
        Some(element.lines(&self.source))
    }

    /// Centers the Code pane on `lines`, unless they are in view with a few
    /// lines around them, so stepping along a pipeline keeps the text still.
    pub(super) fn reveal_code(&self, lines: Range<usize>) {
        let view = {
            let state = self.code_scroll.0.borrow();
            state.last_item_size.map(|size| {
                let height = f32::from(size.item.height).max(1.);
                let first = f32::from(-state.base_handle.offset().y) / height;
                let count = f32::from(state.base_handle.bounds().size.height) / height;
                first..first + count
            })
        };
        if !view.is_some_and(|view| comfortably_shown(&lines, &view)) {
            self.code_scroll
                .scroll_to_item_strict(lines.start, ScrollStrategy::Center);
        }
    }

    pub(super) fn render_code(&mut self, look: &Look) -> AnyElement {
        let marks = Marks {
            waiting: self.waiting_lines().unwrap_or_default(),
            selected: self.selected_lines().unwrap_or_default(),
        };
        code_view::render("script-code", self.code(), marks, &self.code_scroll, look)
    }
}

/// How many lines above and below the marked ones the Code pane keeps in
/// view before it scrolls.
const CONTEXT_LINES: f32 = 3.;

/// Whether `lines` sit inside `view`, the lines the pane shows, with
/// [`CONTEXT_LINES`] to spare on each side.
fn comfortably_shown(lines: &Range<usize>, view: &Range<f32>) -> bool {
    lines.start as f32 >= view.start + CONTEXT_LINES && lines.end as f32 + CONTEXT_LINES <= view.end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_lines_need_room_around_them_to_stay_put() {
        let view = 10.0..30.0;

        assert!(comfortably_shown(&(15..17), &view));
        assert!(!comfortably_shown(&(11..12), &view));
        assert!(!comfortably_shown(&(28..29), &view));
        assert!(!comfortably_shown(&(40..41), &view));
    }
}
