use super::*;
use style::properties::ShorthandId;

mod background;

pub(in crate::native_bridge::element::styles) fn style_property_value_with_context(
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    property: &str,
    context: StyleComputationContext,
) -> String {
    if mode == StyleMode::Computed {
        let Some(property) = canonical_computed_cssom_query_property_name(property) else {
            return String::new();
        };
        return computed_style_property_value_with_context(runtime, handle, &property, context);
    }
    style_property_value_with_viewport_width(
        runtime,
        handle,
        mode,
        property,
        context.viewport_width(),
    )
}

pub(super) fn computed_style_property_value_with_context(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    context: StyleComputationContext,
) -> String {
    // Both CSSOM entry points have already canonicalized and validated the name.
    ComputedStyleRead::new_with_context(runtime, handle, context)
        .property_in_prepared_scope(property)
}

pub(super) fn computed_style_property_value_after_style_update(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    resolution: StyleResolutionContext<'_>,
) -> String {
    if !computed_style_applies_with_observation(runtime, handle, resolution.observation) {
        return String::new();
    }
    let context = resolution.computation;
    let prepared_style = resolution
        .retained_style
        .filter(|(retained_handle, _)| *retained_handle == handle)
        .map(|(_, style)| style);
    if property == "direction" {
        return computed_direction_with_resolution(runtime, handle, resolution);
    }
    if matches!(property, "transform" | "-webkit-transform")
        && let Some(style) = prepared_style
        && let Some(matrix) =
            crate::native_bridge::element::geometry::resolve_interpolated_transform(
                runtime,
                handle,
                &style.computed_values(),
            )
    {
        return matrix;
    }
    if property == "animation" {
        return computed_animation_shorthand_value(runtime, handle, resolution);
    }
    if property == "animation-range" {
        return computed_animation_range_shorthand_value(runtime, handle, resolution);
    }
    if property == "transition" {
        return computed_transition_shorthand_value(runtime, handle, resolution);
    }
    if property == "flex-flow" {
        let direction = resolution.computed_property(runtime, handle, "flex-direction");
        let wrap = resolution.computed_property(runtime, handle, "flex-wrap");
        return format!("{direction} {wrap}");
    }
    if property == "text-decoration" {
        return computed_text_decoration_shorthand_value(runtime, handle, resolution);
    }
    if property == "text-emphasis" {
        return computed_text_emphasis_shorthand_value(runtime, handle, resolution);
    }
    if property == "font" {
        return computed_shorthand_from_longhands(runtime, handle, resolution, ShorthandId::Font);
    }
    if property == "font-variant" {
        return computed_font_variant_shorthand_value(runtime, handle, resolution);
    }
    if property == "background" {
        return background::computed_shorthand(runtime, handle, resolution);
    }
    if property == "mask" {
        return computed_shorthand_from_longhands(runtime, handle, resolution, ShorthandId::Mask);
    }
    if property == "border" {
        return computed_border_shorthand_value(runtime, handle, resolution);
    }
    if let Some(side) = border_side_shorthand_property(property) {
        return computed_border_side_shorthand_value(runtime, handle, side, resolution);
    }
    if property == "-webkit-text-stroke" {
        return computed_webkit_text_stroke_shorthand_value(runtime, handle, resolution);
    }
    if matches!(property, "text-decoration-fill" | "text-decoration-stroke")
        && !sampled_property_changed(resolution, handle, property, prepared_style)
        && let Some(value) = computed_text_decoration_paint_value(runtime, handle, property)
    {
        return value;
    }
    if matches!(property, "animation-range-start" | "animation-range-end")
        && let Some(value) =
            computed_animation_range_endpoint_value(runtime, handle, property, resolution)
    {
        return value;
    }
    if property == "text-decoration-line"
        && !sampled_property_changed(resolution, handle, property, prepared_style)
        && let Some(value) = computed_inline_text_decoration_line_value(runtime, handle, resolution)
    {
        return value;
    }
    if matches!(property, "background-position" | "mask-position")
        && let Some(value) =
            computed_axis_position_shorthand_value(runtime, handle, property, resolution)
    {
        return value;
    }
    if css_numeric_computed_property_rule(property).is_some()
        && let Some(value) =
            computed_css_numeric_property_value(runtime, handle, property, resolution)
    {
        return value;
    }
    if property == "zoom"
        && !sampled_property_changed(resolution, handle, property, prepared_style)
        && let Some(value) = computed_inline_zoom_value(runtime, handle, resolution)
    {
        return value;
    }

    let raw_value = if let Some(style) = prepared_style {
        style.resolved_property_value(property).map(|value| {
            normalize_stylo_computed_style_value(runtime, handle, property, value, resolution)
        })
    } else {
        None
    }
    .or_else(|| computed_style_property_value_from_moli(runtime, handle, property));
    let value = raw_value
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| computed_style_default_value(runtime, handle, property));
    let value = shadow_tree_inherited_value_for_initial_stylo_value(
        runtime, handle, property, &value, resolution,
    )
    .unwrap_or(value);
    let value = resolution
        .observation
        .and_then(|read| {
            read.resolve_custom_functions(
                handle,
                property,
                &value,
                moli_css_parse::join_css_token_streams,
            )
        })
        .unwrap_or(value);
    resolve_moli_computed_style_value(runtime, handle, property, value, context, resolution)
}

