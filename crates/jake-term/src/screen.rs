//! The emulated screen as plain data: lines of styled spans, cursor and modes.
//!
//! [`Screen`] reads libghostty's grid into that data. A row that scrolled into the history stays
//! as it is until the history is reflowed, erased or reset, so each history row is read once and
//! kept; only the rows of the screen itself are read again for every snapshot.

use std::ops::Range;

use ghostty_vt::render::{CellIteration, CellIterator, Overscan, RowIteration, RowIterator};
use ghostty_vt::screen::{CellContentTag, CellWide, Screen as ActiveScreen, TrackedGridRef};
use ghostty_vt::style::{self as ghostty_style, StyleColor, Underline};
use ghostty_vt::terminal::{Mode, Point, PointCoordinate, PointSpace, ScrollViewport};
use ghostty_vt::{Error as GhosttyError, RenderState, Terminal};

use crate::Size;

/// A picture of the terminal at one moment, from [`crate::Session::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// On the alternate screen, exactly `size.rows` lines: the visible grid. Otherwise the
    /// scrollback history (about 100,000 lines) followed by the visible screen, with the blank
    /// lines below the cursor and the last content trimmed. A finished `ls` is just its lines.
    pub lines: Vec<Line>,
    /// Where to draw the cursor, or `None` when the program hid it or has finished.
    pub cursor: Option<Cursor>,
    /// Whether a full-screen program (vim, less, htop) switched to the alternate screen.
    pub alt_screen: bool,
    /// The terminal size.
    pub size: Size,
    /// Bumped on every change, so a painter can skip rebuilding an unchanged screen.
    pub generation: u64,
}

/// One row of the terminal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// The row's text in runs of equal style. Trailing blank cells with the default background
    /// are left out.
    pub spans: Vec<Span>,
    /// This row soft-wraps into the next one: they are one logical line that was too long.
    pub wrapped: bool,
}

/// A run of adjacent cells that share one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// One char per cell. A wide character (CJK, most emoji) takes two cells but appears once;
    /// combining marks follow their base character; tabs and hidden text appear as spaces.
    pub text: String,
    /// How the text looks.
    pub style: Style,
}

/// How a span looks. Inverse video is already applied by swapping `fg` and `bg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    /// Text color.
    pub fg: Color,
    /// Background color.
    pub bg: Color,
    /// Bold weight (SGR 1).
    pub bold: bool,
    /// Faint (SGR 2).
    pub dim: bool,
    /// Italic (SGR 3).
    pub italic: bool,
    /// Any underline style (SGR 4 and its variants).
    pub underline: bool,
    /// Crossed out (SGR 9).
    pub strikethrough: bool,
}

/// A color as the program asked for it. Palette colors stay symbolic so the theme decides
/// their RGB values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Color {
    /// The theme's default for the slot this color sits in: the default text color as `fg`,
    /// the default background as `bg`.
    #[default]
    Default,
    /// The theme's default for the *other* slot: the default background as `fg`, the default
    /// text color as `bg`. Inverse video on default colors produces it (the reverse-video
    /// status lines of vim and less, the selection bar of fzf).
    DefaultInverse,
    /// One of the 16 ANSI palette colors, `0..=15`: 0-7 normal, 8-15 bright.
    Ansi(u8),
    /// An exact color: a 256-color index from 16 up, resolved through the xterm table, or a
    /// 24-bit truecolor value.
    Rgb(u8, u8, u8),
}

/// The cursor position within [`Snapshot::lines`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cursor {
    /// Index into [`Snapshot::lines`].
    pub line: usize,
    /// Cell column, counting a wide character as two cells. It can lie past the end of the
    /// line's text, e.g. after `printf 'a   '`.
    pub column: usize,
}

/// Terminal modes the program has switched on, which change how input must be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modes {
    /// DECCKM: arrow, home and end keys send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
    /// Pastes must be wrapped in `ESC [200~` ... `ESC [201~`.
    pub bracketed_paste: bool,
    /// The alternate screen is active.
    pub alt_screen: bool,
}

impl Modes {
    const APP_CURSOR: u8 = 1;
    const BRACKETED_PASTE: u8 = 1 << 1;
    const ALT_SCREEN: u8 = 1 << 2;

    /// The modes `terminal` has switched on.
    ///
    /// # Errors
    ///
    /// Whatever libghostty reports when asked.
    pub(crate) fn of(terminal: &Terminal) -> Result<Self, GhosttyError> {
        Ok(Self {
            app_cursor: terminal.mode(Mode::DECCKM)?,
            bracketed_paste: terminal.mode(Mode::BRACKETED_PASTE)?,
            alt_screen: terminal.active_screen()? == ActiveScreen::Alternate,
        })
    }

    /// The modes as one byte, so another thread can read them from an atomic.
    pub(crate) fn to_bits(self) -> u8 {
        let mut bits = 0;
        if self.app_cursor {
            bits |= Self::APP_CURSOR;
        }
        if self.bracketed_paste {
            bits |= Self::BRACKETED_PASTE;
        }
        if self.alt_screen {
            bits |= Self::ALT_SCREEN;
        }
        bits
    }

