use std::{borrow::Cow, cmp::Ordering, sync::LazyLock};

use style::properties::{
    LonghandId, NonCustomPropertyId, OwnedPropertyDeclarationId, PropertyId, ShorthandId,
};
use style::stylesheets::{CssRuleType, CssRuleTypes};
use style::values::computed::TransitionProperty;

struct ComputedLonghandMetadata {
    longhands: Box<[(&'static str, NonCustomPropertyId)]>,
    first_vendor_index: usize,
}

impl ComputedLonghandMetadata {
    fn contains_name(&self, name: &str) -> bool {
        let range = if name.starts_with('-') {
            self.first_vendor_index..self.longhands.len()
        } else {
            0..self.first_vendor_index
        };
        self.longhands[range]
            .binary_search_by(|(key, _)| key.cmp(&name))
            .is_ok()
    }
}

static COMPUTED_LONGHAND_METADATA: LazyLock<ComputedLonghandMetadata> = LazyLock::new(|| {
    super::ensure_stylo_browser_compat_prefs();

    // Use Stylo's longhand metadata with the same public-property policy as the
    // CSSStyleDeclaration accessors. The `all` shorthand contains every enabled
    // longhand except direction and unicode-bidi.
    let mut longhands = ShorthandId::All
        .longhands()
        .chain([LonghandId::Direction, LonghandId::UnicodeBidi])
        .map(LonghandId::cssom_name)
        // CSS Masking exposes mask-position as a longhand. Stylo stores a
        // shorthand ID for it, so keep the ID of the public spelling.
        .chain(["mask-position"])
        .filter_map(|name| style_rule_property_id(name).map(|id| (name, id)))
        .collect::<Vec<_>>();
    longhands.sort_unstable_by(|left, right| canonical_property_order(left.0, right.0));
    longhands.dedup_by_key(|property| property.0);
    let first_vendor_index = longhands
        .iter()
        .position(|(property, _)| property.starts_with('-'))
        .unwrap_or(longhands.len());
    ComputedLonghandMetadata {
        longhands: longhands.into_boxed_slice(),
        first_vendor_index,
    }
});

fn canonical_property_order(left: &str, right: &str) -> Ordering {
    match (left.starts_with('-'), right.starts_with('-')) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        _ => left.cmp(right),
    }
}

pub(crate) fn computed_longhands() -> &'static [(&'static str, NonCustomPropertyId)] {
    &COMPUTED_LONGHAND_METADATA.longhands
}

pub(crate) fn computed_longhand_count() -> usize {
    computed_longhands().len()
}

pub(crate) fn computed_longhand_name_at(index: usize) -> Option<&'static str> {
    computed_longhands().get(index).map(|&(name, _)| name)
}

pub(crate) fn is_enumerated_longhand(name: &str) -> bool {
    COMPUTED_LONGHAND_METADATA.contains_name(name)
}

/// A validated public spelling and the property resolved at the CSSOM or Typed OM boundary.
pub(crate) struct StyleMapProperty {
    pub name: Cow<'static, str>,
    pub id: PropertyId,
}

impl StyleMapProperty {
    pub(crate) fn computed(property: &str) -> Option<Self> {
        super::ensure_stylo_browser_compat_prefs();
        let (name, id) = moli_css_parse::parse_computed_style_property(property)?;
        Self::for_style_rule(Cow::Owned(name), id)
    }

    pub(crate) fn typed(property: &str) -> Option<Self> {
        super::ensure_stylo_browser_compat_prefs();
        let (name, id) = moli_css_parse::resolve_style_map_property(property)?;
        Self::for_style_rule(name, id)
    }

    fn for_style_rule(name: Cow<'static, str>, id: PropertyId) -> Option<Self> {
        id.non_custom_id()
            .is_none_or(allowed_in_style_rule)
            .then_some(Self { name, id })
    }
}

fn allowed_in_style_rule(id: NonCustomPropertyId) -> bool {
    id.allowed_in_rule(CssRuleTypes::from(CssRuleType::Style))
}

fn computed_property_is_queryable(name: &str) -> bool {
    is_enumerated_longhand(name) || style_rule_property_id(name).is_some()
}

fn style_rule_property_id(name: &str) -> Option<NonCustomPropertyId> {
    let id = PropertyId::parse_enabled_for_all_content(name)
        .ok()?
        .non_custom_id()?;
    allowed_in_style_rule(id).then_some(id)
}

