//! Canonical geometry values and node-local data stored by a frozen tree.

use std::{num::NonZeroU32, ops::Range};

use style::Atom;

use crate::LayoutPosition;

/// Viewport inputs shared by layout, geometry queries, and paint projection.
///
/// Dimensions are CSS pixels. Device-pixel conversion belongs to the paint
/// backend and never changes the geometry stored in a frozen layout tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutViewport {
    pub css_width: u32,
    pub css_height: u32,
    pub device_pixel_ratio: f32,
    mobile_frame_size: Option<(u32, u32)>,
}

impl LayoutViewport {
    pub const fn new(css_width: u32, css_height: u32, device_pixel_ratio: f32) -> Self {
        Self {
            css_width,
            css_height,
            device_pixel_ratio,
            mobile_frame_size: None,
        }
    }

    /// Layout constraints for an embedded Document from its used content size.
    pub fn for_embedded_content(size: LayoutSize, device_pixel_ratio: f32) -> Self {
        let dimension = |value: f32| {
            if value.is_finite() {
                value.round().clamp(0.0, u32::MAX as f32) as u32
            } else {
                0
            }
        };
        Self::new(
            dimension(size.width),
            dimension(size.height),
            device_pixel_ratio,
        )
    }

    /// Gives the mobile root scrollport the frame dimensions in CSS pixels.
    pub const fn with_mobile_frame_size(mut self, width: u32, height: u32) -> Self {
        self.mobile_frame_size = Some((width, height));
        self
    }

    pub const fn mobile_frame_size(self) -> Option<(u32, u32)> {
        self.mobile_frame_size
    }

    pub const fn frame_size(self) -> (u32, u32) {
        match self.mobile_frame_size {
            Some(size) => size,
            None => (self.css_width, self.css_height),
        }
    }

    /// Tests CSS coordinates against the half-open frame, excluding NaN
    /// and infinite points without walking any layout geometry.
    pub fn contains(self, point: LayoutPoint) -> bool {
        let (width, height) = self.frame_size();
        point.x >= 0.0
            && point.y >= 0.0
            && f64::from(point.x) < f64::from(width)
            && f64::from(point.y) < f64::from(height)
    }
}

/// A two-dimensional point in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutPoint {
    pub x: f32,
    pub y: f32,
}

impl LayoutPoint {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// A two-dimensional extent in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutSize {
    pub width: f32,
    pub height: f32,
}

impl LayoutSize {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// A short-lived CSSOM projection of one sampled sizing box. Physical and
/// logical dimensions are untransformed, unzoomed CSS pixels, and use the
/// writing axes captured with that box rather than the current live style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutUsedSize {
    pub width: f32,
    pub height: f32,
    pub inline_size: f32,
    pub block_size: f32,
}

/// Physical distances between corresponding box edges in unzoomed CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutUsedInsets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Frozen resolved track list for one axis of a CSS Grid formatting context.
///
/// Track sizes are retained in layout CSS pixels at Blink-compatible 1/64-pixel
/// precision. The authored line-name snapshot is kept in the same layout epoch
/// so a CSSOM read cannot combine old used sizes with names from a newer style
/// mutation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutResolvedGridTrackList {
    pub negative_implicit_track_count: usize,
    pub explicit_track_count: usize,
    pub positive_implicit_track_count: usize,
    pub used_track_sizes: Vec<f32>,
    /// Expanded names for each explicit grid line. The length is the explicit
    /// track count plus one; names at repeat boundaries are already merged.
    pub explicit_line_names: Vec<Vec<Atom>>,
}

impl LayoutResolvedGridTrackList {
    pub fn track_count(&self) -> usize {
        self.negative_implicit_track_count
            .saturating_add(self.explicit_track_count)
            .saturating_add(self.positive_implicit_track_count)
    }
}

/// Frozen resolved row and column track lists for a CSS Grid container.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutResolvedGridTracks {
    pub rows: LayoutResolvedGridTrackList,
    pub columns: LayoutResolvedGridTrackList,
}

