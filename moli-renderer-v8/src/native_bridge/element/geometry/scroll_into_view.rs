use moli_layout::{LayoutRect, LayoutSize};
use moli_page_types::DomScrollIntoViewRect;

use crate::{
    document_runtime::DomHandle, native_bridge::PageScriptHost,
    scroll_options::ScrollLogicalPosition as ScrollIntoViewAlignment,
};

use super::provider::{read_box_model, read_scroll_into_view_geometry};
use super::scroll::{
    apply_observable_window_scroll, resolve_scroll_target, set_node_scroll_position,
};
use super::scroll_insets::{ScrollInsets, effective_zoom, scroll_margin, scroll_padding};

const CHILD_FRAME_DEPTH_LIMIT: usize = 16;

/// Blink works in units of 1/64 px and never lets the visible area become
/// empty.
const MINIMUM_SNAPPORT_EXTENT: f64 = 1.0 / 64.0;

/// An empty target, such as `<a id="top"></a>`, is scrolled to as one pixel.
const EMPTY_TARGET_EXTENT: f64 = 1.0;

#[derive(Clone, Copy)]
struct ScrollIntoViewParams {
    horizontal: ScrollIntoViewAlignment,
    vertical: ScrollIntoViewAlignment,
    center_if_fully_hidden: bool,
    fragment_navigation: bool,
}

const FRAGMENT_SCROLL: ScrollIntoViewParams = ScrollIntoViewParams {
    horizontal: ScrollIntoViewAlignment::Nearest,
    vertical: ScrollIntoViewAlignment::Start,
    center_if_fully_hidden: false,
    fragment_navigation: true,
};

#[derive(Clone, Copy)]
struct AxisRange {
    start: f64,
    end: f64,
}

impl AxisRange {
    fn extent(self) -> f64 {
        self.end - self.start
    }

    fn or_one_pixel(self) -> Self {
        if self.extent() > 0.0 {
            return self;
        }

        Self {
            end: self.start + EMPTY_TARGET_EXTENT,
            ..self
        }
    }

    fn expanded(self, before: f64, after: f64) -> Self {
        Self {
            start: self.start - before,
            end: self.end + after,
        }
    }

    /// Negative when the ranges do not touch.
    fn overlap(self, other: Self) -> f64 {
        self.end.min(other.end) - self.start.max(other.start)
    }

    /// Whether one of the ranges lies completely inside the other.
    fn nests_with(self, other: Self) -> bool {
        let overlap = self.overlap(other);
        overlap == self.extent() || overlap == other.extent()
    }
}

/// One axis of a scroller and of the target inside its content.
struct AxisScroll {
    target: AxisRange,
    target_with_margin: AxisRange,
    /// The scrollport without its `scroll-padding`.
    snapport: AxisRange,
    current_scroll: f64,
}

impl AxisScroll {
    fn new(
        target: AxisRange,
        margin: (f64, f64),
        current_scroll: f64,
        scrollport_extent: f64,
        padding: (f64, f64),
    ) -> Self {
        let target = target.or_one_pixel();
        let snapport_start = current_scroll + padding.0;
        let snapport_extent = scrollport_extent - padding.0 - padding.1;

        Self {
            target,
            target_with_margin: target.expanded(margin.0, margin.1),
            snapport: AxisRange {
                start: snapport_start,
                end: snapport_start + snapport_extent.max(MINIMUM_SNAPPORT_EXTENT),
            },
            current_scroll,
        }
    }

    fn position(&self, alignment: ScrollIntoViewAlignment, center_if_fully_hidden: bool) -> f64 {
        match alignment {
            ScrollIntoViewAlignment::Start => self.start_position(),
            ScrollIntoViewAlignment::Center => self.center_position(),
            ScrollIntoViewAlignment::End => self.end_position(),
            ScrollIntoViewAlignment::Nearest => self.position_if_needed(center_if_fully_hidden),
        }
    }