static TRANSITION_ALL_LONGHANDS: LazyLock<Box<[LonghandId]>> = LazyLock::new(|| {
    super::ensure_stylo_browser_compat_prefs();
    let mut longhands = ShorthandId::All
        .longhands()
        .filter(|id| {
            !id.is_logical()
                && id.is_animatable()
                && computed_property_is_queryable(id.cssom_name())
        })
        .collect::<Vec<_>>();
    longhands.sort_unstable_by_key(|id| id.cssom_name());
    longhands.dedup();
    longhands.into_boxed_slice()
});

/// Expand each transition declaration into physical longhands before choosing
/// the last matching list index. `all` and shorthands use the same Stylo metadata.
pub(crate) fn transition_property_longhands(
    declarations: impl IntoIterator<Item = TransitionProperty>,
    writing_mode: style::logical_geometry::WritingMode,
) -> Vec<(OwnedPropertyDeclarationId, usize)> {
    super::ensure_stylo_browser_compat_prefs();
    let mut declarations = declarations.into_iter().peekable();
    let Some(first) = declarations.next() else {
        return Vec::new();
    };
    if first.is_all() && declarations.peek().is_none() {
        return TRANSITION_ALL_LONGHANDS
            .iter()
            .map(|&id| (OwnedPropertyDeclarationId::Longhand(id), 0))
            .collect();
    }
    let mut matched = std::collections::HashMap::new();
    for (index, property) in std::iter::once(first).chain(declarations).enumerate() {
        match property {
            TransitionProperty::Custom(name) => {
                matched.insert(OwnedPropertyDeclarationId::Custom(name), index);
            }
            TransitionProperty::NonCustom(id) => {
                let mut admit = |id: LonghandId| {
                    let id = id.to_physical(writing_mode);
                    if id.is_animatable() && computed_property_is_queryable(id.cssom_name()) {
                        matched.insert(OwnedPropertyDeclarationId::Longhand(id), index);
                    }
                };
                match id.longhand_or_shorthand() {
                    Ok(id) => admit(id),
                    Err(ShorthandId::All) => {
                        for &id in TRANSITION_ALL_LONGHANDS.iter() {
                            matched.insert(OwnedPropertyDeclarationId::Longhand(id), index);
                        }
                    }
                    Err(shorthand) => {
                        for id in shorthand.longhands() {
                            admit(id);
                        }
                    }
                }
            }
            TransitionProperty::Unsupported(_) => {}
        }
    }
    let mut matched = matched.into_iter().collect::<Vec<_>>();
    matched.sort_unstable_by(|(left, _), (right, _)| transition_property_order(left, right));
    matched
}

