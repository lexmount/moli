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
mod numeric_serialization;
mod root_margin;
mod stylesheet_imports;
mod stylo_prefs;
mod stylo_stylesheet;
mod transform;
#[cfg(test)]
mod typed_om_tests;
mod util;

pub use canvas_filter::{CanvasFilterList, parse_css_filter_for_canvas};
pub use canvas_font::{CanvasFont, CanvasFontSource, parse_css_font_for_canvas};
pub use color::{
    CanvasColor, ColorWellSpace, is_valid_css_color, parse_absolute_css_color, parse_canvas_color,
    parse_css_color_for_canvas, parse_css_color_scheme_flags, parse_css_color_to_opaque_srgb_hex,
    parse_css_color_to_srgb_bytes, parse_specified_color, serialize_color_well_value,
};
pub use counter_style::CssCounterStyleProperty;
pub use cssom_block::{
    CssDeclarationBlock, parse_cssom_property_in_context, parse_declaration_block,
};
pub use cssom_property::parse_typed_property;
pub use declaration::{
    CssDeclaration, parse_inspector_declarations, recover_stylesheet_eof_open_var_declaration_text,
};
pub use device::{
    DocumentFontSettings, UserFontMetrics, create_style_device, medium_font_size_for_generic,
};
pub use font_face::{
    CssFontFamily, CssFontSource, FontLoadQuery, absolute_font_size_px, font_family_name_key,
    parse_font_face_sources, parse_font_load_query, parse_system_font_shorthand,
};
pub use font_family::{font_family_name_needs_quotes, serialize_font_family_name_utf16};
pub use font_palette::CssFontPaletteValuesProperty;
pub use font_selection::{FontSelectionCapabilities, FontSelectionRange};
pub use math::format_css_numeric_literal;
pub use media::{
    MediaQueryNotFound, ParsedSourceSizes, append_media_query_list_medium,
    delete_media_query_list_medium, media_list_matches, parse_media_query_list,
    parse_media_query_list_with_context, parse_source_size_list, screen_media_query_matches,
};
pub use numeric_serialization::{
    css_numeric_token_value, join_css_token_streams, serialize_css_token,
};
pub use root_margin::ObserverMargin;
pub use style::moli_declaration_block::{CssRemoveResult, CssSetResult, ParsedCssomProperty};
pub use style::moli_numeric::{
    CssNumericContext, UnitlessAngle, UnitlessLength, parse_angle_degrees, parse_number,
    parse_px_length,
};
pub use style::moli_rule_tree::{
    font_face_descriptor_names as font_face_descriptor_property_names_with_stylo,
    page_descriptor_names as page_descriptor_property_names_with_stylo,
    refresh_stylesheet_namespaces_after_cssom_mutation as refresh_native_stylesheet_namespaces_after_cssom_mutation,
};
pub use style::stylesheets::RulesMutateError as CssRuleInsertError;
pub use stylesheet_imports::{
    StylesheetImportPlaceholderLoader, StylesheetImports,
    clone_detached_stylesheet_contents_with_stylo, native_stylesheet_import_rules,
    parse_detached_author_stylesheet_with_stylo, parse_for_import_discovery_with_stylo,
    stylesheet_import_url_identity, stylesheet_import_urls_with_stylo,
    stylesheet_imports_from_native_with_stylo,
};
pub use stylo_prefs::ensure_stylo_browser_compat_prefs;
pub use stylo_stylesheet::{
    native_stylesheet_css_text_with_stylo, parse_page_selectors_with_stylo_context,
    parse_stylesheet_without_import_loader, set_font_face_descriptor_with_stylo,
};
pub use transform::parse_dom_transform_matrix;
pub use util::{
    camel_case_style_property_name, camel_to_kebab, canonical_style_property_identifier,
    canonical_style_property_name, decapitalize_ascii_head, parse_computed_style_property,
    parse_style_map_property, parse_style_property_identifier, resolve_style_map_property,
    style_map_property_name, style_property_identifier_for_parsing,
    style_property_name_for_parsing, style_sheet_text_end_position, unquote_css_string,
};

pub type CssNativeStylesheet = style::servo_arc::Arc<style::stylesheets::Stylesheet>;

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

/// The common browser user-agent style sheet for HTML and SVG Documents.
pub const BROWSER_UA_STYLESHEET: &str = include_str!("browser_ua.css");

#[cfg(test)]
mod property_surface_tests {
    use super::stylo_enabled_style_rule_property_names;

    #[test]
    fn style_rule_property_surface_excludes_page_only_descriptors() {
        let names = stylo_enabled_style_rule_property_names();

        assert!(names.contains(&"color"));
        assert!(names.contains(&"margin"));
        assert!(!names.contains(&"size"));
        assert!(!names.contains(&"page-orientation"));
        assert!(!names.contains(&"-moz-box-sizing"));
        assert!(!names.contains(&"mask-position-x"));
        assert!(!names.contains(&"moli-not-a-property"));
    }
}
