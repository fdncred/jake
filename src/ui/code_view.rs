//! Nushell source to read and not to change: highlighted as the prompt
//! highlights it, with line numbers, and any of its lines marked.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, InteractiveElement as _, IntoElement, ListHorizontalSizingBehavior, ParentElement,
    SharedString, Styled, UniformListScrollHandle, div, uniform_list,
};

use super::text::styled_line;
use super::{Look, MonoText as _};
use crate::model::Line;

/// Source as drawn, and which line is the longest, which sets how far the
/// view scrolls sideways.
pub(super) struct Code {
    lines: Vec<Line>,
    widest: usize,
}

impl Code {
    /// Source whose lines are already highlighted.
    pub(super) fn new(lines: Vec<Line>) -> Self {
        let width =
            |line: &Line| -> usize { line.iter().map(|span| span.text.chars().count()).sum() };
        let widest = lines
            .iter()
            .enumerate()
            .max_by_key(|(_, line)| width(line))
            .map_or(0, |(index, _)| index);
        Self { lines, widest }
    }

    /// How many lines it has.
    pub(super) fn len(&self) -> usize {
        self.lines.len()
    }
}

/// Lines to mark, counted from 0. An empty range marks none.
#[derive(Clone, Debug, Default)]
pub(super) struct Marks {
    /// The lines a run waits at.
    pub(super) waiting: Range<usize>,
    /// The lines of what is picked.
    pub(super) selected: Range<usize>,
}

/// Draws `code` so that it fills what it is put in and scrolls there.
///
/// # Arguments
///
/// * `id` - The id of the list, which no other in the window may have.
/// * `code` - The source. An `Rc` lets the list keep it without copying it.
/// * `marks` - The lines to mark.
/// * `scroll` - Where it is scrolled to.
/// * `look` - The theme and the text size.
pub(super) fn render(
    id: &'static str,
    code: Rc<Code>,
    marks: Marks,
    scroll: &UniformListScrollHandle,
    look: &Look,
) -> AnyElement {
    let widest = code.widest;
    let digits = code.len().max(1).ilog10() as usize + 1;
    let look = look.clone();
    uniform_list(id, code.len(), move |range: Range<usize>, _, _| {
        range
            .map(|index| {
                let number = format!("{:>digits$}", index + 1).into();
                render_line(index, number, &code.lines[index], &marks, &look)
            })
            .collect()
    })
    .with_width_from_item(Some(widest))
    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
    .track_scroll(scroll)
    .size_full()
    .py_1()
    .into_any_element()
}

fn render_line(
    index: usize,
    number: SharedString,
    line: &Line,
    marks: &Marks,
    look: &Look,
) -> AnyElement {
    let palette = &look.palette;
    let waiting = marks.waiting.contains(&index);
    let selected = marks.selected.contains(&index);
    let (text, highlights) = styled_line(line, look);
    div()
        .id(index)
        .h(look.line_height())
        // As wide as the widest line, so a mark runs the view's width.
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
                gpui::base::SelectableText::new("text", text)
                    .highlights(highlights)
                    // A selection dragged over several lines copies them
                    // from the top down.
                    .document_order(index as u64),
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
    fn the_widest_line_sets_how_far_it_scrolls() {
        let code = Code::new(vec![
            line("def main [] {"),
            line("    $orders | where x"),
            line("}"),
        ]);

        assert_eq!(code.widest, 1);
        assert_eq!(code.len(), 3);
    }
}
