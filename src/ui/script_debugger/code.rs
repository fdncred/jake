//! The Code pane: the script's text, highlighted as the prompt highlights
//! nushell, with the lines of the box the run waits at marked and kept in
//! view.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, InteractiveElement as _, IntoElement, ListHorizontalSizingBehavior, ParentElement,
    ScrollStrategy, SharedString, Styled, div, uniform_list,
};

use super::ScriptDebugger;
use crate::model::Line;
use crate::script::{Point, Status};
use crate::ui::editor::highlight_lines;
use crate::ui::text::styled_line;
use crate::ui::{Look, MonoText as _};

/// The script's lines as drawn, and which is the longest, which sets how
/// wide the pane scrolls.
pub(super) struct Code {
    lines: Vec<Line>,
    widest: usize,
}

impl Code {
    fn new(lines: Vec<Line>) -> Self {
        let width =
            |line: &Line| -> usize { line.iter().map(|span| span.text.chars().count()).sum() };
        let widest = lines
            .iter()
            .enumerate()
            .max_by_key(|(_, line)| width(line))
            .map_or(0, |(index, _)| index);
        Self { lines, widest }
    }
}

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

    /// The lines of the box in the inspector, counted from 0.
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
        let code = self.code();
        let widest = code.widest;
        let marks = Marks {
            waiting: self.waiting_lines(),
            selected: self.selected_lines(),
            digits: code.lines.len().max(1).ilog10() as usize + 1,
        };
        let look = look.clone();
        uniform_list(
            "script-code",
            code.lines.len(),
            move |range: Range<usize>, _window, _cx| {
                range
                    .filter_map(|index| Some((index, code.lines.get(index)?)))
                    .map(|(index, line)| render_line(index, line, &marks, &look))
                    .collect()
            },
        )
        .with_width_from_item(Some(widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.code_scroll)
        .size_full()
        .pb_2()
        .into_any_element()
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

/// Which lines a frame of the Code pane marks, and how wide its numbers are.
struct Marks {
    waiting: Option<Range<usize>>,
    selected: Option<Range<usize>>,
    digits: usize,
}

fn render_line(index: usize, line: &Line, marks: &Marks, look: &Look) -> AnyElement {
    let palette = &look.palette;
    let waiting = marks
        .waiting
        .as_ref()
        .is_some_and(|lines| lines.contains(&index));
    let selected = marks
        .selected
        .as_ref()
        .is_some_and(|lines| lines.contains(&index));
    let (text, highlights) = styled_line(line, look);
    let number: SharedString = format!("{:>width$}", index + 1, width = marks.digits).into();
    div()
        .id(("script-code-line", index))
        .h(look.line_height())
        // As wide as the widest line, so a mark runs the pane's width.
        .w_full()
        .flex()
        .whitespace_nowrap()
        .mono_text(look)
        .when(selected, |this| this.bg(palette.band))
        .when(waiting, |this| this.bg(palette.accent_soft))
        .child(
            div()
                .flex_none()
                .pl_2()
                .pr_3()
                .border_l_2()
                .border_color(match waiting {
                    true => palette.accent,
                    false => gpui::transparent_black(),
                })
                .text_color(match waiting {
                    true => palette.accent,
                    false => palette.faint,
                })
                .child(number),
        )
        .child(
            div().pr_3().child(
                gpui::base::SelectableText::new(("script-code-text", index), text)
                    .highlights(highlights),
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Span, TextStyle};

    fn line(text: &str) -> Line {
        vec![Span {
            text: text.to_string().into(),
            style: TextStyle::default(),
        }]
    }

    #[test]
    fn the_widest_line_sets_the_panes_width() {
        let code = Code::new(vec![
            line("def main [] {"),
            line("    $orders | where x"),
            line("}"),
        ]);

        assert_eq!(code.widest, 1);
    }

    #[test]
    fn marked_lines_need_room_around_them_to_stay_put() {
        let view = 10.0..30.0;

        assert!(comfortably_shown(&(15..17), &view));
        assert!(!comfortably_shown(&(11..12), &view));
        assert!(!comfortably_shown(&(28..29), &view));
        assert!(!comfortably_shown(&(40..41), &view));
    }
}
