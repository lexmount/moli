use super::*;
use style::logical_geometry::PhysicalAxis;

pub(super) fn resolve_moli_computed_style_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    serialized: String,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let value = serialized.as_str();
    if matches!(property, "transform" | "-webkit-transform")
        && let Some(transform) = computed_transform_matrix_value(value)
    {
        return transform;
    }
    if property == "animation-duration" {
        return resolve_computed_animation_duration(runtime, handle, value);
    }
    if property == "zoom"
        && let Some(zoom) =
            resolve_computed_zoom_with_resolution(runtime, handle, value, resolution)
    {
        return zoom;
    }
    if property == "font-family" {
        return normalize_cssom_font_family_value(value).unwrap_or(serialized);
    }
    if context.boxless_document
        && (matches!(
            property,
            "width"
                | "height"
                | "inline-size"
                | "block-size"
                | "left"
                | "right"
                | "top"
                | "bottom"
                | "grid-template-columns"
                | "grid-template-rows"
        ) || ["margin-", "padding-", "inset-"]
            .iter()
            .any(|prefix| property.starts_with(prefix)))
    {
        return serialized;
    }
    if matches!(property, "grid-template-columns" | "grid-template-rows")
        && let Some(tracks) = resolved_grid_template_tracks(runtime, handle, property)
    {
        return tracks;
    }
    if matches!(property, "width" | "height" | "inline-size" | "block-size")
        && let Some(size) = resolution.observation.used_size(handle)
    {
        let value = match property {
            "width" => size.width,
            "height" => size.height,
            "inline-size" => size.inline_size,
            "block-size" => size.block_size,
            _ => unreachable!(),
        };
        return format_non_negative_used_css_px(f64::from(value));
    }
    if property == "width"
        && let Some(width) =
            resolve_computed_width_with_inline_fallback(runtime, handle, value, context, resolution)
    {
        return width;
    }
    if property == "height"
        && let Some(height) = resolve_computed_height_with_inline_fallback(
            runtime, handle, value, context, resolution,
        )
    {
        return height;
    }
    if matches!(property, "margin-left" | "margin-right") {
        // Layout has already resolved these against the sampled containing
        // block. Its canonical width can differ while it is animated.
        if (value == "auto" || value.contains('%'))
            && let Some((left, right)) =
                used_horizontal_margins_from_layout_snapshot(runtime, handle)
        {
            let margin = if property == "margin-left" {
                left
            } else {
                right
            };
            // An over-constrained block can report a negative trailing
            // auto margin even when layout distributed no free space.
            if value != "auto" || margin != 0.0 {
                return format_css_px(f64::from(margin));
            }
        }
        if let Some(margin) = resolve_computed_horizontal_auto_margin(
            runtime, handle, property, value, context, resolution,
        )
        .or_else(|| {
            resolve_computed_horizontal_margin_with_inline_fallback(
                runtime, handle, property, value, context, resolution,
            )
        }) {
            return margin;
        }
    }
    if matches!(property, "left" | "right" | "top" | "bottom")
        && let Some(inset) = resolve_computed_inset(runtime, handle, property, value, resolution)
    {
        return inset;
    }
    if matches!(property, "min-width" | "min-height") && (value.is_empty() || value == "auto") {
        return resolve_computed_auto_min_size(runtime, handle, resolution);
    }
    serialized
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

