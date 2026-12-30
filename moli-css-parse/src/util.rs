use std::borrow::Cow;
use style::properties::{NonCustomPropertyId, PropertyId};

// These legacy shorthands have their own grammar for unitless perspective
// lengths. Project them to their longhands only for canonical name lookups.
fn canonical_transform_name(name: String) -> String {
    match name.as_str() {
        "-webkit-perspective" => "perspective".to_owned(),
        "-webkit-transform" => "transform".to_owned(),
        _ => name,
    }
}

pub fn canonical_style_property_name(property: &str) -> String {
    canonical_transform_name(style_property_name_for_parsing(property))
}

fn property_spelling(property: &str) -> String {
    let property = property.trim();
    if property.starts_with("--") {
        return property.to_owned();
    }
    if property == "cssFloat" {
        return "float".to_owned();
    }
    property.to_ascii_lowercase()
}

/// Preserve the legacy shorthand grammar when parsing a write.
pub fn style_property_name_for_parsing(property: &str) -> String {
    canonical_name(property_spelling(property))
}

pub fn style_property_identifier_for_parsing(property: &str) -> String {
    canonical_name(identifier_spelling(property))
}

/// CSSOM queries accept cssFloat and trim ordinary property names. Custom
/// properties are addressed by their exact spelling, including trailing spaces.
pub fn parse_computed_style_property(property: &str) -> Option<(String, PropertyId)> {
    if property.starts_with("--") {
        return parse_style_map_property(property);
    }
    let name = canonical_transform_name(property_spelling(property));
    if name.starts_with("--") {
        return None;
    }
    let (name, id) = resolve_property(name);
    Some((name, id?))
}

/// Typed OM uses CSS spelling. Stylo compares ordinary names without regard
/// to ASCII case and preserves custom property names exactly.
pub fn resolve_style_map_property(property: &str) -> Option<(Cow<'static, str>, PropertyId)> {
    let id = PropertyId::parse_enabled_for_all_content(style_map_spelling(property)).ok()?;
    let Some(non_custom) = id.non_custom_id() else {
        return Some((Cow::Owned(property.to_owned()), id));
    };
    let canonical = canonical_alias(non_custom).unwrap_or(non_custom);
    Some((Cow::Borrowed(canonical.name()), canonical.to_property_id()))
}

pub fn parse_style_map_property(property: &str) -> Option<(String, PropertyId)> {
    let (name, id) = resolve_style_map_property(property)?;
    Some((name.into_owned(), id))
}

fn style_map_spelling(property: &str) -> &str {
    // Stylo models these prefixed grammars as shorthands, while CSSOM
    // accessors have historically addressed the longhand.
    if property.eq_ignore_ascii_case("-webkit-transform") {
        "transform"
    } else if property.eq_ignore_ascii_case("-webkit-perspective") {
        "perspective"
    } else {
        property
    }
}

fn may_have_cssom_alias(name: &str) -> bool {
    // The mask family includes distinct legacy grammar and public names.
    matches!(name, "color-adjust" | "font-stretch")
        || (name.starts_with("-webkit-") && !name.starts_with("-webkit-mask"))
}

fn canonical_name(name: String) -> String {
    if may_have_cssom_alias(&name) {
        resolve_property(name).0
    } else {
        name
    }
}

fn canonical_alias(id: NonCustomPropertyId) -> Option<NonCustomPropertyId> {
    (id.as_alias().is_some() && may_have_cssom_alias(id.name())).then(|| id.unaliased())
}

/// Associate a parsed CSSStyleValue with the spelling used by StylePropertyMap
/// without reparsing the property or changing its original parsing grammar.
pub fn style_map_property_name(id: NonCustomPropertyId) -> &'static str {
    style_map_spelling(canonical_alias(id).unwrap_or(id).name())
}

fn resolve_property(name: String) -> (String, Option<PropertyId>) {
    let id = PropertyId::parse_enabled_for_all_content(&name).ok();
    if let Some(PropertyId::NonCustom(id)) = id
        && let Some(canonical) = canonical_alias(id)
    {
        return (
            canonical.name().to_owned(),
            Some(canonical.to_property_id()),
        );
    }
    (name, id)
}

pub fn canonical_style_property_identifier(property: &str) -> String {
    canonical_transform_name(style_property_identifier_for_parsing(property))
}

/// Return the sort key even for unrecognized animation properties. Web IDL
/// conversion and keyframe offset distribution still need those entries.
pub fn parse_style_property_identifier(property: &str) -> (String, Option<PropertyId>) {
    resolve_property(canonical_transform_name(identifier_spelling(property)))
}

fn identifier_spelling(property: &str) -> String {
    let property = property.trim();
    if property.starts_with("--") || property == "cssFloat" {
        return property_spelling(property);
    }
    for prefix in ["WebKit", "Webkit", "webkit"] {
        if let Some(rest) = property.strip_prefix(prefix)
            && rest
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            let property = format!("-webkit-{}", camel_to_kebab(&decapitalize_ascii_head(rest)));
            return property_spelling(&property);
        }
    }
    if property.contains('-') {
        property_spelling(property)
    } else {
        property_spelling(&camel_to_kebab(property))
    }
}

pub fn camel_case_style_property_name(name: &str) -> Option<String> {
    if name.starts_with("--") {
        return None;
    }
    if name == "float" {
        return Some("cssFloat".to_owned());
    }
    let mut output = String::with_capacity(name.len());
    let mut uppercase_next = false;
    for ch in name.chars() {
        if ch == '-' {
            uppercase_next = true;
            continue;
        }
        if uppercase_next {
            output.push(ch.to_ascii_uppercase());
            uppercase_next = false;
        } else {
            output.push(ch);
        }
    }
    (!output.is_empty()).then_some(output)
}

