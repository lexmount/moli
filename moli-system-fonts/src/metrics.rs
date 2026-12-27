// SPDX-License-Identifier: MIT OR Apache-2.0

//! Size-independent metrics for CSS font-relative lengths.

use fontique::FontInfo;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};

/// Metrics in ems. Keeping design units independent of the CSS size lets a
/// document reuse the same face across different font sizes and zoom levels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceMetrics {
    pub x_height: Option<f32>,
    pub cap_height: Option<f32>,
    pub zero_advance: Option<f32>,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
}

impl FaceMetrics {
    pub fn load(info: &FontInfo) -> Option<Self> {
        let blob = info.load(None)?;
        Self::read(FontRef::from_index(blob.data(), info.index()).ok()?)
    }

    fn read(face: FontRef<'_>) -> Option<Self> {
        let location = LocationRef::default();
        let metrics = face.metrics(Size::unscaled(), location);
        let em = f32::from(metrics.units_per_em);
        if em == 0.0 {
            return None;
        }
        let glyphs = face.glyph_metrics(Size::unscaled(), location);
        let map = face.charmap();
        // Older OS/2 tables do not report heights. Prefer the actual glyph
        // bounds over the generic CSS fallback when the glyph is available.
        let height = |metric: Option<f32>, ch: char| {
            metric
                .filter(|v| *v > 0.0)
                .or_else(|| glyphs.bounds(map.map(ch)?).map(|b| b.y_max))
                .map(|v| v / em)
        };
        Some(Self {
            x_height: height(metrics.x_height, 'x'),
            cap_height: height(metrics.cap_height, 'H'),
            zero_advance: map
                .map('0')
                .and_then(|id| glyphs.advance_width(id))
                .map(|v| v / em),
            ascent: metrics.ascent / em,
            descent: -metrics.descent / em,
            leading: metrics.leading / em,
        })
    }

    /// Blink rounds each component of the first available face independently.
    pub fn line_spacing(self, px: f32) -> f32 {
        (self.ascent * px).round() + (self.descent * px).round() + (self.leading * px).round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_match_the_generated_ahem_face() {
        let data = include_bytes!("../tests/fixtures/moli-ahem.ttf");
        let face = FontRef::from_index(data, 0).unwrap();
        let metrics = FaceMetrics::read(face).unwrap();
        // The generated Moli Ahem fixture has a 600-unit advance on a
        // 1000-unit em, distinct from the square WPT Ahem face.
        assert_eq!(metrics.x_height, Some(0.8));
        assert_eq!(metrics.cap_height, Some(0.8));
        assert_eq!(metrics.zero_advance, Some(0.6));
        assert_eq!(metrics.ascent, 0.8);
        assert_eq!(metrics.descent, 0.2);
        assert_eq!(metrics.leading, 0.0);
        assert_eq!(metrics.line_spacing(13.0), 13.0);
    }

    #[test]
    fn normal_line_height_rounds_each_component_at_the_requested_size() {
        let metrics = FaceMetrics {
            ascent: 0.91,
            descent: 0.23,
            leading: 0.04,
            x_height: None,
            cap_height: None,
            zero_advance: None,
        };
        assert_eq!(metrics.line_spacing(10.0), 11.0);
        assert_eq!(metrics.line_spacing(20.0), 24.0);
    }
}