    /// The modes [`Self::to_bits`] packed.
    pub(crate) fn from_bits(bits: u8) -> Self {
        Self {
            app_cursor: bits & Self::APP_CURSOR != 0,
            bracketed_paste: bits & Self::BRACKETED_PASTE != 0,
            alt_screen: bits & Self::ALT_SCREEN != 0,
        }
    }
}

impl Snapshot {
    /// A screen with nothing on it.
    pub(crate) fn empty(generation: u64) -> Self {
        Self {
            lines: Vec::new(),
            cursor: None,
            alt_screen: false,
            size: Size::default(),
            generation,
        }
    }
}

/// The text a user would copy from a snapshot.
///
/// # Arguments
///
/// * `snapshot` - The screen to convert.
///
/// # Returns
///
/// One line per logical line: soft-wrapped rows are joined back together, trailing spaces are
/// trimmed, and lines are separated by `\n` with none after the last.
///
/// # Examples
///
/// ```
/// use jake_term::{Line, Size, Snapshot, Span, Style, plain_text};
///
/// let line = |text: &str, wrapped| Line {
///     spans: vec![Span { text: text.to_owned(), style: Style::default() }],
///     wrapped,
/// };
/// let snapshot = Snapshot {
///     lines: vec![line("abc", true), line("def  ", false), line("x", false)],
///     cursor: None,
///     alt_screen: false,
///     size: Size { cols: 3, rows: 3 },
///     generation: 0,
/// };
/// assert_eq!(plain_text(&snapshot), "abcdef\nx");
/// ```
pub fn plain_text(snapshot: &Snapshot) -> String {
    let spans = || snapshot.lines.iter().flat_map(|line| &line.spans);
    let capacity = spans().map(|span| span.text.len()).sum::<usize>() + snapshot.lines.len();
    let mut text = String::with_capacity(capacity);
    for (index, line) in snapshot.lines.iter().enumerate() {
        line.spans.iter().for_each(|span| text.push_str(&span.text));
        let is_last = index + 1 == snapshot.lines.len();
        if !line.wrapped || is_last {
            // The previous logical line ended with '\n', so trimming stops there.
            text.truncate(text.trim_end_matches(' ').len());
            if !is_last {
                text.push('\n');
            }
        }
    }
    text
}

/// Reads a terminal into [`Snapshot`]s, keeping the history rows it has read.
pub(crate) struct Screen {
    reader: Reader,
    /// The primary screen's history rows read so far, oldest first.
    history: Vec<Line>,
    /// Follows the last row of `history` while new rows scroll in below it and pruning drops old
    /// ones above it. It loses its value when the history is erased (`ESC [ 3 J`) or the
    /// terminal is reset, and the history is then read again.
    anchor: Option<TrackedGridRef>,
    /// The terminal as the last capture saw it.
    frame: Frame,
    /// The generation of the last capture, or `None` when the next capture must read.
    captured: Option<u64>,
}

/// libghostty's render state and its row and cell iterators, made once and reused.
struct Reader {
    state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
}

/// What a capture saw, besides the history.
#[derive(Default)]
struct Frame {
    /// The screen's rows, top to bottom.
    screen: Vec<Line>,
    /// How many lines a snapshot holds. On the primary screen: the history, then the screen's
    /// rows through the last one with content or the cursor.
    len: usize,
    cursor: Option<Cursor>,
    alt_screen: bool,
    size: Size,
    generation: u64,
}

/// A row's spans as its cells are read. Blank cells in the default style are held back until
/// a cell after them paints, so the run of them that ends a row costs nothing.
#[derive(Default)]
struct LineBuilder {
    spans: Vec<Span>,
    /// Blank cells in the default style not yet added.
    blanks: usize,
    /// The number of spans, and the length of the last, through the last cell that paints.
    end: (usize, usize),
}

impl Screen {
    /// A reader that has read nothing yet.
    ///
    /// # Errors
    ///
    /// `GhosttyError::OutOfMemory` if libghostty can't allocate its render state.
    pub(crate) fn new() -> Result<Self, GhosttyError> {
        Ok(Self {
            reader: Reader {
                state: RenderState::new()?,
                rows: RowIterator::new()?,
                cells: CellIterator::new()?,
            },
            history: Vec::new(),
            anchor: None,
            frame: Frame::default(),
            captured: None,
        })
    }

    /// Read the terminal as it is now, unless it has not changed since the last capture.
    ///
    /// If libghostty fails to read the grid (it is out of memory), the snapshot is empty until a
    /// later capture succeeds.
    ///
    /// # Arguments
    ///
    /// * `terminal` - The emulator. Its viewport moves while the history is read and is left at
    ///   the bottom.
    /// * `generation` - The change counter. At the generation of the last capture, nothing is
    ///   read.
    /// * `finished` - Whether the program has exited and all its output is processed; hides the
    ///   cursor.
    pub(crate) fn capture(&mut self, terminal: &mut Terminal, generation: u64, finished: bool) {
        if self.captured == Some(generation) {
            return;
        }
        let read = self.read(terminal, generation, finished);
        terminal.scroll_viewport(ScrollViewport::Bottom);
        match read {
            Ok(()) => self.captured = Some(generation),
            Err(_) => {
                self.forget();
                self.frame = Frame {
                    generation,
                    ..Frame::default()
                };
            }
        }
    }

