//! Pluggable text measurement trait and deterministic built-in measurers.
//!
//! [`FontSet`](crate::FontSet) measures with real fonts. Without fonts, headless layout, CLI
//! pagination, and tests use [`ProportionalMeasurer`] or [`MonospaceMeasurer`].

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use kruthi_epub::{ComputedInlineStyle, FontFamily, FontStyle, FontWeight, Spacing};

use crate::shaping::{FontFace, FontId, ShapedWord};

/// Maximum supported font size in logical pixels to prevent float overflow in metrics/layout.
pub const MAX_FONT_SIZE_PX: f32 = 4096.0;

#[inline]
pub(crate) fn clamp_font_size_px(size_px: f32) -> f32 {
    if size_px.is_finite() {
        size_px.clamp(1.0, MAX_FONT_SIZE_PX)
    } else {
        16.0
    }
}

/// Font specification passed to a [`TextMeasurer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontSpec {
    pub family: FontFamily,
    pub size_px: f32,
    pub weight: FontWeight,
    pub style: FontStyle,
    /// Only for measurers that shape words.
    #[serde(default)]
    pub spacing: Spacing,
}

impl FontSpec {
    /// Construct a new [`FontSpec`].
    pub fn new(family: FontFamily, size_px: f32, weight: FontWeight, style: FontStyle) -> Self {
        Self {
            family,
            size_px: clamp_font_size_px(size_px),
            weight,
            style,
            spacing: Spacing::default(),
        }
    }

    /// The same, with other room between letters and words.
    pub fn spaced(self, spacing: Spacing) -> Self {
        let sane = |em: f32| if em.is_finite() { em.clamp(0.0, 1.0) } else { 0.0 };
        Self { spacing: Spacing { letter: sane(spacing.letter), word: sane(spacing.word) }, ..self }
    }

    /// Build a [`FontSpec`] from a [`ComputedInlineStyle`] and viewport `base_font_size`.
    pub fn from_inline(style: &ComputedInlineStyle, base_font_size: f32) -> Self {
        let base = clamp_font_size_px(base_font_size);
        let em = if style.font_size_em.is_finite() && style.font_size_em > 0.0 {
            style.font_size_em
        } else {
            1.0
        };
        let px = em * base;
        let size_px = clamp_font_size_px(px);
        Self::new(style.font_family.clone(), size_px, style.font_weight, style.font_style)
            .spaced(style.spacing)
    }
}

/// Vertical and nominal horizontal font metrics in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FontMetrics {
    /// Distance from baseline to top of tallest ascender (positive).
    pub ascent: f32,
    /// Distance from baseline to bottom of lowest descender (positive).
    pub descent: f32,
    /// Recommended extra inter-line leading.
    pub line_gap: f32,
    /// Nominal advance width of ASCII space `' '`.
    pub space_width: f32,
    /// Advance width of ASCII hyphen `'-'`.
    pub hyphen_width: f32,
    /// Height of lowercase `'x'`.
    pub x_height: f32,
}

/// Pluggable text measurement interface.
pub trait TextMeasurer: Send + Sync {
    /// Return font-level vertical and nominal horizontal metrics.
    fn font_metrics(&self, font: &FontSpec) -> FontMetrics;

    /// Measure the advance width of `text` in logical pixels.
    fn measure_str(&self, text: &str, font: &FontSpec) -> f32;

    /// Measure the advance width of a single Unicode scalar `ch` in logical pixels.
    fn measure_char(&self, ch: char, font: &FontSpec) -> f32;

    /// Measure the longest prefix of `text` that fits within `max_width`.
    ///
    /// Returns `(byte_len, char_count, width)`. Always advances at least 1 character
    /// if `text` is non-empty so callers never stall on narrow widths.
    fn fit_prefix(&self, text: &str, font: &FontSpec, max_width: f32) -> (usize, usize, f32) {
        let mut width = 0.0_f32;
        let mut chars = 0_usize;
        let mut last_byte = 0_usize;
        for (byte_idx, ch) in text.char_indices() {
            let cw = self.measure_char(ch, font);
            if width + cw > max_width && chars > 0 {
                return (byte_idx, chars, width);
            }
            width += cw;
            chars += 1;
            last_byte = byte_idx + ch.len_utf8();
        }
        (last_byte, chars, width)
    }

