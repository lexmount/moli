mod constructor;
mod counter_style_rule;
mod custom_media_rule;
mod detached_mutations;
mod font_palette_values;
mod grouping_rule;
mod indexed;
mod install;
mod media_list;
mod mutations;
mod native_stylesheet;
mod rule_callbacks;
mod rule_declarations;
mod rule_helpers;
mod rule_list;
mod rule_parse;
mod specific_rules;
mod style_sheet;
#[cfg(test)]
mod tests;
mod types;

// Re-export everything from submodules so siblings can cross-reference via `use super::*`
pub(crate) use constructor::*;
pub(crate) use counter_style_rule::CssCounterStyleRulePrototypeDeclaration;
use custom_media_rule::{
    CssCustomMediaRulePrototypeDeclaration, custom_media_rule_view, sync_custom_media_rule_query,
};
pub(crate) use detached_mutations::*;
pub(crate) use grouping_rule::*;
pub(crate) use install::*;
pub(crate) use media_list::*;
pub(crate) use mutations::*;
pub(crate) use native_stylesheet::*;
pub(crate) use rule_callbacks::*;
pub(crate) use rule_declarations::*;
pub(crate) use rule_helpers::*;
pub(crate) use rule_list::*;
pub(crate) use rule_parse::*;
pub(crate) use specific_rules::*;
pub(crate) use style_sheet::*;
pub use types::*;

// Imports from external crates - available to all submodules via `use super::*`
use super::css_runtime::{css_supports_condition_text, resolved_promise};
use super::*;
#[cfg(test)]
use crate::css_custom_function::css_function_rule_text_is_insertable;
use crate::detached_css_style::{
    build_lightweight_css_font_face_descriptors, build_lightweight_css_keyframe_style_declaration,
    build_lightweight_css_page_descriptors, build_lightweight_css_rule_style_declaration,
    build_lightweight_css_style_declaration, lightweight_css_style_css_text,
    set_lightweight_css_style_change_callback, set_lightweight_css_style_css_text,
    set_lightweight_css_style_css_text_without_notify,
};
use crate::webidl;
use crate::{
    document_runtime::DomHandle,
    dom::native::Node,
    style_engine::media_list::{
        append_media_query_list_medium, delete_media_query_list_medium, media_query_list_items,
        normalize_media_query_list,
    },
    util::{
        call_object_method, get_private_object, get_private_value, global_constructor_prototype,
        serialize_v8_array, set_private_value,
    },
};
use cssparser::{serialize_identifier, serialize_string};
use moli_css_parse::{
    CssDetachedRuleListMutation, CssFontFaceRuleView, CssFontFeatureValueEntryView,
    CssFontFeatureValuesRuleView, CssImportRuleView, CssMarginRuleView, CssNamespaceRuleView,
    CssPropertyRuleView, CssRuleInsertError, CssRuleSnapshot,
    keyframe_selector_texts_match_with_stylo, normalize_keyframe_selector_text_with_stylo,
    normalize_page_selector_text_with_stylo, parse_font_face_descriptor_block_with_stylo,
    parse_nested_rule_block_snapshots_with_stylo, parse_page_descriptor_block_with_stylo,
    parse_page_margin_descriptor_block_with_stylo,
    parse_stylesheet_rule_snapshot_for_insert_with_stylo,
    parse_stylesheet_rule_snapshots_with_stylo,
};
#[cfg(test)]
use moli_css_parse::{
    CssKeyframesRuleView, CssPageRuleView, parse_condition_rule_view_with_stylo,
    parse_constructed_stylesheet_rule_snapshots_with_stylo, parse_import_rule_view_with_stylo,
    parse_keyframes_rule_view_with_stylo, parse_layer_rule_view_with_stylo,
    parse_namespace_rule_view_with_stylo, parse_page_rule_view_with_stylo,
};
use moli_selector::{StyleRuleSelectorContext, canonicalize_cssom_style_rule_selector_text};
use moli_webapi_declare::WebApiFunctionTemplate;
use style::stylesheets::CssRuleType;