    /// Drop the history read so far, because a change of width reflowed it.
    pub(crate) fn forget(&mut self) {
        self.history.clear();
        self.anchor = None;
        self.captured = None;
    }

    /// The last capture.
    ///
    /// # Returns
    ///
    /// The screen as [`Self::capture`] last read it.
    pub(crate) fn snapshot(&self) -> Snapshot {
        let frame = &self.frame;
        let history = if frame.alt_screen {
            &[]
        } else {
            &self.history[..frame.len.min(self.history.len())]
        };
        let screen = &frame.screen[..(frame.len - history.len()).min(frame.screen.len())];
        Snapshot {
            lines: [history, screen].concat(),
            cursor: frame.cursor,
            alt_screen: frame.alt_screen,
            size: frame.size,
            generation: frame.generation,
        }
    }

    fn read(
        &mut self,
        terminal: &mut Terminal,
        generation: u64,
        finished: bool,
    ) -> Result<(), GhosttyError> {
        let alt_screen = terminal.active_screen()? == ActiveScreen::Alternate;
        // The alternate screen has no history; the primary screen's stays cached meanwhile.
        let history = if alt_screen {
            0
        } else {
            terminal.scrollback_rows()?
        };
        if !alt_screen {
            self.keep_history(terminal, history)?;
        }
        let cached = if alt_screen { 0 } else { self.history.len() };
        let total = terminal.total_rows()?;
        let mut screen = std::mem::take(&mut self.frame.screen);
        screen.clear();
        let lines = &mut self.history;
        self.reader
            .read_rows(terminal, cached..total, history, |row, line| {
                if row < history {
                    lines.push(line);
                } else {
                    screen.push(line);
                }
            })?;
        if !alt_screen && self.history.len() != cached {
            self.anchor_history(terminal)?;
        }

        let cursor = if finished || !terminal.is_cursor_visible()? {
            None
        } else {
            let (x, y) = (terminal.cursor_x()?, terminal.cursor_y()?);
            let under = terminal.grid_ref(Point::Active(PointCoordinate { x, y: u32::from(y) }))?;
            // The cursor never sits on the right half of a wide character.
            let on_right_half = under.cell()?.wide()? == CellWide::SpacerTail;
            Some(Cursor {
                line: history + usize::from(y),
                column: usize::from(x).saturating_sub(usize::from(on_right_half)),
            })
        };
        let len = if alt_screen {
            screen.len()
        } else {
            let content = screen
                .iter()
                .rposition(has_content)
                .map(|row| history + row)
                .or_else(|| self.history.iter().rposition(has_content));
            let through_content = content.map_or(0, |row| row + 1);
            let through_cursor = cursor.map_or(0, |cursor| cursor.line + 1);
            through_content.max(through_cursor)
        };
        self.frame = Frame {
            screen,
            len,
            cursor,
            alt_screen,
            size: Size {
                cols: terminal.cols()?,
                rows: terminal.rows()?,
            },
            generation,
        };
        Ok(())
    }

    /// Drop the cached history rows the terminal no longer has: the oldest ones once pruning
    /// removed them, the newest ones once a taller screen took them back, or all of them once
    /// the history was erased or reset.
    ///
    /// # Arguments
    ///
    /// * `terminal` - The emulator.
    /// * `history` - How many history rows the terminal has now.
    fn keep_history(
        &mut self,
        terminal: &mut Terminal,
        history: usize,
    ) -> Result<(), GhosttyError> {
        let kept = match &self.anchor {
            Some(anchor) => anchor
                .point(PointSpace::Screen)?
                .and_then(|point| usize::try_from(point.y).ok())
                .map(|last| last + 1),
            None => None,
        };
        let Some(kept) = kept.filter(|&kept| kept <= self.history.len()) else {
            self.forget();
            return Ok(());
        };
        self.history.drain(..self.history.len() - kept);
        if kept > history {
            self.history.truncate(history);
            self.anchor_history(terminal)?;
        }
        Ok(())
    }

    /// Point the anchor at the last cached history row.
    fn anchor_history(&mut self, terminal: &mut Terminal) -> Result<(), GhosttyError> {
        let Some(last) = self.history.len().checked_sub(1) else {
            self.anchor = None;
            return Ok(());
        };
        let point = Point::Screen(PointCoordinate {
            x: 0,
            y: u32::try_from(last).map_err(|_| GhosttyError::InvalidValue)?,
        });
        match &mut self.anchor {
            Some(anchor) => {
                anchor.set(terminal, point)?;
            }
            None => self.anchor = Some(terminal.track_grid_ref(point)?),
        }
        Ok(())
    }
}

