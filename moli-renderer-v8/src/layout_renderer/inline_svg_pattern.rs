use moli_layout::{
    LayoutRect, LayoutSize, LayoutTransform2D,
    svg::{SvgViewport, resolve_svg_length, resolve_svg_transform},
};
use moli_svg::{SvgAttributeState, SvgGeometryBox, SvgLengthUnit, SvgPropertyId, SvgValue};
use style::properties::LonghandId;

use crate::{document_runtime::DomHandle, native_bridge::element::StyleObservation};

use super::inline_svg::clips_svg_overflow;

pub(super) struct PatternLayout {
    pub origin: [f64; 2],
    pub tile_size: LayoutSize,
    pub grid_to_user_space: LayoutTransform2D,
    pub content_to_tile: LayoutTransform2D,
    pub content_viewport: SvgViewport,
}

pub(super) fn svg_pattern_layout(
    reads: &mut StyleObservation<'_>,
    element: DomHandle,
    viewport: SvgViewport,
    bounds: SvgGeometryBox,
) -> Option<PatternLayout> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let pattern = dom.svg_element(element)?;
    let tag = dom
        .element(element)
        .filter(|tag| tag.is_svg_element("pattern"))?;
    if tag.svg_href().is_some() {
        return None;
    }
    let in_bbox = match tag.attribute_ns("", "patternUnits") {
        None | Some("objectBoundingBox") => true,
        Some("userSpaceOnUse") => false,
        Some(_) => return None,
    };
    let bbox = LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y]);
    let grid_viewport = if in_bbox {
        SvgViewport::new(1.0, 1.0)
    } else {
        viewport
    };
    let grid_mapping = if in_bbox {
        bbox
    } else {
        LayoutTransform2D::IDENTITY
    };
    let style = reads.svg_computed_values(element)?;
    if !clips_svg_overflow(&style)
        && (tag.attribute_ns("", "overflow") == Some("visible")
            || [LonghandId::OverflowX, LonghandId::OverflowY]
                .into_iter()
                .any(|property| {
                    runtime.computed_style_overrides_presentation_attribute(&style, property)
                }))
    {
        return None;
    }
    let transform = resolve_svg_transform(&style, grid_viewport, || None)?;
    let viewport_style = runtime.style_viewport();
    let numeric = moli_css_parse::CssNumericContext {
        font_size_px: Some(f64::from(
            style
                .effective_zoom
                .unzoom(style.clone_font_size().computed_size().px()),
        )),
        viewport_width_px: viewport_style.width,
        viewport_height_px: viewport_style.height,
        ..Default::default()
    };
    let length = |property: SvgPropertyId| {
        let basis = grid_viewport.percentage_basis(property.name().local_name);
        match pattern.base_value(property)? {
            SvgAttributeState::Missing => Some(0.0),
            SvgAttributeState::Valid(SvgValue::Length(length)) => {
                if in_bbox
                    && !matches!(
                        length.unit,
                        SvgLengthUnit::Number | SvgLengthUnit::Percentage
                    )
                {
                    return None;
                }
                resolve_svg_length(length.value, length.unit, basis, numeric)
            }
            _ => None,
        }
    };
    let x = length(SvgPropertyId::X)?;
    let y = length(SvgPropertyId::Y)?;
    let width = length(SvgPropertyId::Width)?;
    let height = length(SvgPropertyId::Height)?;
    let size = LayoutSize::new(width as f32, height as f32);
    if size.width <= 0.0
        || size.height <= 0.0
        || ![size.width, size.height].into_iter().all(f32::is_finite)
    {
        return None;
    }

    let (content_viewport, content_to_tile) =
        if let Some(SvgAttributeState::Valid(SvgValue::ViewBox(view_box))) =
            pattern.base_value(SvgPropertyId::ViewBox)
        {
            let ratio = match pattern.base_value(SvgPropertyId::PreserveAspectRatio) {
                Some(SvgAttributeState::Valid(SvgValue::PreserveAspectRatio(value))) => value,
                _ => Default::default(),
            };
            (
                SvgViewport::from_view_box(view_box)?,
                SvgViewport::new(width, height).view_box_transform(view_box, ratio)?,
            )
        } else {
            let in_bbox_content = match tag.attribute_ns("", "patternContentUnits") {
                None | Some("userSpaceOnUse") => false,
                Some("objectBoundingBox") => true,
                Some(_) => return None,
            };
            let (space, mapping) = match (in_bbox, in_bbox_content) {
                (false, false) => (viewport, LayoutTransform2D::IDENTITY),
                (true, true) => (SvgViewport::new(1.0, 1.0), LayoutTransform2D::IDENTITY),
                (false, true) => (
                    SvgViewport::new(1.0, 1.0),
                    LayoutTransform2D::scale(bounds.width, bounds.height),
                ),
                (true, false) => (
                    viewport,
                    LayoutTransform2D::scale(bounds.width, bounds.height).inverse()?,
                ),
            };
            (space, mapping)
        };
    Some(PatternLayout {
        origin: [x, y],
        tile_size: size,
        grid_to_user_space: grid_mapping.concatenate(transform),
        content_to_tile,
        content_viewport,
    })
}

/// Resolve the finite part of an SVG pattern grid that can intersect a shape.
/// Lowering takes place before paint so a tiny tile cannot cause an unbounded
/// expansion in a retained snapshot.
pub(super) fn svg_pattern_range(
    pattern: &PatternLayout,
    bounds: LayoutRect,
) -> Option<([f64; 2], [u32; 2])> {
    const MAX_TILES: u32 = 4096;
    let bounds = pattern
        .grid_to_user_space
        .inverse()?
        .map_rect(bounds)
        .bounding_rect();
    let span = |origin: f64, size: f32, low: f32, high: f32| {
        let size = f64::from(size);
        let first = ((f64::from(low) - origin) / size).floor();
        let past_last = ((f64::from(high) - origin) / size).ceil();
        let count = past_last - first;
        let start = origin + first * size;
        (start.is_finite() && (0.0..=f64::from(MAX_TILES)).contains(&count))
            .then_some((start, count as u32))
    };
    let (x, columns) = span(
        pattern.origin[0],
        pattern.tile_size.width,
        bounds.x,
        bounds.right(),
    )?;
    let (y, rows) = span(
        pattern.origin[1],
        pattern.tile_size.height,
        bounds.y,
        bounds.bottom(),
    )?;
    (columns.checked_mul(rows)? <= MAX_TILES).then_some(([x, y], [columns, rows]))
}