/// Some inline compatibility serializers preserve authored syntax. Apply
/// those only while the observed property still has its canonical value.
fn sampled_property_changed(
    resolution: StyleResolutionContext<'_>,
    handle: DomHandle,
    property: &str,
    sampled: Option<&StyloComputedStyleSnapshot>,
) -> bool {
    let Some(sampled) = sampled else {
        return false;
    };
    let Some(canonical) = resolution
        .observation
        .and_then(|observation| observation.canonical_style_for(handle))
    else {
        return false;
    };
    !ServoArc::ptr_eq(&sampled.computed_values(), &canonical.computed_values())
        && sampled.property_value(property) != canonical.property_value(property)
}

pub(super) fn computed_transform_matrix_value(value: &str) -> Option<String> {
    if value.trim().eq_ignore_ascii_case("none") {
        return None;
    }
    moli_geometry::parse_dom_matrix_value(value)?.css_text()
}

fn computed_style_property_value_from_moli(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<String> {
    match property {
        "bookmark-level" => Some(computed_non_inherited_css_keyword_property_value(
            runtime, handle, property, "none",
        )),
        "bookmark-state" => Some(computed_non_inherited_css_keyword_property_value(
            runtime, handle, property, "open",
        )),
        "color-scheme" => Some(computed_inherited_css_keyword_property_value(
            runtime, handle, property, "normal",
        )),
        "forced-color-adjust" => Some(computed_inherited_css_keyword_property_value(
            runtime, handle, property, "auto",
        )),
        "print-color-adjust" => Some(computed_inherited_css_keyword_property_value(
            runtime, handle, property, "economy",
        )),
        "quotes" => Some(computed_inherited_css_keyword_property_value(
            runtime, handle, property, "auto",
        )),
        "scrollbar-color" => Some(computed_inherited_css_keyword_property_value(
            runtime, handle, property, "auto",
        )),
        "scrollbar-width" => Some(computed_non_inherited_css_keyword_property_value(
            runtime, handle, property, "auto",
        )),
        "link-parameters" => Some(computed_non_inherited_css_keyword_property_value(
            runtime, handle, property, "none",
        )),
        "transition-property" | "transition-behavior" => {
            inline_style_entry_for_inline_style(runtime, handle, property).map(|entry| entry.value)
        }
        _ => None,
    }
}

fn computed_inherited_css_keyword_property_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    initial: &str,
) -> String {
    let Some(value) = inline_style_property_value_for_inline_style(runtime, handle, property)
    else {
        return inherited_computed_style_value(runtime, handle, property, initial);
    };
    match css_wide_keyword(&value).as_deref() {
        Some("inherit") | Some("unset") => {
            inherited_computed_style_value(runtime, handle, property, initial)
        }
        Some(_) => initial.to_owned(),
        None => value,
    }
}

fn computed_non_inherited_css_keyword_property_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    initial: &str,
) -> String {
    let Some(value) = inline_style_property_value_for_inline_style(runtime, handle, property)
    else {
        return initial.to_owned();
    };
    match css_wide_keyword(&value).as_deref() {
        Some("inherit") => inherited_computed_style_value(runtime, handle, property, initial),
        Some(_) => initial.to_owned(),
        None => value,
    }
}

fn computed_text_emphasis_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let style = resolution.computed_property(runtime, handle, "text-emphasis-style");
    let color = resolution.computed_property(runtime, handle, "text-emphasis-color");
    format!("{style} {color}")
}

fn computed_font_variant_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let values = font_variant_longhands()
        .iter()
        .map(|property| resolution.computed_property(runtime, handle, property))
        .collect::<Vec<_>>();
    super::super::properties::serialize_font_variant_longhands(&values).unwrap_or_default()
}

fn computed_shorthand_from_longhands(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
    shorthand: ShorthandId,
) -> String {
    let mut block = moli_css_parse::CssDeclarationBlock::default();
    for longhand in shorthand.longhands() {
        let property = longhand.cssom_name();
        let value = resolution.computed_property(runtime, handle, property);
        if value.is_empty()
            || block.set_property(property, &value, false)
                == moli_css_parse::CssSetResult::ParseError
        {
            return String::new();
        }
    }
    block.property_value(shorthand.name()).unwrap_or_default()
}

