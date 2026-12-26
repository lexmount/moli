use super::*;
use style::properties::ShorthandId;

mod background;

pub(super) fn computed_style_property_value_after_style_update(
    property: &str,
    id: &PropertyId,
    resolution: StyleResolutionContext<'_>,
) -> String {
    let read = resolution.observation;
    let (runtime, handle) = (read.runtime, read.handle);
    if !computed_style_applies_with_observation(runtime, handle, Some(read)) {
        return String::new();
    }
    let prepared_style = resolution.sample;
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
    if property == "background" {
        return prepared_style.map_or_else(String::new, |style| {
            background::computed_shorthand(style.computed_values_ref())
        });
    }
    // Stylo's computed serializer covers longhands and regular two- and
    // four-sided shorthands. For the remaining shorthand grammars use its
    // declaration serializer with longhands from this same observation.
    if let Some(shorthand) = match property {
        "mask" | "-webkit-mask" => Some(ShorthandId::Mask),
        "mask-position" | "-webkit-mask-position" => Some(ShorthandId::MaskPosition),
        "animation-range" => Some(ShorthandId::AnimationRange),
        _ => None,
    } {
        return prepared_style.map_or_else(String::new, |style| {
            resolved_shorthand(style.computed_values_ref(), shorthand)
        });
    }
    if let Some(value) = resolved_box_property(
        runtime,
        handle,
        property,
        prepared_style.map(StyloComputedStyleSnapshot::computed_values_ref),
        resolution,
    ) {
        return value;
    }
    let raw_value = prepared_style
        .and_then(|snapshot| {
            authored_decoration_color(runtime, handle, property, snapshot.computed_values_ref())
                .or_else(|| resolved_longhand(snapshot, property, id))
        })
        .or_else(|| computed_style_property_value_from_moli(runtime, handle, property, id));
    raw_value.unwrap_or_default()
}

pub(super) fn resolved_longhand(
    snapshot: &StyloComputedStyleSnapshot,
    property: &str,
    id: &PropertyId,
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
        _ => {
            if let Ok(shorthand) = id.as_shorthand()
                && !matches!(
                    shorthand,
                    ShorthandId::All | ShorthandId::TextDecoration | ShorthandId::WhiteSpace
                )
            {
                return Some(resolved_shorthand(style, shorthand));
            }
            snapshot.resolved_property_value(id.clone())
        }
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
    id: &PropertyId,
) -> Option<String> {
    use style::properties::{CSSWideKeyword, PropertyDeclaration};
    let (inherited, initial) = match property {
        "bookmark-level" | "link-parameters" => (false, "none"),
        "bookmark-state" => (false, "open"),
        "color-scheme" => (true, "normal"),
        "forced-color-adjust" | "quotes" | "scrollbar-color" => (true, "auto"),
        "print-color-adjust" => (true, "economy"),
        "scrollbar-width" => (false, "auto"),
        "transition-property" | "transition-behavior" => {
            return runtime
                .element_inline_style_declaration_state(handle)?
                .block
                .with_declarations(|block| {
                    let (declaration, _) = block.get(id.as_shorthand().err()?)?;
                    let mut text = String::new();
                    declaration.to_css(&mut text).ok()?;
                    Some(text)
                });
        }
        _ => return None,
    };
    // Determine inheritance before serialization and release the declaration
    // lock before resolving a value on the parent.
    let inherit = || inherited_computed_style_value(runtime, handle, property, id, initial);
    let value = runtime
        .element_inline_style_declaration_state(handle)
        .and_then(|state| {
            state.block.with_declarations(|block| {
                let (declaration, _) = block.get(id.as_shorthand().err()?)?;
                Some(match declaration {
                    PropertyDeclaration::CSSWideKeyword(value) => Err(value.keyword),
                    _ => Ok(style::moli_declaration_block::property_value_by_id(
                        block, id,
                    )),
                })
            })
        });
    Some(match value {
        Some(Ok(value)) => value,
        Some(Err(CSSWideKeyword::Inherit)) => inherit(),
        None | Some(Err(CSSWideKeyword::Unset)) if inherited => inherit(),
        _ => initial.to_owned(),
    })
}

enum ResolvedShorthand {
    NoImage,
    Longhands(ShorthandId),
    Declarations,
}

fn shorthand_form(style: &ComputedValues, shorthand: ShorthandId) -> Option<ResolvedShorthand> {
    use style::values::computed::Image;
    // Computed CSSOM includes initial values such as "none" and "nowrap".
    // The specified shorthand serializers are allowed to omit those values.
    Some(match shorthand {
        ShorthandId::BorderImage
            if matches!(style.get_border().border_image_source, Image::None) =>
        {
            ResolvedShorthand::NoImage
        }
        ShorthandId::WebkitMaskBoxImage
            if matches!(style.get_svg()._webkit_mask_box_image_source, Image::None) =>
        {
            ResolvedShorthand::NoImage
        }
        ShorthandId::Border | ShorthandId::BorderBlock | ShorthandId::BorderInline => {
            ResolvedShorthand::Longhands(uniform_border_side(style, shorthand)?)
        }
        ShorthandId::FlexFlow
        | ShorthandId::Flex
        | ShorthandId::ListStyle
        | ShorthandId::Outline
        | ShorthandId::BorderTop
        | ShorthandId::BorderRight
        | ShorthandId::BorderBottom
        | ShorthandId::BorderLeft
        | ShorthandId::BorderInlineStart
        | ShorthandId::BorderInlineEnd
        | ShorthandId::BorderBlockStart
        | ShorthandId::BorderBlockEnd
        | ShorthandId::ColumnRule => ResolvedShorthand::Longhands(shorthand),
        _ => ResolvedShorthand::Declarations,
    })
}

