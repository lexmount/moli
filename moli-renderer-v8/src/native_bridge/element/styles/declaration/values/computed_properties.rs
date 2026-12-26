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
        "flex-flow" => Some(ShorthandId::FlexFlow),
        "border" => Some(ShorthandId::Border),
        "border-top" => Some(ShorthandId::BorderTop),
        "border-right" => Some(ShorthandId::BorderRight),
        "border-bottom" => Some(ShorthandId::BorderBottom),
        "border-left" => Some(ShorthandId::BorderLeft),
        "text-emphasis" => Some(ShorthandId::TextEmphasis),
        "-webkit-text-stroke" => Some(ShorthandId::WebkitTextStroke),
        _ => None,
    };
    if let Some(shorthand) = shorthand {
        return prepared_style.map_or_else(String::new, |style| {
            resolved_shorthand(style.computed_values_ref(), shorthand)
        });
    }
    if property == "background" {
        return prepared_style.map_or_else(String::new, |style| {
            background::computed_shorthand(style.computed_values_ref())
        });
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
    let value = resolution
        .observation
        .resolve_custom_functions(
            handle,
            property,
            prepared_style.map(StyloComputedStyleSnapshot::computed_values_ref),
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

/// Give the existing shorthand serializer the resolved declarations from
/// one style sample. No longhand is flattened into text and parsed again.
fn resolved_shorthand(style: &ComputedValues, shorthand: ShorthandId) -> String {
    use style::{properties::PropertyId, values::resolved};
    let mut context = resolved::Context {
        style,
        for_property: PropertyId::NonCustom(shorthand.into()),
        current_longhand: None,
    };
    // Computed CSSOM includes initial values such as "none" and "nowrap".
    // The specified shorthand serializers are allowed to omit those values.
    let shorthand = match shorthand {
        ShorthandId::Border if !uniform_border(style) => return String::new(),
        ShorthandId::Border => ShorthandId::BorderTop,
        other => other,
    };
    if matches!(
        shorthand,
        ShorthandId::FlexFlow
            | ShorthandId::BorderTop
            | ShorthandId::BorderRight
            | ShorthandId::BorderBottom
            | ShorthandId::BorderLeft
    ) {
        let mut result = String::new();
        for id in shorthand.longhands() {
            if !result.is_empty() {
                result.push(' ');
            }
            style
                .computed_or_resolved_value(id, Some(&mut context), &mut result)
                .unwrap();
        }
        return result;
    }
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

/// Equal resolved sides can be represented by a single border shorthand.
/// In particular, currentcolor can match an explicit side color, and
/// none/hidden widths resolve to zero irrespective of their specified length.
fn uniform_border(style: &ComputedValues) -> bool {
    use style::properties::LonghandId::*;
    use style::values::resolved::{Context, ToResolvedValue};
    let b = style.get_border();
    let [top, right, bottom, left] = [
        (
            BorderTopWidth,
            &b.border_top_width,
            b.border_top_style,
            &b.border_top_color,
        ),
        (
            BorderRightWidth,
            &b.border_right_width,
            b.border_right_style,
            &b.border_right_color,
        ),
        (
            BorderBottomWidth,
            &b.border_bottom_width,
            b.border_bottom_style,
            &b.border_bottom_color,
        ),
        (
            BorderLeftWidth,
            &b.border_left_width,
            b.border_left_style,
            &b.border_left_color,
        ),
    ]
    .map(|(id, width, line, color)| {
        let context = Context {
            style,
            for_property: style::properties::PropertyId::NonCustom(ShorthandId::Border.into()),
            current_longhand: Some(id),
        };
        (
            width.clone().to_resolved_value(&context),
            line,
            style.resolve_color(color),
        )
    });
    top == right && top == bottom && top == left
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
