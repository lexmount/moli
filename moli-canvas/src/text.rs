use font8x8::{BASIC_FONTS, UnicodeFonts, legacy::BASIC_LEGACY};
use unicode_segmentation::UnicodeSegmentation;

use crate::CompositeOperation;
use crate::types::surface_matches_len;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}

impl TextBaseline {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "top" => Self::Top,
            "hanging" => Self::Hanging,
            "middle" => Self::Middle,
            "alphabetic" => Self::Alphabetic,
            "ideographic" => Self::Ideographic,
            "bottom" => Self::Bottom,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Hanging => "hanging",
            Self::Middle => "middle",
            Self::Alphabetic => "alphabetic",
            Self::Ideographic => "ideographic",
            Self::Bottom => "bottom",
        }
    }

    // The bitmap font uses an eight-row em box with a one-row descent.
    fn top_offset(self, scale: u32) -> f64 {
        let baseline_row = match self {
            Self::Top => 0,
            Self::Hanging => 1,
            Self::Middle => 4,
            Self::Alphabetic => 7,
            Self::Ideographic | Self::Bottom => 8,
        };
        -f64::from(baseline_row) * f64::from(scale)
    }
}

/// Integer scale of the 8x8 bitmap font. CSS parsing belongs to the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BitmapFont {
    px: f32,
    scale: u32,
}

/// Glyph bounds use the left edge of the advance as the horizontal origin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMeasurement {
    pub width: f64,
    pub left: f64,
    pub right: f64,
    pub ascent: f64,
    pub descent: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum FontVariantCaps {
    #[default]
    Normal,
    SmallCaps,
    AllSmallCaps,
    PetiteCaps,
    AllPetiteCaps,
    Unicase,
    TitlingCaps,
}

impl FontVariantCaps {
    // This bitmap face only contains Basic Latin, with no OpenType variants.
    // Petite caps fall back to small caps. Caseless glyphs keep their size.
    fn synthesize(self, ch: char) -> bool {
        match self {
            Self::SmallCaps | Self::PetiteCaps => ch.is_ascii_lowercase(),
            Self::AllSmallCaps | Self::AllPetiteCaps => ch.is_ascii_alphabetic(),
            Self::Unicase => ch.is_ascii_uppercase(),
            Self::Normal | Self::TitlingCaps => false,
        }
    }
}

// In the eight-row face, H occupies rows 0..7 and x occupies rows 2..7.
const CAP_HEIGHT: f64 = 7.0;
const X_HEIGHT: f64 = 5.0;
const GLYPH_ADVANCE: f64 = 9.0;

/// A bitmap text run in user coordinates, before maxWidth and the canvas transform.
pub struct TextRun<'a> {
    text: &'a str,
    scale: u32,
    variant_caps: FontVariantCaps,
    letter_spacing: f64,
    word_spacing: f64,
}

impl<'a> TextRun<'a> {
    pub fn new(text: &'a str, font: BitmapFont, letter_spacing: f64, word_spacing: f64) -> Self {
        Self {
            text,
            scale: font.scale,
            variant_caps: FontVariantCaps::Normal,
            letter_spacing,
            word_spacing,
        }
    }

    pub fn with_variant_caps(mut self, caps: FontVariantCaps) -> Self {
        self.variant_caps = caps;
        self
    }

    pub fn needs_positioned_glyphs(&self) -> bool {
        self.has_spacing()
            || !matches!(
                self.variant_caps,
                FontVariantCaps::Normal | FontVariantCaps::TitlingCaps
            )
    }

    pub fn has_spacing(&self) -> bool {
        self.letter_spacing != 0.0 || self.word_spacing != 0.0
    }

    pub fn width(&self) -> f64 {
        if !self.needs_positioned_glyphs() {
            return bitmap_characters(self.text).count() as f64 * GLYPH_ADVANCE * f64::from(self.scale);
        }
        self.walk(|_, _, _| {})
    }

    fn glyph_top(&self, baseline: TextBaseline, scale: f64) -> f64 {
        // Keep the alphabetic baseline fixed even when a run mixes sizes.
        baseline.top_offset(self.scale) + CAP_HEIGHT * (f64::from(self.scale) - scale)
    }