fn computed_webkit_text_stroke_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let width = resolution.computed_property(runtime, handle, "-webkit-text-stroke-width");
    let color = resolution.computed_property(runtime, handle, "-webkit-text-stroke-color");
    format!("{width} {color}")
}

fn computed_text_decoration_paint_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<String> {
    let entry = inline_style_entry_for_inline_style(runtime, handle, property)?;
    match css_wide_keyword(&entry.value).as_deref() {
        Some("inherit") => Some(inherited_computed_style_value(
            runtime,
            handle,
            property,
            "match-text",
        )),
        Some(_) => Some("match-text".to_owned()),
        None => Some(entry.value),
    }
}

fn computed_text_decoration_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let line = resolution.computed_property(runtime, handle, "text-decoration-line");
    let thickness = resolution.computed_property(runtime, handle, "text-decoration-thickness");
    let style = resolution.computed_property(runtime, handle, "text-decoration-style");
    let color = resolution.computed_property(runtime, handle, "text-decoration-color");
    let color_is_currentcolor =
        computed_text_decoration_color_is_currentcolor(runtime, handle, resolution);
    serialize_text_decoration_shorthand(&line, &thickness, &style, &color, color_is_currentcolor)
}

fn serialize_text_decoration_shorthand(
    line: &str,
    thickness: &str,
    style: &str,
    color: &str,
    color_is_currentcolor: bool,
) -> String {
    let line = text_decoration_component_or_initial(line, "none");
    let thickness = text_decoration_component_or_initial(thickness, "auto");
    let style = text_decoration_component_or_initial(style, "solid");
    let defaults =
        line == "none" && thickness == "auto" && style == "solid" && color_is_currentcolor;

    let mut values = Vec::new();
    if defaults || line != "none" {
        values.push(line);
    }
    if thickness != "auto" {
        values.push(thickness);
    }
    if style != "solid" {
        values.push(style);
    }
    if !color_is_currentcolor {
        values.push(text_decoration_component_or_initial(color, "currentcolor"));
    }
    values.join(" ")
}

fn computed_text_decoration_color_is_currentcolor(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> bool {
    if sampled_property_changed(
        resolution,
        handle,
        "text-decoration-color",
        resolution
            .retained_style
            .filter(|(target, _)| *target == handle)
            .map(|(_, style)| style),
    ) {
        return text_decoration_value_is_currentcolor(&resolution.raw_property(
            runtime,
            handle,
            "text-decoration-color",
        ));
    }
    inline_style_entry_for_inline_style(runtime, handle, "text-decoration-color")
        .map(|entry| text_decoration_value_is_currentcolor(&entry.value))
        .or_else(|| {
            resolution
                .observation
                .and_then(|observation| observation.canonical_style_for(handle))
                .and_then(|style| style.property_value("text-decoration-color"))
                .map(|value| text_decoration_value_is_currentcolor(&value))
        })
        .unwrap_or(true)
}

fn text_decoration_value_is_currentcolor(value: &str) -> bool {
    text_decoration_component_or_initial(value, "currentcolor").eq_ignore_ascii_case("currentcolor")
}

fn text_decoration_component_or_initial<'a>(value: &'a str, initial: &'static str) -> &'a str {
    let value = value.trim();
    if value.is_empty() || css_wide_keyword(value).is_some() {
        initial
    } else {
        value
    }
}

fn computed_inline_text_decoration_line_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let entry = inline_style_entry_for_inline_style(runtime, handle, "text-decoration-line")?;
    match css_wide_keyword(&entry.value).as_deref() {
        Some("inherit") => Some(
            inherited_style_parent(runtime, handle)
                .map(|parent| resolution.computed_property(runtime, parent, "text-decoration-line"))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "none".to_owned()),
        ),
        Some(_) => Some("none".to_owned()),
        None => Some(entry.value),
    }
}

fn computed_inline_zoom_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let entry = inline_style_entry_for_inline_style(runtime, handle, "zoom")?;
    match css_wide_keyword(&entry.value).as_deref() {
        Some("inherit") => Some(inherited_computed_style_value(runtime, handle, "zoom", "1")),
        Some(_) => Some("1".to_owned()),
        None => resolve_computed_zoom_with_resolution(runtime, handle, &entry.value, resolution),
    }
}

fn computed_animation_range_endpoint_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let entry = inline_style_entry_for_inline_style(runtime, handle, property)?;
    let context = css_numeric_context(runtime, handle, resolution.observation);
    let kind = match property {
        "animation-range-start" => AnimationRangeEndpointKind::Start,
        "animation-range-end" => AnimationRangeEndpointKind::End,
        _ => return None,
    };
    let values = top_level_comma_separated_component_values(&entry.value)
        .unwrap_or_else(|| vec![entry.value]);
    let resolved = values
        .into_iter()
        .map(|value| computed_single_animation_range_endpoint(&value, kind, context))
        .collect::<Option<Vec<_>>>()?;
    (!resolved.is_empty()).then(|| resolved.join(", "))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimationRangeEndpointKind {
    Start,
    End,
}