    /// The margin counts for a target that is already visible, but not for one
    /// that is visible in part.
    fn position_if_needed(&self, center_if_fully_hidden: bool) -> f64 {
        if self.snapport.nests_with(self.target_with_margin) {
            return self.current_scroll;
        }

        let is_fully_hidden = self.snapport.overlap(self.target) <= 0.0;
        if is_fully_hidden && center_if_fully_hidden {
            return self.center_position();
        }

        self.closest_edge_position()
    }

    fn closest_edge_position(&self) -> f64 {
        let target = self.target_with_margin;
        let is_smaller = target.extent() < self.snapport.extent();
        let is_larger = target.extent() > self.snapport.extent();
        let is_end_closest = (target.end > self.snapport.end && is_smaller)
            || (target.end < self.snapport.end && is_larger);

        if is_end_closest {
            self.end_position()
        } else {
            self.start_position()
        }
    }

    fn start_position(&self) -> f64 {
        self.current_scroll + self.target_with_margin.start - self.snapport.start
    }

    fn center_position(&self) -> f64 {
        (self.start_position() + self.end_position()) / 2.0
    }

    fn end_position(&self) -> f64 {
        self.current_scroll + self.target_with_margin.end - self.snapport.end
    }
}

pub(crate) fn scroll_node_into_view_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    relative_rect: Option<DomScrollIntoViewRect>,
) -> Result<Option<bool>, moli_layout::LayoutError> {
    scroll_node_into_view_with_params(
        scope,
        runtime_ptr,
        handle,
        relative_rect,
        ScrollIntoViewParams {
            horizontal: ScrollIntoViewAlignment::Nearest,
            vertical: ScrollIntoViewAlignment::Nearest,
            center_if_fully_hidden: true,
            fragment_navigation: false,
        },
    )
}

pub(super) fn scroll_node_into_view(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    relative_rect: Option<DomScrollIntoViewRect>,
    horizontal: ScrollIntoViewAlignment,
    vertical: ScrollIntoViewAlignment,
) -> Result<Option<bool>, moli_layout::LayoutError> {
    scroll_node_into_view_with_params(
        scope,
        runtime_ptr,
        handle,
        relative_rect,
        ScrollIntoViewParams {
            horizontal,
            vertical,
            center_if_fully_hidden: false,
            fragment_navigation: false,
        },
    )
}

fn scroll_node_into_view_with_params(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    relative_rect: Option<DomScrollIntoViewRect>,
    params: ScrollIntoViewParams,
) -> Result<Option<bool>, moli_layout::LayoutError> {
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) = resolve_scroll_target(runtime, handle) else {
        return Ok(None);
    };
    let Some(mut geometry) = read_scroll_into_view_geometry(runtime, target)? else {
        return Ok(None);
    };
    if let Some(relative) = relative_rect {
        let Some(bounds) = quads_bounding_rect(&geometry.target_rects) else {
            return Ok(None);
        };
        geometry.target_rects =
            vec![
                moli_layout::LayoutTransform2D::IDENTITY.map_rect(moli_layout::LayoutRect::new(
                    bounds.x + relative.x() as f32,
                    bounds.y + relative.y() as f32,
                    relative.width().max(0.0) as f32,
                    relative.height().max(0.0) as f32,
                )),
            ];
    }
    if geometry.target_rects.is_empty() {
        return Ok(None);
    }
    let margin = scroll_margin(runtime, target);
    perform_bubbling_scroll_into_view(scope, runtime_ptr, target, geometry, margin, params, 0)
        .map(Some)
}