fn shorthand_context(
    style: &ComputedValues,
    shorthand: ShorthandId,
) -> style::values::resolved::Context<'_> {
    style::values::resolved::Context {
        style,
        for_property: style::properties::PropertyId::NonCustom(shorthand.into()),
        current_longhand: None,
    }
}

/// Most shorthands can reuse exactly the declarations exposed by the
/// computed serializer. A few CSSOM forms insert defaults, collapse border
/// sides or reset hidden components. Preserve that projection on write.
pub(super) fn computed_map_shorthand(
    style: &ComputedValues,
    shorthand: ShorthandId,
) -> Option<style::moli_declaration_block::StyleMapValue> {
    use style::moli_declaration_block::{OpaqueValue, StyleMapValue};

    let text = match shorthand {
        ShorthandId::All => return None,
        ShorthandId::Background => background::computed_shorthand(style),
        _ if shorthand.has_computed_value() => {
            return style.computed_shorthand_style_value(shorthand);
        }
        _ => match shorthand_form(style, shorthand)? {
            ResolvedShorthand::Declarations => {
                return style.resolved_shorthand_style_value(shorthand);
            }
            form => serialize_shorthand_form(style, shorthand, form),
        },
    };
    (!text.is_empty()).then(|| StyleMapValue::Opaque(OpaqueValue::text(text)))
}

pub(super) fn has_computed_shorthand(style: &ComputedValues, shorthand: ShorthandId) -> bool {
    match shorthand {
        ShorthandId::All => return false,
        ShorthandId::Background => return !style.get_background().background_image.0.is_empty(),
        _ if shorthand.has_computed_value() => return true,
        _ => {}
    }
    match shorthand_form(style, shorthand) {
        None => false,
        Some(ResolvedShorthand::NoImage | ResolvedShorthand::Longhands(_)) => true,
        Some(ResolvedShorthand::Declarations) => {
            style.with_resolved_shorthand(shorthand, |decls| shorthand.has_longhands_value(decls))
        }
    }
}

fn resolved_shorthand(style: &ComputedValues, shorthand: ShorthandId) -> String {
    match shorthand_form(style, shorthand) {
        None => String::new(),
        Some(form) => serialize_shorthand_form(style, shorthand, form),
    }
}

fn serialize_shorthand_form(
    style: &ComputedValues,
    shorthand: ShorthandId,
    form: ResolvedShorthand,
) -> String {
    let mut result = String::new();
    match form {
        ResolvedShorthand::NoImage => result.push_str("none"),
        ResolvedShorthand::Longhands(group) => {
            let mut context = shorthand_context(style, shorthand);
            for id in group.longhands() {
                if id == style::properties::LonghandId::ColumnRuleStyle
                    && style.clone_column_rule_style() == style::values::computed::BorderStyle::None
                {
                    continue;
                }
                if !result.is_empty() {
                    result.push(' ');
                }
                style
                    .computed_or_resolved_value(id, Some(&mut context), &mut result)
                    .unwrap();
            }
        }
        ResolvedShorthand::Declarations => style.with_resolved_shorthand(shorthand, |decls| {
            if shorthand.longhands_to_css(decls, &mut result).is_err() {
                result.clear();
            }
        }),
    }
    result
}

/// Equal resolved sides can be represented by a single border shorthand.
/// In particular, currentcolor can match an explicit side color, and
/// none/hidden widths resolve to zero irrespective of their specified length.
fn uniform_border_side(style: &ComputedValues, shorthand: ShorthandId) -> Option<ShorthandId> {
    use style::properties::LonghandId::*;
    use style::values::resolved::ToResolvedValue;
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
        let mut context = shorthand_context(style, shorthand);
        context.current_longhand = Some(id);
        (
            width.clone().to_resolved_value(&context),
            line,
            style.resolve_color(color),
        )
    });
    if shorthand == ShorthandId::Border {
        return (top == right && top == bottom && top == left).then_some(ShorthandId::BorderTop);
    }
    // Either side represents the axis once the two resolved triples match.
    let horizontal = (shorthand == ShorthandId::BorderInline) != style.writing_mode.is_vertical();
    if horizontal {
        (left == right).then_some(ShorthandId::BorderLeft)
    } else {
        (top == bottom).then_some(ShorthandId::BorderTop)
    }
}
