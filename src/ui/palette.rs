//! jake's colors: the surfaces the transcript is drawn on, and the 16 ANSI
//! colors, tuned so nushell's `color_config` reads well in light and dark.

use gpui::{
    FontStyle, FontWeight, HighlightStyle, Hsla, Rgba, StrikethroughStyle, UnderlineStyle, px,
};

use crate::model::{Paint, TextStyle};

/// The colors one appearance draws with.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    /// Whether this is the dark appearance.
    pub dark: bool,
    /// Behind everything.
    pub canvas: Hsla,
    /// Output cards.
    pub surface: Hsla,
    /// Every other table row.
    pub zebra: Hsla,
    /// The table header band.
    pub band: Hsla,
    /// Hairlines.
    pub border: Hsla,
    /// Body text.
    pub ink: Hsla,
    /// Secondary text: prompts, headers, the status bar.
    pub muted: Hsla,
    /// Tertiary text: the index column, placeholders.
    pub faint: Hsla,
    /// Running entries, focus, links.
    pub accent: Hsla,
    /// A wash of the accent, for selected cells.
    pub accent_soft: Hsla,
    /// Failed entries and errors.
    pub danger: Hsla,
    /// A wash behind errors.
    pub danger_soft: Hsla,
    /// Finished entries.
    pub success: Hsla,
    /// A wash behind what changed when a Live Entry ran again.
    pub changed: Hsla,
    /// A wash behind what a Comparison found new.
    pub added: Hsla,
    /// A wash behind what a Comparison found gone.
    pub removed: Hsla,
    ansi: [Hsla; 16],
}

fn hex(value: u32) -> Hsla {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.0,
        g: ((value >> 8) & 0xff) as f32 / 255.0,
        b: (value & 0xff) as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

fn wash(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..color }
}

impl Palette {
    /// Warm paper and ink.
    pub fn light() -> Self {
        let accent = hex(0x1F8A65);
        let danger = hex(0xC8372D);
        Self {
            dark: false,
            canvas: hex(0xF6F5F1),
            surface: hex(0xFFFFFF),
            zebra: hex(0xF8F7F3),
            band: hex(0xEEECE6),
            border: hex(0xE2DFD7),
            ink: hex(0x1D2025),
            muted: hex(0x666B73),
            faint: hex(0xA0A3A8),
            accent,
            accent_soft: wash(accent, 0.16),
            danger,
            danger_soft: wash(danger, 0.07),
            success: hex(0x2E8B3E),
            changed: wash(hex(0xB7791F), 0.22),
            added: wash(hex(0x2E8B3E), 0.16),
            removed: wash(hex(0xC8372D), 0.14),
            ansi: [
                hex(0x1D2025),
                hex(0xC8372D),
                hex(0x2E8B3E),
                hex(0xA86F00),
                hex(0x2F64D6),
                hex(0x9C3FB5),
                hex(0x13808C),
                hex(0x6B6F76),
                hex(0x7A7F87),
                hex(0xE0524A),
                hex(0x3FA34F),
                hex(0xC28A00),
                hex(0x4C7EEB),
                hex(0xB65BCF),
                hex(0x1C9AA8),
                hex(0x2A2E35),
            ],
        }
    }

    /// Slate, with the accent lit.
    pub fn dark() -> Self {
        let accent = hex(0x4FD1A1);
        let danger = hex(0xFF7B72);
        Self {
            dark: true,
            canvas: hex(0x111316),
            surface: hex(0x171A1F),
            zebra: hex(0x1B1F25),
            band: hex(0x21262D),
            border: hex(0x2A3038),
            ink: hex(0xE4E6EA),
            muted: hex(0x9198A1),
            faint: hex(0x5F6670),
            accent,
            accent_soft: wash(accent, 0.18),
            danger,
            danger_soft: wash(danger, 0.08),
            success: hex(0x7BD88F),
            changed: wash(hex(0xE3B341), 0.24),
            added: wash(hex(0x7BD88F), 0.18),
            removed: wash(hex(0xFF6B6B), 0.16),
            ansi: [
                hex(0x3B4048),
                hex(0xFF6B6B),
                hex(0x7BD88F),
                hex(0xE5C07B),
                hex(0x61AFEF),
                hex(0xC678DD),
                hex(0x56C8D8),
                hex(0xD7DAE0),
                hex(0x6B7280),
                hex(0xFF8787),
                hex(0x95E6A6),
                hex(0xF0D399),
                hex(0x82C0F5),
                hex(0xD79CE8),
                hex(0x7FD9E5),
                hex(0xF5F6F8),
            ],
        }
    }