pub(super) fn computed_axis_position_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    use style::properties::LonghandId;

    let axes = match property {
        "background-position" => [
            LonghandId::BackgroundPositionX,
            LonghandId::BackgroundPositionY,
        ],
        "mask-position" => [LonghandId::MaskPositionX, LonghandId::MaskPositionY],
        _ => return None,
    };
    let [horizontal, vertical] = axes.map(|axis| {
        let property = axis.cssom_name();
        let value = resolution.raw_property(handle, property);
        if value.is_empty() {
            computed_style_default_value(runtime, handle, property)
        } else {
            value
        }
    });
    let horizontal_layers =
        top_level_comma_separated_component_values(&horizontal).unwrap_or_else(|| vec![horizontal]);
    let vertical_layers =
        top_level_comma_separated_component_values(&vertical).unwrap_or_else(|| vec![vertical]);
    if horizontal_layers.len() != vertical_layers.len() {
        return None;
    }
    Some(
        horizontal_layers
            .iter()
            .zip(vertical_layers.iter())
            .map(|(horizontal, vertical)| format!("{} {}", horizontal.trim(), vertical.trim()))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub(super) fn resolve_computed_animation_duration(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
) -> String {
    if !value
        .split(',')
        .any(|component| component.trim().eq_ignore_ascii_case("auto"))
    {
        return value.to_owned();
    }
    let initial_timeline = animation_timeline_is_initial_auto(runtime, handle);
    value
        .split(',')
        .map(|component| {
            let component = component.trim();
            if initial_timeline && component.eq_ignore_ascii_case("auto") {
                "0s"
            } else {
                component
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn resolve_computed_zoom_with_resolution(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Some("1".to_owned());
    }
    let zoom = resolve_css_zoom_numeric(
        value,
        css_numeric_context_with_viewport_and_resolution(
            runtime,
            handle,
            resolution.computation.viewport(),
            resolution,
        ),
    )?;
    if zoom < 0.0 {
        return None;
    }
    if zoom == 0.0 {
        return Some("1".to_owned());
    }
    Some(format_css_number(zoom))
}

fn resolve_css_zoom_numeric(
    value: &str,
    context: moli_css_parse::CssNumericContext,
) -> Option<f64> {
    moli_css_parse::resolve_css_numeric(
        value,
        moli_css_parse::CssNumericKind::LengthPercentage {
            basis: 1.0,
            unitless: moli_css_parse::UnitlessLength::Any,
        },
        context,
    )
    .and_then(moli_css_parse::CssNumericValue::px_length)
    .or_else(|| {
        moli_css_parse::resolve_css_numeric(value, moli_css_parse::CssNumericKind::Number, context)
            .and_then(moli_css_parse::CssNumericValue::number)
    })
}

fn animation_timeline_is_initial_auto(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let Some(entry) = inline_style_entry_for_inline_style(runtime, handle, "animation-timeline")
    else {
        return true;
    };
    let timelines = top_level_comma_separated_component_values(&entry.value)
        .unwrap_or_else(|| vec![entry.value]);
    matches!(
        timelines.as_slice(),
        [timeline] if timeline.trim().eq_ignore_ascii_case("auto")
    )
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
        "width" => value
            .filter(|value| !value.is_empty())
            .map(|value| resolve_computed_pseudo_width(runtime, handle, &value))
            .unwrap_or_else(|| "auto".to_owned()),
        "height" | "min-width" | "min-height" => value
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "auto".to_owned()),
        "text-decoration-thickness" | "text-underline-offset" => value
            .filter(|value| !value.is_empty())
            .and_then(|value| {
                resolve_computed_text_decoration_length(runtime, handle, &property, &value)
            })
            .unwrap_or_else(|| computed_style_default_value(runtime, handle, &property)),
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

fn resolve_computed_text_decoration_length(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
) -> Option<String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto")
        || (property == "text-decoration-thickness" && value.eq_ignore_ascii_case("from-font"))
    {
        return Some(value.to_ascii_lowercase());
    }
    resolve_computed_font_relative_length(runtime, handle, value)
        .or_else(|| parse_css_px(value).map(format_css_px))
}

fn resolve_computed_pseudo_width(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
) -> String {
    if !value.contains('%') {
        return value.to_owned();
    }
    let Some(basis) = computed_pseudo_width_basis(runtime, handle) else {
        return value.to_owned();
    };
    moli_css_parse::resolve_length_percentage(
        value,
        basis,
        moli_css_parse::UnitlessLength::ZeroOnly,
    )
    .map(format_css_px)
    .unwrap_or_else(|| value.to_owned())
}

fn computed_pseudo_width_basis(runtime: &PageScriptHost, handle: DomHandle) -> Option<f64> {
    let width = style_property_value(runtime, handle, StyleMode::Computed, "width");
    if let Some(px) = width.strip_suffix("px")
        && let Some(width) = moli_css_parse::parse_number(px)
    {
        return Some(width);
    }
    let parent = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::parent_node)?;
    runtime.dom_host().node(parent).and_then(Node::as_element)?;
    computed_pseudo_width_basis(runtime, parent)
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

fn resolve_computed_inset(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if let Some(length) = resolve_computed_font_relative_length(runtime, handle, value) {
        return Some(length);
    }
    if let Some(length) =
        resolve_computed_inset_length_percentage(runtime, handle, property, value, resolution)
    {
        return Some(length);
    }
    resolve_computed_auto_inset(runtime, handle, property, value, resolution)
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

fn resolve_computed_font_relative_length(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let (raw_number, font_size) = if let Some(number) = value.strip_suffix("rem") {
        (
            number,
            runtime
                .dom_host()
                .document_element_handle()
                .and_then(|document_element| computed_font_size_px(runtime, document_element))
                .unwrap_or(16.0),
        )
    } else {
        let number = value.strip_suffix("em")?;
        (
            number,
            computed_font_size_px(runtime, handle).unwrap_or(16.0),
        )
    };
    let multiplier = moli_css_parse::parse_number(raw_number)?;
    Some(format_css_px(multiplier * font_size))
}

fn resolve_computed_inset_length_percentage(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let value = value.trim();
    if !value.contains('%') && !value.to_ascii_lowercase().starts_with("calc(") {
        return None;
    }
    let position = computed_position_with_resolution(runtime, handle, resolution);
    let basis = match position.as_str() {
        "relative" | "sticky" | "absolute" | "fixed" => {
            computed_inset_containing_block_size(runtime, handle, &position, property)?
        }
        _ => return None,
    };
    let resolved = moli_css_parse::resolve_length_percentage(
        value,
        basis,
        moli_css_parse::UnitlessLength::ZeroOnly,
    )?;
    Some(format_css_px(resolved))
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

pub(super) fn raw_stylo_computed_style_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> String {
    ComputedStyleRead::new(runtime, handle)
        .raw_primary_property(property)
        .unwrap_or_default()
}

fn computed_inset_containing_block_size(
    runtime: &PageScriptHost,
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
        size -= computed_box_component_px(
            runtime,
            containing_block,
            if vertical {
                "padding-top"
            } else {
                "padding-left"
            },
            "padding",
            if vertical { 0 } else { 3 },
        );
        size -= computed_box_component_px(
            runtime,
            containing_block,
            if vertical {
                "padding-bottom"
            } else {
                "padding-right"
            },
            "padding",
            if vertical { 2 } else { 1 },
        );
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

fn computed_box_component_px(
    runtime: &PageScriptHost,
    handle: DomHandle,
    longhand: &str,
    shorthand: &str,
    shorthand_index: usize,
) -> f64 {
    parse_css_px(&style_property_value(
        runtime,
        handle,
        StyleMode::Computed,
        longhand,
    ))
    .or_else(|| {
        let shorthand = style_property_value(runtime, handle, StyleMode::Computed, shorthand);
        box_shorthand_component(&shorthand, shorthand_index).and_then(|value| parse_css_px(&value))
    })
    .unwrap_or(0.0)
}

fn resolve_computed_auto_inset(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if !value.is_empty() && !value.eq_ignore_ascii_case("auto") {
        return None;
    }
    let position = computed_position_with_resolution(runtime, handle, resolution);
    if !matches!(position.as_str(), "relative" | "absolute" | "fixed") {
        return None;
    }
    if (value.is_empty() || value.eq_ignore_ascii_case("auto"))
        && position == "absolute"
        && property == "left"
        && (computed_inset_containing_block(runtime, handle, &position).is_some_and(|container| {
            style_property_value(runtime, container, StyleMode::Computed, "display") == "grid"
        }) || grid_column_is_positioned(runtime, handle))
    {
        return Some("0px".to_owned());
    }
    let opposite = opposite_inset_property(property)?;
    let opposite_value = resolution.raw_property(handle, opposite);
    if value.is_empty()
        && position != "relative"
        && (opposite_value.is_empty() || opposite_value.eq_ignore_ascii_case("auto"))
    {
        return None;
    }
    if opposite_value.is_empty() || opposite_value.eq_ignore_ascii_case("auto") {
        return Some(resolve_computed_both_auto_inset(
            runtime, handle, property, &position,
        ));
    }
    let opposite = parse_css_px(&opposite_value)
        .or_else(|| {
            resolve_computed_font_relative_length(runtime, handle, &opposite_value)
                .and_then(|value| parse_css_px(&value))
        })
        .or_else(|| {
            resolve_computed_inset_length_percentage(
                runtime,
                handle,
                opposite,
                &opposite_value,
                resolution,
            )
            .and_then(|value| parse_css_px(&value))
        })?;
    if position == "relative" {
        return Some(format_css_px(-opposite));
    }
    let containing_block_size =
        computed_inset_containing_block_size(runtime, handle, &position, property)?;
    let own_size = computed_auto_inset_own_size(runtime, handle, property).unwrap_or(0.0);
    Some(format_css_px(containing_block_size - opposite - own_size))
}

fn grid_column_is_positioned(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    ["grid-column-start", "grid-column-end"]
        .into_iter()
        .map(|property| raw_stylo_computed_style_value(runtime, handle, property))
        .any(|value| !value.is_empty() && value != "auto")
}

fn opposite_inset_property(property: &str) -> Option<&'static str> {
    match property {
        "top" => Some("bottom"),
        "right" => Some("left"),
        "bottom" => Some("top"),
        "left" => Some("right"),
        _ => None,
    }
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

fn computed_auto_inset_own_size(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<f64> {
    let size_property = if matches!(property, "top" | "bottom") {
        "height"
    } else {
        "width"
    };
    let value = style_property_value(runtime, handle, StyleMode::Computed, size_property);
    parse_css_px(&value).or_else(|| {
        resolve_computed_font_relative_length(runtime, handle, &value)
            .and_then(|value| parse_css_px(&value))
    })
}

fn resolve_computed_horizontal_auto_margin(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if !value.eq_ignore_ascii_case("auto") {
        return None;
    }
    let parent_width = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::parent_node)
        .and_then(|parent| resolution.observation.used_size(parent))
        .map(|size| f64::from(size.width))
        .or_else(|| {
            containing_block_dimension(
                runtime,
                handle,
                context,
                resolution,
                PhysicalAxis::Horizontal,
                0,
            )
        })?;
    let own_width = parse_css_px(&resolution.computed_property(runtime, handle, "width"))?;
    let other_property = if property == "margin-left" {
        "margin-right"
    } else {
        "margin-left"
    };
    let other = resolution.raw_property(handle, other_property);
    let other_margin = if other.eq_ignore_ascii_case("auto") {
        None
    } else {
        parse_css_px(&other).or(Some(0.0))
    };
    let available = parent_width - own_width - other_margin.unwrap_or(0.0);
    let resolved = if other_margin.is_none() {
        available / 2.0
    } else {
        available
    };
    Some(format_css_px(resolved))
}

fn resolve_computed_horizontal_margin(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if value.eq_ignore_ascii_case("auto") {
        return None;
    }
    let parent_width = containing_block_dimension(
        runtime,
        handle,
        context,
        resolution,
        PhysicalAxis::Horizontal,
        0,
    )?;
    let resolved = resolve_length_percentage_with_context(
        value,
        parent_width,
        css_numeric_context_with_viewport_and_resolution(
            runtime,
            handle,
            context.viewport(),
            resolution,
        ),
    )?;
    Some(format_css_px(resolved))
}

fn resolve_computed_horizontal_margin_with_inline_fallback(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if computed_length_percentage_value_needs_moli_context(value) {
        inline_style_entry_for_inline_style(runtime, handle, property)
            .and_then(|entry| {
                resolve_computed_horizontal_margin(
                    runtime,
                    handle,
                    &entry.value,
                    context,
                    resolution,
                )
            })
            .or_else(|| {
                resolve_computed_horizontal_margin(runtime, handle, value, context, resolution)
            })
    } else {
        resolve_computed_horizontal_margin(runtime, handle, value, context, resolution).or_else(
            || {
                inline_style_entry_for_inline_style(runtime, handle, property).and_then(|entry| {
                    resolve_computed_horizontal_margin(
                        runtime,
                        handle,
                        &entry.value,
                        context,
                        resolution,
                    )
                })
            },
        )
    }
}

/// CSS pixels for the em and lh bases of the same sampled style.
pub(super) fn computed_font_metrics(
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> Option<(f64, f64)> {
    use style::values::computed::font::LineHeight;
    resolution.with_style(handle, |snapshot| {
        let style = snapshot.computed_values_ref();
        let size = style.clone_font_size().computed_size().px();
        let height = match style.clone_line_height() {
            LineHeight::Normal => size,
            LineHeight::Number(n) => size * n.0,
            LineHeight::Length(px) => px.0.px(),
        };
        let css_px = |px| f64::from(style.effective_zoom.unzoom(px));
        Some((css_px(size), css_px(height)))
    })
}

fn computed_font_size_px(runtime: &PageScriptHost, handle: DomHandle) -> Option<f64> {
    let read = ComputedStyleRead::new(runtime, handle);
    computed_font_metrics(handle, read.resolution_context()).map(|(size, _)| size)
}

fn resolve_computed_width(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if element_has_no_used_box_size(runtime, handle, resolution) {
        return None;
    }
    let viewport = context.viewport();
    let parent_width = containing_block_dimension(
        runtime,
        handle,
        context,
        resolution,
        PhysicalAxis::Horizontal,
        0,
    )?;
    let resolved = resolve_length_percentage_with_context(
        value,
        parent_width,
        css_numeric_context_with_viewport_and_resolution(runtime, handle, viewport, resolution),
    )?;
    Some(format_non_negative_used_css_px(resolved))
}

fn resolve_computed_width_with_inline_fallback(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if computed_length_percentage_value_needs_moli_context(value) {
        inline_style_entry_for_inline_style(runtime, handle, "width")
            .and_then(|entry| {
                resolve_computed_width(runtime, handle, &entry.value, context, resolution)
            })
            .or_else(|| resolve_computed_width(runtime, handle, value, context, resolution))
    } else {
        resolve_computed_width(runtime, handle, value, context, resolution).or_else(|| {
            inline_style_entry_for_inline_style(runtime, handle, "width").and_then(|entry| {
                resolve_computed_width(runtime, handle, &entry.value, context, resolution)
            })
        })
    }
}

fn element_has_no_used_box_size(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> bool {
    matches!(
        resolution
            .computed_property(runtime, handle, "display")
            .as_str(),
        "none" | "contents" | "inline"
    )
}

fn resolve_computed_height(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if element_has_no_used_box_size(runtime, handle, resolution) {
        return None;
    }
    if value.eq_ignore_ascii_case("auto") {
        return None;
    }
    let viewport = context.viewport();
    let parent_height = containing_block_dimension(
        runtime,
        handle,
        context,
        resolution,
        PhysicalAxis::Vertical,
        0,
    )?;
    let resolved = resolve_length_percentage_with_context(
        value,
        parent_height,
        css_numeric_context_with_viewport_and_resolution(runtime, handle, viewport, resolution),
    )?;
    Some(format_non_negative_used_css_px(resolved))
}

fn resolve_computed_height_with_inline_fallback(
    runtime: &PageScriptHost,
    handle: DomHandle,
    value: &str,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    if computed_length_percentage_value_needs_moli_context(value) {
        inline_style_entry_for_inline_style(runtime, handle, "height")
            .and_then(|entry| {
                resolve_computed_height(runtime, handle, &entry.value, context, resolution)
            })
            .or_else(|| resolve_computed_height(runtime, handle, value, context, resolution))
    } else {
        resolve_computed_height(runtime, handle, value, context, resolution).or_else(|| {
            inline_style_entry_for_inline_style(runtime, handle, "height").and_then(|entry| {
                resolve_computed_height(runtime, handle, &entry.value, context, resolution)
            })
        })
    }
}

fn computed_length_percentage_value_needs_moli_context(value: &str) -> bool {
    value.contains('%')
}

fn resolve_length_percentage_with_context(
    value: &str,
    basis: f64,
    context: moli_css_parse::CssNumericContext,
) -> Option<f64> {
    moli_css_parse::resolve_css_numeric(
        value,
        moli_css_parse::CssNumericKind::LengthPercentage {
            basis,
            unitless: moli_css_parse::UnitlessLength::ZeroOnly,
        },
        context,
    )?
    .px_length()
}

fn containing_block_dimension(
    runtime: &PageScriptHost,
    handle: DomHandle,
    context: StyleComputationContext,
    resolution: StyleResolutionContext<'_>,
    axis: PhysicalAxis,
    depth: usize,
) -> Option<f64> {
    use style::values::computed::{CSSPixelLength, length::Size};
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
    let size = resolution.with_style(parent, |snapshot| {
        let style = snapshot.computed_values_ref();
        let dimension = match axis {
            PhysicalAxis::Horizontal => style.clone_width(),
            PhysicalAxis::Vertical => style.clone_height(),
        };
        let Size::LengthPercentage(length) = dimension else {
            return None;
        };
        Some((length.0, style.effective_zoom))
    });
    let Some((length, zoom)) = size else {
        return basis();
    };
    let px = match length.to_length() {
        Some(px) => px,
        None => length.resolve(CSSPixelLength::new(zoom.zoom(basis()? as f32))),
    };
    Some(f64::from(zoom.unzoom(px.px())))
}

// Only used for text at the CSSOM boundary (including authored fallbacks).
fn parse_css_px(value: &str) -> Option<f64> {
    moli_css_parse::parse_px_length(value, moli_css_parse::UnitlessLength::ZeroOnly)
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
