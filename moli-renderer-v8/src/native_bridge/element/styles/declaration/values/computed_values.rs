use super::*;
use style::computed_values::position::T as Position;
use style::logical_geometry::PhysicalAxis;
use style::values::computed::{
    CSSPixelLength, LengthPercentage,
    length::{Margin, Size},
    position::Inset,
};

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
        let dimension = |axis| cascaded_dimension(handle, style, resolution, axis);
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
    /// Resolve sizes=auto without letting the selected image's own intrinsic
    /// width feed back into candidate selection.
    pub(in crate::native_bridge) fn image_auto_source_size(
        &self,
        published: Option<f64>,
    ) -> Option<f64> {
        use style::values::{computed::length::MaxSize, generics::position::PreferredRatio};
        let style = self.computed_values()?;
        let resolution = self.resolution_context();
        if let Some(width) = published {
            // Definite widths and flex/grid items use the published content
            // box. An intrinsically sized lazy image uses the UA fallback.
            if !matches!(style.clone_width(), Size::Auto)
                || flat_tree_element_parent(resolution.observation.runtime, self.handle)
                    .and_then(|parent| resolution.sampled_values(parent))
                    .is_some_and(|parent| parent.clone_display().is_item_container())
            {
                return Some(width);
            }
        }
        let length = |value: &LengthPercentage, axis| {
            css_length(&style, value, || {
                containing_block_dimension(self.handle, resolution, axis, 0)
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
            let resolution = read.resolution_with_sample(snapshot);
            let dimension = |axis| {
                used_dimension(read.handle, resolution, axis)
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
    property: &str,
    id: &PropertyId,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let read = resolution.observation;
    let (runtime, handle) = (read.runtime, read.handle);
    let style = resolution
        .sample
        .map(StyloComputedStyleSnapshot::computed_values_ref);
    // Resolve automatic minimums even in a boxless document. In the
    // absence of a snapshot both axes have their initial value, auto.
    if matches!(property, "min-width" | "min-height") {
        let auto = style.is_none_or(|style| match property {
            "min-width" => style.get_position().min_width.is_auto(),
            _ => style.get_position().min_height.is_auto(),
        });
        return auto.then(|| resolve_computed_auto_min_size(runtime, handle, resolution));
    }
    if resolution.observation.context.boxless_document {
        return None;
    }
    if matches!(property, "grid-template-columns" | "grid-template-rows") {
        return resolved_grid_template_tracks(runtime, handle, property);
    }
    let style = style?;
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
                cascaded_dimension(handle, style, resolution, axis)?
            };
            Some(format_non_negative_used_css_px(px))
        }
        "left" | "right" | "top" | "bottom" => {
            resolve_computed_inset(runtime, handle, property, style, resolution)
        }
        _ if property.starts_with("margin") || property.starts_with("padding") => {
            resolved_box_edges(id, resolution)
        }
        _ => None,
    }
}

/// Resolve only the edges that depend on layout. Physical and logical
/// longhands share the same projection, including within a shorthand.
fn resolved_box_edges(id: &PropertyId, resolution: StyleResolutionContext<'_>) -> Option<String> {
    use std::cell::LazyCell;
    use style::logical_geometry::PhysicalSide::{self, *};
    use style::properties::{LonghandId as L, ShorthandId as S};

    let read = resolution.observation;
    let (runtime, handle) = (read.runtime, read.handle);
    let snapshot = resolution.sample?;
    let style = snapshot.computed_values_ref();
    let property = id.non_custom_id()?.longhand_or_shorthand();
    let padding = LazyCell::new(|| {
        with_layout_snapshot(runtime, handle, |tree| tree.used_padding_for_source(handle))
    });
    let margins = LazyCell::new(|| {
        with_layout_snapshot(runtime, handle, |tree| {
            Some((
                tree.used_horizontal_margins_for_source(handle),
                tree.used_vertical_margins_for_source(handle),
            ))
        })
        .unwrap_or_default()
    });
    let margin = |side: PhysicalSide| {
        let values = style.get_margin();
        let value = values.get_margin(side);
        let horizontal = matches!(side, Left | Right);
        if value.is_auto() || matches!(value, Margin::LengthPercentage(v) if v.has_percentage()) {
            let (x, y) = *margins;
            let px = match side {
                Top => y.map(|(top, _)| top),
                Bottom => y.map(|(_, bottom)| bottom),
                Left => x.map(|(left, _)| left),
                Right => x.map(|(_, right)| right),
            };
            // An over-constrained horizontal auto margin can be negative
            // even when layout distributed no free space.
            if let Some(px) = px
                && px.is_finite()
                && (!horizontal || !value.is_auto() || px != 0.0)
            {
                return Some(format_css_px(f64::from(px)));
            }
            // A missing box has no used values to substitute in Stylo's
            // serialization. Preserve the physical CSSOM fallback below.
            if x.is_none() && y.is_none() && !matches!(property, Ok(L::MarginLeft | L::MarginRight))
            {
                return None;
            }
        }
        if !horizontal {
            return None;
        }
        horizontal_margin_fallback(
            value,
            values.get_margin(side.opposite_side()),
            style,
            resolution,
        )
    };

    let resolve = |id: L| {
        let p = style.get_padding();
        let px = match id.to_physical(style.writing_mode) {
            L::MarginTop => return margin(Top),
            L::MarginRight => return margin(Right),
            L::MarginBottom => return margin(Bottom),
            L::MarginLeft => return margin(Left),
            L::PaddingTop if p.padding_top.0.has_percentage() => (*padding)?.top,
            L::PaddingRight if p.padding_right.0.has_percentage() => (*padding)?.right,
            L::PaddingBottom if p.padding_bottom.0.has_percentage() => (*padding)?.bottom,
            L::PaddingLeft if p.padding_left.0.has_percentage() => (*padding)?.left,
            _ => return None,
        };
        px.is_finite()
            .then(|| format_non_negative_used_css_px(f64::from(px)))
    };
    let shorthand = match property {
        Ok(longhand) => return resolve(longhand),
        Err(
            shorthand @ (S::Margin
            | S::MarginBlock
            | S::MarginInline
            | S::Padding
            | S::PaddingBlock
            | S::PaddingInline),
        ) => shorthand,
        _ => return None,
    };
    let mut values = smallvec::SmallVec::<[String; 4]>::new();
    for longhand in shorthand.longhands() {
        values.push(resolve(longhand).or_else(|| {
            snapshot.resolved_property_value(PropertyId::NonCustom(longhand.into()))
        })?);
    }
    // Collapse equal sides after resolving them: 10% and 20px can be identical.
    let count = match values.as_slice() {
        [_, right, _, left] if right != left => 4,
        [top, _, bottom, _] if top != bottom => 3,
        [a, b, ..] if a != b => 2,
        [_, ..] => 1,
        [] => return None,
    };
    Some(values[..count].join(" "))
}

fn horizontal_margin_fallback(
    margin: &Margin,
    other: &Margin,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let read = resolution.observation;
    let (runtime, handle) = (read.runtime, read.handle);
    let basis = || containing_block_dimension(handle, resolution, PhysicalAxis::Horizontal, 0);
    let px = match margin {
        // Absolute lengths already have a computed value. Let Stylo serialize
        // them consistently with the vertical sides and the shorthand.
        Margin::LengthPercentage(v) if v.has_percentage() => css_length(style, v, basis)?,
        Margin::Auto => {
            let parent_width = runtime
                .dom_host()
                .node(handle)
                .and_then(Node::parent_node)
                .and_then(|parent| resolution.observation.used_size(parent))
                .map(|size| f64::from(size.width))
                .or_else(basis)?;
            let available =
                parent_width - used_dimension(handle, resolution, PhysicalAxis::Horizontal)?;
            match other {
                Margin::Auto => available / 2.0,
                Margin::LengthPercentage(v) => {
                    available - css_length(style, v, || Some(parent_width))?
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(format_css_px(px))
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
    // A percentage can still overflow when resolved against its basis.
    // Clamp the final CSS length after undoing zoom.
    let resolved = CSSPixelLength::new(zoom.unzoom(px.px()));
    Some(f64::from(resolved.finite().px()))
}

fn used_dimension(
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
        cascaded_dimension(handle, snapshot.computed_values_ref(), resolution, axis)
    })
}

fn cascaded_dimension(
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
        containing_block_dimension(handle, resolution, axis, 0)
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
    pseudo_element: &PseudoElement,
    query: &StyleMapProperty,
    context: StyleComputationContext,
) -> String {
    if !computed_style_applies(runtime, handle) {
        return String::new();
    }
    let property = query.name.as_ref();
    let value = normalized_stylo_computed_pseudo_style_value(
        runtime,
        handle,
        pseudo_element,
        query,
        context,
    );
    match property {
        "left" | "right" | "top" | "bottom" => value.unwrap_or_default(),
        "background-color" => value.unwrap_or_else(|| "rgba(0, 0, 0, 0)".to_owned()),
        "color" | "caret-color" | "outline-color" => value.unwrap_or_else(|| {
            inherited_computed_style_value(runtime, handle, property, &query.id, "rgb(0, 0, 0)")
        }),
        "width"
        | "height"
        | "min-width"
        | "min-height"
        | "accent-color"
        | "text-decoration-thickness"
        | "text-underline-offset" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "auto".to_owned()),

        "position" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "static".to_owned()),
        "display" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| default_pseudo_display(runtime, handle, pseudo_element)),
        "content" => value.unwrap_or_else(|| {
            if pseudo_element.is_marker() {
                "normal"
            } else {
                "none"
            }
            .to_owned()
        }),
        _ if color_property_is_resolved_color(property) => {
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
            if let Some(width) = used_dimension(element, resolution, PhysicalAxis::Horizontal) {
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
    pseudo_element: &PseudoElement,
) -> String {
    if pseudo_element.is_before_or_after()
        && ComputedStyleRead::new(runtime, handle)
            .display()
            .is_item_container()
    {
        return "block".to_owned();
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
    use style::values::generics::position::PreferredRatio;
    if resolution.sampled_values(handle).is_some_and(|style| {
        matches!(
            style.get_position().aspect_ratio.ratio,
            PreferredRatio::Ratio(_)
        )
    }) || flat_tree_element_parent(runtime, handle)
        .and_then(|parent| resolution.sampled_values(parent))
        .is_some_and(|style| style.clone_display().is_item_container())
    {
        return "auto".to_owned();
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
        if resolution
            .sampled_values(candidate)
            .is_some_and(|style| style.clone_display().is_none())
        {
            return true;
        }
        current = flat_tree_element_parent(runtime, candidate);
    }
    false
}

pub(super) fn computed_direction_with_resolution(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    if let Some(style) = resolution.sampled_values(handle) {
        return if style.writing_mode.is_bidi_ltr() {
            "ltr"
        } else {
            "rtl"
        }
        .to_owned();
    }
    html_directionality(runtime.dom_host(), handle)
        .as_str()
        .to_owned()
}

fn resolve_computed_inset(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    style: &ComputedValues,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let position = style.clone_position();
    if position.is_absolutely_positioned()
        && let Some(used) =
            with_layout_snapshot(runtime, handle, |tree| tree.used_insets_for_source(handle))
    {
        let value = match property {
            "left" => used.left,
            "right" => used.right,
            "top" => used.top,
            "bottom" => used.bottom,
            _ => return None,
        };
        return Some(format_css_px(f64::from(value)));
    }

    // Percentages require a real basis. Before publication and in mock mode,
    // keep the computed percentage or auto instead of using synthetic geometry.
    let (inset, opposite) = match property {
        "left" => (style.clone_left(), style.clone_right()),
        "right" => (style.clone_right(), style.clone_left()),
        "top" => (style.clone_top(), style.clone_bottom()),
        "bottom" => (style.clone_bottom(), style.clone_top()),
        _ => return None,
    };
    let basis = || {
        if !matches!(position, Position::Relative | Position::Sticky) {
            return None;
        }
        let size = with_layout_snapshot(runtime, handle, |tree| {
            tree.in_flow_inset_basis_for_source(handle)
        })?;
        Some(f64::from(if matches!(property, "left" | "right") {
            size.width
        } else {
            size.height
        }))
    };
    let value = match inset {
        Inset::LengthPercentage(v) => css_length(style, &v, basis)?,
        Inset::Auto
            if position == Position::Relative
                && !style.clone_display().is_contents()
                && !display_none_ancestor(runtime, handle, resolution) =>
        {
            match opposite {
                Inset::Auto => 0.0,
                Inset::LengthPercentage(v) => -css_length(style, &v, basis)?,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(format_css_px(value))
}

fn containing_block_dimension(
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
    axis: PhysicalAxis,
    depth: usize,
) -> Option<f64> {
    let runtime = resolution.observation.runtime;
    let context = resolution.observation.context;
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
        containing_block_dimension(parent, resolution, axis, depth + 1)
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
    // A percentage can overflow when resolved against its basis. Apply the
    // same bounds as absolute lengths after all used-value arithmetic.
    let value = if value.is_finite() {
        value
    } else {
        f64::from(CSSPixelLength::new(value as f32).finite().px())
    };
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
