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
    mut x: f64,
    y: f64,
    font: &str,
    baseline: TextBaseline,
    mut visit: impl FnMut(f64, f64, f64, f64),
) {
    let scale = text_scale(font);
    let top = y + baseline.top_offset(scale);
    let scale = f64::from(scale);
    for ch in text.chars() {
        visit_bitmap_glyph(ch, x, top, scale, &mut visit);
        x += 9.0 * scale;
    }
}

fn visit_bitmap_glyph(
    ch: char,
    x: f64,
    top: f64,
    scale: f64,
    mut visit: impl FnMut(f64, f64, f64, f64),
) {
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
                    x + f64::from(col) * scale,
                    top + row as f64 * scale,
                    f64::from(len) * scale,
                    scale,
                );
                bits >>= len;
                col += len;
            }
        }
    }
}

#[derive(Clone, Copy, Default, strum::EnumString, strum::IntoStaticStr)]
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
    pub fn requires_synthesis_for(self, text: &str) -> bool {
        !matches!(self, Self::Normal | Self::TitlingCaps)
            && text.chars().any(|ch| self.synthesize(ch))
    }

    /// Emit ink in user coordinates and return the final pen advance.
    pub fn visit_rects(
        self,
        text: &str,
        font: &str,
        baseline: TextBaseline,
        mut visit: impl FnMut(f64, f64, f64, f64),
    ) -> f64 {
        // The bitmap face has a 7-row cap height and a 5-row x-height.
        let scale = text_scale(font);
        let origin = baseline.top_offset(scale) - TextBaseline::Alphabetic.top_offset(scale);
        let mut x = 0.0;
        for ch in text.chars() {
            let (glyph, ratio) = if self.synthesize(ch) {
                (ch.to_ascii_uppercase(), 5.0 / 7.0)
            } else {
                (ch, 1.0)
            };
            let scale = f64::from(scale) * ratio;
            visit_bitmap_glyph(glyph, x, origin - 7.0 * scale, scale, &mut visit);
            x += 9.0 * scale;
        }
        x
    }
}

fn parse_font_size_px(font: &str) -> f64 {
    font.split_ascii_whitespace()
        .find_map(|part| {
            let size = part.split('/').next()?;
            let (value, unit) = size.split_at_checked(size.len().checked_sub(2)?)?;
            unit.eq_ignore_ascii_case("px").then_some(value)
        })
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| *value > 0.0 && *value <= f64::from(u32::MAX))
        .unwrap_or(10.0)
}

fn text_scale(font: &str) -> u32 {
    ((parse_font_size_px(font) / 8.0) as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_font_size_allows_fractional_pixels_and_attached_line_height() {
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
        let expected = measure("24px serif");
        assert!(!expected.2.is_empty());
        for font in [
            "24.5px serif",
            "bold 24px/1.5 serif",
            "italic 24.75PX/32px serif",
        ] {
            assert_eq!(measure(font), expected, "{font}");
        }
        assert_eq!(text_scale("23.99px sans-serif"), 2);
        for font in ["-3px serif", "1e90px serif", "medium serif", "é日"] {
            assert_eq!(parse_font_size_px(font), 10.0);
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
