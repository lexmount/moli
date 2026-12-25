use super::*;
use style::logical_geometry::PhysicalAxis;
use style::values::computed::{
    CSSPixelLength, LengthPercentage,
    length::{Margin, Size},
    position::Inset,
};

pub(super) fn resolve_moli_computed_style_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    serialized: String,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let value = serialized.as_str();
    if property == "font-family" {
        return normalize_cssom_font_family_value(value).unwrap_or(serialized);
    }
    if !context.boxless_document
        && matches!(property, "grid-template-columns" | "grid-template-rows")
        && let Some(tracks) = resolved_grid_template_tracks(runtime, handle, property)
    {
        return tracks;
    }
    if matches!(property, "min-width" | "min-height") && (value.is_empty() || value == "auto") {
        return resolve_computed_auto_min_size(runtime, handle, resolution);
    }
    serialized
}

pub(super) fn resolved_transform(
    runtime: &PageScriptHost,
    handle: DomHandle,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    use crate::native_bridge::element::geometry;
    geometry::resolved_transform_matrix(style, || {
        if runtime.layout_policy().uses_real_layout() {
            return geometry::transform_reference_box(runtime, handle, style);
        }
        // Mock rectangles are synthetic. Prefer actual author dimensions.
        let dimension = |axis| cascaded_dimension(runtime, handle, style, resolution, axis);
        let width = dimension(PhysicalAxis::Horizontal);
        let height = dimension(PhysicalAxis::Vertical);
        let fallback = (width.is_none() || height.is_none())
            .then(|| geometry::transform_reference_box(runtime, handle, style))
            .flatten();
        Some(moli_layout::LayoutSize::new(
            width
                .map(|v| v as f32)
                .or_else(|| fallback.map(|size| size.width))
                .unwrap_or_default(),
            height
                .map(|v| v as f32)
                .or_else(|| fallback.map(|size| size.height))
                .unwrap_or_default(),
        ))
    })
}

impl ComputedStyleRead<'_> {
    /// Source selection can run during layout. Use the computed physical
    /// dimensions and their containing block without requesting a layout flush.
    pub(in crate::native_bridge::element) fn image_auto_source_size(&self) -> Option<f64> {
        use style::values::{computed::length::MaxSize, generics::position::PreferredRatio};
        let style = self.computed_values()?;
        let resolution = self.resolution_context();
        let length = |value: &LengthPercentage, axis| {
            css_length(&style, value, || {
                containing_block_dimension(
                    self.runtime,
                    self.handle,
                    self.context,
                    resolution,
                    axis,
                    0,
                )
            })
        };
        let size = |value: Size, axis| match value {
            Size::LengthPercentage(v) => length(&v.0, axis),
            _ => None,
        };
        let width = size(style.clone_width(), PhysicalAxis::Horizontal).or_else(|| {
            let PreferredRatio::Ratio(ratio) = style.get_position().aspect_ratio.ratio else {
                return None;
            };
            let ratio = f64::from(ratio.0.0) / f64::from(ratio.1.0);
            let height = size(style.clone_height(), PhysicalAxis::Vertical)
                .or_else(|| size(style.clone_min_height(), PhysicalAxis::Vertical))?;
            (ratio.is_finite() && ratio > 0.0).then_some(height * ratio)
        });
        // The default intrinsic width for auto-sized lazy images is 300px.
        let mut width = width.unwrap_or(300.0);
        if let MaxSize::LengthPercentage(max) = style.clone_max_width()
            && let Some(max) = length(&max.0, PhysicalAxis::Horizontal)
        {
            width = width.min(max);
        }
        if let Some(min) = size(style.clone_min_width(), PhysicalAxis::Horizontal) {
            width = width.max(min);
        }
        Some(width)
    }

    /// Read both frame axes from one sample in the parent viewport.
    pub(in crate::native_bridge::element::styles) fn frame_dimensions(
        &self,
    ) -> (Option<f64>, Option<f64>) {
        self.with_style_sample(None, |read, snapshot| {
            let resolution =
                StyleResolutionContext::observed(read.context, read, read.handle, snapshot);
            let dimension = |axis| {
                used_dimension(read.runtime, read.handle, resolution, axis)
                    .or_else(|| {
                        // An inline replaced frame can have a definite CSS size
                        // before it has a layout box, including in detached trees.
                        let style = snapshot?.computed_values_ref();
                        let viewport = read.context.viewport();
                        let (size, basis) = match axis {
                            PhysicalAxis::Horizontal => (style.clone_width(), viewport.width),
                            PhysicalAxis::Vertical => (style.clone_height(), viewport.height),
                        };
                        let Size::LengthPercentage(value) = size else {
                            return None;
                        };
                        css_length(style, &value.0, || basis)
                    })
                    .filter(|value| *value > 0.0 && value.is_finite())
            };
            (
                dimension(PhysicalAxis::Horizontal),
                dimension(PhysicalAxis::Vertical),
            )
        })
    }
}

