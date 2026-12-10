//! Computes one scroll extent from measured layout and overflow.

use std::{fmt::Debug, hash::Hash};

use crate::{
    LayoutBoxId, LayoutOutputBoxId, LayoutPoint, LayoutRect, LayoutScrollExtent,
    LayoutScrollbarAxis, LayoutScrollbarGeometry, LayoutSize, LayoutTransform2D, LayoutViewport,
    LayoutWorld, layout_tree::LayoutScrollbarControls, overflow::OverflowProjection,
    style::ResolvedLayoutTransform,
};

use super::scroll::clamp_scroll_offset;

pub(super) struct ScrollGeometry<'a, N: Copy + Debug + Eq + Hash> {
    world: &'a LayoutWorld<N>,
    viewport: LayoutViewport,
}

impl<'a, N: Copy + Debug + Eq + Hash> ScrollGeometry<'a, N> {
    pub(super) fn new(world: &'a LayoutWorld<N>, viewport: LayoutViewport) -> Self {
        Self { world, viewport }
    }

    pub(super) fn requested_offset(
        &self,
        index: usize,
        scroll_offset: &impl Fn(N) -> LayoutPoint,
    ) -> LayoutPoint {
        let item = &self.world.boxes[index];
        let css = item.source().map_or(LayoutPoint::ZERO, scroll_offset);
        let zoom = item.style.effective_zoom();
        LayoutPoint::new(css.x * zoom, css.y * zoom)
    }

    pub(super) fn extent(
        &self,
        index: usize,
        overflow_projection: &OverflowProjection,
        scroll_offset: &impl Fn(N) -> LayoutPoint,
    ) -> (LayoutScrollExtent, Option<LayoutScrollbarControls>) {
        let id = self.world.boxes.id_at(index);
        let (geometry, overflow) = overflow_projection.geometry_and_overflow(index);
        let is_root = id == self.world.root;
        let scrollbar_thickness = self.scrollbar_control_thickness(id);
        let vertical_scrollbar_on_left = self.places_vertical_scrollbar_on_left(id);
        let layout_scrollport = geometry.local_scrollport;
        let mut scrollport = layout_scrollport;
        let reversed = self.world.boxes[index].style.reversed_scroll_axes();
        let mut scroll_size = overflow_projection.scroll_size(index, reversed);
        if is_root {
            // Overflow is measured in the CSS layout. The mobile frame
            // can scroll over that layout even when its contents fit it.
            if let Some((width, height)) = self.viewport.mobile_frame_size() {
                scrollport.width = width as f32;
                scrollport.height = height as f32;
                scroll_size.width = scroll_size.width.max(scrollport.width);
                scroll_size.height = scroll_size.height.max(scrollport.height);
            }
        }
        let horizontal_range = (scroll_size.width - scrollport.width).max(0.0);
        let vertical_range = (scroll_size.height - scrollport.height).max(0.0);
        let is_scroll_container = self.world.establishes_scroll_container(id);
        let (minimum_offset, maximum_offset) = if is_scroll_container {
            // A reversed axis can still pan toward the far edge of the
            // CSS viewport when the mobile frame is smaller.
            let maximum = LayoutPoint::new(
                if reversed.x {
                    (layout_scrollport.width - scrollport.width).max(0.0)
                } else {
                    horizontal_range
                },
                if reversed.y {
                    (layout_scrollport.height - scrollport.height).max(0.0)
                } else {
                    vertical_range
                },
            );
            (
                LayoutPoint::new(maximum.x - horizontal_range, maximum.y - vertical_range),
                maximum,
            )
        } else {
            (LayoutPoint::ZERO, LayoutPoint::ZERO)
        };
        let applied = if is_scroll_container {
            let requested = self.requested_offset(index, scroll_offset);
            clamp_scroll_offset(requested, minimum_offset, maximum_offset)
        } else {
            LayoutPoint::ZERO
        };
        let show_horizontal = is_scroll_container
            && self.has_scrollbar(
                id,
                LayoutScrollbarAxis::Horizontal,
                horizontal_range > f32::EPSILON,
            );
        let show_vertical = is_scroll_container
            && self.has_scrollbar(
                id,
                LayoutScrollbarAxis::Vertical,
                vertical_range > f32::EPSILON,
            );
        let horizontal_height = if show_horizontal {
            scrollbar_thickness.min(scrollport.height)
        } else {
            0.0
        };
        let vertical_width = if show_vertical {
            scrollbar_thickness.min(scrollport.width)
        } else {
            0.0
        };
        let horizontal_width = scrollport.width - vertical_width;
        let vertical_height = scrollport.height - horizontal_height;
        let horizontal_scrollbar = (horizontal_width > 0.0 && horizontal_height > 0.0).then(|| {
            let x = scrollport.x
                + if vertical_scrollbar_on_left {
                    vertical_width
                } else {
                    0.0
                };
            let frame = LayoutRect::new(
                x,
                scrollport.bottom() - horizontal_height,
                horizontal_width,
                horizontal_height,
            );
            LayoutScrollbarGeometry::new(
                LayoutScrollbarAxis::Horizontal,
                frame,
                minimum_offset.x,
                maximum_offset.x,
                applied.x,
                scrollport.width,
                scroll_size.width,
            )
        });
        let vertical_scrollbar = (vertical_width > 0.0 && vertical_height > 0.0).then(|| {
            let x = if vertical_scrollbar_on_left {
                scrollport.x
            } else {
                scrollport.right() - vertical_width
            };
            let frame = LayoutRect::new(x, scrollport.y, vertical_width, vertical_height);
            LayoutScrollbarGeometry::new(
                LayoutScrollbarAxis::Vertical,
                frame,
                minimum_offset.y,
                maximum_offset.y,
                applied.y,
                scrollport.height,
                scroll_size.height,
            )
        });
        let controls =
            (horizontal_scrollbar.is_some() || vertical_scrollbar.is_some()).then(|| {
                LayoutScrollbarControls {
                    owner: LayoutOutputBoxId::from_index(index),
                    paint_order: None,
                    clip_chain: None,
                    horizontal_scrollbar,
                    vertical_scrollbar,
                    scrollbar_colors: self.scrollbar_colors(id).unwrap_or_default(),
                }
            });
        let extent = LayoutScrollExtent {
            scrollport,
            scrollable_overflow: overflow,
            scroll_size,
            applied_offset: applied,
            minimum_offset,
            maximum_offset,
            is_scroll_container,
            allows_user_scroll_x: is_scroll_container
                && self.allows_user_scroll(id, LayoutScrollbarAxis::Horizontal),
            allows_user_scroll_y: is_scroll_container
                && self.allows_user_scroll(id, LayoutScrollbarAxis::Vertical),
            allows_scroll_chaining: self.world.boxes[id].style.scroll_chaining_axes(),
            clips_overflow: self.clips_overflow(id),
            scrollbar_controls: None,
        };
        (extent, controls)
    }

