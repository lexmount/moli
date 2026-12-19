//! Shared CSS parsing primitives used by moli renderer and CDP layers.
//!
//! Centralises shared declaration / `@font-face` / top-level-rule parsers and
//! the small set of string helpers around them.

mod canvas_filter;
mod canvas_font;
mod color;
mod counter_style;
mod cssom_block;
mod cssom_property;
mod declaration;
mod device;
mod font_face;
mod font_family;
mod font_palette;
mod font_selection;
mod math;
mod media;
pub use media::MediaQueryNotFound;
mod numeric_serialization;
mod root_margin;
mod stylesheet_imports;
mod stylo_prefs;
mod stylo_stylesheet;
mod transform;
mod typed_declaration;
mod typed_om;
mod util;
mod value;

pub use canvas_filter::{CanvasFilterList, parse_css_filter_for_canvas};
pub use canvas_font::{CanvasFont, CanvasFontSource, parse_css_font_for_canvas};
pub use color::{
    CanvasColor, ColorWellSpace, css_system_color_srgb, is_css_system_color_keyword,
    is_valid_css_color, parse_absolute_css_color, parse_css_color_for_canvas,
    parse_css_color_scheme_flags, parse_css_color_to_absolute, parse_css_color_to_opaque_srgb_hex,
    parse_css_color_to_srgb_bytes, parse_specified_color, serialize_color_well_value,
};
pub use counter_style::CssCounterStyleProperty;
pub use cssom_block::{CssDeclarationBlock, parse_declaration_block, project_cssom_name};
pub use cssom_property::{parse_cssom_property, parse_cssom_property_without_document};
pub use declaration::{
    CssDeclaration, DeclarationParseOptions, parse_declaration_list,
    parse_declaration_list_with_source_check, recover_stylesheet_eof_open_var_declaration_text,
};
pub use device::create_device as create_media_query_device;
pub use font_face::{
    CssFontFace, CssFontFamily, CssFontShorthand, CssFontSource, font_family_name_key,
    font_load_query_contains_css_wide_keyword, font_load_query_families, font_load_query_family,
    font_load_query_is_valid, normalize_font_face_src, parse_font_face_sources, parse_font_faces,
    parse_font_shorthand,
};
pub use font_family::{font_family_name_needs_quotes, serialize_font_family_name_utf16};
pub use font_palette::{
    CssFontPaletteValuesProperty, parse_font_palette_values_property_with_stylo,
};
pub use font_selection::{FontSelectionCapabilities, FontSelectionRange};
pub use math::{
    ContainerQueryLengthContext, CssNumericContext, CssNumericKind, CssNumericValue, UnitlessAngle,
    UnitlessLength, balanced_function_len, css_number_value_is_supported,
    css_numeric_value_is_supported, css_time_value_is_supported, number_len, parse_angle_degrees,
    parse_number, parse_px_length, resolve_css_number, resolve_css_numeric,
    resolve_length_percentage, resolve_time_seconds, starts_with_supported_math_function,
};
pub use media::{
    CssCustomMediaQuery, CssCustomMediaRuleView, append_media_query_list_medium,
    delete_media_query_list_medium, evaluate_media_query_list, media_query_list_items,
    normalize_media_query_list, parse_media_query_list_with_context, screen_media_query_matches,
};
pub use numeric_serialization::{
    css_numeric_token_value, serialize_css_number, serialize_css_token,
};
pub use root_margin::{normalize_root_margin, root_margin_components};
pub use style::moli_declaration_block::{
    CssDeclarationEntry, CssRemoveResult, CssSetResult, ParsedCssomProperty,
};
pub use stylesheet_imports::{
    StylesheetImportPlaceholderLoader, StylesheetImports,
    clone_detached_stylesheet_contents_with_stylo, native_stylesheet_import_rules,
    parse_detached_author_stylesheet_with_stylo, parse_for_import_discovery_with_stylo,
    stylesheet_import_url_identity, stylesheet_import_urls_with_stylo,
    stylesheet_imports_from_native_with_stylo,
};
pub use stylo_prefs::ensure_stylo_browser_compat_prefs;
pub use stylo_stylesheet::parse_stylesheet_without_import_loader;
pub use stylo_stylesheet::{
    CssConditionRuleView, CssContainerConditionView, CssDetachedRuleListMutation,
    CssFontFaceDescriptorEntryView, CssFontFaceRuleView, CssFontFeatureValueEntryView,
    CssFontFeatureValuesRuleView, CssImportRuleView, CssKeyframesRuleView, CssLayerRuleView,
    CssMarginRuleView, CssNamespaceRuleView, CssNativeStylesheet, CssPageDescriptorEntryView,
    CssPageRuleView, CssParsedRuleText, CssPropertyRuleView, CssRuleInsertError, CssRuleSnapshot,
    css_rule_snapshot_from_native_with_stylo, delete_detached_keyframe_rule_with_stylo,
    delete_detached_nested_rule_with_stylo, font_face_descriptor_property_names_with_stylo,
    insert_detached_keyframe_rule_with_stylo, insert_detached_nested_rule_with_stylo,
    keyframe_rule_snapshot_from_native_with_stylo, keyframe_selector_texts_match_with_stylo,
    native_stylesheet_css_text_with_stylo, native_stylesheet_font_face_rule_read_with_stylo,
    native_stylesheet_font_feature_values_rule_read_with_stylo,
    native_stylesheet_import_rule_read_with_stylo, native_stylesheet_margin_rule_read_with_stylo,
    native_stylesheet_namespace_rule_read_with_stylo,
    native_stylesheet_property_rule_read_with_stylo, normalize_keyframe_selector_text_with_stylo,
    normalize_page_selector_text_with_stylo, page_descriptor_property_names_with_stylo,
    parse_condition_rule_view_with_stylo, parse_constructed_stylesheet_rule_snapshots_with_stylo,
    parse_font_face_cssom_rule_with_stylo_context, parse_font_face_descriptor_block_with_stylo,
    parse_font_face_descriptor_entry_with_stylo, parse_font_face_rule_view_with_stylo,
    parse_font_feature_values_rule_view_with_stylo, parse_import_rule_view_with_stylo,
    parse_keyframes_rule_view_with_stylo, parse_layer_rule_view_with_stylo,
    parse_namespace_rule_view_with_stylo, parse_nested_rule_block_snapshots_with_stylo,
    parse_page_descriptor_block_with_stylo, parse_page_descriptor_entries_with_stylo,
    parse_page_margin_descriptor_block_with_stylo, parse_page_margin_rule_view_with_stylo,
    parse_page_rule_view_with_stylo, parse_page_selectors_with_stylo_context,
    parse_property_rule_view_with_stylo, parse_stylesheet_rule_snapshot_for_insert_with_stylo,
    parse_stylesheet_rule_snapshots_with_stylo, parse_stylesheet_rule_texts_with_stylo,
    refresh_native_stylesheet_namespaces_after_cssom_mutation,
};
pub use transform::{CssTransformFunction, parse_transform_function_list};
pub use typed_declaration::{
    CssDeclaredMathNode, CssDeclaredNumericValue, CssDeclaredNumericValues, CssDeclaredUnitValue,
    CssMathOperator,
};
pub use typed_om::{
    ParsedTypedStyleValue, TypedEasingValue, TypedImageValue, TypedStyleValueList,
    computed_typed_style_value_list, explicit_component_longhand, is_svg_stroke_length,
    parse_typed_style_value, reify_unparsed_style_value, typed_component_value,
};
pub use util::{
    camel_case_style_property_name, camel_to_kebab, canonical_style_property_identifier,
    canonical_style_property_name, decapitalize_ascii_head, escape_top_level_semicolons,
    is_cssom_custom_property_name, serialize_style_property_name, split_important_priority,
    stylo_cssom_property_name, unescape_top_level_semicolons, unquote_css_string,
};
pub use value::{
    css_declaration_value_has_valid_env_functions, css_value_is_eof_open_var_function,
    css_value_may_contain_env_function, css_value_may_contain_var_function,
    normalize_css_variable_specified_value, normalize_cssom_component_value_serialization,
    normalize_custom_property_specified_value, serialize_component_values_single_line,
};