impl Reader {
    /// Read rows of the primary or alternate screen, whichever is active.
    ///
    /// # Arguments
    ///
    /// * `terminal` - The emulator. Its viewport moves; the caller moves it back.
    /// * `rows` - The rows to read, counted from the top of the history.
    /// * `history` - How many history rows there are: the viewport can start at any row up to
    ///   this one.
    /// * `sink` - Receives each row's index and line, in order.
    fn read_rows(
        &mut self,
        terminal: &mut Terminal,
        rows: Range<usize>,
        history: usize,
        mut sink: impl FnMut(usize, Line),
    ) -> Result<(), GhosttyError> {
        let screen_rows = usize::from(terminal.rows()?);
        let cols = terminal.cols()?;
        let mut next = rows.start;
        while next < rows.end {
            // The viewport holds `screen_rows` rows from `top` and the overscan adds up to
            // `u16::MAX` below them. The viewport can't start past the last history row, so near
            // the end it starts there and the rows before `next` are skipped.
            let top = next.min(history);
            terminal.scroll_viewport(ScrollViewport::Row(top));
            let below = (rows.end - top).saturating_sub(screen_rows);
            self.state.set_overscan(Overscan {
                above: 0,
                below: u16::try_from(below).unwrap_or(u16::MAX),
            })?;
            let snapshot = self.state.update(terminal)?;
            let mut iteration = self.rows.update(&snapshot)?;
            let mut row = top;
            while row < rows.end
                && let Some(current) = iteration.next()
            {
                if row >= next {
                    sink(row, read_line(&mut self.cells, current, cols)?);
                }
                row += 1;
            }
            if row <= next {
                // The terminal has fewer rows than were asked for.
                break;
            }
            next = row;
        }
        Ok(())
    }
}

/// Build the [`Line`] of one row.
///
/// libghostty answers one question about a cell per call, and calls add up over a long
/// history, so each kind of cell is read with as few as tell it apart.
///
/// # Arguments
///
/// * `cells` - The reusable cell iterator.
/// * `row` - The row.
/// * `cols` - The width of the row in cells.
fn read_line(
    cells: &mut CellIterator,
    row: &RowIteration<'_>,
    cols: u16,
) -> Result<Line, GhosttyError> {
    let raw_row = row.raw_row()?;
    let wrapped = raw_row.is_wrapped()?;
    // Whether any cell has a style: it can be set needlessly, never missing. Cells that hold
    // only a background color don't count.
    let styled = raw_row.is_styled()?;
    let mut iteration = cells.update(row)?;
    let mut line = LineBuilder::default();
    let mut column = 0;
    let mut right_half = false;
    while let Some(cell) = iteration.next() {
        column += 1;
        if std::mem::take(&mut right_half) {
            continue;
        }
        let codepoints = cell.graphemes_len()?;
        if codepoints == 0 {
            read_empty_cell(cell, &mut line, styled, wrapped && column == cols)?;
            continue;
        }
        let raw = cell.raw_cell()?;
        right_half = raw.wide()? == CellWide::Wide;
        let (style, hidden) = if styled {
            let style = cell.style()?;
            (style_of(&style), style.invisible)
        } else {
            (Style::default(), false)
        };
        let text = line.text(style);
        let blank = if codepoints == 1 {
            let character = char::from_u32(raw.codepoint()?).unwrap_or(char::REPLACEMENT_CHARACTER);
            text.push(if hidden { ' ' } else { character });
            character == ' ' && !paints_blank(style)
        } else {
            if hidden {
                text.push(' ');
            } else {
                cell.graphemes_utf8(text)?;
            }
            false
        };
        if !blank {
            line.painted();
        }
    }
    Ok(line.finish(wrapped))
}

/// Add a cell without text: a blank, a cell erased with a background color, or the gap a wide
/// character that didn't fit left at the end of a wrapped row.
///
/// # Arguments
///
/// * `cell` - The cell.
/// * `line` - The row so far.
/// * `styled` - Whether any cell of the row may have a style.
/// * `ends_wrapped_row` - Whether the cell is the last of a wrapped row.
fn read_empty_cell(
    cell: &CellIteration<'_>,
    line: &mut LineBuilder,
    styled: bool,
    ends_wrapped_row: bool,
) -> Result<(), GhosttyError> {
    if !styled && !ends_wrapped_row && cell.bg_color()?.is_none() {
        line.blank();
        return Ok(());
    }
    let raw = cell.raw_cell()?;
    if ends_wrapped_row && raw.wide()? == CellWide::SpacerHead {
        return Ok(());
    }
    let style = match raw.content_tag()? {
        CellContentTag::BgColorPalette => background(convert_indexed(raw.bg_color_palette()?.0)),
        CellContentTag::BgColorRgb => {
            let rgb = raw.bg_color_rgb()?;
            background(Color::Rgb(rgb.r, rgb.g, rgb.b))
        }
        CellContentTag::Codepoint | CellContentTag::CodepointGrapheme if styled => {
            style_of(&cell.style()?)
        }
        CellContentTag::Codepoint | CellContentTag::CodepointGrapheme => Style::default(),
    };
    if style == Style::default() {
        line.blank();
    } else {
        line.text(style).push(' ');
        if paints_blank(style) {
            line.painted();
        }
    }
    Ok(())
}

