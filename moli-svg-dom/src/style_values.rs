/// For an already computed SVG URL, recover whether the declaration was a
/// local fragment. Servo's computed value retains only the absolute URL.
/// `None` means the property was inherited from the parent.
pub fn specified_svg_url_is_local(
    shared_lock: &style::shared_lock::SharedRwLock,
    computed: &style::properties::ComputedValues,
    property: style::properties::LonghandId,
    expected: &url::Url,
) -> Option<bool> {
    use style::properties::{CSSWideKeyword, PropertyDeclaration, PropertyDeclarationId};
    use style::url::SpecifiedUrl;
    use style::values::{
        generics::{image::GenericImage, svg::SVGPaintKind, url::UrlOrNone},
        specified::{Filter, basic_shape::ClipPath},
    };

    let guard = shared_lock.read();
    let local = |reference: &SpecifiedUrl| {
        reference.as_specified_str().starts_with('#')
            && reference.url().is_some_and(|url| url.as_ref() == expected)
    };
    for rule in computed.rules().self_and_ancestors() {
        let Some(source) = rule.style_source() else {
            continue;
        };
        let block = source.read(&guard);
        let Some((declaration, importance)) = block.get(PropertyDeclarationId::Longhand(property))
        else {
            continue;
        };
        if importance.important() != rule.cascade_level().is_important() {
            continue;
        }
        return match declaration {
            PropertyDeclaration::Fill(paint) | PropertyDeclaration::Stroke(paint) => Some(
                matches!(&paint.kind, SVGPaintKind::PaintServer(reference) if local(reference)),
            ),
            PropertyDeclaration::ClipPath(ClipPath::Url(reference)) => Some(local(reference)),
            PropertyDeclaration::Filter(filters) => Some(matches!(
                &filters.0[..], [Filter::Url(reference)] if local(reference)
            )),
            PropertyDeclaration::MaskImage(images) => Some(matches!(
                &images.0[..], [GenericImage::Url(reference)] if local(reference)
            )),
            PropertyDeclaration::MarkerStart(UrlOrNone::Url(reference))
            | PropertyDeclaration::MarkerMid(UrlOrNone::Url(reference))
            | PropertyDeclaration::MarkerEnd(UrlOrNone::Url(reference)) => Some(local(reference)),
            PropertyDeclaration::CSSWideKeyword(keyword)
                if keyword.keyword == CSSWideKeyword::Inherit
                    || (keyword.keyword == CSSWideKeyword::Unset && property.inherited()) =>
            {
                None
            }
            _ => Some(false),
        };
    }
    (!property.inherited()).then_some(false)
}

pub fn overrides_presentation_attribute(
    shared_lock: &style::shared_lock::SharedRwLock,
    computed: &style::properties::ComputedValues,
    property: style::properties::LonghandId,
) -> bool {
    let guard = shared_lock.read();
    computed
        .rules()
        .self_and_ancestors()
        .filter(|rule| {
            let level = rule.cascade_level();
            level.is_important() || level.origin() > style::rule_tree::CascadeOrigin::PresHints
        })
        .filter_map(|rule| rule.style_source())
        .any(|source| {
            source
                .read(&guard)
                .contains(style::properties::PropertyDeclarationId::Longhand(property))
        })
}
