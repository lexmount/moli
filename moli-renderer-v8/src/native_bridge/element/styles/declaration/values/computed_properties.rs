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
    if !computed_style_applies_with_observation(runtime, handle, Some(resolution.observation)) {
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
    let shorthand = match property {
        "animation-range" => Some(ShorthandId::AnimationRange),
        "background-position" => Some(ShorthandId::BackgroundPosition),
        "mask-position" => Some(ShorthandId::MaskPosition),
        "font" => Some(ShorthandId::Font),
        "mask" => Some(ShorthandId::Mask),
        _ => None,
    };
    if let Some(shorthand) = shorthand {
        return prepared_style.map_or_else(String::new, |style| {
            resolved_shorthand(style.computed_values_ref(), shorthand)
        });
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
    if property == "font-variant" {
        return computed_font_variant_shorthand_value(runtime, handle, resolution);
    }
    if property == "background" {
        return background::computed_shorthand(runtime, handle, resolution);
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

    if !context.boxless_document
        && let Some(style) = prepared_style
        && let Some(value) = resolved_box_property(
            runtime,
            handle,
            property,
            style.computed_values_ref(),
            resolution,
        )
    {
        return value;
    }
    let raw_value = if let Some(style) = prepared_style {
        style
            .resolved_property_value(property)
            .map(|value| normalize_stylo_computed_style_value(property, value))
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
        .resolve_custom_functions(
            handle,
            property,
            &value,
            moli_css_parse::join_css_token_streams,
        )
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
    let Some(canonical) = resolution.observation.canonical_style_for(handle) else {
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

/// Give the existing shorthand serializer the resolved declarations from
/// one style sample. No longhand is flattened into text and parsed again.
fn resolved_shorthand(style: &ComputedValues, shorthand: ShorthandId) -> String {
    use style::{properties::PropertyId, values::resolved};
    let mut context = resolved::Context {
        style,
        for_property: PropertyId::NonCustom(shorthand.into()),
        current_longhand: None,
    };
    let declarations = shorthand
        .longhands()
        .map(|id| style.computed_or_resolved_declaration(id, Some(&mut context)))
        .collect::<Vec<_>>();
    let mut result = String::new();
    if shorthand
        .longhands_to_css(&declarations.iter().collect::<Vec<_>>(), &mut result)
        .is_err()
    {
        return String::new();
    }
    result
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
    let color_is_currentcolor = resolution
        .with_style(handle, |snapshot| {
            Some(matches!(
                snapshot.computed_values_ref().clone_text_decoration_color(),
                style::values::computed::Color::CurrentColor
            ))
        })
        .unwrap_or(true);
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

fn text_decoration_component_or_initial<'a>(value: &'a str, initial: &'static str) -> &'a str {
    let value = value.trim();
    if value.is_empty() || css_wide_keyword(value).is_some() {
        initial
    } else {
        value
    }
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
        .containing_shadow_root(handle)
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