    // Use the same advances for measurement, fitting and bitmap geometry.
    fn walk(&self, mut visit: impl FnMut(char, f64, f64)) -> f64 {
        let mut x = 0.0;
        let scale = f64::from(self.scale);
        let mut glyph = |ch, extra| {
            if ch == '\0' {
                return;
            }
            let (ch, glyph_scale) = if self.variant_caps.synthesize(ch) {
                (ch.to_ascii_uppercase(), scale * X_HEIGHT / CAP_HEIGHT)
            } else {
                (ch, scale)
            };
            visit(ch, x, glyph_scale);
            x += GLYPH_ADVANCE * glyph_scale + extra;
            if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\u{a0}') {
                x += self.word_spacing;
            }
        };
        if self.letter_spacing == 0.0 || self.text.is_ascii() {
            for ch in self.text.chars() {
                glyph(ch, self.letter_spacing);
            }
        } else {
            // Letter spacing follows a grapheme, even when the bitmap font
            // has no ink for some of its code points. HTML treats each of
            // CR and LF as a separate space, even within a CRLF cluster.
            for cluster in self.text.graphemes(true) {
                for (offset, ch) in cluster.char_indices() {
                    let end = offset + ch.len_utf8() == cluster.len() || ch == '\r';
                    glyph(ch, if end { self.letter_spacing } else { 0.0 });
                }
            }
        }
        x
    }

    /// Measure the same glyphs and advances as drawing. Leading and trailing
    /// spaces move the pen without expanding the ink rectangle.
    pub fn measure(&self, baseline: TextBaseline) -> TextMeasurement {
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut top = f64::INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        let width = self.walk(|ch, offset, scale| {
            let Some(glyph) = BASIC_FONTS.get(ch) else {
                return;
            };
            let mut first_row = 8;
            let mut end_row = 0;
            let mut columns = 0u8;
            for (row, bits) in glyph.into_iter().enumerate() {
                if bits != 0 {
                    first_row = first_row.min(row);
                    end_row = end_row.max(row + 1);
                    columns |= bits;
                }
            }
            if columns != 0 {
                let origin = self.glyph_top(baseline, scale);
                top = top.min(origin + first_row as f64 * scale);
                bottom = bottom.max(origin + end_row as f64 * scale);
                left = left.min(offset + f64::from(columns.trailing_zeros()) * scale);
                right = right.max(offset + f64::from(u8::BITS - columns.leading_zeros()) * scale);
            }
        });
        if top >= bottom {
            return TextMeasurement {
                width,
                ..Default::default()
            };
        }
        TextMeasurement {
            width,
            left,
            right,
            ascent: -top,
            descent: bottom,
        }
    }

    pub fn visit_rects(
        &self,
        x: f64,
        y: f64,
        baseline: TextBaseline,
        mut visit: impl FnMut(f64, f64, f64, f64),
    ) {
        self.walk(|ch, offset, scale| {
            let top = y + self.glyph_top(baseline, scale);
            let Some(glyph) = BASIC_FONTS.get(ch) else {
                return;
            };
            for (row, bits) in glyph.into_iter().enumerate() {
                let mut bits = u16::from(bits);
                let mut col = 0;
                while bits != 0 {
                    let skip = bits.trailing_zeros();
                    col += skip;
                    bits >>= skip;
                    let len = bits.trailing_ones();
                    visit(
                        x + offset + f64::from(col) * scale,
                        top + row as f64 * scale,
                        f64::from(len) * scale,
                        scale,
                    );
                    bits >>= len;
                    col += len;
                }
            }
        });
    }
}

impl Default for BitmapFont {
    fn default() -> Self {
        Self { scale: 1, px: 10.0 }
    }
}

impl BitmapFont {
    pub fn from_size_px(px: f32) -> Self {
        if !(px > 0.0 && px < u32::MAX as f32) {
            return Self::default();
        }
        Self {
            px,
            scale: ((px / 8.0) as u32).max(1),
        }
    }

    pub fn size_px(self) -> f64 {
        f64::from(self.px)
    }

    fn advance(self) -> f64 {
        GLYPH_ADVANCE * f64::from(self.scale)
    }
}

fn bitmap_characters(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().filter(|&ch| ch != '\0')
}

pub fn measure_text_width(text: &str, font: BitmapFont) -> f64 {
    bitmap_characters(text).count() as f64 * font.advance()
}

// BASIC_FONTS contains only U+0000..U+007F. All bytes in a non-ASCII
// UTF-8 sequence have the high bit set, so their entries contribute no ink.
const INK_ROWS: [u8; 256] = {
    let mut rows = [0; 256];
    let mut ch = 0;
    while ch < BASIC_LEGACY.len() {
        let mut row = 0;
        while row < 8 {
            if BASIC_LEGACY[ch][row] != 0 {
                rows[ch] |= 1 << row;
            }
            row += 1;
        }
        ch += 1;
    }
    rows
};