fn computed_single_animation_range_endpoint(
    value: &str,
    kind: AnimationRangeEndpointKind,
    context: moli_css_parse::CssNumericContext,
) -> Option<String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Some("normal".to_owned());
    }
    let lowered = value.to_ascii_lowercase();
    let (name, offset) = if let Some(name) = animation_range_name_prefix(&lowered) {
        let offset = value[name.len()..].trim();
        (Some(name), offset)
    } else {
        (None, value)
    };
    if offset.is_empty() {
        return name.map(str::to_owned);
    }
    let serialized_offset = computed_animation_range_offset(offset, context)?;
    Some(match name {
        Some(name) if animation_range_offset_is_default_for_endpoint(&serialized_offset, kind) => {
            name.to_owned()
        }
        Some(name) => format!("{name} {serialized_offset}"),
        None => serialized_offset,
    })
}

fn animation_range_offset_is_default_for_endpoint(
    offset: &str,
    kind: AnimationRangeEndpointKind,
) -> bool {
    match kind {
        AnimationRangeEndpointKind::Start => offset == "0%",
        AnimationRangeEndpointKind::End => offset == "100%",
    }
}

fn computed_animation_range_offset(
    value: &str,
    context: moli_css_parse::CssNumericContext,
) -> Option<String> {
    if let Some(percent) = resolve_css_percentage_only(value) {
        return Some(format_css_percent(percent));
    }
    if let Some(px) = resolve_css_length_only(value, context) {
        return Some(format_css_px(px));
    }
    if value.contains('%') {
        return Some(value.to_owned());
    }
    let px = moli_css_parse::resolve_css_numeric(
        value,
        moli_css_parse::CssNumericKind::LengthPercentage {
            basis: 0.0,
            unitless: moli_css_parse::UnitlessLength::ZeroOnly,
        },
        context,
    )?
    .px_length()?;
    Some(format_css_px(px))
}

fn resolve_css_percentage_only(value: &str) -> Option<f64> {
    resolve_css_percentage_only_with_context(
        value,
        moli_css_parse::CssNumericContext::supports_probe(),
    )
}

fn resolve_css_percentage_only_with_context(
    value: &str,
    context: moli_css_parse::CssNumericContext,
) -> Option<f64> {
    let value = value.trim();
    if !value.contains('%') {
        return None;
    }
    let basis_100 = moli_css_parse::resolve_css_numeric(
        value,
        moli_css_parse::CssNumericKind::LengthPercentage {
            basis: 100.0,
            unitless: moli_css_parse::UnitlessLength::ZeroOnly,
        },
        context,
    )?
    .px_length()?;
    let basis_200 = moli_css_parse::resolve_css_numeric(
        value,
        moli_css_parse::CssNumericKind::LengthPercentage {
            basis: 200.0,
            unitless: moli_css_parse::UnitlessLength::ZeroOnly,
        },
        context,
    )?
    .px_length()?;
    ((basis_200 - (basis_100 * 2.0)).abs() < 1e-9).then_some(basis_100)
}

fn resolve_css_length_only(value: &str, context: moli_css_parse::CssNumericContext) -> Option<f64> {
    if value.contains('%') {
        return None;
    }
    moli_css_parse::resolve_css_numeric(
        value,
        moli_css_parse::CssNumericKind::PxLength(moli_css_parse::UnitlessLength::ZeroOnly),
        context,
    )?
    .px_length()
}

fn computed_css_numeric_property_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let rule = css_numeric_computed_property_rule(property)?;
    let entry = inline_style_entry_for_inline_style(runtime, handle, property)?;
    let context = css_numeric_context(runtime, handle, resolution.observation);
    let values = top_level_comma_separated_component_values(&entry.value)
        .unwrap_or_else(|| vec![entry.value]);
    let resolved = values
        .into_iter()
        .map(|value| match rule {
            CssNumericComputedPropertyRule::TimeList { non_negative } => {
                let seconds = moli_css_parse::resolve_css_numeric(
                    &value,
                    moli_css_parse::CssNumericKind::Time,
                    context,
                )?
                .time_seconds()?;
                (!non_negative || seconds >= 0.0).then(|| format_css_seconds(seconds))
            }
            CssNumericComputedPropertyRule::AnimationDurationList => {
                if value.eq_ignore_ascii_case("auto") {
                    return Some(resolve_computed_animation_duration(runtime, handle, &value));
                }
                let seconds = moli_css_parse::resolve_css_numeric(
                    &value,
                    moli_css_parse::CssNumericKind::Time,
                    context,
                )?
                .time_seconds()?;
                (seconds >= 0.0).then(|| format_css_seconds(seconds))
            }
            CssNumericComputedPropertyRule::AnimationIterationCountList => {
                if value.eq_ignore_ascii_case("infinite") {
                    return Some("infinite".to_owned());
                }
                let number = moli_css_parse::resolve_css_numeric(
                    &value,
                    moli_css_parse::CssNumericKind::Number,
                    context,
                )?
                .number()?;
                (number >= 0.0).then(|| format_css_number(number))
            }
        })
        .collect::<Option<Vec<_>>>()?;
    (!resolved.is_empty()).then(|| resolved.join(", "))
}

