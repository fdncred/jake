//! Text output: strings, captured program output, errors, the frozen
//! screens of terminal programs, and tables as `table` prints them. Lines
//! are virtualized, and each one is selectable text, so a drag across them
//! copies exactly what is shown.

use std::ops::Range;
use std::sync::Arc;

use gpui::base::SelectableText;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, EventEmitter, HighlightStyle, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, Render, Size, StatefulInteractiveElement as _, Styled, UniformListScrollHandle, Window,
    div, px, size, uniform_list,
};
use nu_protocol::Value;
use unicode_width::UnicodeWidthStr;

use super::Look;
use crate::model::{BlockId, Line, TableRequest, plain_text};
use crate::picture::{self, Cut};

/// What a text block shows, which sets its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    /// Ordinary output.
    Plain,
    /// A nushell error or warning.
    Error,
    /// The last screen of a program that drew to the terminal.
    Terminal,
}

/// What a text block tells the workspace.
#[derive(Clone, Copy, Debug)]
pub enum TextEvent {
    /// The user asked to see this table text drawn instead.
    ShowDrawn,
}

/// One text block.
pub struct TextView {
    id: BlockId,
    kind: TextKind,
    lines: Vec<Line>,
    /// The widest line, in terminal columns, which sets the scroll width.
    columns: usize,
    value: Option<Arc<Value>>,
    scroll: UniformListScrollHandle,
    expanded: bool,
    /// The flags, when this is a table as `table` prints it, which can be
    /// drawn instead.
    table: Option<Arc<TableRequest>>,
    /// Drawn for a picture: every line shown, with no footer.
    picture: bool,
}

impl EventEmitter<TextEvent> for TextView {}

impl TextView {
    /// A block of `lines`.
    ///
    /// # Arguments
    ///
    /// * `id` - The block's id.
    /// * `kind` - What it shows.
    /// * `lines` - Its styled lines.
    /// * `value` - The value it shows, if any.
    pub fn new(id: BlockId, kind: TextKind, lines: Vec<Line>, value: Option<Arc<Value>>) -> Self {
        let mut view = Self {
            id,
            kind,
            lines: Vec::new(),
            columns: 0,
            value,
            scroll: UniformListScrollHandle::new(),
            expanded: false,
            table: None,
            picture: false,
        };
        view.append(lines);
        view
    }

    /// A copy to draw whole in a picture, with no footer: the lines that
    /// fit in `room`, and what that leaves out.
    ///
    /// # Arguments
    ///
    /// * `room` - The most height its lines may take.
    /// * `look` - The look it is drawn in, which sets the line height.
    pub fn picture(&self, room: Pixels, look: &Look) -> (Self, Option<Cut>) {
        let total = self.lines.len();
        let fit = picture::rows_within(
            std::iter::repeat_n(f32::from(look.line_height()), total),
            f32::from(room),
        );
        let mut copy = Self::new(self.id, self.kind, self.lines[..fit].to_vec(), None);
        copy.picture = true;
        (copy, Cut::of(fit, total, "lines"))
    }

    /// The size it is drawn at, uncapped.
    ///
    /// # Arguments
    ///
    /// * `look` - The look it is drawn in.
    pub fn natural_size(&self, look: &Look) -> Size<Pixels> {
        // Framed kinds sit in a wash with padding and a rule on the left.
        let (across, down) = match self.kind {
            TextKind::Plain => (Pixels::ZERO, Pixels::ZERO),
            TextKind::Error | TextKind::Terminal => (px(26.), px(16.)),
        };
        size(
            look.cell_width * (self.columns + 2) as f32 + across,
            look.line_height() * self.lines.len() as f32 + down,
        )
    }

    /// Marks the text as `value`'s table, printed with `request`'s flags,
    /// so its footer offers the drawn table instead.
    pub fn with_table(mut self, request: Arc<TableRequest>) -> Self {
        self.table = Some(request);
        self
    }

    /// The `table` flags, when this is a table's text.
    pub fn table_request(&self) -> Option<&TableRequest> {
        self.table.as_deref()
    }

    /// The block's id.
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// What it shows.
    pub fn kind(&self) -> TextKind {
        self.kind
    }

    /// The value it shows, if any.
    pub fn value(&self) -> Option<&Arc<Value>> {
        self.value.as_ref()
    }

    /// Sets the value, once a stream has finished.
    pub fn set_value(&mut self, value: Arc<Value>) {
        self.value = Some(value);
    }

    /// Shows `lines` in place of what it showed, as a Live Entry's new
    /// result, keeping its scroll position.
    pub fn replace(&mut self, lines: Vec<Line>, value: Option<Arc<Value>>) {
        self.lines.clear();
        self.columns = 0;
        self.value = value;
        self.append(lines);
    }

    /// Adds lines at the end, as a stream delivers them.
    pub fn append(&mut self, lines: Vec<Line>) {
        self.columns = lines
            .iter()
            .map(|line| line.iter().map(|span| span.text.width()).sum::<usize>())
            .fold(self.columns, usize::max);
        self.lines.extend(lines);
    }