pub fn decapitalize_ascii_head(input: &str) -> String {
    let mut chars = input.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::new();
    out.push(first.to_ascii_lowercase());
    out.extend(chars);
    out
}

pub fn camel_to_kebab(property: &str) -> String {
    let mut out = String::new();
    for ch in property.chars() {
        if ch.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn unquote_css_string(value: &str) -> String {
    let mut parser = cssparser::Parser::new(value);
    if let Ok(name) = parser.expect_string_cloned()
        && parser.is_exhausted()
    {
        return name.to_string();
    }
    value.trim().to_owned()
}

pub fn style_sheet_text_end_position(text: &str) -> (u32, u32) {
    let end_line = text.lines().count().saturating_sub(1) as u32;
    let end_column = text
        .lines()
        .last()
        .map(|line| line.chars().count())
        .unwrap_or(0) as u32;
    (end_line, end_column)
}

#[cfg(test)]
mod tests {
    use super::{
        camel_case_style_property_name, camel_to_kebab, canonical_style_property_identifier,
        decapitalize_ascii_head, parse_computed_style_property,
    };

    #[test]
    fn style_property_identifier_matches_renderer_surface() {
        assert_eq!(canonical_style_property_identifier(" cssFloat "), "float");
        assert_eq!(
            canonical_style_property_identifier("backgroundColor"),
            "background-color"
        );
        assert_eq!(
            canonical_style_property_identifier("colorAdjust"),
            "print-color-adjust"
        );
        assert_eq!(
            canonical_style_property_identifier("WebkitTransition"),
            "transition"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitAlignContent"),
            "align-content"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-align-items"),
            "align-items"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBackgroundSize"),
            "background-size"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBackfaceVisibility"),
            "backface-visibility"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBackgroundOrigin"),
            "background-origin"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBoxShadow"),
            "box-shadow"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBorderRadius"),
            "border-radius"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-border-radius"),
            "border-radius"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBorderTopLeftRadius"),
            "border-top-left-radius"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-border-top-right-radius"),
            "border-top-right-radius"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitBorderBottomRightRadius"),
            "border-bottom-right-radius"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-border-bottom-left-radius"),
            "border-bottom-left-radius"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitTransform"),
            "transform"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitFilter"),
            "filter"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-filter"),
            "filter"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitPerspective"),
            "perspective"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-perspective"),
            "perspective"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitPerspectiveOrigin"),
            "perspective-origin"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-perspective-origin"),
            "perspective-origin"
        );
        assert_eq!(
            canonical_style_property_identifier("-Webkit-Box-Sizing"),
            "box-sizing"
        );
        assert_eq!(canonical_style_property_identifier("webkitFlex"), "flex");
        assert_eq!(
            canonical_style_property_identifier("webkitFlexFlow"),
            "flex-flow"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-flex-basis"),
            "flex-basis"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitFlexDirection"),
            "flex-direction"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-justify-content"),
            "justify-content"
        );
        assert_eq!(canonical_style_property_identifier("webkitOrder"), "order");
        assert_eq!(
            canonical_style_property_identifier("webkitTransitionDuration"),
            "transition-duration"
        );
        assert_eq!(
            canonical_style_property_identifier("-webkit-animation"),
            "animation"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitAnimationTimingFunction"),
            "animation-timing-function"
        );
        assert_eq!(
            canonical_style_property_identifier("webkitTransformStyle"),
            "transform-style"
        );
        assert_eq!(canonical_style_property_identifier("--xY"), "--xY");
    }

    #[test]
    fn style_property_identifier_helpers_convert_names() {
        assert_eq!(
            camel_case_style_property_name("float").as_deref(),
            Some("cssFloat")
        );
        assert_eq!(
            camel_case_style_property_name("-webkit-transition").as_deref(),
            Some("WebkitTransition")
        );
        assert_eq!(camel_case_style_property_name("--custom"), None);
        assert_eq!(camel_to_kebab("WebkitTransition"), "webkit-transition");
        assert_eq!(decapitalize_ascii_head("Transition"), "transition");
        assert_eq!(decapitalize_ascii_head(""), "");
    }

    #[test]
    fn parsed_value_names_match_style_map_spellings_without_reparsing() {
        crate::ensure_stylo_browser_compat_prefs();
        for spelling in crate::stylo_enabled_style_rule_property_names() {
            let id = super::PropertyId::parse_enabled_for_all_content(spelling)
                .unwrap()
                .non_custom_id()
                .unwrap();
            let (expected, _) = super::parse_style_map_property(spelling).unwrap();
            assert_eq!(super::style_map_property_name(id), expected, "{spelling}");
            let upper = spelling.to_ascii_uppercase();
            let (name, resolved) = super::resolve_style_map_property(&upper).unwrap();
            assert!(matches!(name, std::borrow::Cow::Borrowed(_)));
            let (cssom, cssom_id) = parse_computed_style_property(&upper).unwrap();
            assert_eq!(name, cssom, "{spelling}");
            assert_eq!(resolved, cssom_id, "{spelling}");
        }
    }

    #[test]
    fn computed_cssom_preserves_custom_property_keys() {
        for key in ["--x", "---", "--a;b", "--\\", "--x ", "--x y", "--Mixed"] {
            let (name, id) = parse_computed_style_property(key).unwrap();
            assert_eq!(name, key);
            let style::properties::PropertyId::Custom(custom) = id else {
                panic!("expected custom property");
            };
            assert_eq!(custom.to_string(), &key[2..]);
        }
        for key in ["--", " --x"] {
            assert!(parse_computed_style_property(key).is_none());
        }
    }
}
