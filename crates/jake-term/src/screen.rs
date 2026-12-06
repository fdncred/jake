//! The emulated screen as plain data: lines of styled spans, cursor and modes.

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, GridCell, Row};
use alacritty_terminal::index::Line as GridLine;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color as CellColor, NamedColor, Processor};
use memchr::memmem;

use crate::Size;

/// A picture of the terminal at one moment, from [`crate::Session::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// On the alternate screen, exactly `size.rows` lines: the visible grid. Otherwise the
    /// scrollback history (up to 100,000 lines) followed by the visible screen, with the blank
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
    pub(crate) fn from_term_mode(mode: TermMode) -> Self {
        Self {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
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

/// Build a [`Snapshot`] of `term`.
///
/// # Arguments
///
/// * `term` - The emulator, locked by the caller.
/// * `generation` - The change counter to report.
/// * `finished` - Whether the program has exited and all its output is processed; hides the
///   cursor.
pub(crate) fn snapshot<T>(term: &Term<T>, generation: u64, finished: bool) -> Snapshot {
    let grid = term.grid();
    let mode = *term.mode();
    let alt_screen = mode.contains(TermMode::ALT_SCREEN);
    let cursor_point = grid.cursor.point;
    let show_cursor = !finished && mode.contains(TermMode::SHOW_CURSOR);
    let top = grid.topmost_line();
    let last = if alt_screen {
        Some(grid.bottommost_line())
    } else {
        let content = (top.0..=grid.bottommost_line().0)
            .rev()
            .map(GridLine)
            .find(|&line| !is_blank_row(&grid[line]));
        let cursor_line = show_cursor.then_some(cursor_point.line);
        content.max(cursor_line)
    };
    let lines = last.map_or_else(Vec::new, |last| {
        (top.0..=last.0)
            .map(|line| build_line(&grid[GridLine(line)]))
            .collect()
    });
    let cursor = show_cursor.then(|| {
        let mut column = cursor_point.column;
        // The cursor never sits on the right half of a wide character.
        if grid[cursor_point].flags.contains(Flags::WIDE_CHAR_SPACER) {
            column.0 = column.0.saturating_sub(1);
        }
        Cursor {
            // The cursor line is on screen, so it is >= 0 and `as usize` cannot wrap.
            line: grid.history_size() + cursor_point.line.0 as usize,
            column: column.0,
        }
    });
    Snapshot {
        lines,
        cursor,
        alt_screen,
        size: Size {
            cols: u16::try_from(grid.columns()).unwrap_or(u16::MAX),
            rows: u16::try_from(grid.screen_lines()).unwrap_or(u16::MAX),
        },
        generation,
    }
}

/// A cell that paints nothing: a space or tab on the default background, without decoration.
fn is_blank(cell: &Cell) -> bool {
    matches!(cell.c, ' ' | '\t')
        && cell.bg == CellColor::Named(NamedColor::Background)
        && !cell
            .flags
            .intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        && cell.zerowidth().is_none_or(<[char]>::is_empty)
}

fn is_blank_row(row: &Row<Cell>) -> bool {
    row[..]
        .iter()
        .all(|cell| is_blank(cell) && !cell.flags.contains(Flags::WRAPLINE))
}

fn build_line(row: &Row<Cell>) -> Line {
    let cells = &row[..];
    let wrapped = cells
        .last()
        .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
    // A wrapped row keeps its trailing spaces: they are part of the logical line.
    let end = if wrapped {
        cells.len()
    } else {
        cells
            .iter()
            .rposition(|cell| !is_blank(cell))
            .map_or(0, |index| index + 1)
    };
    let mut spans: Vec<Span> = Vec::new();
    let spacers = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    for cell in cells[..end]
        .iter()
        .filter(|cell| !cell.flags.intersects(spacers))
    {
        let style = style_of(cell);
        match spans.last_mut() {
            Some(span) if span.style == style => push_cell_text(&mut span.text, cell),
            _ => {
                let mut text = String::new();
                push_cell_text(&mut text, cell);
                spans.push(Span { text, style });
            }
        }
    }
    Line { spans, wrapped }
}

fn push_cell_text(text: &mut String, cell: &Cell) {
    if cell.c == '\t' || cell.flags.contains(Flags::HIDDEN) {
        text.push(' ');
        return;
    }
    text.push(cell.c);
    if let Some(marks) = cell.zerowidth() {
        text.extend(marks);
    }
}

fn style_of(cell: &Cell) -> Style {
    let flags = cell.flags;
    let (fg, bg) = if flags.contains(Flags::INVERSE) {
        (cell.bg, cell.fg)
    } else {
        (cell.fg, cell.bg)
    };
    Style {
        fg: convert_color(fg, Slot::Foreground),
        bg: convert_color(bg, Slot::Background),
        bold: flags.contains(Flags::BOLD),
        dim: flags.contains(Flags::DIM),
        italic: flags.contains(Flags::ITALIC),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        strikethrough: flags.contains(Flags::STRIKEOUT),
    }
}

/// Which side of a [`Style`] a color ends up on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Foreground,
    Background,
}

fn convert_color(color: CellColor, slot: Slot) -> Color {
    match color {
        CellColor::Named(named) => convert_named(named, slot),
        CellColor::Indexed(index) => convert_indexed(index),
        CellColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

fn convert_named(named: NamedColor, slot: Slot) -> Color {
    let default_for = |owner: Slot| {
        if owner == slot {
            Color::Default
        } else {
            Color::DefaultInverse
        }
    };
    // `named as u8` reads the enum's discriminant: Black..BrightWhite are 0..=15 and the dim
    // variants are consecutive, so plain arithmetic maps them onto the palette.
    match named {
        NamedColor::Foreground
        | NamedColor::BrightForeground
        | NamedColor::DimForeground
        | NamedColor::Cursor => default_for(Slot::Foreground),
        NamedColor::Background => default_for(Slot::Background),
        NamedColor::Black
        | NamedColor::Red
        | NamedColor::Green
        | NamedColor::Yellow
        | NamedColor::Blue
        | NamedColor::Magenta
        | NamedColor::Cyan
        | NamedColor::White
        | NamedColor::BrightBlack
        | NamedColor::BrightRed
        | NamedColor::BrightGreen
        | NamedColor::BrightYellow
        | NamedColor::BrightBlue
        | NamedColor::BrightMagenta
        | NamedColor::BrightCyan
        | NamedColor::BrightWhite => Color::Ansi(named as u8),
        NamedColor::DimBlack
        | NamedColor::DimRed
        | NamedColor::DimGreen
        | NamedColor::DimYellow
        | NamedColor::DimBlue
        | NamedColor::DimMagenta
        | NamedColor::DimCyan
        | NamedColor::DimWhite => {
            Color::Ansi((named as usize - NamedColor::DimBlack as usize) as u8)
        }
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

/// Feed program output to the emulator, except a clear-screen (`ESC [ 2 J`) that finds nothing
/// to clear: on an untouched screen the emulator would still scroll one blank row into the
/// history. ConPTY starts every session with one.
pub(crate) fn advance<L: EventListener>(
    parser: &mut Processor,
    term: &mut Term<L>,
    mut bytes: &[u8],
) {
    const CLEAR: &[u8] = b"\x1b[2J";
    // Only an empty history can mean the screen was never touched, and the check is skipped
    // during a synchronized update, whose output the parser holds back from the screen.
    while term.grid().history_size() == 0
        && parser.sync_timeout().sync_timeout().is_none()
        && let Some(at) = memmem::find(bytes, CLEAR)
    {
        parser.advance(term, &bytes[..at]);
        let untouched = term.grid().display_iter().all(|cell| cell.is_empty());
        if !untouched {
            parser.advance(term, CLEAR);
        }
        bytes = &bytes[at + CLEAR.len()..];
    }
    parser.advance(term, bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    /// Feed `bytes` to a fresh `cols`x`rows` emulator with scrollback and snapshot it.
    fn screen(cols: usize, rows: usize, bytes: &[u8], finished: bool) -> Snapshot {
        let config = Config {
            scrolling_history: 1000,
            ..Config::default()
        };
        let mut term = Term::new(config, &TermSize::new(cols, rows), VoidListener);
        let mut parser: Processor = Processor::new();
        advance(&mut parser, &mut term, bytes);
        snapshot(&term, 7, finished)
    }

    #[test]
    fn clearing_an_untouched_screen_leaves_no_blank_history() {
        let cleared = screen(10, 3, b"\x1b[2J\x1b[m\x1b[Hfirst\r\n", true);

        let lines: Vec<String> = cleared.lines.iter().map(line_text).collect();
        assert_eq!(lines, ["first"]);
    }

    #[test]
    fn clearing_a_used_screen_still_scrolls_it_into_history() {
        let cleared = screen(10, 3, b"one\r\n\x1b[2J\x1b[Htwo", true);

        let lines: Vec<String> = cleared.lines.iter().map(line_text).collect();
        assert_eq!(lines, ["one", "two"]);
    }

    fn line_text(line: &Line) -> String {
        line.spans.iter().map(|span| span.text.as_str()).collect()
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
    fn dim_named_colors_map_to_the_palette() {
        assert_eq!(
            convert_named(NamedColor::DimRed, Slot::Foreground),
            Color::Ansi(1)
        );
        assert_eq!(
            convert_named(NamedColor::BrightWhite, Slot::Foreground),
            Color::Ansi(15)
        );
        assert_eq!(
            convert_named(NamedColor::Background, Slot::Foreground),
            Color::DefaultInverse
        );
    }

    #[test]
    fn modes_follow_the_program() {
        let config = Config::default();
        let mut term = Term::new(config, &TermSize::new(10, 2), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"\x1b[?1h\x1b[?2004h");

        let modes = Modes::from_term_mode(*term.mode());

        assert_eq!(
            modes,
            Modes {
                app_cursor: true,
                bracketed_paste: true,
                alt_screen: false,
            }
        );
    }
}