/// Use layout's sampled box when available. In documents without a layout
/// snapshot, resolve the cascaded lengths against their actual basis.
pub(super) fn resolved_box_property(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    match property {
        "width" | "height" | "inline-size" | "block-size" => {
            // A published box retains its writing axes until layout refreshes.
            // A later style mutation must not remap its logical dimensions.
            let px = if let Some(size) = resolution.observation.used_size(handle) {
                f64::from(match property {
                    "width" => size.width,
                    "height" => size.height,
                    "inline-size" => size.inline_size,
                    "block-size" => size.block_size,
                    _ => unreachable!(),
                })
            } else {
                let axis = match property {
                    "width" => PhysicalAxis::Horizontal,
                    "height" => PhysicalAxis::Vertical,
                    _ if (property == "inline-size") == style.writing_mode.is_horizontal() => {
                        PhysicalAxis::Horizontal
                    }
                    _ => PhysicalAxis::Vertical,
                };
                cascaded_dimension(runtime, handle, style, resolution, axis)?
            };
            Some(format_non_negative_used_css_px(px))
        }
        "margin-left" | "margin-right" => {
            let (left, right) = (style.clone_margin_left(), style.clone_margin_right());
            let (margin, other) = if property == "margin-left" {
                (left, right)
            } else {
                (right, left)
            };
            // An over-constrained auto margin can be negative even when
            // layout distributed no free space.
            if (margin.is_auto()
                || matches!(&margin, Margin::LengthPercentage(v) if v.has_percentage()))
                && let Some((left, right)) =
                    used_horizontal_margins_from_layout_snapshot(runtime, handle)
            {
                let px = if property == "margin-left" {
                    left
                } else {
                    right
                };
                if !margin.is_auto() || px != 0.0 {
                    return Some(format_css_px(f64::from(px)));
                }
            }
            let basis = || {
                containing_block_dimension(
                    runtime,
                    handle,
                    resolution.computation,
                    resolution,
                    PhysicalAxis::Horizontal,
                    0,
                )
            };
            let px = match margin {
                Margin::LengthPercentage(v) => css_length(style, &v, basis)?,
                Margin::Auto => {
                    let parent_width = runtime
                        .dom_host()
                        .node(handle)
                        .and_then(Node::parent_node)
                        .and_then(|parent| resolution.observation.used_size(parent))
                        .map(|size| f64::from(size.width))
                        .or_else(basis)?;
                    let available = parent_width
                        - used_dimension(runtime, handle, resolution, PhysicalAxis::Horizontal)?;
                    match other {
                        Margin::Auto => available / 2.0,
                        Margin::LengthPercentage(v) => {
                            available - css_length(style, &v, || Some(parent_width))?
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            };
            Some(format_css_px(px))
        }
        "left" | "right" | "top" | "bottom" => {
            resolve_computed_inset(runtime, handle, property, style, resolution)
        }
        _ => None,
    }
}

fn css_length(
    style: &ComputedValues,
    length: &LengthPercentage,
    basis: impl FnOnce() -> Option<f64>,
) -> Option<f64> {
    let zoom = style.effective_zoom;
    let px = match length.to_length() {
        Some(px) => px,
        None => length.resolve(CSSPixelLength::new(zoom.zoom(basis()? as f32))),
    };
    Some(f64::from(zoom.unzoom(px.px())))
}

fn used_dimension(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
    axis: PhysicalAxis,
) -> Option<f64> {
    if let Some(size) = resolution.observation.used_size(handle) {
        return Some(f64::from(match axis {
            PhysicalAxis::Horizontal => size.width,
            PhysicalAxis::Vertical => size.height,
        }));
    }
    resolution.with_style(handle, |snapshot| {
        cascaded_dimension(
            runtime,
            handle,
            snapshot.computed_values_ref(),
            resolution,
            axis,
        )
    })
}

fn cascaded_dimension(
    runtime: &PageScriptHost,
    handle: DomHandle,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
    axis: PhysicalAxis,
) -> Option<f64> {
    let display = style.clone_display();
    if display.is_none() || display.is_contents() || display.is_inline_flow() {
        return None;
    }
    let size = match axis {
        PhysicalAxis::Horizontal => style.clone_width(),
        PhysicalAxis::Vertical => style.clone_height(),
    };
    let Size::LengthPercentage(v) = size else {
        return None;
    };
    css_length(style, &v.0, || {
        containing_block_dimension(runtime, handle, resolution.computation, resolution, axis, 0)
    })
}

fn resolved_grid_template_tracks(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<String> {
    if !runtime.layout_policy().uses_real_layout() {
        return None;
    }
    let grid = observable_used_grid_tracks(runtime, handle).ok()??;
    let tracks = match property {
        "grid-template-columns" => &grid.columns,
        "grid-template-rows" => &grid.rows,
        _ => return None,
    };

    serialize_used_grid_track_list(tracks)
}

fn serialize_used_grid_track_list(
    tracks: &moli_layout::LayoutResolvedGridTrackList,
) -> Option<String> {
    if tracks.track_count() != tracks.used_track_sizes.len() {
        return None;
    }
    if tracks.used_track_sizes.is_empty() {
        return Some("none".to_owned());
    }
    if tracks.explicit_line_names.len() != tracks.explicit_track_count.saturating_add(1) {
        return None;
    }
    let mut components = Vec::with_capacity(
        tracks.used_track_sizes.len().saturating_add(
            tracks
                .explicit_line_names
                .iter()
                .filter(|names| !names.is_empty())
                .count(),
        ),
    );
    let mut size_index = 0usize;
    for _ in 0..tracks.negative_implicit_track_count {
        components.push(format_non_negative_used_css_px(f64::from(
            *tracks.used_track_sizes.get(size_index)?,
        )));
        size_index += 1;
    }
    for (track_index, names) in tracks.explicit_line_names.iter().enumerate() {
        if !names.is_empty() {
            let mut serialized = String::from("[");
            for (index, name) in names.iter().enumerate() {
                if index > 0 {
                    serialized.push(' ');
                }
                serialize_identifier(name.as_ref(), &mut serialized)
                    .expect("serializing an identifier into String cannot fail");
            }
            serialized.push(']');
            components.push(serialized);
        }
        if track_index < tracks.explicit_track_count {
            components.push(format_non_negative_used_css_px(f64::from(
                *tracks.used_track_sizes.get(size_index)?,
            )));
            size_index += 1;
        }
    }
    for _ in 0..tracks.positive_implicit_track_count {
        components.push(format_non_negative_used_css_px(f64::from(
            *tracks.used_track_sizes.get(size_index)?,
        )));
        size_index += 1;
    }
    (size_index == tracks.used_track_sizes.len()).then(|| components.join(" "))
}

pub(in crate::native_bridge::element::styles) fn style_property_value_for_pseudo_with_context(
    runtime: &PageScriptHost,
    handle: DomHandle,
    pseudo_element: &str,
    property: &str,
    context: StyleComputationContext,
) -> String {
    if !computed_style_applies(runtime, handle) {
        return String::new();
    }
    let property = canonical_style_property_name(property);
    let value = normalized_stylo_computed_pseudo_style_value(
        runtime,
        handle,
        pseudo_element,
        &property,
        context,
    );
    match property.as_str() {
        "left" | "right" | "top" | "bottom" => value.unwrap_or_default(),
        "background-color" | "accent-color" => {
            value.unwrap_or_else(|| computed_style_default_value(runtime, handle, &property))
        }
        "color" | "caret-color" | "outline-color" => value.unwrap_or_else(|| {
            inherited_computed_style_value(runtime, handle, &property, "rgb(0, 0, 0)")
        }),
        "width" | "height" | "min-width" | "min-height" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "auto".to_owned()),
        "text-decoration-thickness" | "text-underline-offset" => {
            value.unwrap_or_else(|| computed_style_default_value(runtime, handle, &property))
        }
        "position" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "static".to_owned()),
        "display" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| default_pseudo_display(runtime, handle, pseudo_element)),
        // A normal marker generates the list item’s counter or bullet.
        "content" if pseudo_element == "marker" => value.unwrap_or_else(|| "normal".to_owned()),
        "content" => match value.as_deref() {
            Some("normal") | None => "none".to_owned(),
            Some(value) => value.to_owned(),
        },
        _ if color_property_is_resolved_color(&property) => {
            value.unwrap_or_else(|| "rgb(0, 0, 0)".to_owned())
        }
        _ => value.unwrap_or_default(),
    }
}

pub(super) fn resolved_pseudo_width(
    runtime: &PageScriptHost,
    handle: DomHandle,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let Size::LengthPercentage(width) = style.clone_width() else {
        return None;
    };
    css_length(style, &width.0, || {
        let mut current = Some(handle);
        while let Some(element) = current {
            if let Some(width) =
                used_dimension(runtime, element, resolution, PhysicalAxis::Horizontal)
            {
                return Some(width);
            }
            current = flat_tree_element_parent(runtime, element);
        }
        None
    })
    .map(format_css_px)
}

fn default_pseudo_display(
    runtime: &PageScriptHost,
    handle: DomHandle,
    pseudo_element: &str,
) -> String {
    if matches!(pseudo_element, "before" | "after") {
        let parent_display = style_property_value(runtime, handle, StyleMode::Computed, "display");
        if matches!(
            parent_display.as_str(),
            "flex" | "inline-flex" | "grid" | "inline-grid"
        ) {
            return "block".to_owned();
        }
    }
    "inline".to_owned()
}

pub(super) fn border_color_property(property: &str) -> bool {
    matches!(
        property,
        "border-color"
            | "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color"
            | "border-block-start-color"
            | "border-block-end-color"
            | "border-inline-start-color"
            | "border-inline-end-color"
    )
}

pub(super) fn color_property_is_resolved_color(property: &str) -> bool {
    property == "color"
        || property == "accent-color"
        || property == "background-color"
        || property == "caret-color"
        || property == "outline-color"
        || property == "text-decoration-color"
        || property == "text-emphasis-color"
        || property == "-webkit-text-fill-color"
        || property == "-webkit-text-stroke-color"
        || border_color_property(property)
}

fn resolve_computed_auto_min_size(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    if display_none_ancestor(runtime, handle, resolution) {
        return "0px".to_owned();
    }
    let aspect_ratio = resolution.raw_property(handle, "aspect-ratio");
    if !aspect_ratio.is_empty() && aspect_ratio != "auto" {
        return "auto".to_owned();
    }
    if let Some(parent) = flat_tree_element_parent(runtime, handle) {
        let parent_display = resolution.computed_property(runtime, parent, "display");
        if matches!(
            parent_display.as_str(),
            "flex" | "inline-flex" | "grid" | "inline-grid"
        ) {
            return "auto".to_owned();
        }
    }
    "0px".to_owned()
}

fn display_none_ancestor(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> bool {
    let mut current = Some(handle);
    while let Some(candidate) = current {
        if resolution.computed_property(runtime, candidate, "display") == "none" {
            return true;
        }
        current = flat_tree_element_parent(runtime, candidate);
    }
    false
}

fn computed_position(runtime: &PageScriptHost, handle: DomHandle) -> String {
    let read = ComputedStyleRead::new(runtime, handle);
    computed_position_with_resolution(runtime, handle, read.resolution_context())
}

fn computed_position_with_resolution(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let position = resolution.computed_property(runtime, handle, "position");
    if position.is_empty() {
        "static".to_owned()
    } else {
        position
    }
}

fn computed_direction(runtime: &PageScriptHost, handle: DomHandle) -> String {
    let read = ComputedStyleRead::new(runtime, handle);
    computed_direction_with_resolution(runtime, handle, read.resolution_context())
}

pub(super) fn computed_direction_with_resolution(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let direction = resolution.raw_property(handle, "direction");
    if matches!(direction.as_str(), "ltr" | "rtl") {
        return direction;
    }
    html_directionality(runtime.dom_host(), handle)
        .as_str()
        .to_owned()
}

fn computed_inset_containing_block_size(
    runtime: &PageScriptHost,
    resolution: StyleResolutionContext<'_>,
    handle: DomHandle,
    position: &str,
    property: &str,
) -> Option<f64> {
    let containing_block = computed_inset_containing_block(runtime, handle, position)?;
    let rect = computed_style_geometry_rect(runtime, containing_block)?;
    let vertical = matches!(property, "top" | "bottom");
    let mut size = if vertical { rect.height } else { rect.width };
    if position == "absolute"
        && !vertical
        && let Some(inline_width) = inline_text_containing_block_width(runtime, containing_block)
        && inline_width > size
    {
        size = inline_width;
    }
    if matches!(position, "relative" | "sticky") {
        size -= resolution
            .with_style(containing_block, |snapshot| {
                let style = snapshot.computed_values_ref();
                let sides = if vertical {
                    [style.clone_padding_top(), style.clone_padding_bottom()]
                } else {
                    [style.clone_padding_left(), style.clone_padding_right()]
                };
                let basis = || {
                    containing_block_dimension(
                        runtime,
                        containing_block,
                        resolution.computation,
                        resolution,
                        PhysicalAxis::Horizontal,
                        0,
                    )
                };
                Some(
                    sides
                        .iter()
                        .filter_map(|side| css_length(style, &side.0, basis))
                        .sum::<f64>(),
                )
            })
            .unwrap_or_default();
    }
    Some(size)
}

fn inline_text_containing_block_width(
    runtime: &PageScriptHost,
    containing_block: DomHandle,
) -> Option<f64> {
    let display = style_property_value(runtime, containing_block, StyleMode::Computed, "display");
    if display != "inline" {
        return None;
    }
    let text = runtime.dom_host().text_content(containing_block)?;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let font_size = computed_font_size_px(runtime, containing_block).unwrap_or(16.0);
    Some((collapsed.chars().count() as f64 + 1.0) * font_size)
}

fn computed_inset_containing_block(
    runtime: &PageScriptHost,
    handle: DomHandle,
    position: &str,
) -> Option<DomHandle> {
    match position {
        "absolute" => flat_ancestor_chain(runtime, handle)
            .into_iter()
            .find(|ancestor| {
                !matches!(
                    computed_position(runtime, *ancestor).as_str(),
                    "static" | ""
                )
            }),
        "fixed" => flat_ancestor_chain(runtime, handle)
            .into_iter()
            .find(|ancestor| {
                let transform =
                    style_property_value(runtime, *ancestor, StyleMode::Computed, "transform");
                !transform.is_empty() && transform != "none"
            }),
        "sticky" => flat_ancestor_chain(runtime, handle)
            .into_iter()
            .find(|ancestor| {
                let overflow =
                    style_property_value(runtime, *ancestor, StyleMode::Computed, "overflow");
                !matches!(overflow.as_str(), "" | "visible" | "clip")
            })
            .or_else(|| runtime.dom_host().node(handle).and_then(Node::parent_node)),
        _ => runtime.dom_host().node(handle).and_then(Node::parent_node),
    }
}

fn flat_ancestor_chain(runtime: &PageScriptHost, handle: DomHandle) -> Vec<DomHandle> {
    let mut ancestors = Vec::new();
    let mut current = runtime.dom_host().node(handle).and_then(Node::parent_node);
    while let Some(handle) = current {
        ancestors.push(handle);
        current = runtime.dom_host().node(handle).and_then(Node::parent_node);
    }
    ancestors
}

fn resolve_computed_inset(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let (inset, opposite, axis) = match property {
        "left" => (
            style.clone_left(),
            style.clone_right(),
            PhysicalAxis::Horizontal,
        ),
        "right" => (
            style.clone_right(),
            style.clone_left(),
            PhysicalAxis::Horizontal,
        ),
        "top" => (
            style.clone_top(),
            style.clone_bottom(),
            PhysicalAxis::Vertical,
        ),
        "bottom" => (
            style.clone_bottom(),
            style.clone_top(),
            PhysicalAxis::Vertical,
        ),
        _ => return None,
    };
    let position = computed_position_with_resolution(runtime, handle, resolution);
    let basis =
        || computed_inset_containing_block_size(runtime, resolution, handle, &position, property);
    match inset {
        Inset::LengthPercentage(v) => {
            return css_length(style, &v, || {
                if matches!(
                    position.as_str(),
                    "relative" | "sticky" | "absolute" | "fixed"
                ) {
                    basis()
                } else {
                    None
                }
            })
            .map(format_css_px);
        }
        Inset::Auto if matches!(position.as_str(), "relative" | "absolute" | "fixed") => {}
        _ => return None,
    }
    if position == "absolute"
        && property == "left"
        && (!style.clone_grid_column_start().is_auto()
            || !style.clone_grid_column_end().is_auto()
            || computed_inset_containing_block(runtime, handle, &position).is_some_and(
                |container| resolution.computed_property(runtime, container, "display") == "grid",
            ))
    {
        return Some("0px".to_owned());
    }
    let v = match opposite {
        Inset::Auto => {
            return Some(resolve_computed_both_auto_inset(
                runtime, handle, property, &position,
            ));
        }
        Inset::LengthPercentage(v) => v,
        _ => return None,
    };
    if position == "relative" {
        return css_length(style, &v, basis).map(|px| format_css_px(-px));
    }
    let size = basis()?;
    let opposite = css_length(style, &v, || Some(size))?;
    let own_size = used_dimension(runtime, handle, resolution, axis).unwrap_or(0.);
    Some(format_css_px(size - opposite - own_size))
}

fn resolve_computed_both_auto_inset(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    position: &str,
) -> String {
    if position == "relative" {
        return "0px".to_owned();
    }
    let Some(containing_block) = computed_inset_containing_block(runtime, handle, position) else {
        return "0px".to_owned();
    };
    let Some(rect) = computed_style_geometry_rect(runtime, containing_block) else {
        return "0px".to_owned();
    };
    let containing_block_size = if matches!(property, "top" | "bottom") {
        rect.height
    } else {
        rect.width
    };
    let static_offset = static_position_offset(runtime, containing_block, property, position);
    if inset_uses_start_static_position(runtime, containing_block, property) {
        format_css_px(static_offset)
    } else {
        format_css_px(containing_block_size - static_offset)
    }
}

fn static_position_offset(
    runtime: &PageScriptHost,
    containing_block: DomHandle,
    property: &str,
    position: &str,
) -> f64 {
    if let Some(offset) = runtime_static_position_offset(runtime, containing_block, property) {
        return offset;
    }
    match (position, matches!(property, "top" | "bottom")) {
        ("fixed", _) => 0.0,
        (_, true) => 15.0,
        (_, false) => 30.0,
    }
}

fn runtime_static_position_offset(
    runtime: &PageScriptHost,
    containing_block: DomHandle,
    property: &str,
) -> Option<f64> {
    let parent = runtime
        .dom_host()
        .node(containing_block)
        .and_then(Node::parent_node)?;
    let rects = observable_bounding_client_rects(runtime, &[parent, containing_block]).ok()?;
    let [parent_rect, containing_rect] = rects.as_slice() else {
        return None;
    };
    Some(if matches!(property, "top" | "bottom") {
        (containing_rect.top - parent_rect.top).abs()
    } else {
        (containing_rect.left - parent_rect.left).abs()
    })
    .filter(|offset| *offset > 0.0)
}

fn computed_style_geometry_rect(runtime: &PageScriptHost, handle: DomHandle) -> Option<ClientRect> {
    read_bounding_client_rect(runtime, handle).ok()
}

fn inset_uses_start_static_position(
    runtime: &PageScriptHost,
    containing_block: DomHandle,
    property: &str,
) -> bool {
    let writing_mode = style_property_value(
        runtime,
        containing_block,
        StyleMode::Computed,
        "writing-mode",
    );
    let direction = computed_direction(runtime, containing_block);
    let writing_mode = if writing_mode.is_empty() {
        "horizontal-tb"
    } else {
        writing_mode.as_str()
    };
    let direction = if direction == "rtl" { "rtl" } else { "ltr" };
    match (writing_mode, direction, property) {
        ("horizontal-tb", _, "top") => true,
        ("horizontal-tb", _, "bottom") => false,
        ("horizontal-tb", "ltr", "left") => true,
        ("horizontal-tb", "ltr", "right") => false,
        ("horizontal-tb", "rtl", "left") => false,
        ("horizontal-tb", "rtl", "right") => true,
        ("vertical-lr", _, "left") => true,
        ("vertical-lr", _, "right") => false,
        ("vertical-rl", _, "left") => false,
        ("vertical-rl", _, "right") => true,
        ("vertical-lr" | "vertical-rl", "ltr", "top") => true,
        ("vertical-lr" | "vertical-rl", "ltr", "bottom") => false,
        ("vertical-lr" | "vertical-rl", "rtl", "top") => false,
        ("vertical-lr" | "vertical-rl", "rtl", "bottom") => true,
        (_, _, "top" | "left") => true,
        _ => false,
    }
}

fn computed_font_size_px(runtime: &PageScriptHost, handle: DomHandle) -> Option<f64> {
    let read = ComputedStyleRead::new(runtime, handle);
    read.resolution_context().with_style(handle, |snapshot| {
        let style = snapshot.computed_values_ref();
        let size = style.clone_font_size().computed_size().px();
        Some(f64::from(style.effective_zoom.unzoom(size)))
    })
}

fn containing_block_dimension(
    runtime: &PageScriptHost,
    handle: DomHandle,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
    axis: PhysicalAxis,
    depth: usize,
) -> Option<f64> {
    if depth > 32 {
        return None;
    }
    let parent = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::parent_node)?;
    let basis = || {
        if runtime.dom_host().node(parent).is_some_and(|node| {
            node.is_html_element_named("body") || node.is_html_element_named("html")
        }) {
            let default = moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;
            return Some(match axis {
                PhysicalAxis::Horizontal => context.viewport_width().unwrap_or(default.inner_width),
                PhysicalAxis::Vertical => context.viewport().height.unwrap_or(default.inner_height),
            });
        }
        containing_block_dimension(runtime, parent, context, resolution, axis, depth + 1)
    };
    resolution.with_style(parent, |snapshot| {
        let style = snapshot.computed_values_ref();
        let dimension = match axis {
            PhysicalAxis::Horizontal => style.clone_width(),
            PhysicalAxis::Vertical => style.clone_height(),
        };
        let Size::LengthPercentage(length) = dimension else {
            return basis();
        };
        css_length(style, &length.0, basis)
    })
}

pub(super) fn format_css_px(value: f64) -> String {
    format!("{}px", moli_css_parse::format_css_numeric_literal(value))
}

fn format_non_negative_used_css_px(value: f64) -> String {
    if value.is_nan() || value.is_sign_negative() {
        return "0px".to_owned();
    }
    if value == f64::INFINITY {
        return format!("{}px", i64::MAX);
    }
    format_css_px(value)
}