    /// Optional fast-path lookup table for single-pass ASCII width accumulation.
    ///
    /// Returns `Some((table, scale))` where the advance width of any ASCII byte `b < 128`
    /// is `table[b as usize] * scale`. Returning `None` falls back to [`Self::measure_str`].
    fn ascii_width_table(&self, _font: &FontSpec) -> Option<(&'static [f32; 128], f32)> {
        None
    }

    /// `true` if [`Self::shape_word`] returns glyphs. Letters are then joined and kerned, and
    /// words are measured, broken, tapped and highlighted as they are drawn.
    fn shapes(&self) -> bool {
        false
    }

    /// Turn a word, which has no spaces, into glyphs. `None` if this measurer has no fonts.
    fn shape_word(&self, _word: &str, _font: &FontSpec) -> Option<Arc<ShapedWord>> {
        None
    }

    /// How to draw the glyphs of `id`. `None` if this measurer has no such font.
    fn font_face(&self, _id: FontId) -> Option<FontFace> {
        None
    }

    /// Line height in ems recommended by the font that `ch` is drawn with.
    fn line_height_em(&self, _ch: char, _font: &FontSpec) -> Option<f32> {
        None
    }
}

/// Returns `true` for East Asian wide characters (CJK ideographs, Kana, Hangul,
/// fullwidth forms) and common emoji blocks.
#[inline]
pub(crate) fn is_wide_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2600..=0x27BF
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x2FA1F
    )
}

/// Returns `true` for zero-width formatting/control/combining characters.
#[inline]
pub(crate) fn is_zero_width_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x0000..=0x0008
            | 0x000A..=0x001F
            | 0x007F
            | 0x00AD
            | 0x0300..=0x036F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0xFE00..=0xFE0F
            | 0xFEFF
    )
}

/// Static 128-entry ASCII cell-unit table for [`MonospaceMeasurer`] (`\t` = 4.0, printable = 1.0, control = 0.0).
const MONO_ASCII_UNITS: [f32; 128] = {
    let mut t = [0.0_f32; 128];
    t[b'\t' as usize] = 4.0;
    let mut b = 0x20_usize;
    while b < 0x7F {
        t[b] = 1.0;
        b += 1;
    }
    t
};

/// Deterministic fixed-width measurer (`0.6 * size_px` per narrow cell, `1.2 * size_px` for wide).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MonospaceMeasurer;

impl MonospaceMeasurer {
    const CELL_RATIO: f32 = 0.6;

    #[inline]
    fn cell_width(font: &FontSpec) -> f32 {
        clamp_font_size_px(font.size_px) * Self::CELL_RATIO
    }

    #[inline]
    fn char_width_with_cell(ch: char, cell: f32) -> f32 {
        if ch == '\t' {
            4.0 * cell
        } else if is_zero_width_char(ch) {
            0.0
        } else if is_wide_char(ch) {
            2.0 * cell
        } else {
            cell
        }
    }
}

impl TextMeasurer for MonospaceMeasurer {
    fn font_metrics(&self, font: &FontSpec) -> FontMetrics {
        let s = clamp_font_size_px(font.size_px);
        let cell = s * Self::CELL_RATIO;
        FontMetrics {
            ascent: 0.80 * s,
            descent: 0.20 * s,
            line_gap: 0.20 * s,
            space_width: cell,
            hyphen_width: cell,
            x_height: 0.50 * s,
        }
    }

    fn measure_str(&self, text: &str, font: &FontSpec) -> f32 {
        let cell = Self::cell_width(font);
        if text.is_ascii() {
            let mut units = 0.0_f32;
            for &b in text.as_bytes() {
                if b == b'\t' {
                    units += 4.0;
                } else if b >= 0x20 && b != 0x7F {
                    units += 1.0;
                }
            }
            return units * cell;
        }
        let mut total = 0.0_f32;
        for ch in text.chars() {
            total += Self::char_width_with_cell(ch, cell);
        }
        total
    }

