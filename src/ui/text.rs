//! Text output: strings, captured program output, errors, the frozen
//! screens of terminal programs, tables as `table` prints them, and
//! Markdown, drawn formatted. Lines are virtualized, and each one is
//! selectable text, so a drag across them copies exactly what is shown.

use std::ops::Range;
use std::sync::Arc;

use gpui::base::SelectableText;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::text::{TextView as RichText, TextViewState};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, HighlightStyle,
    InteractiveElement as _, IntoElement, ParentElement, Pixels, Render, ScrollHandle,
    SharedString, Size, StatefulInteractiveElement as _, Styled, Subscription,
    UniformListScrollHandle, Window, div, px, size, uniform_list,
};
use nu_protocol::Value;
use unicode_width::UnicodeWidthStr;

use super::Look;
use crate::model::{BlockId, Line, TableRequest, plain_text};
use crate::picture::{self, Cut};

/// The widest Markdown is drawn, for lines that read easily.
const MARKDOWN_WIDTH: f32 = 820.;
/// How many lines' height a line of Markdown source is guessed to take
/// once drawn, with its headings, spacing and wrapping.
const MARKDOWN_LINE_GUESS: f32 = 2.;

/// What a text block shows, which sets its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    /// Ordinary output.
    Plain,
    /// A nushell error or warning.
    Error,
    /// The last screen of a program that drew to the terminal.
    Terminal,
    /// Markdown, drawn formatted, with its source a click away.
    Markdown,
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
    /// For Markdown: show the source rather than the formatted text.
    show_source: bool,
    /// For Markdown: the source, kept until more lines arrive.
    source: Option<SharedString>,
    /// For Markdown: the parsed document, made when first drawn.
    document: Option<Entity<TextViewState>>,
    /// Draws the block again when a long document's background parse lands.
    _reparsed: Option<Subscription>,
    /// For Markdown: the formatted text's box, which knows whether its
    /// content is taller than it once laid out.
    markdown_scroll: ScrollHandle,
    /// For Markdown: whether the last frame drawn offered Expand.
    drawn_overflowing: bool,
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
            show_source: false,
            source: None,
            document: None,
            _reparsed: None,
            markdown_scroll: ScrollHandle::new(),
            drawn_overflowing: false,
        };
        view.append(lines);
        view
    }

    /// A copy to draw whole in a picture, with no footer: the lines that
    /// fit in `room`, and what that leaves out. Formatted Markdown keeps
    /// every line, since its height is known only once drawn.
    ///
    /// # Arguments
    ///
    /// * `room` - The most height its lines may take.
    /// * `look` - The look it is drawn in, which sets the line height.
    pub fn picture(&self, room: Pixels, look: &Look) -> (Self, Option<Cut>) {
        let total = self.lines.len();
        let fit = match self.is_formatted() {
            true => total,
            false => picture::rows_within(
                std::iter::repeat_n(f32::from(look.line_height()), total),
                f32::from(room),
            ),
        };
        let mut copy = Self::new(self.id, self.kind, self.lines[..fit].to_vec(), None);
        copy.picture = true;
        copy.show_source = self.show_source;
        (copy, Cut::of(fit, total, "lines"))
    }

    /// The size it is drawn at, uncapped.
    ///
    /// # Arguments
    ///
    /// * `look` - The look it is drawn in.
    pub fn natural_size(&self, look: &Look) -> Size<Pixels> {
        let down = self.line_guess(look) * self.lines.len() as f32;
        // Framed kinds sit in a wash with padding and a rule on the left.
        match self.kind {
            TextKind::Markdown if !self.show_source => size(px(MARKDOWN_WIDTH), down),
            TextKind::Plain | TextKind::Markdown => {
                size(look.cell_width * (self.columns + 2) as f32, down)
            }
            TextKind::Error | TextKind::Terminal => size(
                look.cell_width * (self.columns + 2) as f32 + px(26.),
                down + px(16.),
            ),
        }
    }

    /// The height a line takes once drawn, guessed for formatted Markdown.
    fn line_guess(&self, look: &Look) -> Pixels {
        match self.kind {
            TextKind::Markdown if !self.show_source => look.line_height() * MARKDOWN_LINE_GUESS,
            TextKind::Plain | TextKind::Error | TextKind::Terminal | TextKind::Markdown => {
                look.line_height()
            }
        }
    }

    /// Whether it shows formatted Markdown now.
    pub fn is_formatted(&self) -> bool {
        self.kind == TextKind::Markdown && !self.show_source
    }

    /// Formatted Markdown's parsed document: made on first use, and given
    /// the source again after more lines arrive. A document longer than a
    /// few kilobytes is parsed in the background.
    ///
    /// # Arguments
    ///
    /// * `cx` - The view's context, which makes the document.
    pub fn markdown_document(&mut self, cx: &mut Context<Self>) -> Entity<TextViewState> {
        let stale = self.source.is_none();
        let source = self
            .source
            .get_or_insert_with(|| plain_text(&self.lines).into())
            .clone();
        if let Some(document) = &self.document {
            if stale {
                document.update(cx, |document, cx| document.set_text(&source, cx));
            }
            return document.clone();
        }
        let document = cx.new(|cx| TextViewState::markdown(&source, cx));
        self._reparsed = Some(cx.observe(&document, |_, _, cx| cx.notify()));
        self.document = Some(document.clone());
        document
    }

    /// Whether formatted Markdown is still being parsed, so drawing it now
    /// would leave out what is not parsed yet.
    ///
    /// # Arguments
    ///
    /// * `cx` - The app, to read the document.
    pub fn is_parsing(&self, cx: &App) -> bool {
        match (&self.document, &self.source) {
            (Some(document), Some(source)) if self.is_formatted() => {
                document.read(cx).rendered_text().source() != source.as_ref()
            }
            (Some(_) | None, Some(_) | None) => false,
        }
    }

    /// Shows the Markdown source, or the formatted text again.
    fn toggle_source(&mut self, cx: &mut Context<Self>) {
        self.show_source = !self.show_source;
        cx.notify();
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
        self.source = None;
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
        self.source = None;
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

    /// Whether the block is taller than its cap, so it scrolls on its own:
    /// for formatted Markdown, as last laid out.
    fn overflows(&self, look: &Look) -> bool {
        match self.is_formatted() {
            true => self.markdown_overflows(),
            false => look.line_height() * self.lines.len() as f32 > look.block_max_height,
        }
    }

    /// Whether formatted Markdown was taller than its box when last laid out.
    fn markdown_overflows(&self) -> bool {
        self.markdown_scroll.max_offset().y > Pixels::ZERO
    }

    /// Formatted Markdown, at most `cap` tall unless drawn for a picture.
    fn render_markdown(&mut self, cap: Pixels, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let document = self.markdown_document(cx);
        let block = cx.entity_id();
        div()
            .id(("markdown", self.id.0))
            .w_full()
            .max_w(px(MARKDOWN_WIDTH))
            .when(!self.picture, |this| {
                this.max_h(cap)
                    .overflow_y_scroll()
                    .track_scroll(&self.markdown_scroll)
            })
            .font_family(look.ui_font.clone())
            .text_size(look.font_size)
            .text_color(look.palette.ink)
            .child(RichText::new(&document).selectable(true))
            .when(!self.picture, |this| {
                super::scroll_area(
                    this,
                    block,
                    super::Scroller::Handle(self.markdown_scroll.clone()),
                    look.palette.canvas,
                    look,
                )
            })
            .into_any_element()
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            TextKind::Plain | TextKind::Markdown => (None, None),
            TextKind::Error => (Some(palette.danger), Some(palette.danger_soft)),
            TextKind::Terminal => (Some(palette.border), Some(palette.surface)),
        };

        let expanded = self.expanded;
        let overflowing = self.overflows(&look);
        let expandable = expanded || overflowing;
        let markdown = self.kind == TextKind::Markdown;
        let show_source = self.show_source;
        let footer =
            (!self.picture && (expandable || self.table.is_some() || markdown)).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(22.))
                    .text_size(look.font_size * 0.8)
                    .text_color(palette.faint)
                    .child(match count {
                        1 => "1 line".to_string(),
                        count => format!("{count} lines"),
                    })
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
                    .when(markdown, |this| {
                        let (icon, label) = match show_source {
                            true => (gpui::assets::IconName::BookOpen, "Preview"),
                            false => (gpui::assets::IconName::CodeXml, "Source"),
                        };
                        this.child(
                            Button::new(("markdown-source", self.id.0))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(icon))
                                .label(label)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_source(cx))),
                        )
                    })
            });
        if self.is_formatted() {
            let cap = match expanded {
                true => look.viewport_height,
                false => look.block_max_height,
            };
            if !self.picture {
                // How tall formatted text is is known only once it is laid
                // out, so whether to offer Expand is checked after the frame.
                self.drawn_overflowing = overflowing;
                cx.on_next_frame(window, |this, _, cx| {
                    if this.markdown_overflows() != this.drawn_overflowing {
                        cx.notify();
                    }
                });
            }
            let body = self.render_markdown(cap, &look, cx);
            return div().flex().flex_col().gap_1().child(body).children(footer);
        }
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
        let body = super::scroll_area(
            body,
            cx.entity_id(),
            (&self.scroll).into(),
            wash.unwrap_or(palette.canvas),
            &look,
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

    fn items(count: usize) -> Vec<Line> {
        (0..count)
            .map(|_| vec![span("- item", TextStyle::default())])
            .collect()
    }

    #[test]
    fn formatted_markdown_keeps_every_line_in_a_picture() {
        let look = Look::test();
        let room = look.line_height() * 3.;
        let mut view = TextView::new(BlockId(1), TextKind::Markdown, items(10), None);

        let (formatted, formatted_cut) = view.picture(room, &look);
        view.show_source = true;
        let (source, source_cut) = view.picture(room, &look);

        assert_eq!(formatted.lines.len(), 10);
        assert_eq!(formatted_cut, None);
        assert_eq!(source.lines.len(), 3);
        assert_eq!(source_cut, Cut::of(3, 10, "lines"));
    }

    #[test]
    fn formatted_markdown_is_guessed_wider_and_taller_than_its_source() {
        let look = Look::test();
        let mut view = TextView::new(BlockId(1), TextKind::Markdown, items(4), None);

        let formatted = view.natural_size(&look);
        view.show_source = true;
        let source = view.natural_size(&look);

        assert_eq!(formatted.width, px(MARKDOWN_WIDTH));
        assert_eq!(formatted.height, source.height * MARKDOWN_LINE_GUESS);
        // Six columns of `- item`, and one either side.
        assert_eq!(source.width, look.cell_width * 8.);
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