#[derive(Clone, Copy)]
pub(super) enum CssNumericComputedPropertyRule {
    TimeList { non_negative: bool },
    AnimationDurationList,
    AnimationIterationCountList,
}

pub(super) fn css_numeric_computed_property_rule(
    property: &str,
) -> Option<CssNumericComputedPropertyRule> {
    Some(match property {
        "animation-delay" | "transition-delay" => CssNumericComputedPropertyRule::TimeList {
            non_negative: false,
        },
        "animation-duration" => CssNumericComputedPropertyRule::AnimationDurationList,
        "transition-duration" => CssNumericComputedPropertyRule::TimeList { non_negative: true },
        "animation-iteration-count" => CssNumericComputedPropertyRule::AnimationIterationCountList,
        _ => return None,
    })
}

fn css_numeric_context(
    runtime: &PageScriptHost,
    handle: DomHandle,
    observation: Option<&ComputedStyleRead<'_>>,
) -> moli_css_parse::CssNumericContext {
    let read;
    let observation = if let Some(observation) = observation {
        observation
    } else {
        read = ComputedStyleRead::new(runtime, handle);
        &read
    };
    css_numeric_context_with_viewport_and_resolution(
        runtime,
        handle,
        observation.context.viewport(),
        observation.resolution_context(),
    )
}

pub(super) fn css_numeric_context_with_viewport_and_resolution(
    runtime: &PageScriptHost,
    handle: DomHandle,
    viewport: StyleViewport,
    resolution: StyleResolutionContext<'_>,
) -> moli_css_parse::CssNumericContext {
    let width = nearest_size_container_width(runtime, handle, resolution).unwrap_or(100.0);
    let font_size = inline_font_size_px(runtime, handle)
        .or_else(|| computed_font_size_px_with_resolution(runtime, handle, resolution))
        .unwrap_or(16.0);
    let root_font_size = runtime
        .dom_host()
        .owner_document_handle(handle)
        .and_then(|document| {
            runtime
                .dom_host()
                .document_element_handle_for_document(document)
        })
        .and_then(|document_element| {
            inline_font_size_px(runtime, document_element).or_else(|| {
                computed_font_size_px_with_resolution(runtime, document_element, resolution)
            })
        })
        .unwrap_or(16.0);
    let line_height =
        computed_line_height_px_with_resolution(runtime, handle, resolution).unwrap_or(font_size);
    let viewport_width = viewport
        .width
        .unwrap_or(moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE.inner_width);
    let viewport_height = viewport
        .height
        .unwrap_or(moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE.inner_height);
    moli_css_parse::CssNumericContext {
        container_lengths: Some(moli_css_parse::ContainerQueryLengthContext {
            width_px: width,
            height_px: width,
            inline_size_px: width,
            block_size_px: width,
        }),
        font_size_px: Some(font_size),
        root_font_size_px: Some(root_font_size),
        line_height_px: Some(line_height),
        viewport_width_px: Some(viewport_width),
        viewport_height_px: Some(viewport_height),
        // Stylo 0.20 resolves tree-counting functions lazily from its computed
        // value context. Do not duplicate that work for every renderer numeric
        // context, most of which never contains sibling-index()/sibling-count().
        sibling_index: None,
        sibling_count: None,
    }
}

