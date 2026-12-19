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

/// Text and additional advances in canvas user coordinates.
#[derive(Clone, Copy)]
pub struct TextRun<'a> {
    text: &'a str,
    letter_spacing: f64,
    word_spacing: f64,
}

impl<'a> From<&'a str> for TextRun<'a> {
    fn from(text: &'a str) -> Self {
        Self::new(text, 0.0, 0.0)
    }
}

impl<'a> TextRun<'a> {
    pub fn new(text: &'a str, letter_spacing: f64, word_spacing: f64) -> Self {
        Self {
            text,
            letter_spacing,
            word_spacing,
        }
    }

    // Use the same advances for measurement, fitting and bitmap geometry.
    fn walk(self, scale: u32, mut visit: impl FnMut(char, f64)) -> f64 {
        let mut x = 0.0;
        let advance = 9.0 * f64::from(scale);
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
}

pub fn measure_text_width<'a>(text: impl Into<TextRun<'a>>, font: &str) -> f64 {
    let run = text.into();
    let scale = text_scale(font);
    if run.letter_spacing == 0.0 && run.word_spacing == 0.0 {
        return run.text.chars().count() as f64 * 9.0 * f64::from(scale);
    }
    run.walk(scale, |_, _| {})
}

pub fn measure_text_vertical_bounds(text: &str, font: &str, baseline: TextBaseline) -> (f64, f64) {
    let mut first_row = 8;
    let mut end_row = 0;
    for glyph in text.chars().filter_map(|ch| BASIC_FONTS.get(ch)) {
        for (row, bits) in glyph.into_iter().enumerate() {
            if bits != 0 {
                first_row = first_row.min(row);
                end_row = end_row.max(row + 1);
            }
        }
    }
    if first_row >= end_row {
        return (0.0, 0.0);
    }
    let scale = text_scale(font);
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
    font: &str,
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
    font: &str,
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

pub fn draw_text_composited<'a>(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    text: impl Into<TextRun<'a>>,
    x: f64,
    y: f64,
    font: &str,
    baseline: TextBaseline,
    rgba: [u8; 4],
    operation: CompositeOperation,
) {
    let run = text.into();
    if pixels.is_empty()
        || !surface_matches_len(pixels, canvas_width, canvas_height)
        || run.text.is_empty()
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
    visit_text_rects(run, x.round(), y.round(), font, baseline, |x, y, w, h| {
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
pub fn visit_text_rects<'a>(
    text: impl Into<TextRun<'a>>,
    x: f64,
    y: f64,
    font: &str,
    baseline: TextBaseline,
    mut visit: impl FnMut(f64, f64, f64, f64),
) {
    let scale = text_scale(font);
    let top = y + baseline.top_offset(scale);
    text.into().walk(scale, |ch, offset| {
        let scale = f64::from(scale);
        if let Some(glyph) = BASIC_FONTS.get(ch) {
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
        }
    });
}

pub fn font_size_px(font: &str) -> f64 {
    font.split_whitespace()
        .find_map(|part| part.split('/').next()?.strip_suffix("px"))
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| *value > 0.0 && *value <= f64::from(u32::MAX))
        .unwrap_or(10.0)
}

fn text_scale(font: &str) -> u32 {
    (font_size_px(font) as u32 / 8).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "8px sans-serif",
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
