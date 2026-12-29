use super::InlineLinePlacement;
use crate::{LayoutPoint, LayoutRect, LayoutSize, LayoutTransform2D};

/// Parley lays out every paragraph in line-relative coordinates. Both vertical
/// modes turn Latin text clockwise. Only the order of the columns differs.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum InlineCoordinates {
    #[default]
    Horizontal,
    Vertical {
        right: f32,
    },
}

impl InlineCoordinates {
    pub(crate) fn for_lines(
        mode: taffy::WritingMode,
        width: f32,
        lines: &mut [InlineLinePlacement],
    ) -> Self {
        if mode.is_horizontal() {
            return Self::Horizontal;
        }
        if !mode.is_block_flow_reversed() {
            // Reverse the column positions before rotation, leaving the
            // baseline and alignments *within* each column unchanged.
            for line in lines {
                line.translate_block_axis(width - line.rect.bottom() - line.rect.y);
            }
        }
        Self::Vertical { right: width }
    }

    pub(crate) fn is_vertical(self) -> bool {
        matches!(self, Self::Vertical { .. })
    }

    pub(crate) fn inline_size(self, size: LayoutSize) -> f32 {
        if self.is_vertical() {
            size.height
        } else {
            size.width
        }
    }

    /// The line-relative block axis runs from line-over to line-under,
    /// physically right to left even when successive columns go to the right.
    pub(crate) fn baseline(self, block: f32) -> f32 {
        match self {
            Self::Horizontal => block,
            Self::Vertical { right } => right - block,
        }
    }

    pub(crate) fn point(self, inline: f32, block: f32) -> LayoutPoint {
        match self {
            Self::Horizontal => LayoutPoint::new(inline, block),
            Self::Vertical { .. } => LayoutPoint::new(self.baseline(block), inline),
        }
    }

    pub(crate) fn rect(self, rect: LayoutRect) -> LayoutRect {
        match self {
            Self::Horizontal => rect,
            Self::Vertical { .. } => LayoutRect::new(
                self.baseline(rect.bottom()),
                rect.x,
                rect.height,
                rect.width,
            ),
        }
    }

    /// Unlike points, relative offsets do not include the column origin.
    pub(crate) fn physical_vector(self, offset: LayoutPoint) -> LayoutPoint {
        match self {
            Self::Horizontal => offset,
            Self::Vertical { .. } => LayoutPoint::new(-offset.y, offset.x),
        }
    }

    pub(crate) fn line_vector(self, offset: LayoutPoint) -> LayoutPoint {
        match self {
            Self::Horizontal => offset,
            Self::Vertical { .. } => LayoutPoint::new(offset.y, -offset.x),
        }
    }

    /// Sideways ink and decorations rotate with the line. Upright glyphs
    /// instead project only their origins via `point`.
    pub(crate) fn line_transform(self, origin: LayoutPoint) -> LayoutTransform2D {
        match self {
            Self::Horizontal => LayoutTransform2D::translation(origin.x, origin.y),
            Self::Vertical { right } => LayoutTransform2D::new([
                0.0,
                1.0,
                -1.0,
                0.0,
                f64::from(origin.x + right),
                f64::from(origin.y),
            ]),
        }
    }
}
