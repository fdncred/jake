//! Text with ANSI escapes, turned into styled lines.
//!
//! Strings from `ansi`, `nu-highlight`, a prompt closure, an error report or
//! a program's captured output carry SGR escapes. This keeps their colors and
//! drops every other escape, as a terminal that only drew text would.

use crate::model::{Line, Paint, Span, TextStyle};

/// Columns between tab stops, as terminals and `table` use.
const TAB_WIDTH: usize = 8;

/// Splits `text` into styled lines, keeping SGR colors and attributes.
///
/// # Arguments
///
/// * `text` - Text that may contain ANSI escape sequences and newlines.
///
/// # Returns
///
/// One [`Line`] per line of `text`. A trailing newline does not add an empty
/// last line, as a terminal shows none.
///
/// # Examples
///
/// ```
/// let lines = jake::ansi::parse("\u{1b}[31mred\u{1b}[0m plain");
/// assert_eq!(lines.len(), 1);
/// assert_eq!(lines[0][0].text.as_ref(), "red");
/// ```
pub fn parse(text: &str) -> Vec<Line> {
    let mut builder = Builder::default();
    let mut parser = vte::Parser::new();
    parser.advance(&mut builder, text.as_bytes());
    builder.finish()
}

/// Removes ANSI escapes, keeping the text and its newlines.
///
/// Text with no control character, the escape among them, has nothing to
/// remove and comes back as it is, without being parsed or copied: the
/// common case for a table's cells.
pub fn strip(text: String) -> String {
    if !text.chars().any(char::is_control) {
        return text;
    }
    crate::model::plain_text(&parse(&text))
}

/// Collects styled spans while `vte` walks the text.
#[derive(Default)]
struct Builder {
    lines: Vec<Line>,
    line: Line,
    text: String,
    style: TextStyle,
    /// Characters on the current line, for tab stops.
    column: usize,
    /// A carriage return not yet followed by a newline: the next printed
    /// character starts the line over, as a progress bar redraws itself.
    pending_return: bool,
}

impl Builder {
    fn flush_span(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        // Merge with the previous span when the style did not change.
        if let Some(last) = self.line.last_mut()
            && last.style == self.style
        {
            last.text = format!("{}{text}", last.text).into();
            return;
        }
        self.line.push(Span {
            text: text.into(),
            style: self.style,
        });
    }

    fn new_line(&mut self) {
        self.flush_span();
        self.lines.push(std::mem::take(&mut self.line));
        self.column = 0;
        self.pending_return = false;
    }

    fn finish(mut self) -> Vec<Line> {
        self.flush_span();
        if !self.line.is_empty() {
            self.lines.push(self.line);
        }
        self.lines
    }

    fn start_over_if_returned(&mut self) {
        if self.pending_return {
            self.pending_return = false;
            self.text.clear();
            self.line.clear();
            self.column = 0;
        }
    }

    fn apply_sgr(&mut self, params: &[u16]) {
        let mut index = 0;
        while index < params.len() {
            let code = params[index];
            index += 1;
            match code {
                0 => self.style = TextStyle::default(),
                1 => self.style.bold = true,
                2 => self.style.dimmed = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => std::mem::swap(&mut self.style.fg, &mut self.style.bg),
                9 => self.style.strikethrough = true,
                21 | 22 => {
                    self.style.bold = false;
                    self.style.dimmed = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                29 => self.style.strikethrough = false,
                30..=37 => self.style.fg = Some(Paint::Ansi((code - 30) as u8)),
                39 => self.style.fg = None,
                40..=47 => self.style.bg = Some(Paint::Ansi((code - 40) as u8)),
                49 => self.style.bg = None,
                90..=97 => self.style.fg = Some(Paint::Ansi((code - 90 + 8) as u8)),
                100..=107 => self.style.bg = Some(Paint::Ansi((code - 100 + 8) as u8)),
                38 | 48 => {
                    let (paint, used) = extended_color(&params[index..]);
                    index += used;
                    if code == 38 {
                        self.style.fg = paint;
                    } else {
                        self.style.bg = paint;
                    }
                }
                _ => {}
            }
        }
    }
}

/// Reads the rest of a `38;5;n` or `38;2;r;g;b` color. Returns the color
/// and how many parameters it took.
fn extended_color(rest: &[u16]) -> (Option<Paint>, usize) {
    let channel = |value: u16| u8::try_from(value).unwrap_or(u8::MAX);
    match rest {
        [5, index, ..] => (Some(Paint::fixed(channel(*index))), 2),
        [2, r, g, b, ..] => (Some(Paint::Rgb(channel(*r), channel(*g), channel(*b))), 4),
        _ => (None, rest.len()),
    }
}

impl vte::Perform for Builder {
    fn print(&mut self, character: char) {
        self.start_over_if_returned();
        self.text.push(character);
        self.column += 1;
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            b'\r' => self.pending_return = true,
            b'\t' => {
                self.start_over_if_returned();
                let spaces = TAB_WIDTH - self.column % TAB_WIDTH;
                self.text.extend(std::iter::repeat_n(' ', spaces));
                self.column += spaces;
            }
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        _intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        if action != 'm' {
            return;
        }
        self.flush_span();
        // `Params` groups colon-separated subparameters; flattening treats
        // `38:2:r:g:b` like `38;2;r;g;b`.
        let flat: Vec<u16> = params.iter().flatten().copied().collect();
        self.apply_sgr(&flat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_colors_and_drops_other_escapes() {
        let lines = parse("\u{1b}[1;31mred\u{1b}[0m \u{1b}]8;;http://x\u{7}link\u{1b}[2K");

        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0][0].text.as_ref(), "red");
        assert_eq!(lines[0][0].style.fg, Some(Paint::Ansi(1)));
        assert!(lines[0][0].style.bold);
        assert_eq!(lines[0][1].text.as_ref(), " link");
        assert_eq!(lines[0][1].style, TextStyle::default());
    }

    #[test]
    fn text_without_controls_strips_to_itself_as_parsing_would() {
        for text in ["plain", "café au lait", "a, b; c", "", "日本語 テキスト"] {
            assert_eq!(crate::model::plain_text(&parse(text)), text);
            assert_eq!(strip(text.to_string()), text);
        }
        // Escapes and other controls still go through the parser.
        assert_eq!(strip("\u{1b}[31mred\u{1b}[0m".to_string()), "red");
        assert_eq!(strip("ding\u{7}".to_string()), "ding");
    }

    #[test]
    fn splits_lines_without_a_trailing_empty_one() {
        assert_eq!(strip("a\nb\n".to_string()), "a\nb");
        assert_eq!(parse("a\nb\n").len(), 2);
        assert_eq!(parse("a\n\nb").len(), 3);
    }

    #[test]
    fn expands_tabs_to_stops() {
        assert_eq!(strip("ab\tc".to_string()), "ab      c");
    }

    #[test]
    fn carriage_return_redraws_the_line() {
        assert_eq!(strip("10%\r55%\r100%\ndone".to_string()), "100%\ndone");
        assert_eq!(strip("crlf\r\nnext".to_string()), "crlf\nnext");
    }

    #[test]
    fn reads_256_and_true_colors() {
        let lines = parse("\u{1b}[38;5;196mA\u{1b}[48;2;1;2;3mB");

        assert_eq!(lines[0][0].style.fg, Some(Paint::Rgb(255, 0, 0)));
        assert_eq!(lines[0][1].style.bg, Some(Paint::Rgb(1, 2, 3)));
    }
}