    /// The palette for an appearance.
    pub fn for_dark(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    /// The color a nushell or program color names, exactly.
    pub fn paint(&self, paint: Paint) -> Hsla {
        match paint {
            Paint::Foreground => self.ink,
            Paint::Background => self.surface,
            Paint::Mark => self.accent_soft,
            Paint::Ansi(index) => self.ansi[usize::from(index & 0x0f)],
            Paint::Rgb(r, g, b) => hex(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)),
        }
    }

    /// The color of text drawn in `style`, or `None` for the ink.
    ///
    /// An exact color is chosen for one background, usually a dark
    /// terminal. Like a terminal's minimum-contrast setting, one that would
    /// vanish into this palette's canvas moves toward the ink until it
    /// reads. Text on a background the program chose keeps its color.
    pub fn text_color(&self, style: &TextStyle) -> Option<Hsla> {
        let color = self.paint(style.fg?);
        Some(match (style.fg, style.bg, self.dark) {
            (Some(Paint::Rgb(..)), None, false) if color.l > 0.62 => Hsla { l: 0.38, ..color },
            (Some(Paint::Rgb(..)), None, true) if color.l < 0.30 => Hsla { l: 0.62, ..color },
            _ => color,
        })
    }

    /// How a styled run is drawn, as a highlight over the default text style.
    pub fn highlight(&self, style: &TextStyle) -> HighlightStyle {
        HighlightStyle {
            color: self.text_color(style),
            background_color: style.bg.map(|paint| self.paint(paint)),
            font_weight: style.bold.then_some(FontWeight::BOLD),
            font_style: style.italic.then_some(FontStyle::Italic),
            underline: style.underline.then(|| UnderlineStyle {
                thickness: px(1.0),
                color: None,
                wavy: false,
            }),
            strikethrough: style.strikethrough.then(|| StrikethroughStyle {
                thickness: px(1.0),
                color: None,
            }),
            fade_out: style.dimmed.then_some(0.45),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_colors_follow_the_appearance() {
        let light = Palette::light();
        let dark = Palette::dark();

        assert_ne!(light.paint(Paint::Ansi(1)), dark.paint(Paint::Ansi(1)));
        assert_eq!(light.paint(Paint::Ansi(17)), light.paint(Paint::Ansi(1)));
    }

    fn on(fg: Paint, bg: Option<Paint>) -> TextStyle {
        TextStyle {
            fg: Some(fg),
            bg,
            ..TextStyle::default()
        }
    }

    #[test]
    fn exact_colors_are_kept_when_they_read() {
        let color = Palette::dark().text_color(&on(Paint::Rgb(255, 0, 0), None));

        assert_eq!(color.map(Rgba::from), Some(hex(0xFF0000).into()));
    }

    #[test]
    fn exact_text_colors_too_close_to_the_canvas_are_adjusted() {
        let pale_yellow = Palette::light().text_color(&on(Paint::Rgb(0xf0, 0xf0, 0x80), None));
        let near_black = Palette::dark().text_color(&on(Paint::Rgb(0x20, 0x20, 0x30), None));

        assert!(pale_yellow.is_some_and(|color| color.l < 0.5));
        assert!(near_black.is_some_and(|color| color.l > 0.5));
    }

    #[test]
    fn colors_a_program_paired_with_a_background_are_kept() {
        let dark_on_dark = on(
            Paint::Rgb(0x20, 0x20, 0x30),
            Some(Paint::Rgb(0x30, 0x30, 0x30)),
        );

        let highlight = Palette::dark().highlight(&dark_on_dark);

        assert_eq!(highlight.color.map(Rgba::from), Some(hex(0x202030).into()));
        assert_eq!(
            highlight.background_color.map(Rgba::from),
            Some(hex(0x303030).into())
        );
    }

    #[test]
    fn styles_become_highlights() {
        let style = TextStyle {
            fg: Some(Paint::Ansi(2)),
            bold: true,
            dimmed: true,
            ..TextStyle::default()
        };

        let highlight = Palette::light().highlight(&style);

        assert_eq!(highlight.color, Some(hex(0x2E8B3E)));
        assert_eq!(highlight.font_weight, Some(FontWeight::BOLD));
        assert_eq!(highlight.fade_out, Some(0.45));
        assert_eq!(highlight.background_color, None);
    }
}