/// Returns the public non-custom CSS properties that Stylo currently enables
/// in an ordinary author style rule. Callers must install their Stylo
/// preferences before taking this snapshot.
pub fn stylo_enabled_style_rule_property_names() -> Vec<&'static str> {
    use style::stylesheets::{CssRuleType, CssRuleTypes};

    style::properties::NonCustomPropertyId::iter()
        .filter(|property| {
            let id = property.to_property_id();
            id.enabled_for_all_content()
                && id.has_public_spelling()
                && property.allowed_in_rule(CssRuleTypes::from(CssRuleType::Style))
        })
        .map(style::properties::NonCustomPropertyId::name)
        .collect()
}

/// Whether the pinned Stylo world currently enables this exact CSS name in an
/// ordinary author style rule.
pub fn stylo_style_rule_property_name_is_enabled(name: &str) -> bool {
    use style::{
        properties::PropertyId,
        stylesheets::{CssRuleType, CssRuleTypes},
    };

    let Ok(PropertyId::NonCustom(property)) = PropertyId::parse_enabled_for_all_content(name)
    else {
        return false;
    };
    property.allowed_in_rule(CssRuleTypes::from(CssRuleType::Style))
}

pub use util::style_sheet_text_end_position;

pub use util::functional_pseudo_name;

pub use stylo_stylesheet::{
    container_conditions_from_native, parse_container_conditions_with_stylo,
    parse_container_rule_condition_snapshot_with_stylo,
};

/// The common browser user-agent style sheet for HTML and SVG Documents.
pub const BROWSER_UA_STYLESHEET: &str = include_str!("browser_ua.css");

#[cfg(test)]
mod property_surface_tests {
    use super::{
        stylo_enabled_style_rule_property_names, stylo_style_rule_property_name_is_enabled,
    };

    #[test]
    fn style_rule_property_surface_excludes_page_only_descriptors() {
        let names = stylo_enabled_style_rule_property_names();

        assert!(names.contains(&"color"));
        assert!(names.contains(&"margin"));
        assert!(!names.contains(&"size"));
        assert!(!names.contains(&"page-orientation"));
        assert!(!names.contains(&"-moz-box-sizing"));
        assert!(!names.contains(&"mask-position-x"));
        assert!(stylo_style_rule_property_name_is_enabled("color"));
        assert!(!stylo_style_rule_property_name_is_enabled(
            "-moz-box-sizing"
        ));
        assert!(!stylo_style_rule_property_name_is_enabled("size"));
        assert!(!stylo_style_rule_property_name_is_enabled(
            "moli-not-a-property"
        ));
    }
}
