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
    if mode == StyleMode::Inline {
        return runtime
            .element_inline_style_declaration_state(handle)
            .and_then(|state| state.block.property_value(property))
            .unwrap_or_default();
    }
    let Some(property) = canonical_computed_cssom_query_property_name(property) else {
        return String::new();
    };
    ComputedStyleRead::new_with_context(runtime, handle, context)
        .property_in_prepared_scope(&property)
}

pub(super) fn computed_style_property_value_after_style_update(
    property: &str,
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
                .or_else(|| resolved_longhand(snapshot, property))
        })
        .or_else(|| computed_style_property_value_from_moli(runtime, handle, property));
    raw_value.unwrap_or_default()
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
        _ => {
            let id = style::properties::PropertyId::parse_enabled_for_all_content(property).ok()?;
            if let Ok(shorthand) = id.as_shorthand()
                && !matches!(
                    shorthand,
                    ShorthandId::All | ShorthandId::TextDecoration | ShorthandId::WhiteSpace
                )
            {
                return Some(resolved_shorthand(style, shorthand));
            }
            snapshot.resolved_property_value(id)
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
) -> Option<String> {
    use style::properties::{CSSWideKeyword, PropertyDeclaration, PropertyId};
    let (inherited, initial) = match property {
        "bookmark-level" | "link-parameters" => (false, "none"),
        "bookmark-state" => (false, "open"),
        "color-scheme" => (true, "normal"),
        "forced-color-adjust" | "quotes" | "scrollbar-color" => (true, "auto"),
        "print-color-adjust" => (true, "economy"),
        "scrollbar-width" => (false, "auto"),
        "transition-property" | "transition-behavior" => {
            let id = PropertyId::parse_enabled_for_all_content(property).ok()?;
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
    let inherit = || inherited_computed_style_value(runtime, handle, property, initial);
    let value = runtime
        .element_inline_style_declaration_state(handle)
        .and_then(|state| {
            let id = PropertyId::parse_enabled_for_all_content(property).ok()?;
            state.block.with_declarations(|block| {
                let (declaration, _) = block.get(id.as_shorthand().err()?)?;
                Some(match declaration {
                    PropertyDeclaration::CSSWideKeyword(value) => Err(value.keyword),
                    _ => Ok(style::moli_declaration_block::property_value_by_id(
                        block, &id,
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

/// CSSOM and Typed OM must make the same list adjustments before asking
/// Stylo whether the resolved declarations form a shorthand.
fn with_resolved_declarations<T>(
    style: &ComputedValues,
    shorthand: ShorthandId,
    read: impl FnOnce(&[&style::properties::PropertyDeclaration]) -> T,
) -> T {
    let mut context = shorthand_context(style, shorthand);
    let mut declarations = shorthand
        .longhands()
        .map(|id| style.computed_or_resolved_declaration(id, Some(&mut context)))
        .collect::<smallvec::SmallVec<[_; 10]>>();
    coordinate_lists(style, shorthand, &mut declarations);
    read(&declarations.iter().collect::<smallvec::SmallVec<[_; 10]>>())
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
            with_resolved_declarations(style, shorthand, |decls| {
                shorthand.has_longhands_value(decls)
            })
        }
    }
}

fn resolved_shorthand(style: &ComputedValues, shorthand: ShorthandId) -> String {
    let mut result = String::new();
    match shorthand_form(style, shorthand) {
        None => {}
        Some(ResolvedShorthand::NoImage) => result.push_str("none"),
        Some(ResolvedShorthand::Longhands(group)) => {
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
        Some(ResolvedShorthand::Declarations) => {
            with_resolved_declarations(style, shorthand, |decls| {
                if shorthand.longhands_to_css(decls, &mut result).is_err() {
                    result.clear();
                }
            })
        }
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