fn nearest_size_container_width(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> Option<f64> {
    let mut current = flat_tree_element_parent(runtime, handle);
    let mut visited = HashSet::new();
    while let Some(candidate) = current {
        if !visited.insert(candidate) {
            return None;
        }
        if element_is_size_container(runtime, candidate, resolution) {
            return inline_width_px_with_resolution(runtime, candidate, resolution);
        }
        current = flat_tree_element_parent(runtime, candidate);
    }
    None
}

fn element_is_size_container(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> bool {
    let container = resolution.computed_property(runtime, handle, "container");
    if container
        .split_once('/')
        .is_some_and(|(_, ty)| container_type_is_size_container(ty))
    {
        return true;
    }
    let ty = resolution.computed_property(runtime, handle, "container-type");
    container_type_is_size_container(&ty)
}

fn format_css_seconds(seconds: f64) -> String {
    format!("{}s", format_css_number(seconds))
}

fn format_css_percent(percent: f64) -> String {
    format!("{}%", format_css_number(percent))
}

pub(super) fn format_css_number(value: f64) -> String {
    let value = normalize_css_number_for_serialization(value);
    format_css_number_exact(value)
}

fn format_css_number_exact(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let mut serialized = format!("{value:.12}");
    if serialized.contains('.') {
        while serialized.ends_with('0') {
            serialized.pop();
        }
        if serialized.ends_with('.') {
            serialized.pop();
        }
    }
    serialized
}

fn normalize_css_number_for_serialization(value: f64) -> f64 {
    let rounded_integer = value.round();
    // PDB/Stylo values can carry f32 roundoff into the f64 CSSOM boundary.
    // Scale the integer tolerance with f32 precision, but cap it so genuine
    // fractional values remain observable.
    let integer_tolerance = (value.abs() * f64::from(f32::EPSILON)).clamp(1e-6, 1e-5);
    if (value - rounded_integer).abs() < integer_tolerance {
        return rounded_integer;
    }
    for scale in [10.0, 100.0, 1_000.0, 10_000.0, 100_000.0, 1_000_000.0] {
        let rounded = (value * scale).round() / scale;
        if (value - rounded).abs() < 2e-6 {
            return rounded;
        }
    }
    value
}

fn computed_animation_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let components = |property, initial: &str| {
        let value = resolution.computed_property(runtime, handle, property);
        let value = if value.is_empty() || css_wide_keyword(&value).is_some() {
            initial.to_owned()
        } else {
            value
        };
        top_level_comma_separated_component_values(&value).unwrap_or_else(|| vec![value])
    };
    serialize_animation_shorthand_from_longhands([
        components("animation-duration", "0s"),
        components("animation-timing-function", "ease"),
        components("animation-delay", "0s"),
        components("animation-iteration-count", "1"),
        components("animation-direction", "normal"),
        components("animation-fill-mode", "none"),
        components("animation-play-state", "running"),
        components("animation-name", "none"),
    ])
}

fn computed_animation_range_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let start = resolution.computed_property(runtime, handle, "animation-range-start");
    let end = resolution.computed_property(runtime, handle, "animation-range-end");
    serialize_animation_range_shorthand(&start, &end)
}

pub(crate) fn serialize_animation_range_shorthand(start: &str, end: &str) -> String {
    let starts = top_level_comma_separated_component_values(start)
        .unwrap_or_else(|| vec![start.trim().to_owned()]);
    let ends = top_level_comma_separated_component_values(end)
        .unwrap_or_else(|| vec![end.trim().to_owned()]);
    if starts.is_empty() || starts.len() != ends.len() {
        return String::new();
    }
    starts
        .iter()
        .zip(ends.iter())
        .map(|(start, end)| serialize_single_animation_range(start, end))
        .collect::<Vec<_>>()
        .join(", ")
}

fn serialize_single_animation_range(start: &str, end: &str) -> String {
    let start = start.trim();
    let end = end.trim();
    if start.is_empty() || end.is_empty() {
        return String::new();
    }
    if start.eq_ignore_ascii_case("normal") && end.eq_ignore_ascii_case("normal") {
        return "normal".to_owned();
    }
    if let Some(start_name) = animation_range_name_only(start)
        && animation_range_name_only(end).is_some_and(|end_name| end_name == start_name)
    {
        return start.to_owned();
    }
    if animation_range_is_length_percentage_only(start)
        && (end.eq_ignore_ascii_case("normal") || animation_range_is_default_end_offset(end))
    {
        return start.to_owned();
    }
    if let Some(start_name) = animation_range_name_with_offset(start)
        && animation_range_name_only(end).is_some_and(|end_name| end_name == start_name)
    {
        start.to_owned()
    } else {
        format!("{start} {end}")
    }
}

fn animation_range_name_only(value: &str) -> Option<&'static str> {
    let name = animation_range_name_prefix(value)?;
    (value[name.len()..].trim().is_empty()).then_some(name)
}

fn animation_range_name_with_offset(value: &str) -> Option<&'static str> {
    let name = animation_range_name_prefix(value)?;
    (!value[name.len()..].trim().is_empty()).then_some(name)
}

fn animation_range_name_prefix(value: &str) -> Option<&'static str> {
    [
        "entry-crossing",
        "exit-crossing",
        "cover",
        "contain",
        "entry",
        "exit",
    ]
    .into_iter()
    .find(|name| {
        value == *name
            || value
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })
}

fn animation_range_is_length_percentage_only(value: &str) -> bool {
    !value.eq_ignore_ascii_case("normal") && animation_range_name_prefix(value).is_none()
}