/// An axis-aligned rectangle in one explicit layout coordinate space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl LayoutRect {
    /// Swap axes for operations along a vertical inline axis. Its own inverse.
    pub(crate) fn inline_axes(self, vertical: bool) -> Self {
        if vertical {
            Self::new(self.y, self.x, self.height, self.width)
        } else {
            self
        }
    }

    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn contains(self, point: LayoutPoint) -> bool {
        self.width >= 0.0
            && self.height >= 0.0
            && point.x >= self.x
            && point.x < self.right()
            && point.y >= self.y
            && point.y < self.bottom()
    }

    pub fn union(self, other: Self) -> Self {
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
    }
}

/// Four corners of a transformed CSS box in top-left, top-right,
/// bottom-right, bottom-left order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutQuad {
    pub points: [LayoutPoint; 4],
}

impl LayoutQuad {
    pub fn bounding_rect(self) -> LayoutRect {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for point in self.points {
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
        if ![min_x, min_y, max_x, max_y].into_iter().all(f32::is_finite) {
            return LayoutRect::ZERO;
        }
        LayoutRect::new(
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        )
    }
}

/// A CSS-pixel 2D affine transform.
///
/// Coefficients use the CSS matrix order `[a, b, c, d, e, f]`, where
/// `x' = a*x + c*y + e` and `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutTransform2D {
    pub coefficients: [f64; 6],
}

impl LayoutTransform2D {
    pub const IDENTITY: Self = Self::new([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub const fn new(coefficients: [f64; 6]) -> Self {
        Self { coefficients }
    }

    pub fn translation(x: f32, y: f32) -> Self {
        Self::new([1.0, 0.0, 0.0, 1.0, f64::from(x), f64::from(y)])
    }

    #[inline]
    pub(crate) fn translated_in_viewport(mut self, [x, y]: [f64; 2]) -> Self {
        self.coefficients[4] += x;
        self.coefficients[5] += y;
        self
    }

    pub fn scale(x: f64, y: f64) -> Self {
        Self::new([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    pub fn rotation(radians: f64) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self::new([cos, sin, -sin, cos, 0.0, 0.0])
    }

    /// Concatenates a child transform after this parent transform.
    ///
    /// The returned matrix maps a child-local point by `child` first, then by
    /// `self`. This is the operation used while walking coordinate spaces.
    pub fn concatenate(self, child: Self) -> Self {
        let [a, b, c, d, e, f] = self.coefficients;
        let [g, h, i, j, k, l] = child.coefficients;
        Self::new([
            a * g + c * h,
            b * g + d * h,
            a * i + c * j,
            b * i + d * j,
            a * k + c * l + e,
            b * k + d * l + f,
        ])
    }

    pub fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.coefficients;
        let determinant = a * d - b * c;
        if !determinant.is_finite() || determinant.abs() <= f64::EPSILON {
            return None;
        }
        let inverse = 1.0 / determinant;
        Some(Self::new([
            d * inverse,
            -b * inverse,
            -c * inverse,
            a * inverse,
            (c * f - d * e) * inverse,
            (b * e - a * f) * inverse,
        ]))
    }

    pub fn map_point(self, point: LayoutPoint) -> LayoutPoint {
        let [a, b, c, d, e, f] = self.coefficients;
        let x = f64::from(point.x);
        let y = f64::from(point.y);
        LayoutPoint::new((a * x + c * y + e) as f32, (b * x + d * y + f) as f32)
    }

    pub fn map_quad(self, quad: LayoutQuad) -> LayoutQuad {
        LayoutQuad {
            points: quad.points.map(|point| self.map_point(point)),
        }
    }

    pub fn map_rect(self, rect: LayoutRect) -> LayoutQuad {
        LayoutQuad {
            points: [
                self.map_point(LayoutPoint::new(rect.x, rect.y)),
                self.map_point(LayoutPoint::new(rect.right(), rect.y)),
                self.map_point(LayoutPoint::new(rect.right(), rect.bottom())),
                self.map_point(LayoutPoint::new(rect.x, rect.bottom())),
            ],
        }
    }

    pub fn is_finite(self) -> bool {
        self.coefficients.into_iter().all(f64::is_finite)
    }
}

/// A sampled mapping between the viewports of a child and its parent Document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FramePlacement {
    child_to_parent: LayoutTransform2D,
}

impl FramePlacement {
    /// The child CSS origin is the parent's local content-box origin.
    /// Rounded viewport extents constrain layout and do not rescale CSS pixels.
    pub fn from_content_origin(
        origin: LayoutPoint,
        local_to_parent: LayoutTransform2D,
    ) -> Option<Self> {
        let child_to_parent =
            local_to_parent.concatenate(LayoutTransform2D::translation(origin.x, origin.y));
        child_to_parent
            .is_finite()
            .then_some(Self { child_to_parent })
    }

    pub const fn child_to_parent(self) -> LayoutTransform2D {
        self.child_to_parent
    }

    pub fn parent_to_child(self) -> Option<LayoutTransform2D> {
        self.child_to_parent
            .inverse()
            .filter(|transform| transform.is_finite())
    }
}

macro_rules! dense_output_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            pub(crate) fn from_index(index: usize) -> Self {
                Self(
                    u32::try_from(index).expect("one frozen layout tree exceeded the u32 id limit"),
                )
            }

            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

dense_output_id!(LayoutOutputBoxId);
dense_output_id!(LayoutFragmentId);
dense_output_id!(LayoutClipChainId);

/// The viewport, a box, or the contents that a box scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayoutCoordinateSpaceId(u32);

impl LayoutCoordinateSpaceId {
    const SCROLLED_CONTENTS: u32 = 1 << 31;

    pub(crate) fn from_index(index: usize) -> Self {
        let index = u32::try_from(index)
            .ok()
            .filter(|index| index & Self::SCROLLED_CONTENTS == 0)
            .expect("one frozen layout tree exceeded the coordinate space limit");
        Self(index)
    }

    pub(crate) const fn scrolled_contents(self) -> Self {
        Self(self.0 | Self::SCROLLED_CONTENTS)
    }

    pub(crate) const fn is_scrolled_contents(self) -> bool {
        self.0 & Self::SCROLLED_CONTENTS != 0
    }

    /// The same for a box and for the contents that it scrolls.
    pub const fn index(self) -> usize {
        (self.0 & !Self::SCROLLED_CONTENTS) as usize
    }
}

/// Document-space transforms used while resolving descendant placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayoutCoordinateSpace {
    pub(crate) local_to_document: LayoutTransform2D,
    pub(crate) local_to_document_ignoring_css_transforms: LayoutTransform2D,
}

impl LayoutCoordinateSpace {
    pub(crate) const IDENTITY: Self = Self {
        local_to_document: LayoutTransform2D::IDENTITY,
        local_to_document_ignoring_css_transforms: LayoutTransform2D::IDENTITY,
    };