/// Transition composite order and matching use CSS property-name order.
/// Compare atoms and static names without serializing the identities.
pub(crate) fn transition_property_order(
    left: &OwnedPropertyDeclarationId,
    right: &OwnedPropertyDeclarationId,
) -> Ordering {
    use OwnedPropertyDeclarationId::{Custom, Longhand};
    match (left, right) {
        (Custom(left), Custom(right)) => (**left).cmp(right),
        (Longhand(left), Longhand(right)) => left.cssom_name().cmp(right.cssom_name()),
        (Custom(_), Longhand(_)) => Ordering::Less,
        (Longhand(_), Custom(_)) => Ordering::Greater,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use style::properties::{LonghandId, OwnedPropertyDeclarationId, PropertyId};
    use style::values::computed::TransitionProperty;

    use super::{
        computed_longhand_count, computed_longhand_name_at, computed_property_is_queryable,
    };

    #[test]
    fn transition_all_cache_matches_physical_longhand_metadata() {
        use style::properties::ShorthandId;
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        let mode = style::logical_geometry::WritingMode::horizontal_tb();
        let expected = ShorthandId::All
            .longhands()
            .map(|id| id.to_physical(mode))
            .filter(|id| {
                id.is_animatable() && super::computed_property_is_queryable(id.cssom_name())
            })
            .map(|id| id.cssom_name())
            .collect::<std::collections::BTreeSet<_>>();
        let cached = super::transition_property_longhands([TransitionProperty::all()], mode);
        assert_eq!(
            cached
                .iter()
                .map(|(id, _)| id.as_borrowed().name())
                .collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
        assert!(
            cached.iter().all(
                |(id, index)| matches!(id, OwnedPropertyDeclarationId::Longhand(_)) && *index == 0
            )
        );
    }

    #[test]
    fn transition_matching_expands_shorthands_and_preserves_last_list_index() {
        let property = |name| match PropertyId::parse_enabled_for_all_content(name).unwrap() {
            PropertyId::Custom(name) => TransitionProperty::Custom(name),
            PropertyId::NonCustom(id) => TransitionProperty::NonCustom(id),
        };
        let writing_mode = style::logical_geometry::WritingMode::horizontal_tb();
        let matched = super::transition_property_longhands(
            ["all", "margin", "margin-left", "font-size", "--x"].map(property),
            writing_mode,
        );
        let index = |name: &str| {
            matched
                .iter()
                .find(|(id, _)| id.as_borrowed().name() == name)
                .map(|(_, i)| *i)
        };
        assert_eq!(index("font-size"), Some(3));
        assert_eq!(index("margin-left"), Some(2));
        assert_eq!(index("margin-right"), Some(1));
        assert_eq!(index("--x"), Some(4));
        assert_eq!(index("margin"), None);
        assert_eq!(index("all"), None);
        let logical = super::transition_property_longhands(
            ["margin-inline", "margin-left"].map(property),
            writing_mode,
        );
        assert_eq!(
            logical,
            vec![
                (
                    OwnedPropertyDeclarationId::Longhand(LonghandId::MarginLeft),
                    1
                ),
                (
                    OwnedPropertyDeclarationId::Longhand(LonghandId::MarginRight),
                    0
                ),
            ]
        );
    }

    #[test]
    fn computed_longhands_follow_stylo_metadata_and_cssom_order() {
        let names = (0..computed_longhand_count())
            .map(|index| computed_longhand_name_at(index).expect("metadata index must resolve"))
            .collect::<Vec<_>>();

        assert!(
            names.len() >= 266,
            "unexpectedly narrow metadata: {names:?}"
        );
        for representative in [
            "background-position-x",
            "direction",
            "font-size",
            "grid-auto-columns",
            "inline-size",
            "mask-position",
            "object-fit",
            "overflow-wrap",
            "pointer-events",
            "unicode-bidi",
            "white-space-collapse",
            "zoom",
        ] {
            assert!(names.contains(&representative), "missing {representative}");
        }
        for excluded in [
            "animation-range",
            "margin",
            "mask",
            "padding-block",
            "size",
            "mask-position-x",
            "mask-position-y",
            "-moz-default-appearance",
            "-moz-min-font-size-ratio",
            "-x-text-scale",
        ] {
            assert!(
                !names.contains(&excluded),
                "enumerated non-public longhand {excluded}"
            );
        }
        assert_eq!(
            names.iter().copied().collect::<HashSet<_>>().len(),
            names.len()
        );
        assert!(
            names
                .iter()
                .all(|name| computed_property_is_queryable(name)),
            "every enumerated computed longhand must be queryable"
        );

        let first_vendor = names
            .iter()
            .position(|name| name.starts_with('-'))
            .unwrap_or(names.len());
        assert!(
            first_vendor > 250,
            "ordinary longhands must precede the vendor tail: {first_vendor}"
        );
        assert!(
            names[..first_vendor]
                .iter()
                .all(|name| !name.starts_with('-'))
        );
        assert!(
            names[first_vendor..]
                .iter()
                .all(|name| name.starts_with('-'))
        );
        assert!(
            names[..first_vendor]
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
        assert!(
            names[first_vendor..]
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
    }

    #[test]
    fn computed_query_gate_accepts_enabled_stylo_properties_without_opening_unknown_names() {
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        for name in [
            "animation-range-end",
            "animation-range-start",
            "animation-timeline",
            "background-position-x",
            "column-span",
            "column-width",
            "font-variant-alternates",
            "font-variant-emoji",
            "font-variant-position",
            "grid-auto-columns",
            "object-fit",
            "overflow-wrap",
            "white-space-collapse",
            "mask",
            "-webkit-mask",
            "-webkit-mask-box-image",
            "-webkit-mask-box-image-source",
            "-webkit-mask-image",
            "-webkit-mask-box-image-outset",
            "-webkit-mask-box-image-slice",
            "-webkit-mask-box-image-repeat",
            "-webkit-mask-box-image-width",
            "-webkit-mask-size",
            "-webkit-mask-clip",
            "-webkit-mask-origin",
            "-webkit-mask-composite",
            "-webkit-mask-position",
            "-webkit-mask-repeat",
            "animation-range",
            "zoom",
        ] {
            assert!(super::StyleMapProperty::computed(name).is_some(), "{name}");
        }
        assert!(super::StyleMapProperty::computed("size").is_none());
        assert!(super::StyleMapProperty::computed("moli-not-a-property").is_none());
    }
}
