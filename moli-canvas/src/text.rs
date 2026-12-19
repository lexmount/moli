use font8x8::{BASIC_FONTS, UnicodeFonts};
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

/// A bitmap text run in user coordinates, before maxWidth and the canvas transform.
pub struct TextRun<'a> {
    text: &'a str,
    scale: u32,
    letter_spacing: f64,
    word_spacing: f64,
}

impl<'a> TextRun<'a> {
    pub fn new(text: &'a str, font: BitmapFont, letter_spacing: f64, word_spacing: f64) -> Self {
        Self {
            text,
            scale: font.scale,
            letter_spacing,
            word_spacing,
        }
    }

    pub fn has_spacing(&self) -> bool {
        self.letter_spacing != 0.0 || self.word_spacing != 0.0
    }

    pub fn width(&self) -> f64 {
        if !self.has_spacing() {
            return self.text.chars().count() as f64 * self.glyph_advance();
        }
        self.walk(|_, _| {})
    }

    fn glyph_advance(&self) -> f64 {
        9.0 * f64::from(self.scale)
    }

    // Use the same advances for measurement, fitting and bitmap geometry.
    fn walk(&self, mut visit: impl FnMut(char, f64)) -> f64 {
        let mut x = 0.0;
        let advance = self.glyph_advance();
        let mut glyph = |ch, extra| {
            visit(ch, x);
            x += advance + extra;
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
        let scale = f64::from(self.scale);
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut first_row = 8;
        let mut end_row = 0;
        let width = self.walk(|ch, offset| {
            let Some(glyph) = BASIC_FONTS.get(ch) else {
                return;
            };
            let mut columns = 0u8;
            for (row, bits) in glyph.into_iter().enumerate() {
                if bits != 0 {
                    first_row = first_row.min(row);
                    end_row = end_row.max(row + 1);
                    columns |= bits;
                }
            }
            if columns != 0 {
                left = left.min(offset + f64::from(columns.trailing_zeros()) * scale);
                right = right.max(offset + f64::from(u8::BITS - columns.leading_zeros()) * scale);
            }
        });
        if first_row >= end_row {
            return TextMeasurement {
                width,
                ..Default::default()
            };
        }
        let top = baseline.top_offset(self.scale);
        TextMeasurement {
            width,
            left,
            right,
            ascent: -(top + first_row as f64 * scale),
            descent: top + end_row as f64 * scale,
        }
    }

    pub fn visit_rects(
        &self,
        x: f64,
        y: f64,
        baseline: TextBaseline,
        mut visit: impl FnMut(f64, f64, f64, f64),
    ) {
        let top = y + baseline.top_offset(self.scale);
        let scale = f64::from(self.scale);
        self.walk(|ch, offset| {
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
        9.0 * f64::from(self.scale)
    }
}

pub fn measure_text_width(text: &str, font: BitmapFont) -> f64 {
    text.chars().count() as f64 * font.advance()
}

pub fn measure_text_vertical_bounds(
    text: &str,
    font: BitmapFont,
    baseline: TextBaseline,
) -> (f64, f64) {
    let metrics = TextRun::new(text, font, 0.0, 0.0).measure(baseline);
    (metrics.ascent, metrics.descent)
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