    pub(crate) fn in_viewport(
        self,
        owner: LayoutOutputBoxId,
        viewport_scroll: LayoutPoint,
    ) -> FrozenCoordinateSpace {
        let document_to_viewport =
            LayoutTransform2D::translation(-viewport_scroll.x, -viewport_scroll.y);
        FrozenCoordinateSpace {
            owner: Some(owner),
            local_to_viewport: document_to_viewport.concatenate(self.local_to_document),
            local_to_viewport_ignoring_css_transforms: document_to_viewport
                .concatenate(self.local_to_document_ignoring_css_transforms),
        }
    }
}

/// Query-facing coordinate data retained for one frozen box-tree node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrozenCoordinateSpace {
    pub owner: Option<LayoutOutputBoxId>,
    pub local_to_viewport: LayoutTransform2D,
    pub(crate) local_to_viewport_ignoring_css_transforms: LayoutTransform2D,
}

impl FrozenCoordinateSpace {
    pub(crate) const VIEWPORT: Self = Self {
        owner: None,
        local_to_viewport: LayoutTransform2D::IDENTITY,
        local_to_viewport_ignoring_css_transforms: LayoutTransform2D::IDENTITY,
    };
}

/// Source of a clip in the layout and paint trees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutClipKind {
    Viewport,
    /// A box's descendant clip, including overflow and paint containment.
    Overflow(LayoutOutputBoxId),
    /// The rectangular CSS `clip` property on a positioned box.
    CssRect(LayoutOutputBoxId),
}