pub fn measure_text_vertical_bounds(
    text: &str,
    font: BitmapFont,
    baseline: TextBaseline,
) -> (f64, f64) {
    let rows = text.bytes().fold(0, |rows, b| rows | INK_ROWS[b as usize]);
    if rows == 0 {
        return (0.0, 0.0);
    }
    let first_row = rows.trailing_zeros();
    let end_row = u8::BITS - rows.leading_zeros();
    let scale = font.scale;
    let top = baseline.top_offset(scale);
    (
        -(top + first_row as f64 * f64::from(scale)),
        top + end_row as f64 * f64::from(scale),
    )
}

pub fn draw_text(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    text: &str,
    x: f64,
    y: f64,
    font: BitmapFont,
    rgba: [u8; 4],
) {
    draw_text_with_baseline(
        pixels,
        canvas_width,
        canvas_height,
        text,
        x,
        y,
        font,
        TextBaseline::Alphabetic,
        rgba,
    );
}

pub fn draw_text_with_baseline(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    text: &str,
    x: f64,
    y: f64,
    font: BitmapFont,
    baseline: TextBaseline,
    rgba: [u8; 4],
) {
    draw_text_composited(
        pixels,
        canvas_width,
        canvas_height,
        text,
        x,
        y,
        font,
        baseline,
        rgba,
        CompositeOperation::SourceOver,
    );
}

pub fn draw_text_composited(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    text: &str,
    x: f64,
    y: f64,
    font: BitmapFont,
    baseline: TextBaseline,
    rgba: [u8; 4],
    operation: CompositeOperation,
) {
    if pixels.is_empty()
        || !surface_matches_len(pixels, canvas_width, canvas_height)
        || text.is_empty()
        || !x.is_finite()
        || !y.is_finite()
    {
        return;
    }
    // A copy or destination-in operation must see transparent pixels between
    // and around glyphs. Apply the operator once to the complete text run.
    let mut layer = operation
        .affects_transparent_source()
        .then(|| vec![0; pixels.len()]);
    let paint = if layer.is_some() {
        CompositeOperation::SourceOver
    } else {
        operation
    };
    let target = layer
        .as_deref_mut()
        .unwrap_or(pixels)
        .as_chunks_mut::<4>()
        .0;
    visit_text_rects(text, x.round(), y.round(), font, baseline, |x, y, w, h| {
        let left = (x as u32).min(canvas_width) as usize;
        let right = ((x + w) as u32).min(canvas_width) as usize;
        for row in (y as u32)..((y + h) as u32).min(canvas_height) {
            let offset = row as usize * canvas_width as usize;
            for pixel in &mut target[offset + left..offset + right] {
                *pixel = if paint == CompositeOperation::SourceOver && rgba[3] == 255 {
                    rgba
                } else {
                    paint.apply_rgba8(*pixel, rgba)
                };
            }
        }
    });
    if let Some(layer) = layer {
        for (dst, src) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(layer.as_chunks::<4>().0)
        {
            *dst = operation.apply_rgba8(*dst, *src);
        }
    }
}

