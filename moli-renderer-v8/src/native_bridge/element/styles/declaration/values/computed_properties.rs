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
            resolved_transform(runtime, handle, style.computed_values_ref(), resolution)
    {
        return matrix;
    }
    let shorthand = match property {
        "animation" => Some(ShorthandId::Animation),
        "transition" => Some(ShorthandId::Transition),
        "font-variant" => Some(ShorthandId::FontVariant),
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
    if property == "background" {
        return prepared_style.map_or_else(String::new, |style| {
            background::computed_shorthand(style.computed_values_ref())
        });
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
    let raw_value = prepared_style
        .and_then(|snapshot| {
            authored_decoration_color(runtime, handle, property, snapshot.computed_values_ref())
                .or_else(|| resolved_longhand(snapshot, property))
        })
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

pub(super) fn resolved_longhand(
    snapshot: &StyloComputedStyleSnapshot,
    property: &str,
) -> Option<String> {
    use style::values::specified::box_::TouchAction;
    let style = snapshot.computed_values_ref();
    match property {
        "font-family" => Some(serialize_font_families(style)),
        "touch-action"
            if style.clone_touch_action()
                == (TouchAction::PAN_X | TouchAction::PAN_Y | TouchAction::PINCH_ZOOM) =>
        {
            Some("manipulation".into())
        }
        _ => snapshot.resolved_property_value(property),
    }
}

/// Keep the existing CSSOM spelling of an authored absolute color only
/// when the sampled paint is still that color. Variables, inheritance and
/// overriding rules must be read from the computed value.
fn authored_decoration_color(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    style: &ComputedValues,
) -> Option<String> {
    use style::properties::{LonghandId, PropertyDeclaration};
    use style::values::{
        computed,
        generics::svg::{SVGPaintKind, TextDecorationPaint},
        specified,
    };
    let (id, paint) = match property {
        "text-decoration-fill" => (
            LonghandId::TextDecorationFill,
            &style.get_text().text_decoration_fill,
        ),
        "text-decoration-stroke" => (
            LonghandId::TextDecorationStroke,
            &style.get_text().text_decoration_stroke,
        ),
        _ => return None,
    };
    let TextDecorationPaint::Paint(paint) = paint else {
        return None;
    };
    let SVGPaintKind::Color(computed::Color::Absolute(color)) = &paint.kind else {
        return None;
    };
    with_inline_longhand(runtime, handle, id, |declaration| {
        let (PropertyDeclaration::TextDecorationFill(value)
        | PropertyDeclaration::TextDecorationStroke(value)) = declaration
        else {
            return None;
        };
        let TextDecorationPaint::Paint(paint) = value.as_ref() else {
            return None;
        };
        let SVGPaintKind::Color(specified::Color::Absolute(absolute)) = &paint.kind else {
            return None;
        };
        if absolute.color != *color {
            return None;
        }
        absolute.authored.as_deref().map(str::to_owned)
    })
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

/// Give the existing shorthand serializer the resolved declarations from
/// one style sample. No longhand is flattened into text and parsed again.
fn resolved_shorthand(style: &ComputedValues, shorthand: ShorthandId) -> String {
    use style::{properties::PropertyId, values::resolved};
    let mut context = resolved::Context {
        style,
        for_property: PropertyId::NonCustom(shorthand.into()),
        current_longhand: None,
    };
    let mut declarations = shorthand
        .longhands()
        .map(|id| style.computed_or_resolved_declaration(id, Some(&mut context)))
        .collect::<Vec<_>>();
    coordinate_lists(style, shorthand, &mut declarations);
    let mut result = String::new();
    if shorthand
        .longhands_to_css(&declarations.iter().collect::<Vec<_>>(), &mut result)
        .is_err()
    {
        return String::new();
    }
    result
}

/// CSSOM matches each list to its coordinating property. The declaration
/// serializer expects equal lengths, but the original longhands must keep
/// their independent lengths. Reset-only properties retain their own values.
fn coordinate_lists(
    style: &ComputedValues,
    shorthand: ShorthandId,
    declarations: &mut [style::properties::PropertyDeclaration],
) {
    use style::properties::PropertyDeclaration::*;

    fn cycle<T: Clone>(items: &mut style::OwnedSlice<T>, count: usize) {
        if items.len() != count {
            *items = items.iter().cycle().take(count).cloned().collect();
        }
    }

    let count = match shorthand {
        ShorthandId::Animation => style.get_ui().animation_name_count(),
        ShorthandId::Transition => style.get_ui().transition_property_count(),
        ShorthandId::BackgroundPosition => style.get_background().background_image.0.len(),
        ShorthandId::Mask | ShorthandId::MaskPosition => style.get_svg().mask_image.0.len(),
        _ => return,
    };

    for declaration in declarations {
        match declaration {
            AnimationDuration(v) => cycle(&mut v.0, count),
            AnimationDelay(v) => cycle(&mut v.0, count),
            AnimationTimingFunction(v) => cycle(&mut v.0, count),
            AnimationIterationCount(v) => cycle(&mut v.0, count),
            AnimationDirection(v) => cycle(&mut v.0, count),
            AnimationPlayState(v) => cycle(&mut v.0, count),
            AnimationFillMode(v) => cycle(&mut v.0, count),
            TransitionDuration(v) => cycle(&mut v.0, count),
            TransitionDelay(v) => cycle(&mut v.0, count),
            TransitionTimingFunction(v) => cycle(&mut v.0, count),
            TransitionBehavior(v) => cycle(&mut v.0, count),
            BackgroundPositionX(v) => cycle(&mut v.0, count),
            BackgroundPositionY(v) => cycle(&mut v.0, count),
            MaskPositionX(v) => cycle(&mut v.0, count),
            MaskPositionY(v) => cycle(&mut v.0, count),
            MaskRepeat(v) => cycle(&mut v.0, count),
            MaskSize(v) => cycle(&mut v.0, count),
            MaskOrigin(v) => cycle(&mut v.0, count),
            MaskClip(v) => cycle(&mut v.0, count),
            MaskComposite(v) => cycle(&mut v.0, count),
            MaskMode(v) => cycle(&mut v.0, count),
            _ => {}
        }
    }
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