/// Whether a space in `style` paints: its background shows or a line is drawn through it.
fn paints_blank(style: Style) -> bool {
    style.bg != Color::Default || style.underline || style.strikethrough
}

impl LineBuilder {
    /// Hold back a blank cell in the default style.
    fn blank(&mut self) {
        self.blanks += 1;
    }

    /// The text to append a cell in `style` to, after the blank cells held back.
    fn text(&mut self, style: Style) -> &mut String {
        self.add_blanks();
        self.span(style)
    }

    /// Add the blank cells held back.
    fn add_blanks(&mut self) {
        if self.blanks > 0 {
            let blanks = std::mem::take(&mut self.blanks);
            self.span(Style::default())
                .extend(std::iter::repeat_n(' ', blanks));
        }
    }

    /// Note that the text so far paints something, so it stays in a row that doesn't wrap.
    fn painted(&mut self) {
        self.end = (
            self.spans.len(),
            self.spans.last().map_or(0, |span| span.text.len()),
        );
    }

    /// The row's line. A wrapped row keeps its trailing blanks: they are part of the logical
    /// line. Any other row ends at its last cell that paints.
    fn finish(mut self, wrapped: bool) -> Line {
        if wrapped {
            self.add_blanks();
        } else {
            self.spans.truncate(self.end.0);
            if let Some(span) = self.spans.last_mut() {
                span.text.truncate(self.end.1);
            }
        }
        Line {
            spans: self.spans,
            wrapped,
        }
    }

    /// The text of the last span if it has `style`, or of a new span in it.
    fn span(&mut self, style: Style) -> &mut String {
        if self.spans.last().is_none_or(|span| span.style != style) {
            self.spans.push(Span {
                text: String::new(),
                style,
            });
        }
        let last = self.spans.len() - 1;
        &mut self.spans[last].text
    }
}

/// Whether a line paints anything or continues on the next row.
fn has_content(line: &Line) -> bool {
    line.wrapped || !line.spans.is_empty()
}

fn background(color: Color) -> Style {
    Style {
        bg: color,
        ..Style::default()
    }
}

fn style_of(style: &ghostty_style::Style) -> Style {
    // Inverse video moves each color to the other slot.
    let (fg, bg) = if style.inverse {
        (
            convert_color(style.bg_color, true),
            convert_color(style.fg_color, true),
        )
    } else {
        (
            convert_color(style.fg_color, false),
            convert_color(style.bg_color, false),
        )
    };
    Style {
        fg,
        bg,
        bold: style.bold,
        dim: style.faint,
        italic: style.italic,
        underline: !matches!(style.underline, Underline::None),
        strikethrough: style.strikethrough,
    }
}