impl LayoutClipKind {
    pub(crate) fn owner(self) -> Option<LayoutOutputBoxId> {
        match self {
            Self::Viewport => None,
            Self::Overflow(owner) | Self::CssRect(owner) => Some(owner),
        }
    }
}

/// One rectangular clip linked to its ancestor clip.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutClipNode {
    pub parent: Option<LayoutClipChainId>,
    pub kind: LayoutClipKind,
    pub coordinate_space: LayoutCoordinateSpaceId,
    pub rect: LayoutRect,
}

/// Complete physical box model for one tree-local CSS box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutBoxModel {
    pub content: LayoutQuad,
    pub padding: LayoutQuad,
    pub border: LayoutQuad,
    pub margin: LayoutQuad,
}

/// Per-box scroll geometry in the box's own coordinate space.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutScrollExtent {
    pub scrollport: LayoutRect,
    pub scrollable_overflow: LayoutRect,
    pub scroll_size: LayoutSize,
    pub applied_offset: LayoutPoint,
    pub minimum_offset: LayoutPoint,
    pub maximum_offset: LayoutPoint,
    pub is_scroll_container: bool,
    pub allows_user_scroll_x: bool,
    pub allows_user_scroll_y: bool,
    pub(crate) allows_scroll_chaining: [bool; 2],
    pub clips_overflow: bool,
    pub(crate) scrollbar_controls: Option<NonZeroU32>,
}

impl LayoutScrollExtent {
    pub(crate) fn scrollbar_controls_index(&self) -> Option<usize> {
        self.scrollbar_controls.map(|slot| slot.get() as usize - 1)
    }
}

/// The overlay scrollbar geometry shared by paint and input.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutScrollbarControls {
    pub(crate) owner: LayoutOutputBoxId,
    pub(crate) paint_order: Option<std::num::NonZeroU64>,
    /// Clip for the overlay control's paint and hit testing.
    pub(crate) clip_chain: Option<LayoutClipChainId>,
    pub horizontal_scrollbar: Option<crate::LayoutScrollbarGeometry>,
    pub vertical_scrollbar: Option<crate::LayoutScrollbarGeometry>,
    pub scrollbar_colors: crate::LayoutScrollbarColors,
}

/// Geometry retained for one tree-local box.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutBoxGeometry {
    pub id: LayoutOutputBoxId,
    /// Accumulated CSS `zoom` already applied to this box's layout lengths.
    ///
    /// Transformed client geometry keeps the zoomed values. CSSOM integer box
    /// metrics divide their untransformed layout values by this factor, as
    /// Blink's `AdjustForAbsoluteZoom` does at its DOM binding boundary.
    pub effective_zoom: f32,
    /// Source/LayoutObject ancestry before formatting-tree normalization.
    pub structural_parent: Option<LayoutOutputBoxId>,
    /// Parent in the normalized formatting tree.
    pub parent: Option<LayoutOutputBoxId>,
    /// Parent used by the numeric layout algorithm.
    pub layout_parent: Option<LayoutOutputBoxId>,
    pub position: LayoutPosition,
    pub coordinate_space: LayoutCoordinateSpaceId,
    pub clip_chain: Option<LayoutClipChainId>,
    pub content_box: LayoutRect,
    pub padding_box: LayoutRect,
    pub border_box: LayoutRect,
    pub margin_box: LayoutRect,
    pub fragments: Vec<LayoutFragmentId>,
    /// Untransformed border-box origin in document layout coordinates.
    pub layout_origin_in_document: LayoutPoint,
    /// Top-layer boxes have no offset parent in the document.
    pub is_in_top_layer: bool,
    pub is_body_element: bool,
    pub is_table_offset_parent: bool,
    pub establishes_positioned_containing_block: bool,
    pub establishes_fixed_containing_block: bool,
    pub visible: bool,
    pub pointer_events: bool,
}

impl LayoutBoxGeometry {
    /// Publish the pair together so inherited visibility cannot leave
    /// hit testing on a different style generation from paint.
    pub(crate) fn set_hit_test_state(&mut self, visible: bool, pointer_events: bool) {
        self.visible = visible;
        self.pointer_events = pointer_events;
    }
}

