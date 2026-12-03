//! Overlay scrollbar geometry shared by projection, paint, and input.

use crate::{LayoutPoint, LayoutRect, LayoutTransform2D, PaintColor};

const DEFAULT_SCROLLBAR_THICKNESS: f32 = 8.0;
const THIN_SCROLLBAR_THICKNESS: f32 = 4.0;
const MINIMUM_THUMB_LENGTH: f32 = 16.0;

/// Computed `scrollbar-width` projected at the layout boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutScrollbarWidth {
    #[default]
    Auto,
    Thin,
    None,
}

impl LayoutScrollbarWidth {
    pub(crate) const fn thickness(self) -> f32 {
        match self {
            Self::Auto => DEFAULT_SCROLLBAR_THICKNESS,
            Self::Thin => THIN_SCROLLBAR_THICKNESS,
            Self::None => 0.0,
        }
    }
}

/// Colors used for one overlay scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutScrollbarColors {
    pub thumb: PaintColor,
    pub track: PaintColor,
}

impl LayoutScrollbarColors {
    pub const fn new(thumb: PaintColor, track: PaintColor) -> Self {
        Self { thumb, track }
    }
}

impl Default for LayoutScrollbarColors {
    fn default() -> Self {
        Self::new(
            PaintColor::new(0.48, 0.48, 0.48, 0.82),
            PaintColor::new(0.0, 0.0, 0.0, 0.0),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutScrollbarAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutScrollbarPart {
    BackTrack,
    Thumb,
    ForwardTrack,
}

/// Input hit resolved from the same frozen geometry paint consumes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutScrollbarHit<N> {
    pub source: N,
    pub scrollbar: LayoutScrollbarGeometry,
    pub part: LayoutScrollbarPart,
    pub local_point: LayoutPoint,
    pub viewport_to_local: LayoutTransform2D,
    /// Exact ordinal in the same paint order as DOM fragments.
    pub paint_order: u32,
}

/// One scrollbar in its owning box's local coordinate space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutScrollbarGeometry {
    pub axis: LayoutScrollbarAxis,
    pub frame: LayoutRect,
    pub thumb: LayoutRect,
    pub minimum_offset: f32,
    pub maximum_offset: f32,
    pub current_offset: f32,
}

impl LayoutScrollbarGeometry {
    pub(crate) fn new(
        axis: LayoutScrollbarAxis,
        frame: LayoutRect,
        minimum_offset: f32,
        maximum_offset: f32,
        current_offset: f32,
        visible_length: f32,
        total_length: f32,
    ) -> Self {
        let frame_length = axis_length(axis, frame);
        let visible_fraction = if total_length > 0.0 {
            (visible_length / total_length).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let thumb_length = (frame_length * visible_fraction)
            .clamp(MINIMUM_THUMB_LENGTH.min(frame_length), frame_length);
        let range = maximum_offset - minimum_offset;
        let progress = if range > f32::EPSILON {
            ((current_offset - minimum_offset) / range).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let thumb_start = axis_start(axis, frame) + (frame_length - thumb_length) * progress;
        Self {
            axis,
            frame,
            thumb: axis_rect(axis, frame, thumb_start, thumb_length),
            minimum_offset,
            maximum_offset,
            current_offset,
        }
    }

    pub(crate) fn part_at(
        self,
        point: LayoutPoint,
        colors: LayoutScrollbarColors,
    ) -> Option<LayoutScrollbarPart> {
        if !self.frame.contains(point) {
            return None;
        }
        let visible_track = colors.track.alpha > 0.0;
        if self.thumb.contains(point) && (visible_track || colors.thumb.alpha > 0.0) {
            return Some(LayoutScrollbarPart::Thumb);
        }
        if !visible_track {
            return None;
        }
        if axis_coordinate(self.axis, point) < axis_start(self.axis, self.thumb) {
            Some(LayoutScrollbarPart::BackTrack)
        } else {
            Some(LayoutScrollbarPart::ForwardTrack)
        }
    }

    /// CSS scroll units advanced by one local CSS pixel of thumb motion.
    pub fn drag_ratio(self) -> f32 {
        let thumb_travel = axis_length(self.axis, self.frame) - axis_length(self.axis, self.thumb);
        if thumb_travel <= f32::EPSILON {
            0.0
        } else {
            (self.maximum_offset - self.minimum_offset) / thumb_travel
        }
    }

    pub fn page_target(self, forward: bool) -> f32 {
        let step = (axis_length(self.axis, self.frame) * 0.875).max(1.0);
        let delta = if forward { step } else { -step };
        (self.current_offset + delta).clamp(self.minimum_offset, self.maximum_offset)
    }

    pub fn local_axis_coordinate(self, point: LayoutPoint) -> f32 {
        axis_coordinate(self.axis, point)
    }
}

fn axis_rect(
    axis: LayoutScrollbarAxis,
    cross_axis: LayoutRect,
    start: f32,
    length: f32,
) -> LayoutRect {
    match axis {
        LayoutScrollbarAxis::Horizontal => LayoutRect::new(
            start,
            cross_axis.y,
            length.max(0.0),
            cross_axis.height.max(0.0),
        ),
        LayoutScrollbarAxis::Vertical => LayoutRect::new(
            cross_axis.x,
            start,
            cross_axis.width.max(0.0),
            length.max(0.0),
        ),
    }
}

pub(crate) fn axis_coordinate(axis: LayoutScrollbarAxis, point: LayoutPoint) -> f32 {
    match axis {
        LayoutScrollbarAxis::Horizontal => point.x,
        LayoutScrollbarAxis::Vertical => point.y,
    }
}

pub(crate) fn axis_start(axis: LayoutScrollbarAxis, rect: LayoutRect) -> f32 {
    match axis {
        LayoutScrollbarAxis::Horizontal => rect.x,
        LayoutScrollbarAxis::Vertical => rect.y,
    }
}

pub(crate) fn axis_length(axis: LayoutScrollbarAxis, rect: LayoutRect) -> f32 {
    match axis {
        LayoutScrollbarAxis::Horizontal => rect.width,
        LayoutScrollbarAxis::Vertical => rect.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_thumb_tracks_a_reversed_range_and_transparent_track_passes_through() {
        let frame = LayoutRect::new(0.0, 92.0, 200.0, 8.0);
        let scrolled = LayoutScrollbarGeometry::new(
            LayoutScrollbarAxis::Horizontal,
            frame,
            -600.0,
            0.0,
            -600.0,
            200.0,
            800.0,
        );
        let right = LayoutScrollbarGeometry::new(
            LayoutScrollbarAxis::Horizontal,
            frame,
            -600.0,
            0.0,
            0.0,
            200.0,
            800.0,
        );
        assert_eq!(scrolled.thumb, LayoutRect::new(0.0, 92.0, 50.0, 8.0));
        assert_eq!(right.thumb, LayoutRect::new(150.0, 92.0, 50.0, 8.0));
        assert_eq!(right.drag_ratio(), 4.0);
        assert_eq!(
            scrolled.part_at(
                LayoutPoint::new(20.0, 96.0),
                LayoutScrollbarColors::default()
            ),
            Some(LayoutScrollbarPart::Thumb)
        );
        assert_eq!(
            scrolled.part_at(
                LayoutPoint::new(100.0, 96.0),
                LayoutScrollbarColors::default()
            ),
            None
        );
        assert_eq!(
            scrolled.part_at(
                LayoutPoint::new(100.0, 96.0),
                LayoutScrollbarColors::new(PaintColor::BLACK, PaintColor::WHITE),
            ),
            Some(LayoutScrollbarPart::ForwardTrack)
        );
        assert_eq!(scrolled.page_target(true), -425.0);
    }

    #[test]
    fn short_overlay_uses_a_draggable_minimum_where_space_allows() {
        let bar = LayoutScrollbarGeometry::new(
            LayoutScrollbarAxis::Vertical,
            LayoutRect::new(92.0, 0.0, 8.0, 20.0),
            0.0,
            100.0,
            100.0,
            20.0,
            120.0,
        );
        assert_eq!(bar.thumb, LayoutRect::new(92.0, 4.0, 8.0, 16.0));
        assert_eq!(bar.drag_ratio(), 25.0);
    }
}