    fn scrollbar_control_thickness(&self, id: LayoutBoxId) -> f32 {
        if self.world.environment.scrollbars_hidden {
            return 0.0;
        }
        if id == self.world.root {
            self.world
                .viewport_scroll_policy
                .scrollbar_control_thickness()
        } else if self.world.is_viewport_defining_body(id) {
            0.0
        } else {
            self.world.boxes[id].style.scrollbar_control_thickness()
        }
    }

    fn places_vertical_scrollbar_on_left(&self, id: LayoutBoxId) -> bool {
        id != self.world.root
            && !self.world.is_viewport_defining_body(id)
            && self.world.boxes[id]
                .style
                .places_vertical_scrollbar_on_left()
    }

    fn allows_user_scroll(&self, id: LayoutBoxId, axis: LayoutScrollbarAxis) -> bool {
        if id == self.world.root {
            self.world.viewport_scroll_policy.allows_user_scroll(axis)
        } else if self.world.is_viewport_defining_body(id) {
            false
        } else {
            match axis {
                LayoutScrollbarAxis::Horizontal => {
                    self.world.boxes[id].style.allows_user_scroll_x()
                }
                LayoutScrollbarAxis::Vertical => self.world.boxes[id].style.allows_user_scroll_y(),
            }
        }
    }

    fn clips_overflow(&self, id: LayoutBoxId) -> bool {
        if id == self.world.root {
            self.world.viewport_scroll_policy.clips_overflow()
        } else if self.world.is_viewport_defining_body(id) {
            false
        } else {
            self.world.boxes[id].style.clips_overflow()
        }
    }

    fn has_scrollbar(&self, id: LayoutBoxId, axis: LayoutScrollbarAxis, overflowing: bool) -> bool {
        if self.world.environment.scrollbars_hidden {
            return false;
        }
        if id == self.world.root {
            self.world
                .viewport_scroll_policy
                .has_scrollbar(axis, overflowing)
        } else if self.world.is_viewport_defining_body(id) {
            false
        } else {
            self.world.boxes[id].style.has_scrollbar(axis, overflowing)
        }
    }

    fn scrollbar_colors(&self, id: LayoutBoxId) -> Option<crate::LayoutScrollbarColors> {
        if id == self.world.root {
            self.world.viewport_scroll_policy.scrollbar_colors()
        } else if self.world.is_viewport_defining_body(id) {
            None
        } else {
            self.world.boxes[id].style.scrollbar_colors()
        }
    }
}

pub(super) fn content_size(
    viewport: LayoutViewport,
    root_layout: taffy::Point<f32>,
    transform: ResolvedLayoutTransform,
    scrollable_overflow: LayoutRect,
    margin: LayoutRect,
) -> LayoutSize {
    let translation = LayoutTransform2D::translation(root_layout.x, root_layout.y);
    let overflow = translation
        .concatenate(transform.transform)
        .map_rect(scrollable_overflow)
        .bounding_rect()
        .union(translation.map_rect(margin).bounding_rect());
    LayoutSize::new(
        (viewport.css_width as f32).max(overflow.right().max(0.0)),
        (viewport.css_height as f32).max(overflow.bottom().max(0.0)),
    )
}