fn animation_range_is_default_end_offset(value: &str) -> bool {
    value == "100%" || value == "calc(100%)"
}

pub(crate) fn serialize_animation_shorthand_from_longhands(longhands: [Vec<String>; 8]) -> String {
    if let Some(keyword) = shared_css_wide_keyword_for_longhands(&longhands) {
        return keyword;
    }
    let animation_count = longhands
        .iter()
        .map(Vec::len)
        .max()
        .filter(|count| *count > 0)
        .unwrap_or(1);
    (0..animation_count)
        .map(|index| {
            serialize_single_computed_animation(
                animation_value_at(&longhands[0], index, "0s"),
                animation_value_at(&longhands[1], index, "ease"),
                animation_value_at(&longhands[2], index, "0s"),
                animation_value_at(&longhands[3], index, "1"),
                animation_value_at(&longhands[4], index, "normal"),
                animation_value_at(&longhands[5], index, "none"),
                animation_value_at(&longhands[6], index, "running"),
                animation_value_at(&longhands[7], index, "none"),
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn animation_value_at<'a>(values: &'a [String], index: usize, initial: &'a str) -> &'a str {
    values
        .get(index)
        .or_else(|| values.last())
        .map(String::as_str)
        .unwrap_or(initial)
}

fn serialize_single_computed_animation(
    duration: &str,
    timing_function: &str,
    delay: &str,
    iteration_count: &str,
    direction: &str,
    fill_mode: &str,
    play_state: &str,
    name: &str,
) -> String {
    let duration = if duration == "auto" { "0s" } else { duration };
    let has_duration = duration != "0s";
    let has_timing_function = timing_function != "ease";
    let has_delay = delay != "0s";
    let has_iteration_count = iteration_count != "1";
    let has_direction = direction != "normal";
    let has_fill_mode = fill_mode != "none";
    let has_play_state = play_state != "running";
    let has_name = name != "none";
    let mut components = Vec::new();

    if has_duration || has_delay {
        components.push(duration);
    }
    if has_timing_function || animation_timing_keyword_name_requires_disambiguation(name) {
        components.push(timing_function);
    }
    if has_delay {
        components.push(delay);
    }
    if has_iteration_count {
        components.push(iteration_count);
    }
    if has_direction || animation_direction_keyword_name_requires_disambiguation(name) {
        components.push(direction);
    }
    if has_fill_mode || animation_fill_mode_keyword_name_requires_disambiguation(name) {
        components.push(fill_mode);
    }
    if has_play_state || animation_play_state_keyword_name_requires_disambiguation(name) {
        components.push(play_state);
    }
    if has_name || components.is_empty() {
        components.push(name);
    }

    components.join(" ")
}

fn animation_timing_keyword_name_requires_disambiguation(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "ease" | "linear" | "ease-in" | "ease-out" | "ease-in-out" | "step-start" | "step-end"
    )
}

fn animation_direction_keyword_name_requires_disambiguation(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "normal" | "reverse" | "alternate" | "alternate-reverse"
    )
}

fn animation_fill_mode_keyword_name_requires_disambiguation(name: &str) -> bool {
    if name.eq_ignore_ascii_case("none") {
        return false;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "none" | "forwards" | "backwards" | "both"
    )
}

fn animation_play_state_keyword_name_requires_disambiguation(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "running" | "paused")
}

fn computed_transition_shorthand_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> String {
    transition_shorthand_from_longhands(runtime, handle, Some(resolution))
}

fn transition_shorthand_from_longhands(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: Option<StyleResolutionContext<'_>>,
) -> String {
    let mut longhands: [Vec<String>; 5] = Default::default();
    if let Some(resolution) = resolution {
        for (index, longhand) in transition_shorthand_longhands().iter().enumerate() {
            let value = resolution.computed_property(runtime, handle, longhand);
            let value = if value.is_empty() {
                computed_style_default_value(runtime, handle, longhand)
            } else {
                value
            };
            longhands[index] =
                top_level_comma_separated_component_values(&value).unwrap_or_else(|| vec![value]);
        }
    } else {
        let Some((entries, shared_css_wide_keyword)) =
            inline_shorthand_entries(runtime, handle, transition_shorthand_longhands(), &[])
        else {
            return String::new();
        };
        if let Some(keyword) = shared_css_wide_keyword {
            return keyword;
        }
        for (index, entry) in entries.iter().enumerate() {
            longhands[index] = top_level_comma_separated_component_values(&entry.value)
                .unwrap_or_else(|| vec![entry.value.clone()]);
        }
    }
    serialize_transition_shorthand_from_longhands(longhands)
}

fn inline_shorthand_entries(
    runtime: &PageScriptHost,
    handle: DomHandle,
    longhands: &[&str],
    reset_only_longhands: &[&str],
) -> Option<(Vec<StyleEntry>, Option<String>)> {
    let mut entries = Vec::with_capacity(longhands.len() + reset_only_longhands.len());
    let mut priority = None;
    for longhand in longhands.iter().chain(reset_only_longhands.iter()) {
        let value = inline_longhand_property_value_for_shorthand(runtime, handle, longhand)?;
        let entry_priority =
            inline_longhand_property_priority_for_shorthand(runtime, handle, longhand)?;
        if priority.is_some_and(|current| current != entry_priority) {
            return None;
        }
        priority = Some(entry_priority);
        entries.push(StyleEntry {
            name: (*longhand).to_owned(),
            value,
            priority: entry_priority,
        });
    }

    let css_wide_keywords = entries
        .iter()
        .map(|entry| css_wide_keyword(&entry.value))
        .collect::<Option<Vec<_>>>();
    if entries
        .iter()
        .any(|entry| css_wide_keyword(&entry.value).is_some())
    {
        let keywords = css_wide_keywords?;
        let first = keywords.first()?.clone();
        if keywords.iter().all(|keyword| keyword == &first) {
            return Some((entries, Some(first)));
        }
        return None;
    }

    Some((entries, None))
}

fn inline_longhand_property_value_for_shorthand(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<String> {
    runtime
        .element_inline_style_declaration_state(handle)
        .and_then(|state| state.block.property_value(property))
        .filter(|value| !value.is_empty())
}

fn inline_longhand_property_priority_for_shorthand(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<bool> {
    runtime
        .element_inline_style_declaration_state(handle)
        .filter(|state| state.block.property_is_declared(property))
        .map(|state| state.block.property_priority(property))
}

pub(crate) fn serialize_transition_shorthand_from_longhands(longhands: [Vec<String>; 5]) -> String {
    if let Some(keyword) = shared_css_wide_keyword_for_longhands(&longhands) {
        return keyword;
    }
    let transition_count = longhands
        .iter()
        .map(Vec::len)
        .max()
        .filter(|count| *count > 0)
        .unwrap_or(1);
    (0..transition_count)
        .map(|index| {
            serialize_single_transition(
                transition_value_at(&longhands[0], index, "all"),
                transition_value_at(&longhands[1], index, "0s"),
                transition_value_at(&longhands[2], index, "ease"),
                transition_value_at(&longhands[3], index, "0s"),
                transition_value_at(&longhands[4], index, "normal"),
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn shared_css_wide_keyword_for_longhands<const N: usize>(
    longhands: &[Vec<String>; N],
) -> Option<String> {
    let keyword = longhands
        .first()?
        .first()
        .and_then(|value| css_wide_keyword(value))?;
    longhands
        .iter()
        .all(|values| matches!(values.as_slice(), [value] if value == &keyword))
        .then_some(keyword)
}

fn transition_value_at<'a>(values: &'a [String], index: usize, initial: &'a str) -> &'a str {
    values
        .get(index)
        .or_else(|| values.last())
        .map(String::as_str)
        .unwrap_or(initial)
}

fn serialize_single_transition(
    property: &str,
    duration: &str,
    timing_function: &str,
    delay: &str,
    behavior: &str,
) -> String {
    if css_wide_keyword(property).is_some()
        && property == duration
        && property == timing_function
        && property == delay
        && property == behavior
    {
        return property.to_owned();
    }
    if property == "none"
        && duration == "0s"
        && timing_function == "ease"
        && delay == "0s"
        && behavior == "normal"
    {
        return "none".to_owned();
    }
    let mut components = Vec::new();
    if property != "all" {
        components.push(property);
    }
    if duration != "0s" || delay != "0s" {
        components.push(duration);
    }
    if timing_function != "ease" {
        components.push(timing_function);
    }
    if delay != "0s" {
        components.push(delay);
    }
    if behavior != "normal" {
        components.push(behavior);
    }
    if components.is_empty() {
        components.push("all");
    }
    components.join(" ")
}

fn shadow_tree_inherited_value_for_initial_stylo_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    resolution: StyleResolutionContext<'_>,
) -> Option<String> {
    let initial = match property {
        "color" => "rgb(0, 0, 0)",
        _ => return None,
    };
    if resolution
        .observation
        .map_or_else(
            || runtime.dom_host().containing_shadow_root(handle),
            |observation| observation.containing_shadow_root(handle),
        )
        .is_none()
        || value != initial
        || inline_style_entry_for_inline_style(runtime, handle, property).is_some()
    {
        return None;
    }
    inherited_style_parent(runtime, handle)
        .map(|parent| resolution.computed_property(runtime, parent, property))
        .filter(|value| !value.is_empty() && value != initial)
}