    /// The block's text, one line per line.
    pub fn plain_text(&self) -> String {
        plain_text(&self.lines)
    }

    /// Grows the block to the viewport, or shrinks it back.
    pub fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.expanded = !self.expanded;
        cx.notify();
    }

    /// Whether the block is taller than its cap, so it scrolls on its own.
    fn overflows(&self, look: &Look) -> bool {
        look.line_height() * self.lines.len() as f32 > look.block_max_height
    }

    fn render_lines(&self, range: Range<usize>, look: &Look) -> Vec<gpui::AnyElement> {
        let line_height = look.line_height();
        range
            .filter_map(|index| self.lines.get(index).map(|line| (index, line)))
            .map(|(index, line)| {
                let (text, highlights) = styled_line(line, look);
                div()
                    .h(line_height)
                    .whitespace_nowrap()
                    .child(
                        SelectableText::new(index, text)
                            .document_order(index as u64)
                            .highlights(highlights),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

/// A line's text, and highlights for its styled spans.
pub(super) fn styled_line(
    line: &Line,
    look: &Look,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut text = String::with_capacity(line.iter().map(|span| span.text.len()).sum());
    let mut highlights = Vec::new();
    for span in line {
        let start = text.len();
        text.push_str(&span.text);
        if span.style != crate::model::TextStyle::default() {
            highlights.push((start..text.len(), look.palette.highlight(&span.style)));
        }
    }
    (text, highlights)
}

impl Render for TextView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let line_height = look.line_height();
        let full = line_height * self.lines.len() as f32;
        let height = if self.picture {
            full
        } else if self.expanded {
            full.min(look.viewport_height)
        } else {
            full.min(look.block_max_height)
        };
        let width = look.cell_width * (self.columns + 2) as f32;
        let count = self.lines.len();
        let (frame, wash) = match self.kind {
            TextKind::Plain => (None, None),
            TextKind::Error => (Some(palette.danger), Some(palette.danger_soft)),
            TextKind::Terminal => (Some(palette.border), Some(palette.surface)),
        };

        let expanded = self.expanded;
        let expandable = expanded || self.overflows(&look);
        let footer = (!self.picture && (expandable || self.table.is_some())).then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(22.))
                .text_size(look.font_size * 0.8)
                .text_color(palette.faint)
                .child(format!("{count} lines"))
                .when(expandable, |this| {
                    this.child(
                        super::expand_button(self.id, expanded)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_expanded(cx))),
                    )
                })
                .when(self.table.is_some(), |this| {
                    this.child(
                        super::view_button(self.id, true)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TextEvent::ShowDrawn))),
                    )
                })
        });
        let body = div()
            .id(("text", self.id.0))
            .w_full()
            .font_family(look.mono_font.clone())
            .text_size(look.font_size)
            .line_height(line_height)
            .text_color(palette.ink)
            .when_some(wash, |this, wash| {
                this.bg(wash).rounded(px(6.)).px_3().py_2()
            })
            .when_some(frame, |this, frame| this.border_l_2().border_color(frame))
            .overflow_x_scroll()
            .child(
                uniform_list(
                    ("lines", self.id.0),
                    count,
                    cx.processor(|this: &mut Self, range: Range<usize>, _window, cx| {
                        let look = cx.global::<Look>().clone();
                        this.render_lines(range, &look)
                    }),
                )
                .track_scroll(&self.scroll)
                .h(height)
                .min_w(width.max(Pixels::ZERO)),
            );
        div().flex().flex_col().gap_1().child(body).children(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Paint, Span, TextStyle};

    fn span(text: &str, style: TextStyle) -> Span {
        Span {
            text: text.to_string().into(),
            style,
        }
    }

    #[test]
    fn widest_line_sets_columns_in_display_width() {
        let lines = vec![
            vec![span("ab", TextStyle::default())],
            vec![span("\u{4f60}\u{597d}", TextStyle::default())],
        ];

        let view = TextView::new(BlockId(1), TextKind::Plain, lines, None);

        assert_eq!(view.columns, 4);
        assert_eq!(view.plain_text(), "ab\n\u{4f60}\u{597d}");
    }

    #[test]
    fn only_styled_spans_are_highlighted() {
        let red = TextStyle {
            fg: Some(Paint::Ansi(1)),
            ..TextStyle::default()
        };
        let line = vec![span("plain ", TextStyle::default()), span("red", red)];

        let (text, highlights) = styled_line(&line, &Look::test());

        assert_eq!(text, "plain red");
        assert_eq!(highlights.len(), 1);
        assert_eq!(highlights[0].0, 6..9);
    }

    #[test]
    fn append_widens_to_the_longest_line() {
        let mut view = TextView::new(
            BlockId(1),
            TextKind::Plain,
            vec![vec![span("short", TextStyle::default())]],
            None,
        );

        view.append(vec![vec![span("a longer line", TextStyle::default())]]);

        assert_eq!(view.columns, 13);
        assert_eq!(view.plain_text(), "short\na longer line");
    }
}