    #[inline]
    fn measure_char(&self, ch: char, font: &FontSpec) -> f32 {
        Self::char_width_with_cell(ch, Self::cell_width(font))
    }

    fn fit_prefix(&self, text: &str, font: &FontSpec, max_width: f32) -> (usize, usize, f32) {
        let cell = Self::cell_width(font);
        if text.is_ascii() {
            let bytes = text.as_bytes();
            let mut width = 0.0_f32;
            let mut chars = 0_usize;
            for (i, &b) in bytes.iter().enumerate() {
                let cw = if b == b'\t' {
                    4.0 * cell
                } else if b >= 0x20 && b != 0x7F {
                    cell
                } else {
                    0.0
                };
                if width + cw > max_width && chars > 0 {
                    return (i, chars, width);
                }
                width += cw;
                chars += 1;
            }
            return (bytes.len(), chars, width);
        }
        let mut width = 0.0_f32;
        let mut chars = 0_usize;
        let mut last_byte = 0_usize;
        for (byte_idx, ch) in text.char_indices() {
            let cw = Self::char_width_with_cell(ch, cell);
            if width + cw > max_width && chars > 0 {
                return (byte_idx, chars, width);
            }
            width += cw;
            chars += 1;
            last_byte = byte_idx + ch.len_utf8();
        }
        (last_byte, chars, width)
    }

    #[inline]
    fn ascii_width_table(&self, font: &FontSpec) -> Option<(&'static [f32; 128], f32)> {
        Some((&MONO_ASCII_UNITS, Self::cell_width(font)))
    }
}

/// Static 128-entry ASCII advance-width table in em units (modeled on classic book serif).
const ASCII_EM_WIDTHS: [f32; 128] = [
    // 0x00..=0x0F (control; 0x09 '\t' = 4 * 0.27 = 1.08)
    0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 1.08, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00,
    // 0x10..=0x1F (control)
    0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00,
    // 0x20..=0x2F: ' '  '!'   '"'   '#'   '$'   '%'   '&'  '\''   '('   ')'   '*'   '+'   ','   '-'   '.'   '/'
    0.27, 0.28, 0.42, 0.56, 0.52, 0.82, 0.72, 0.24, 0.33, 0.33, 0.46, 0.56, 0.27, 0.33, 0.27, 0.36,
    // 0x30..=0x3F: '0'..'9', ':', ';', '<', '=', '>', '?'
    0.52, 0.52, 0.52, 0.52, 0.52, 0.52, 0.52, 0.52, 0.52, 0.52, 0.28, 0.28, 0.56, 0.56, 0.56, 0.46,
    // 0x40..=0x4F: '@'   'A'   'B'   'C'   'D'   'E'   'F'   'G'   'H'   'I'   'J'   'K'   'L'   'M'   'N'   'O'
    0.86, 0.68, 0.66, 0.68, 0.72, 0.64, 0.60, 0.72, 0.74, 0.36, 0.44, 0.68, 0.60, 0.88, 0.74, 0.74,
    // 0x50..=0x5F: 'P'   'Q'   'R'   'S'   'T'   'U'   'V'   'W'   'X'   'Y'   'Z'   '['  '\\'   ']'   '^'   '_'
    0.62, 0.74, 0.68, 0.58, 0.62, 0.72, 0.68, 0.92, 0.68, 0.66, 0.62, 0.34, 0.36, 0.34, 0.50, 0.50,
    // 0x60..=0x6F: '`'   'a'   'b'   'c'   'd'   'e'   'f'   'g'   'h'   'i'   'j'   'k'   'l'   'm'   'n'   'o'
    0.34, 0.48, 0.54, 0.46, 0.54, 0.48, 0.34, 0.50, 0.54, 0.28, 0.28, 0.52, 0.28, 0.82, 0.54, 0.52,
    // 0x70..=0x7F: 'p'   'q'   'r'   's'   't'   'u'   'v'   'w'   'x'   'y'   'z'   '{'   '|'   '}'   '~'  DEL
    0.54, 0.54, 0.38, 0.44, 0.34, 0.54, 0.48, 0.74, 0.50, 0.48, 0.44, 0.38, 0.26, 0.38, 0.56, 0.00,
];