/// Visit contiguous runs of ink in the bitmap font, in user coordinates.
/// Both direct pixel writes and transformed paths use the same glyph layout.
pub fn visit_text_rects(
    text: &str,
    x: f64,
    y: f64,
    font: BitmapFont,
    baseline: TextBaseline,
    visit: impl FnMut(f64, f64, f64, f64),
) {
    TextRun::new(text, font, 0.0, 0.0).visit_rects(x, y, baseline, visit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_characters_have_no_ink_or_advance() {
        let font = BitmapFont::from_size_px(50.0);
        let layout = |text: &str| {
            let mut ink = Vec::new();
            visit_text_rects(
                text,
                0.0,
                0.0,
                font,
                TextBaseline::Alphabetic,
                |x, y, w, h| {
                    ink.push((x, y, w, h));
                },
            );
            (measure_text_width(text, font), ink)
        };
        assert_eq!(layout("\0"), layout(""));
        assert_eq!(layout("\0A\0\0B\0"), layout("AB"));
        assert_eq!(layout("é\0A"), layout("éA"));
    }

    #[test]
    fn measured_rows_match_the_ink_of_the_bitmap_font() {
        for baseline in [
            TextBaseline::Top,
            TextBaseline::Hanging,
            TextBaseline::Middle,
            TextBaseline::Alphabetic,
            TextBaseline::Ideographic,
            TextBaseline::Bottom,
        ] {
            for font in [BitmapFont::default(), BitmapFont::from_size_px(24.0)] {
                let check = |text: &str| {
                    let mut top = f64::INFINITY;
                    let mut bottom = f64::NEG_INFINITY;
                    visit_text_rects(text, 0.0, 0.0, font, baseline, |_, y, _, h| {
                        top = top.min(y);
                        bottom = bottom.max(y + h);
                    });
                    let expected = if top.is_finite() {
                        (-top, bottom)
                    } else {
                        (0.0, 0.0)
                    };
                    assert_eq!(
                        measure_text_vertical_bounds(text, font, baseline),
                        expected,
                        "{text:?}"
                    );
                };
                for ch in '\0'..='\u{7f}' {
                    check(&ch.to_string());
                }
                for text in ["", "  ", "é字🦀", "Aj", "A字_j\u{301}"] {
                    check(text);
                }
            }
        }
    }

    #[test]
    fn bitmap_font_scales_metrics_and_ink_together() {
        let measure = |font| {
            let mut ink = Vec::new();
            visit_text_rects(
                "Ab",
                0.0,
                40.0,
                font,
                TextBaseline::Alphabetic,
                |x, y, w, h| ink.push((x, y, w, h)),
            );
            (
                measure_text_width("Ab", font),
                measure_text_vertical_bounds("Ab", font, TextBaseline::Alphabetic),
                ink,
            )
        };
        let expected = measure(BitmapFont::from_size_px(24.0));
        assert!(!expected.2.is_empty());
        for px in [24.5, 24.75] {
            assert_eq!(measure(BitmapFont::from_size_px(px)), expected);
        }
        assert_eq!(BitmapFont::from_size_px(23.99).scale, 2);
        for px in [-3., 0., f32::INFINITY, f32::MAX, f32::NAN] {
            assert_eq!(BitmapFont::from_size_px(px), BitmapFont::default());
        }
    }

    #[test]
    fn bitmap_text_caps_use_the_faces_x_height_and_preserve_spacing() {
        use FontVariantCaps::*;
        let run = |text, caps| {
            TextRun::new(text, BitmapFont::from_size_px(56.0), 0.0, 0.0).with_variant_caps(caps)
        };
        let measure = |text, caps| run(text, caps).measure(TextBaseline::Alphabetic);
        let lower = measure("h", SmallCaps);
        assert_eq!(lower.ascent, measure("x", Normal).ascent);
        assert_eq!(lower.descent, measure("H", Normal).descent);
        assert_eq!(lower, measure("H", AllSmallCaps));
        assert_eq!(lower, measure("h", PetiteCaps));
        assert_eq!(lower, measure("H", AllPetiteCaps));
        assert_eq!(lower, measure("H", Unicase));
        assert_eq!(measure("h", Unicase), measure("h", Normal));
        assert_eq!(measure("H", SmallCaps), measure("H", Normal));
        assert_eq!(measure("Hh", TitlingCaps), measure("Hh", Normal));
        assert_eq!(measure("2! ", AllSmallCaps), measure("2! ", Normal));
        let spaced = TextRun::new("H h", BitmapFont::from_size_px(56.0), 2.0, 3.0)
            .with_variant_caps(SmallCaps);
        assert_eq!(
            spaced.width(),
            run("H ", Normal).width() + lower.width + 9.0
        );
        let metrics = spaced.measure(TextBaseline::Top);
        assert_eq!(metrics.width, spaced.width());
        assert_eq!(metrics.ascent, 0.0);
        assert_eq!(metrics.descent, measure("H", Normal).ascent);
    }

    #[test]
    fn bitmap_text_renders_asymmetric_glyphs_in_reading_orientation() {
        let mut pixels = [0; 8 * 8 * 4];
        draw_text_with_baseline(
            &mut pixels,
            8,
            8,
            "F",
            0.0,
            0.0,
            BitmapFont::default(),
            TextBaseline::Top,
            [255; 4],
        );
        let bottom_row = &pixels[6 * 8 * 4..7 * 8 * 4];
        assert_eq!(
            bottom_row.as_chunks::<4>().0,
            &[
                [255; 4], [255; 4], [255; 4], [255; 4], [0; 4], [0; 4], [0; 4], [0; 4],
            ]
        );
    }
}
