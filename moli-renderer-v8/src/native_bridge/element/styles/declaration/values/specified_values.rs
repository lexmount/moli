use super::*;

impl ComputedStyleRead<'_> {
    pub(crate) fn css_lifecycle_is_rendered(&self) -> bool {
        self.runtime.dom_host().is_connected(self.handle)
            && self
                .runtime
                .is_rendered_after_style_observation(self.handle)
    }
}

pub(crate) fn css_animation_effect_keyframes(
    style: &ComputedStyleRead<'_>,
    name: &style::values::computed::AnimationName,
    default_easing: &style::values::computed::TimingFunction,
) -> Option<Vec<crate::animation_model::SpecifiedKeyframes>> {
    let selected =
        style
            .runtime
            .resolved_animation_keyframes(style.handle, name, default_easing)?;
    let interval_easing = |function| {
        use style::values::{computed::TimingFunction, generics::easing::TimingKeyword};
        (!matches!(function, TimingFunction::Keyword(TimingKeyword::Linear)))
            .then(|| std::rc::Rc::new(crate::animation_model::Easing::from_computed(function)))
    };
    let mut builder = crate::animation_model::KeyframeTrackBuilder::default();
    for frame in selected {
        builder.push_frame(
            frame.offset,
            interval_easing(frame.easing),
            crate::animation_model::KeyframeDeclarations::from_native(frame.declarations),
        );
    }
    let mut frames = builder.finish();
    let default_easing = interval_easing(default_easing.clone());
    for property in &mut frames {
        for keyframe in &mut property.values {
            use style::properties::{CSSWideKeyword, CustomDeclarationValue, PropertyDeclaration};
            let keyword = match keyframe.value.as_ref() {
                Some(PropertyDeclaration::CSSWideKeyword(value)) => Some(value.keyword),
                Some(PropertyDeclaration::Custom(value)) => match &value.value {
                    CustomDeclarationValue::CSSWideKeyword(keyword) => Some(*keyword),
                    _ => None,
                },
                _ => None,
            };
            if matches!(
                keyword,
                Some(CSSWideKeyword::Revert | CSSWideKeyword::RevertLayer)
            ) {
                use style::properties::animated_properties::AnimationValue;
                keyframe.value = style.style_snapshot().and_then(|snapshot| {
                    AnimationValue::from_computed_values(
                        property.property.as_borrowed(),
                        &snapshot.computed_values(),
                    )
                    .map(|value| value.uncompute())
                });
            }
        }
        if property.values.first().is_none_or(|v| v.offset != 0.0) {
            let mut frame = moli_animation::KeyframeValue::underlying(0.0);
            frame.easing = default_easing.clone();
            property.values.insert(0, frame);
        }
        if property.values.last().is_none_or(|v| v.offset != 1.0) {
            property
                .values
                .push(moli_animation::KeyframeValue::underlying(1.0));
        }
    }
    Some(frames)
}

pub(super) fn normalized_stylo_computed_pseudo_style_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    pseudo_element: &PseudoElement,
    query: &StyleMapProperty,
    context: StyleComputationContext,
) -> Option<String> {
    let read = ComputedStyleRead::new_with_context(runtime, handle, context);
    let property = query.name.as_str();
    read.with_style_sample(Some(pseudo_element), |read, snapshot| {
        let snapshot = snapshot?;
        // A normal marker generates the list item’s counter or bullet.
        if property == "content"
            && !pseudo_element.is_marker()
            && matches!(
                snapshot.computed_values_ref().get_counters().content,
                style::values::computed::Content::Normal
            )
        {
            return Some("none".to_owned());
        }
        if property == "width"
            && !context.boxless_document
            && let Some(width) = resolved_pseudo_width(
                runtime,
                handle,
                snapshot.computed_values_ref(),
                read.resolution_context(),
            )
        {
            return Some(width);
        }
        computed_properties::resolved_longhand(snapshot, property, &query.id)
            .filter(|value| !value.is_empty())
    })
}

/// Detached elements and mock flow use only inline hints. Inspect the
/// already parsed declaration without triggering a style or layout update.
pub(crate) fn with_inline_longhand<T>(
    runtime: &PageScriptHost,
    handle: DomHandle,
    id: style::properties::LonghandId,
    read: impl FnOnce(&style::properties::PropertyDeclaration) -> Option<T>,
) -> Option<T> {
    use style::properties::PropertyDeclarationId;
    runtime
        .element_inline_style_declaration_state(handle)?
        .block
        .with_declarations(|block| {
            let (value, _) = block.get(PropertyDeclarationId::Longhand(id))?;
            read(value)
        })
}

/// Serialize each family independently. A quoted literal that would be
/// parsed as a generic or a CSS-wide keyword must remain a literal.
pub(super) fn serialize_font_families(style: &ComputedValues) -> String {
    use style::values::computed::font::SingleFontFamily;
    use style_traits::ToCss;
    let mut result = String::new();
    for family in style.get_font().font_family.families.iter() {
        if !result.is_empty() {
            result.push_str(", ");
        }
        match family {
            SingleFontFamily::Generic(_) => family
                .to_css(&mut style_traits::CssWriter::new(&mut result))
                .unwrap(),
            SingleFontFamily::FamilyName(family) => {
                let name: &str = family.name.as_ref();
                if font_family_can_be_identifiers(name) {
                    result.push_str(name);
                } else {
                    serialize_string(name, &mut result).unwrap();
                }
            }
        }
    }
    result
}

fn font_family_can_be_identifiers(name: &str) -> bool {
    let first = name.split_once(' ').map_or(name, |(first, _)| first);
    if style::properties::CSSWideKeyword::from_ident(first).is_ok()
        || cssparser::match_ignore_ascii_case! { first,
            "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" |
            "system-ui" | "ui-serif" | "ui-sans-serif" | "ui-monospace" |
            "ui-rounded" | "math" | "fangsong" | "default" => true,
            _ => false,
        }
    {
        return false;
    }
    name.split(' ')
        .all(crate::css_style::is_unescaped_font_family_identifier)
}

pub(super) fn default_display(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> style::values::specified::box_::Display {
    use style::values::specified::box_::Display;
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return Display::Inline;
    };
    match element.local_name() {
        "table" => Display::Table,
        "thead" => Display::TableHeaderGroup,
        "tbody" => Display::TableRowGroup,
        "tfoot" => Display::TableFooterGroup,
        "col" => Display::TableColumn,
        "colgroup" => Display::TableColumnGroup,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        "caption" => Display::TableCaption,
        "div" | "body" | "html" | "p" | "section" | "article" | "header" | "footer" | "main"
        | "nav" | "ul" | "ol" | "li" | "form" => Display::Block,
        "slot" => Display::Contents,
        _ => Display::Inline,
    }
}

pub(super) fn inherited_computed_style_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    id: &PropertyId,
    initial: &str,
) -> String {
    inherited_style_parent(runtime, handle)
        .map(|parent| ComputedStyleRead::new(runtime, parent).property_by_id(property, id))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| initial.to_owned())
}

pub(super) fn inherited_style_parent(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    flat_tree_element_parent(runtime, handle)
}