/// Convert a cell color.
///
/// # Arguments
///
/// * `color` - The color the program set, if any.
/// * `swapped` - Whether inverse video moved it to the other slot, where an unset color means
///   the other slot's default.
fn convert_color(color: StyleColor, swapped: bool) -> Color {
    match color {
        StyleColor::None if swapped => Color::DefaultInverse,
        StyleColor::None => Color::Default,
        StyleColor::Palette(index) => convert_indexed(index.0),
        StyleColor::Rgb(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

/// Map a 256-color palette index: 0-15 stay symbolic, 16-231 are the 6x6x6 color cube and
/// 232-255 the 24-step gray ramp, with xterm's values.
fn convert_indexed(index: u8) -> Color {
    match index {
        0..=15 => Color::Ansi(index),
        16..=231 => {
            let cube = index - 16;
            let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
            Color::Rgb(level(cube / 36), level(cube / 6 % 6), level(cube % 6))
        }
        232..=255 => {
            let gray = 8 + 10 * (index - 232);
            Color::Rgb(gray, gray, gray)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ghostty_vt::TerminalOptions;

    fn terminal(cols: u16, rows: u16) -> Terminal {
        Terminal::new(TerminalOptions {
            cols,
            rows,
            ..TerminalOptions::default()
        })
        .expect("terminal")
    }

    /// Feed `bytes` to a fresh `cols`x`rows` emulator and snapshot it.
    fn screen(cols: u16, rows: u16, bytes: &[u8], finished: bool) -> Snapshot {
        let mut terminal = terminal(cols, rows);
        terminal.vt_write(bytes);
        let mut screen = Screen::new().expect("screen");
        screen.capture(&mut terminal, 7, finished);
        screen.snapshot()
    }

    fn line_text(line: &Line) -> String {
        line.spans.iter().map(|span| span.text.as_str()).collect()
    }

    fn texts(snapshot: &Snapshot) -> Vec<String> {
        snapshot.lines.iter().map(line_text).collect()
    }

    fn style(fg: Color, bg: Color) -> Style {
        Style {
            fg,
            bg,
            ..Style::default()
        }
    }

    #[test]
    fn plain_output_trims_blank_rows_and_hides_finished_cursor() {
        let snapshot = screen(20, 5, b"one\r\ntwo\r\n", true);

        assert_eq!(snapshot.lines.len(), 2);
        assert_eq!(plain_text(&snapshot), "one\ntwo");
        assert_eq!(snapshot.cursor, None);
        assert_eq!(snapshot.generation, 7);
        assert_eq!(snapshot.size, Size { cols: 20, rows: 5 });
    }

    #[test]
    fn running_program_keeps_the_cursor_line() {
        let snapshot = screen(20, 5, b"one\r\n", false);

        assert_eq!(snapshot.lines.len(), 2);
        assert_eq!(snapshot.cursor, Some(Cursor { line: 1, column: 0 }));
    }

    #[test]
    fn empty_output_has_no_lines() {
        assert!(screen(20, 5, b"", true).lines.is_empty());
    }

    #[test]
    fn scrollback_comes_before_the_screen() {
        let snapshot = screen(10, 2, b"a\r\nb\r\nc\r\nd", false);

        assert_eq!(plain_text(&snapshot), "a\nb\nc\nd");
        assert_eq!(snapshot.cursor, Some(Cursor { line: 3, column: 1 }));
    }

    #[test]
    fn alt_screen_reports_every_row() {
        let snapshot = screen(10, 4, b"\x1b[?1049hhi", false);

        assert!(snapshot.alt_screen);
        assert_eq!(snapshot.lines.len(), 4);
        assert_eq!(line_text(&snapshot.lines[0]), "hi");
        assert_eq!(snapshot.cursor, Some(Cursor { line: 0, column: 2 }));
    }

    #[test]
    fn equal_styles_merge_and_colors_convert() {
        let snapshot = screen(
            40,
            2,
            b"\x1b[31mre\x1b[31md\x1b[0m \x1b[38;5;196mx\x1b[48;2;1;2;3my",
            true,
        );
        let spans = &snapshot.lines[0].spans;

        assert_eq!(spans.len(), 4);
        assert_eq!(spans[0].text, "red");
        assert_eq!(spans[0].style, style(Color::Ansi(1), Color::Default));
        assert_eq!(spans[1].text, " ");
        assert_eq!(spans[1].style, Style::default());
        assert_eq!(spans[2].style.fg, Color::Rgb(255, 0, 0));
        assert_eq!(
            spans[3].style,
            style(Color::Rgb(255, 0, 0), Color::Rgb(1, 2, 3))
        );
    }

    #[test]
    fn bright_colors_stay_symbolic() {
        let snapshot = screen(10, 2, b"\x1b[91;104mx", true);

        assert_eq!(
            snapshot.lines[0].spans[0].style,
            style(Color::Ansi(9), Color::Ansi(12))
        );
    }

    #[test]
    fn inverse_swaps_colors_including_defaults() {
        let snapshot = screen(20, 2, b"\x1b[7ma\x1b[31mb", true);
        let spans = &snapshot.lines[0].spans;

        assert_eq!(
            spans[0].style,
            style(Color::DefaultInverse, Color::DefaultInverse)
        );
        assert_eq!(spans[1].style, style(Color::DefaultInverse, Color::Ansi(1)));
    }

    #[test]
    fn attributes_map_to_style_flags() {
        let snapshot = screen(20, 2, b"\x1b[1;2;3;4;9mx", true);
        let style = snapshot.lines[0].spans[0].style;

        assert!(style.bold && style.dim && style.italic && style.underline && style.strikethrough);
    }

    #[test]
    fn wide_characters_skip_their_spacer_cell() {
        let snapshot = screen(20, 2, "a\u{4e16}b".as_bytes(), false);

        assert_eq!(line_text(&snapshot.lines[0]), "a\u{4e16}b");
        assert_eq!(snapshot.cursor, Some(Cursor { line: 0, column: 4 }));
    }

    #[test]
    fn a_wide_character_that_does_not_fit_wraps_without_a_gap() {
        let snapshot = screen(4, 3, "abc\u{4e16}".as_bytes(), true);

        assert_eq!(texts(&snapshot), ["abc", "\u{4e16}"]);
        assert_eq!(plain_text(&snapshot), "abc\u{4e16}");
    }

    #[test]
    fn the_cursor_on_the_right_half_of_a_wide_character_is_on_its_left_half() {
        let snapshot = screen(20, 2, "\u{4e16}\x1b[D".as_bytes(), false);

        assert_eq!(snapshot.cursor, Some(Cursor { line: 0, column: 0 }));
    }

    #[test]
    fn combining_marks_follow_their_base() {
        let snapshot = screen(20, 2, "e\u{301}x".as_bytes(), true);

        assert_eq!(line_text(&snapshot.lines[0]), "e\u{301}x");
    }

    #[test]
    fn tabs_and_hidden_text_become_spaces() {
        let snapshot = screen(20, 2, b"a\tb\x1b[8mc\x1b[0md", true);

        assert_eq!(line_text(&snapshot.lines[0]), "a       b d");
    }

    #[test]
    fn colored_background_is_not_trimmed() {
        let snapshot = screen(10, 2, b"\x1b[44m  \x1b[0m", true);

        assert_eq!(snapshot.lines.len(), 1);
        assert_eq!(snapshot.lines[0].spans[0].text, "  ");
        assert_eq!(snapshot.lines[0].spans[0].style.bg, Color::Ansi(4));
    }

    #[test]
    fn cells_erased_with_a_background_color_keep_it() {
        let palette = screen(6, 2, b"x\x1b[44m\x1b[K\x1b[0m", true);
        let rgb = screen(6, 2, b"x\x1b[48;2;9;8;7m\x1b[K\x1b[0m", true);

        assert_eq!(palette.lines[0].spans[1].text, "     ");
        assert_eq!(palette.lines[0].spans[1].style, background(Color::Ansi(4)));
        assert_eq!(rgb.lines[0].spans[1].style, background(Color::Rgb(9, 8, 7)));
    }

    #[test]
    fn soft_wrapped_rows_rejoin_with_spaces_at_the_seam() {
        let snapshot = screen(4, 3, b"abc def!", true);

        assert!(snapshot.lines[0].wrapped);
        assert!(!snapshot.lines[1].wrapped);
        assert_eq!(plain_text(&snapshot), "abc def!");
    }

    #[test]
    fn indexed_colors_follow_the_xterm_table() {
        assert_eq!(convert_indexed(9), Color::Ansi(9));
        assert_eq!(convert_indexed(16), Color::Rgb(0, 0, 0));
        assert_eq!(convert_indexed(67), Color::Rgb(95, 135, 175));
        assert_eq!(convert_indexed(231), Color::Rgb(255, 255, 255));
        assert_eq!(convert_indexed(232), Color::Rgb(8, 8, 8));
        assert_eq!(convert_indexed(255), Color::Rgb(238, 238, 238));
    }

    #[test]
    fn modes_follow_the_program_and_survive_packing() {
        let mut terminal = terminal(10, 2);
        terminal.vt_write(b"\x1b[?1h\x1b[?2004h");

        let modes = Modes::of(&terminal).expect("modes");

        let expected = Modes {
            app_cursor: true,
            bracketed_paste: true,
            alt_screen: false,
        };
        assert_eq!(modes, expected);
        assert_eq!(Modes::from_bits(modes.to_bits()), expected);
        let alt = Modes {
            alt_screen: true,
            ..Modes::default()
        };
        assert_eq!(Modes::from_bits(alt.to_bits()), alt);
    }

    /// Write `count` numbered lines.
    fn numbered(terminal: &mut Terminal, prefix: &str, count: usize) {
        let text: String = (0..count).map(|n| format!("{prefix}{n}\r\n")).collect();
        terminal.vt_write(text.as_bytes());
    }

    #[test]
    fn later_captures_extend_the_cached_history() {
        let mut terminal = terminal(10, 3);
        let mut screen = Screen::new().expect("screen");
        numbered(&mut terminal, "a", 5);
        screen.capture(&mut terminal, 1, false);

        numbered(&mut terminal, "b", 3);
        screen.capture(&mut terminal, 2, false);
        let snapshot = screen.snapshot();

        let expected = ["a0", "a1", "a2", "a3", "a4", "b0", "b1", "b2", ""];
        assert_eq!(texts(&snapshot), expected);
        assert_eq!(screen.history.len(), 6);
        assert_eq!(snapshot.cursor, Some(Cursor { line: 8, column: 0 }));
    }

    #[test]
    fn a_capture_at_the_same_generation_reads_nothing() {
        let mut terminal = terminal(10, 3);
        let mut screen = Screen::new().expect("screen");
        terminal.vt_write(b"one");
        screen.capture(&mut terminal, 1, false);

        terminal.vt_write(b" two");
        screen.capture(&mut terminal, 1, false);

        assert_eq!(texts(&screen.snapshot()), ["one"]);
    }

    #[test]
    fn erasing_or_resetting_the_history_drops_the_cache() {
        let mut terminal = terminal(10, 2);
        let mut screen = Screen::new().expect("screen");
        numbered(&mut terminal, "a", 4);
        screen.capture(&mut terminal, 1, true);

        terminal.vt_write(b"\x1b[3J");
        screen.capture(&mut terminal, 2, true);
        let erased = texts(&screen.snapshot());
        terminal.vt_write(b"after\r\n\x1bcfresh");
        screen.capture(&mut terminal, 3, true);

        assert_eq!(erased, ["a3"]);
        assert_eq!(texts(&screen.snapshot()), ["fresh"]);
    }

    #[test]
    fn a_history_erased_and_refilled_between_captures_is_read_again() {
        // Erasing the history keeps the screen's row; a reset clears it too.
        for (erase, first) in [(&b"\x1b[3J"[..], "a29"), (b"\x1bc", "b0")] {
            let mut terminal = terminal(10, 2);
            let mut screen = Screen::new().expect("screen");
            numbered(&mut terminal, "a", 30);
            screen.capture(&mut terminal, 1, true);

            // Like `clear; seq 1 50`: the new history is longer than the cached one.
            terminal.vt_write(erase);
            numbered(&mut terminal, "b", 50);
            screen.capture(&mut terminal, 2, true);

            assert_eq!(texts(&screen.snapshot()), fresh(&mut terminal));
            assert_eq!(texts(&screen.snapshot())[0], first);
        }
    }

    /// What a reader with nothing cached reads from `terminal`.
    fn fresh(terminal: &mut Terminal) -> Vec<String> {
        let mut screen = Screen::new().expect("screen");
        screen.capture(terminal, 0, true);
        texts(&screen.snapshot())
    }

    #[test]
    fn pruning_drops_the_oldest_cached_rows() {
        let mut terminal = terminal(20, 2);
        terminal.set_scrollback_max_lines(Some(500)).expect("limit");
        let mut screen = Screen::new().expect("screen");
        numbered(&mut terminal, "a", 2000);
        screen.capture(&mut terminal, 1, true);

        // A few rows prune the oldest page; the anchor's row stays.
        numbered(&mut terminal, "b", 300);
        screen.capture(&mut terminal, 2, true);
        let some_pruned = texts(&screen.snapshot());
        let some_pruned_fresh = fresh(&mut terminal);
        // Enough rows prune the anchor's row too, and the history is read again.
        numbered(&mut terminal, "c", 3000);
        screen.capture(&mut terminal, 3, true);
        let all_pruned = texts(&screen.snapshot());

        assert_ne!(some_pruned[0], "a0");
        assert_eq!(some_pruned.last().map(String::as_str), Some("b299"));
        assert_eq!(some_pruned, some_pruned_fresh);
        assert_eq!(all_pruned.last().map(String::as_str), Some("c2999"));
        assert_eq!(all_pruned, fresh(&mut terminal));
    }

    #[test]
    fn forgetting_rereads_the_reflowed_history() {
        let mut terminal = terminal(10, 2);
        let mut screen = Screen::new().expect("screen");
        terminal.vt_write(b"0123456789abcdef\r\nx\r\ny\r\nz");
        screen.capture(&mut terminal, 1, true);

        terminal.resize(20, 2, 0, 0).expect("resize");
        screen.forget();
        screen.capture(&mut terminal, 2, true);

        assert_eq!(
            texts(&screen.snapshot()),
            ["0123456789abcdef", "x", "y", "z"]
        );
    }

    #[test]
    fn a_change_of_height_keeps_the_cached_history() {
        let mut terminal = terminal(10, 4);
        let mut screen = Screen::new().expect("screen");
        numbered(&mut terminal, "a", 20);
        screen.capture(&mut terminal, 1, true);
        // A row read again would lose this mark.
        screen.history[0] = Line {
            spans: vec![Span {
                text: "kept".to_owned(),
                style: Style::default(),
            }],
            wrapped: false,
        };

        terminal.resize(10, 2, 0, 0).expect("shorter");
        screen.capture(&mut terminal, 2, true);
        let shorter = texts(&screen.snapshot());
        let shorter_fresh = fresh(&mut terminal);
        // A taller screen takes rows back from the end of the history.
        terminal.resize(10, 9, 0, 0).expect("taller");
        screen.capture(&mut terminal, 3, true);
        let taller = texts(&screen.snapshot());
        let taller_fresh = fresh(&mut terminal);

        assert_eq!(shorter[0], "kept");
        assert_eq!(shorter[1..], shorter_fresh[1..]);
        assert_eq!(taller[0], "kept");
        assert_eq!(taller[1..], taller_fresh[1..]);
        assert_eq!(
            screen.history.len(),
            terminal.scrollback_rows().expect("rows")
        );
    }

    #[test]
    fn the_history_survives_a_visit_to_the_alternate_screen() {
        let mut terminal = terminal(10, 2);
        let mut screen = Screen::new().expect("screen");
        numbered(&mut terminal, "a", 4);
        screen.capture(&mut terminal, 1, true);

        terminal.vt_write(b"\x1b[?1049h\x1b[Hfull");
        screen.capture(&mut terminal, 2, true);
        let alt = screen.snapshot();
        terminal.vt_write(b"\x1b[?1049lback");
        screen.capture(&mut terminal, 3, true);

        assert_eq!(texts(&alt), ["full", ""]);
        assert_eq!(texts(&screen.snapshot()), ["a0", "a1", "a2", "a3", "back"]);
    }

    #[test]
    fn a_history_longer_than_one_overscan_reads_in_order() {
        let mut terminal = terminal(10, 3);
        terminal.set_scrollback_max_lines(None).expect("limit");
        terminal.set_scrollback_max_bytes(None).expect("limit");
        let mut screen = Screen::new().expect("screen");
        let count = usize::from(u16::MAX) + 1000;
        numbered(&mut terminal, "", count);

        screen.capture(&mut terminal, 1, true);
        let lines = texts(&screen.snapshot());

        assert_eq!(lines.len(), count);
        assert!(
            lines
                .iter()
                .enumerate()
                .all(|(n, line)| *line == n.to_string())
        );
    }
}