#[cfg(feature = "devtools")]
pub(crate) fn scroll_node_into_view_at_center(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Result<Option<bool>, moli_layout::LayoutError> {
    scroll_node_into_view(
        scope,
        runtime_ptr,
        handle,
        None,
        ScrollIntoViewAlignment::Center,
        ScrollIntoViewAlignment::Center,
    )
}

/// The top of a document has no target element. Its viewport origin still
/// needs to be exposed in same-origin ancestor scrollports.
pub(crate) fn scroll_document_to_start(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) -> Result<(), moli_layout::LayoutError> {
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(endpoint) = runtime.window_endpoint_for_document(document) {
        runtime.scroll_window_endpoint_to(scope, endpoint, 0.0, 0.0);
    }
    if document == runtime.document_handle() {
        return Ok(());
    }
    let origin = moli_layout::LayoutTransform2D::IDENTITY
        .map_rect(moli_layout::LayoutRect::new(0.0, 0.0, 1.0, 1.0));
    // The viewport was scrolled above. Only ancestor scrollports remain.
    let geometry = moli_layout::LayoutScrollIntoViewGeometry {
        target_rects: vec![origin],
        scroll_containers: Vec::new(),
    };
    perform_bubbling_scroll_into_view(
        scope,
        runtime_ptr,
        document,
        geometry,
        ScrollInsets::default(),
        FRAGMENT_SCROLL,
        0,
    )?;
    Ok(())
}

pub(crate) fn scroll_node_into_view_at_start(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Result<Option<bool>, moli_layout::LayoutError> {
    scroll_node_into_view_with_params(scope, runtime_ptr, handle, None, FRAGMENT_SCROLL)
}

/// Blink's `PerformBubblingScrollIntoView` follows the same shape: scroll the
/// local containers, convert the resulting target geometry into the parent
/// frame, then continue with the frame owner. The margin of the first target
/// and the alignment apply to every scroller on the way.
fn perform_bubbling_scroll_into_view(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    mut geometry: moli_layout::LayoutScrollIntoViewGeometry<DomHandle>,
    margin: ScrollInsets,
    params: ScrollIntoViewParams,
    frame_depth: usize,
) -> Result<bool, moli_layout::LayoutError> {
    let target_document = unsafe { &*runtime_ptr }
        .dom_host()
        .owner_document_handle(target);
    let mut changed = false;
    for container in geometry.scroll_containers {
        let metrics = &container.metrics;
        let Some(target_bounds) = target_bounds_in_scroll_content(&geometry.target_rects, metrics)
        else {
            continue;
        };
        let runtime = unsafe { &*runtime_ptr };
        let is_document_scroller = is_document_scroller(runtime, container.source);
        // The size of the viewport includes the zoom of the root element.
        let zoom = if is_document_scroller {
            1.0
        } else {
            effective_zoom(runtime, container.source)
        };
        let padding = scroll_padding(runtime, container.source, metrics.scrollport_size, zoom);
        let margin = margin.without_zoom(zoom);

        let desired_x = AxisScroll::new(
            AxisRange {
                start: f64::from(target_bounds.x),
                end: f64::from(target_bounds.right()),
            },
            (margin.left, margin.right),
            f64::from(metrics.scroll_offset.x),
            f64::from(metrics.scrollport_size.width),
            (padding.left, padding.right),
        )
        .position(params.horizontal, params.center_if_fully_hidden);
        let desired_y = AxisScroll::new(
            AxisRange {
                start: f64::from(target_bounds.y),
                end: f64::from(target_bounds.bottom()),
            },
            (margin.top, margin.bottom),
            f64::from(metrics.scroll_offset.y),
            f64::from(metrics.scrollport_size.height),
            (padding.top, padding.bottom),
        )
        .position(params.vertical, params.center_if_fully_hidden);
        let target_x = reachable_scroll_position(
            desired_x,
            f64::from(metrics.scroll_offset.x),
            f64::from(metrics.minimum_scroll_offset.x),
            f64::from(metrics.maximum_scroll_offset.x),
        );
        let target_y = reachable_scroll_position(
            desired_y,
            f64::from(metrics.scroll_offset.y),
            f64::from(metrics.minimum_scroll_offset.y),
            f64::from(metrics.maximum_scroll_offset.y),
        );
        if let Some(seen) =
            target_seen_through_scrollport(target_bounds, (target_x, target_y), metrics)
        {
            geometry.target_rects = seen;
        }

        let keeps_position = target_x == f64::from(metrics.scroll_offset.x)
            && target_y == f64::from(metrics.scroll_offset.y);
        if keeps_position {
            continue;
        }

        if is_document_scroller {
            changed |= apply_observable_window_scroll(
                scope,
                runtime_ptr,
                container.source,
                target_x,
                target_y,
                f64::from(metrics.scroll_offset.x),
                f64::from(metrics.scroll_offset.y),
            );
        } else {
            set_node_scroll_position(
                scope,
                runtime_ptr,
                container.source,
                target_x,
                target_y,
                true,
            );
            changed = true;
        }
    }
    if frame_depth >= CHILD_FRAME_DEPTH_LIMIT {
        return Ok(changed);
    }
    let Some(document) = target_document else {
        return Ok(changed);
    };
    let runtime = unsafe { &*runtime_ptr };
    if document == runtime.document_handle() {
        return Ok(changed);
    }
    let Some(frame) = runtime.child_browsing_context_host_for_document_handle(document) else {
        return Ok(changed);
    };
    if params.fragment_navigation && !parent_shares_origin(runtime, frame) {
        return Ok(changed);
    }
    let Some(frame_content) = read_box_model(runtime, frame)?.map(|model| model.content) else {
        return Ok(changed);
    };
    let frame_viewport = runtime.layout_viewport_for_document(document);
    let Some(parent_target_rects) = project_quads(
        &geometry.target_rects,
        LayoutSize::new(
            frame_viewport.css_width as f32,
            frame_viewport.css_height as f32,
        ),
        frame_content,
    ) else {
        return Ok(changed);
    };
    let Some(mut parent_geometry) = read_scroll_into_view_geometry(runtime, frame)? else {
        return Ok(changed);
    };
    parent_geometry.target_rects = parent_target_rects;
    changed |= perform_bubbling_scroll_into_view(
        scope,
        runtime_ptr,
        frame,
        parent_geometry,
        margin,
        params,
        frame_depth + 1,
    )?;
    Ok(changed)
}

fn parent_shares_origin(runtime: &PageScriptHost, frame: DomHandle) -> bool {
    let parent = runtime
        .dom_host()
        .owner_document_handle(frame)
        .and_then(|document| runtime.child_browsing_context_host_for_document_handle(document));

    runtime.child_browsing_context_child_is_same_origin(parent, frame)
}

fn is_document_scroller(runtime: &PageScriptHost, container: DomHandle) -> bool {
    let host = runtime.dom_host();
    let root = host
        .owner_document_handle(container)
        .and_then(|document| host.dom().document_element_handle_for_document(document));

    root == Some(container)
}

/// Blink scrolls to whole pixels. A scroller that already shows the target
/// keeps its position.
fn reachable_scroll_position(desired: f64, current: f64, minimum: f64, maximum: f64) -> f64 {
    if desired == current {
        return current;
    }

    desired.round().clamp(minimum, maximum)
}

/// What the next scroller has to show: the part of the target inside of this
/// scrollport, or the whole target if no part of it is inside. The target is in
/// the coordinates of the scrolled content.
fn target_seen_through_scrollport(
    target: LayoutRect,
    (scroll_x, scroll_y): (f64, f64),
    metrics: &moli_layout::LayoutElementMetrics<DomHandle>,
) -> Option<Vec<moli_layout::LayoutQuad>> {
    let size = metrics.scrollport_size;
    let target = LayoutRect::new(
        target.x - scroll_x as f32,
        target.y - scroll_y as f32,
        target.width,
        target.height,
    );

    let left = target.x.max(0.0);
    let top = target.y.max(0.0);
    let right = target.right().min(size.width);
    let bottom = target.bottom().min(size.height);
    let seen = if left < right && top < bottom {
        LayoutRect::new(left, top, right - left, bottom - top)
    } else {
        target
    };

    let seen = moli_layout::LayoutTransform2D::IDENTITY.map_rect(seen);
    project_quads(&[seen], size, metrics.scrollport)
}

/// Maps quads out of a box of `size` into the coordinates in which that box is
/// `destination`. A scrollport and the content box of a frame both hand the
/// target on in this way, as Blink's cross-frame scroll bubbling does.
fn project_quads(
    quads: &[moli_layout::LayoutQuad],
    size: LayoutSize,
    destination: moli_layout::LayoutQuad,
) -> Option<Vec<moli_layout::LayoutQuad>> {
    let LayoutSize { width, height } = size;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let [origin, x_corner, _, y_corner] = destination.points;
    let x_basis = moli_layout::LayoutPoint::new(x_corner.x - origin.x, x_corner.y - origin.y);
    let y_basis = moli_layout::LayoutPoint::new(y_corner.x - origin.x, y_corner.y - origin.y);
    Some(
        quads
            .iter()
            .map(|quad| moli_layout::LayoutQuad {
                points: quad.points.map(|point| {
                    let u = point.x / width;
                    let v = point.y / height;
                    moli_layout::LayoutPoint::new(
                        origin.x + x_basis.x * u + y_basis.x * v,
                        origin.y + x_basis.y * u + y_basis.y * v,
                    )
                }),
            })
            .collect(),
    )
}

fn quads_bounding_rect(quads: &[moli_layout::LayoutQuad]) -> Option<moli_layout::LayoutRect> {
    quads
        .iter()
        .map(|quad| quad.bounding_rect())
        .reduce(moli_layout::LayoutRect::union)
}

fn target_bounds_in_scroll_content(
    target_quads: &[moli_layout::LayoutQuad],
    metrics: &moli_layout::LayoutElementMetrics<DomHandle>,
) -> Option<moli_layout::LayoutRect> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for point in target_quads.iter().flat_map(|quad| quad.points) {
        let local =
            map_viewport_point_to_scrollport(point, metrics.scrollport, metrics.scrollport_size)?;
        let x = local.0 + f64::from(metrics.scroll_offset.x);
        let y = local.1 + f64::from(metrics.scroll_offset.y);
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    [min_x, min_y, max_x, max_y]
        .into_iter()
        .all(f64::is_finite)
        .then(|| {
            moli_layout::LayoutRect::new(
                min_x as f32,
                min_y as f32,
                (max_x - min_x).max(0.0) as f32,
                (max_y - min_y).max(0.0) as f32,
            )
        })
}

fn map_viewport_point_to_scrollport(
    point: moli_layout::LayoutPoint,
    scrollport: moli_layout::LayoutQuad,
    size: moli_layout::LayoutSize,
) -> Option<(f64, f64)> {
    let [origin, x_corner, _, y_corner] = scrollport.points;
    let x_basis = (
        f64::from(x_corner.x - origin.x),
        f64::from(x_corner.y - origin.y),
    );
    let y_basis = (
        f64::from(y_corner.x - origin.x),
        f64::from(y_corner.y - origin.y),
    );
    let relative = (f64::from(point.x - origin.x), f64::from(point.y - origin.y));
    let determinant = x_basis.0 * y_basis.1 - x_basis.1 * y_basis.0;
    if !determinant.is_finite() || determinant.abs() <= f64::EPSILON {
        return None;
    }
    let u = (relative.0 * y_basis.1 - relative.1 * y_basis.0) / determinant;
    let v = (x_basis.0 * relative.1 - x_basis.1 * relative.0) / determinant;
    Some((u * f64::from(size.width), v * f64::from(size.height)))
}

#[cfg(test)]
mod tests {
    use super::{AxisRange, AxisScroll, ScrollIntoViewAlignment, project_quads};

    const VIEWPORT: f64 = 100.0;
    const NONE: (f64, f64) = (0.0, 0.0);

    fn axis(
        (start, end): (f64, f64),
        current_scroll: f64,
        margin: (f64, f64),
        padding: (f64, f64),
    ) -> AxisScroll {
        AxisScroll::new(
            AxisRange { start, end },
            margin,
            current_scroll,
            VIEWPORT,
            padding,
        )
    }

    #[test]
    fn center_if_needed_returns_the_unclamped_chromium_alignment_position() {
        let position = |target, current_scroll| {
            axis(target, current_scroll, NONE, NONE)
                .position(ScrollIntoViewAlignment::Nearest, true)
        };

        assert_eq!(position((20.0, 40.0), 0.0), 0.0);
        assert_eq!(
            position((-20.0, 120.0), 0.0),
            0.0,
            "a target containing the viewport stays put"
        );
        assert_eq!(position((-10.0, 20.0), 0.0), -10.0);
        assert_eq!(position((90.0, 120.0), 0.0), 20.0);
        assert_eq!(position((200.0, 220.0), 0.0), 160.0);
        assert_eq!(position((0.0, 20.0), 200.0), -40.0);
    }

    #[test]
    fn nearest_goes_to_the_closest_edge_of_a_hidden_target() {
        let position = |target, current_scroll| {
            axis(target, current_scroll, NONE, NONE)
                .position(ScrollIntoViewAlignment::Nearest, false)
        };

        assert_eq!(position((200.0, 220.0), 0.0), 120.0);
        assert_eq!(position((0.0, 20.0), 200.0), 0.0);
        assert_eq!(
            position((200.0, 350.0), 0.0),
            200.0,
            "a larger target below is met at its start"
        );
        assert_eq!(
            position((0.0, 150.0), 200.0),
            50.0,
            "a larger target above is met at its end"
        );
    }

    #[test]
    fn margin_and_padding_move_every_alignment() {
        let position = |alignment| {
            axis((300.0, 320.0), 0.0, (10.0, 4.0), (30.0, 6.0)).position(alignment, false)
        };

        assert_eq!(position(ScrollIntoViewAlignment::Start), 260.0);
        assert_eq!(position(ScrollIntoViewAlignment::End), 230.0);
        assert_eq!(position(ScrollIntoViewAlignment::Center), 245.0);
        assert_eq!(position(ScrollIntoViewAlignment::Nearest), 230.0);
    }

    #[test]
    fn a_target_below_the_scroll_padding_counts_as_hidden() {
        let position = |target, margin| {
            axis(target, 100.0, margin, (30.0, 0.0))
                .position(ScrollIntoViewAlignment::Nearest, true)
        };

        assert_eq!(position((140.0, 160.0), NONE), 100.0);
        assert_eq!(
            position((140.0, 160.0), (20.0, 0.0)),
            90.0,
            "the margin has to be visible as well"
        );
        assert_eq!(position((105.0, 125.0), NONE), 50.0);
    }

    #[test]
    fn padding_larger_than_the_scrollport_leaves_a_position() {
        let position = axis((300.0, 320.0), 0.0, NONE, (80.0, 80.0))
            .position(ScrollIntoViewAlignment::Start, false);

        assert_eq!(position, 220.0);
    }

    #[test]
    fn child_viewport_rect_maps_through_the_parent_content_quad() {
        let child_quad = moli_layout::LayoutTransform2D::IDENTITY
            .map_rect(moli_layout::LayoutRect::new(50.0, 25.0, 100.0, 50.0));
        let parent_content = moli_layout::LayoutQuad {
            points: [
                moli_layout::LayoutPoint::new(10.0, 20.0),
                moli_layout::LayoutPoint::new(110.0, 40.0),
                moli_layout::LayoutPoint::new(90.0, 100.0),
                moli_layout::LayoutPoint::new(-10.0, 80.0),
            ],
        };

        let mapped = project_quads(
            &[child_quad],
            moli_layout::LayoutSize::new(200.0, 100.0),
            parent_content,
        )
        .expect("non-empty child viewport should map");

        assert_eq!(
            mapped[0].points,
            [
                moli_layout::LayoutPoint::new(30.0, 40.0),
                moli_layout::LayoutPoint::new(80.0, 50.0),
                moli_layout::LayoutPoint::new(70.0, 80.0),
                moli_layout::LayoutPoint::new(20.0, 70.0),
            ]
        );
    }

    #[test]
    fn empty_child_viewport_cannot_produce_parent_geometry() {
        let child_quad = moli_layout::LayoutTransform2D::IDENTITY
            .map_rect(moli_layout::LayoutRect::new(0.0, 0.0, 10.0, 10.0));
        let parent_content = moli_layout::LayoutTransform2D::IDENTITY
            .map_rect(moli_layout::LayoutRect::new(0.0, 0.0, 10.0, 10.0));

        assert!(
            project_quads(
                &[child_quad],
                moli_layout::LayoutSize::new(0.0, 100.0),
                parent_content,
            )
            .is_none()
        );
    }
}