/// Fast, zero-allocation proportional serif/sans/monospace text measurer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProportionalMeasurer;

impl ProportionalMeasurer {
    #[inline]
    fn scale_for(font: &FontSpec) -> f32 {
        let family_scale = match font.family {
            FontFamily::Serif | FontFamily::Custom(_) => 1.0,
            FontFamily::SansSerif => 1.02,
            FontFamily::Monospace => 1.0,
        };
        let weight_scale = match font.weight {
            FontWeight::Normal => 1.0,
            FontWeight::Bold => 1.06,
        };
        clamp_font_size_px(font.size_px) * family_scale * weight_scale
    }

    #[inline]
    fn non_ascii_em_width(ch: char) -> f32 {
        if is_zero_width_char(ch) {
            return 0.0;
        }
        match ch {
            '\u{00A0}' | '\u{202F}' | '\u{2009}' => 0.27, // NBSP / thin spaces
            '\u{2002}' => 0.50,                           // en space
            '\u{2003}' => 1.00,                           // em space
            '\u{2013}' => 0.50,                           // en-dash –
            '\u{2014}' => 1.00,                           // em-dash —
            '\u{2018}' | '\u{2019}' | '\u{201A}' => 0.28, // single curly quotes
            '\u{201C}' | '\u{201D}' | '\u{201E}' => 0.44, // double curly quotes
            '\u{2026}' => 0.85,                           // ellipsis …
            '\u{2022}' => 0.38,                           // bullet •
            '\u{00AB}' | '\u{00BB}' => 0.50,              // guillemets
            c if is_wide_char(c) => 1.00,
            _ => 0.54,
        }
    }
}

impl TextMeasurer for ProportionalMeasurer {
    fn font_metrics(&self, font: &FontSpec) -> FontMetrics {
        if matches!(font.family, FontFamily::Monospace) {
            return MonospaceMeasurer.font_metrics(font);
        }
        let s = clamp_font_size_px(font.size_px);
        let scale = Self::scale_for(font);
        FontMetrics {
            ascent: 0.80 * s,
            descent: 0.20 * s,
            line_gap: 0.18 * s,
            space_width: ASCII_EM_WIDTHS[b' ' as usize] * scale,
            hyphen_width: ASCII_EM_WIDTHS[b'-' as usize] * scale,
            x_height: 0.48 * s,
        }
    }

    fn measure_str(&self, text: &str, font: &FontSpec) -> f32 {
        if matches!(font.family, FontFamily::Monospace) {
            return MonospaceMeasurer.measure_str(text, font);
        }
        let scale = Self::scale_for(font);
        if text.is_ascii() {
            let mut sum = 0.0_f32;
            for &b in text.as_bytes() {
                sum += ASCII_EM_WIDTHS[b as usize];
            }
            return sum * scale;
        }
        let mut sum = 0.0_f32;
        for ch in text.chars() {
            if ch.is_ascii() {
                sum += ASCII_EM_WIDTHS[ch as usize];
            } else {
                sum += Self::non_ascii_em_width(ch);
            }
        }
        sum * scale
    }

    #[inline]
    fn measure_char(&self, ch: char, font: &FontSpec) -> f32 {
        if matches!(font.family, FontFamily::Monospace) {
            return MonospaceMeasurer.measure_char(ch, font);
        }
        let em = if ch.is_ascii() {
            ASCII_EM_WIDTHS[ch as usize]
        } else {
            Self::non_ascii_em_width(ch)
        };
        em * Self::scale_for(font)
    }