/// Physical boxes retained for one box fragment in that fragment's local
/// coordinate space. Inline elements can own several of these across lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutFragmentBoxModel {
    pub content: LayoutRect,
    pub padding: LayoutRect,
    pub border: LayoutRect,
    pub margin: LayoutRect,
}

impl From<&LayoutBoxGeometry> for LayoutFragmentBoxModel {
    fn from(geometry: &LayoutBoxGeometry) -> Self {
        Self {
            content: geometry.content_box,
            padding: geometry.padding_box,
            border: geometry.border_box,
            margin: geometry.margin_box,
        }
    }
}

/// A geometry fragment kind. IDs contained here are valid only in the same
/// [`crate::FrozenLayoutTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutFragmentKind {
    Box {
        box_id: LayoutOutputBoxId,
    },
    Line {
        owner: LayoutOutputBoxId,
        line_index: usize,
        /// Value offset at the start of a synthesized form editor line.
        text_control_start: Option<u32>,
    },
    InlineBox {
        box_id: LayoutOutputBoxId,
        line_index: usize,
        has_start_edge: bool,
        has_end_edge: bool,
    },
    Text {
        box_id: LayoutOutputBoxId,
        line_index: usize,
        source_utf16_range: Range<usize>,
        rtl: bool,
        vertical: bool,
    },
}

/// One box/line/inline/text fragment in an explicit coordinate space.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutFragment {
    pub id: LayoutFragmentId,
    pub kind: LayoutFragmentKind,
    pub rect: LayoutRect,
    pub(crate) inline_box_model: Option<NonZeroU32>,
    pub coordinate_space: LayoutCoordinateSpaceId,
    pub clip_chain: Option<LayoutClipChainId>,
    pub paint_order: Option<std::num::NonZeroU64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_contains_rejects_outside_edges_and_non_finite_points() {
        let viewport = LayoutViewport::new(100, 80, 2.0);
        assert!(viewport.contains(LayoutPoint::ZERO));
        assert!(viewport.contains(LayoutPoint::new(99.5, 79.5)));
        for point in [
            LayoutPoint::new(-1.0, 0.0),
            LayoutPoint::new(0.0, -1.0),
            LayoutPoint::new(100.0, 0.0),
            LayoutPoint::new(0.0, 80.0),
            LayoutPoint::new(f32::NAN, 0.0),
            LayoutPoint::new(0.0, f32::NAN),
            LayoutPoint::new(f32::INFINITY, 0.0),
            LayoutPoint::new(0.0, f32::NEG_INFINITY),
        ] {
            assert!(!viewport.contains(point), "{point:?}");
        }
        assert!(!LayoutViewport::new(0, 80, 1.0).contains(LayoutPoint::ZERO));
        assert!(!LayoutViewport::new(100, 0, 1.0).contains(LayoutPoint::ZERO));
    }

    #[test]
    fn affine_concatenation_and_inverse_round_trip() {
        let transform = LayoutTransform2D::translation(20.0, 30.0)
            .concatenate(LayoutTransform2D::rotation(std::f64::consts::FRAC_PI_2))
            .concatenate(LayoutTransform2D::scale(2.0, 3.0));
        let point = LayoutPoint::new(4.0, 5.0);
        let mapped = transform.map_point(point);
        let restored = transform.inverse().expect("invertible").map_point(mapped);
        assert!((restored.x - point.x).abs() <= 0.0001);
        assert!((restored.y - point.y).abs() <= 0.0001);
    }

    #[test]
    fn rectangle_contains_uses_half_open_right_and_bottom_edges() {
        let rect = LayoutRect::new(10.0, 20.0, 30.0, 40.0);
        assert!(rect.contains(LayoutPoint::new(10.0, 20.0)));
        assert!(rect.contains(LayoutPoint::new(39.999, 59.999)));
        assert!(!rect.contains(LayoutPoint::new(40.0, 30.0)));
        assert!(!rect.contains(LayoutPoint::new(20.0, 60.0)));
        assert!(!LayoutRect::new(0.0, 0.0, 0.0, 10.0).contains(LayoutPoint::ZERO));
    }
}
