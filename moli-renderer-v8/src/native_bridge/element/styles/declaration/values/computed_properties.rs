use super::*;
use style::properties::ShorthandId;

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
    // Stylo's computed serializer covers longhands and regular two- and
    // four-sided shorthands. For the remaining shorthand grammars use its
    // declaration serializer with longhands from this same observation.
    if let Some(shorthand) = match property {
        "background" => Some(ShorthandId::Background),
        "mask" | "-webkit-mask" => Some(ShorthandId::Mask),
        "mask-position" | "-webkit-mask-position" => Some(ShorthandId::MaskPosition),
        "animation-range" => Some(ShorthandId::AnimationRange),
        _ => None,
    } {
        return prepared_style.map_or_else(String::new, |style| {
            style
                .computed_values_ref()
                .resolved_shorthand_css(shorthand)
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
                return Some(style.resolved_shorthand_css(shorthand));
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