    fn fit_prefix(&self, text: &str, font: &FontSpec, max_width: f32) -> (usize, usize, f32) {
        if matches!(font.family, FontFamily::Monospace) {
            return MonospaceMeasurer.fit_prefix(text, font, max_width);
        }
        let scale = Self::scale_for(font);
        if text.is_ascii() {
            let bytes = text.as_bytes();
            let mut sum = 0.0_f32;
            let mut chars = 0_usize;
            for (i, &b) in bytes.iter().enumerate() {
                let cw = ASCII_EM_WIDTHS[b as usize] * scale;
                if sum + cw > max_width && chars > 0 {
                    return (i, chars, sum);
                }
                sum += cw;
                chars += 1;
            }
            return (bytes.len(), chars, sum);
        }
        let mut sum = 0.0_f32;
        let mut chars = 0_usize;
        let mut last_byte = 0_usize;
        for (byte_idx, ch) in text.char_indices() {
            let em = if ch.is_ascii() {
                ASCII_EM_WIDTHS[ch as usize]
            } else {
                Self::non_ascii_em_width(ch)
            };
            let cw = em * scale;
            if sum + cw > max_width && chars > 0 {
                return (byte_idx, chars, sum);
            }
            sum += cw;
            chars += 1;
            last_byte = byte_idx + ch.len_utf8();
        }
        (last_byte, chars, sum)
    }

    #[inline]
    fn ascii_width_table(&self, font: &FontSpec) -> Option<(&'static [f32; 128], f32)> {
        if matches!(font.family, FontFamily::Monospace) {
            return MonospaceMeasurer.ascii_width_table(font);
        }
        Some((&ASCII_EM_WIDTHS, Self::scale_for(font)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monospace_widths_and_wide_chars() {
        let m = MonospaceMeasurer;
        let font = FontSpec::new(FontFamily::Monospace, 16.0, FontWeight::Normal, FontStyle::Normal);
        let cell = 16.0 * 0.6;
        assert!((m.measure_str("hello", &font) - 5.0 * cell).abs() < 1e-4);
        assert!((m.measure_char('日', &font) - 2.0 * cell).abs() < 1e-4);
        assert!((m.measure_char('📖', &font) - 2.0 * cell).abs() < 1e-4);
        assert_eq!(m.measure_char('\u{00AD}', &font), 0.0);
        assert_eq!(m.measure_char('\u{200B}', &font), 0.0);
    }

    #[test]
    fn proportional_widths_and_scaling() {
        let m = ProportionalMeasurer;
        let regular = FontSpec::new(FontFamily::Serif, 16.0, FontWeight::Normal, FontStyle::Normal);
        let bold = FontSpec::new(FontFamily::Serif, 16.0, FontWeight::Bold, FontStyle::Normal);
        let sans = FontSpec::new(FontFamily::SansSerif, 16.0, FontWeight::Normal, FontStyle::Normal);
        let mono = FontSpec::new(FontFamily::Monospace, 16.0, FontWeight::Normal, FontStyle::Normal);

        assert!(m.measure_str("iii", &regular) < m.measure_str("WWW", &regular));
        assert!(m.measure_str("hello", &bold) > m.measure_str("hello", &regular));
        assert!(m.measure_str("hello", &sans) > m.measure_str("hello", &regular));
        assert!((m.measure_str("hello", &mono) - MonospaceMeasurer.measure_str("hello", &mono)).abs() < 1e-4);

        // ASCII fast-path matches char-by-char sum
        let sample = "The quick brown fox jumps over 123 lazy dogs!";
        let char_sum: f32 = sample.chars().map(|c| m.measure_char(c, &regular)).sum();
        assert!((m.measure_str(sample, &regular) - char_sum).abs() < 1e-3);

        // CJK & emoji
        assert!((m.measure_char('本', &regular) - 16.0).abs() < 1e-4);
        assert!((m.measure_char('📖', &regular) - 16.0).abs() < 1e-4);
        assert_eq!(m.measure_char('\u{00AD}', &regular), 0.0);
    }
}
