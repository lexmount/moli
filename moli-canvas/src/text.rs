use font8x8::{BASIC_FONTS, UnicodeFonts};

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

pub fn measure_text_width(text: &str, font: &str) -> f64 {
    let scale = text_scale(font);
    let glyph_advance = 8u32.saturating_mul(scale) + scale;
    text.chars().count() as f64 * glyph_advance as f64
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

pub fn draw_text_composited(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    text: &str,
    x: f64,
    y: f64,
    font: &str,
    baseline: TextBaseline,
    rgba: [u8; 4],
    operation: CompositeOperation,
) {
    if !surface_matches_len(pixels, canvas_width, canvas_height)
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
    let target = layer.as_deref_mut().unwrap_or(pixels);
    let scale = text_scale(font);
    let mut cursor_x = x.round() as i64;
    let top = (y.round() + baseline.top_offset(scale)) as i64;
    for ch in text.chars() {
        if let Some(glyph) = BASIC_FONTS.get(ch) {
            draw_glyph(
                target,
                canvas_width,
                canvas_height,
                glyph,
                cursor_x,
                top,
                scale,
                rgba,
                paint,
            );
        }
        cursor_x = cursor_x.saturating_add(i64::from(scale) * 9);
    }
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

fn parse_font_size_px(font: &str) -> u32 {
    font.split_whitespace()
        .find_map(|part| part.strip_suffix("px"))
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(10)
}

fn text_scale(font: &str) -> u32 {
    (parse_font_size_px(font) / 8).max(1)
}

fn draw_glyph(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    glyph: [u8; 8],
    origin_x: i64,
    origin_y: i64,
    scale: u32,
    rgba: [u8; 4],
    operation: CompositeOperation,
) {
    for (row, bits) in glyph.into_iter().enumerate() {
        for col in 0..8 {
            if (bits & (1 << col)) == 0 {
                continue;
            }
            let left = origin_x.saturating_add(i64::from(col) * i64::from(scale));
            let top = origin_y.saturating_add(row as i64 * i64::from(scale));
            let right = left
                .saturating_add(i64::from(scale))
                .min(i64::from(canvas_width));
            let bottom = top
                .saturating_add(i64::from(scale))
                .min(i64::from(canvas_height));
            for y in top.max(0)..bottom {
                for x in left.max(0)..right {
                    let i = y as usize * canvas_width as usize + x as usize;
                    let pixel = &mut pixels.as_chunks_mut::<4>().0[i];
                    *pixel = if operation == CompositeOperation::SourceOver && rgba[3] == 255 {
                        rgba
                    } else {
                        operation.apply_rgba8(*pixel, rgba)
                    };
                }
            }
        }
    }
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
