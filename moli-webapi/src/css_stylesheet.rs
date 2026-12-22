//! CSSOM object declarations for rules, sheets, and their lists.

use crate::interfaces as web_api_interfaces;
use moli_v8_util::get_private_value;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

pub const CSS_AT_RULE_TYPE_SLOT: &str = "__moliCssRuleType";

pub const CSS_MEDIA_LIST_OWNER_RULE_SLOT: &str = "__moliCssMediaListOwnerRule";

pub const CSS_RULE_PARENT_RULE_SLOT: &str = "__moliCssRuleParentRule";

pub const CSS_RULE_PARENT_STYLE_SHEET_SLOT: &str = "__moliCssRuleParentStyleSheet";

pub const CSS_STYLE_SHEET_RULES_SLOT: &str = "__moliCssStyleSheetRules";

pub const STYLE_SHEET_LIST_LENGTH_SLOT: &str = "__moliStyleSheetListLength";

const CSS_FONT_FEATURE_VALUES_MAP_BACKING_SLOT: &str = "__moliCssFontFeatureValuesMapBacking";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSStyleSheet)]
pub struct CssStyleSheetDeclaration<'scope> {
    #[webapi(slot = CSS_STYLE_SHEET_RULES_SLOT)]
    pub rules: v8::Local<'scope, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StyleSheetList)]
pub struct StyleSheetListDeclaration {
    #[webapi(slot = STYLE_SHEET_LIST_LENGTH_SLOT, init = 0)]
    pub length: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSRuleList)]
pub struct CssRuleListDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSRule)]
pub struct CssAtRuleDeclaration<'scope> {
    #[webapi(slot = CSS_AT_RULE_TYPE_SLOT)]
    pub rule_type: u32,
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSMarginRule)]
pub struct CssMarginRuleDeclaration<'scope> {
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSKeyframeRule)]
pub struct CssKeyframeRuleDeclaration<'scope> {
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSFontFeatureValuesRule)]
pub struct CssFontFeatureValuesRuleDeclaration<'scope> {
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSPrivateRule)]
pub struct CssPrivateRuleDeclaration<'scope> {
    #[webapi(slot = CSS_AT_RULE_TYPE_SLOT)]
    pub rule_type: u32,
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSPropertyRule)]
pub struct CssPropertyRuleDeclaration<'scope> {
    #[webapi(slot = CSS_AT_RULE_TYPE_SLOT)]
    pub rule_type: u32,
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSStyleRule)]
pub struct CssStyleRuleDeclaration<'scope> {
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSNestedDeclarations)]
pub struct CssNestedDeclarationsRuleDeclaration<'scope> {
    #[webapi(slot = CSS_RULE_PARENT_RULE_SLOT)]
    pub parent_rule: v8::Local<'scope, v8::Object>,
    #[webapi(slot = CSS_RULE_PARENT_STYLE_SHEET_SLOT)]
    pub parent_style_sheet: Option<v8::Local<'scope, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::MediaList)]
pub struct MediaListDeclaration<'scope> {
    #[webapi(slot = CSS_MEDIA_LIST_OWNER_RULE_SLOT)]
    pub owner: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSFontFeatureValuesMap, require_prototype)]
struct CssFontFeatureValuesMapObjectDeclaration<'s> {
    #[webapi(slot = CSS_FONT_FEATURE_VALUES_MAP_BACKING_SLOT)]
    backing: v8::Local<'s, v8::Map>,
}

pub fn new_css_font_feature_values_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Map>,
) -> Option<v8::Local<'s, v8::Object>> {
    CssFontFeatureValuesMapObjectDeclaration::new(backing)
        .bind(scope)
        .ok()
}

pub fn css_font_feature_values_map_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private_value(scope, map, CSS_FONT_FEATURE_VALUES_MAP_BACKING_SLOT)
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
}

pub const CSS_RULE_UNKNOWN_RULE_TYPE: u32 = 0;

pub const CSS_RULE_STYLE_RULE_TYPE: u32 = 1;

pub const CSS_RULE_IMPORT_RULE_TYPE: u32 = 3;

pub const CSS_RULE_MEDIA_RULE_TYPE: u32 = 4;

pub const CSS_RULE_FONT_FACE_RULE_TYPE: u32 = 5;

pub const CSS_RULE_PAGE_RULE_TYPE: u32 = 6;

pub const CSS_RULE_KEYFRAMES_RULE_TYPE: u32 = 7;

pub const CSS_RULE_KEYFRAME_RULE_TYPE: u32 = 8;

pub const CSS_RULE_MARGIN_RULE_TYPE: u32 = 9;

pub const CSS_RULE_NAMESPACE_RULE_TYPE: u32 = 10;

pub const CSS_RULE_COUNTER_STYLE_RULE_TYPE: u32 = 11;

pub const CSS_RULE_SUPPORTS_RULE_TYPE: u32 = 12;

pub const CSS_RULE_FONT_FEATURE_VALUES_RULE_TYPE: u32 = 14;

pub const CSS_RULE_CONTAINER_RULE_TYPE: u32 = 17;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSRule)]
pub struct CssRuleConstantsDeclaration {
    #[webapi(constant = "UNKNOWN_RULE", value = CSS_RULE_UNKNOWN_RULE_TYPE)]
    pub unknown_rule: (),

    #[webapi(constant = "STYLE_RULE", value = CSS_RULE_STYLE_RULE_TYPE)]
    pub style_rule: (),

    #[webapi(constant = "CHARSET_RULE", value = 2u32)]
    pub charset_rule: (),

    #[webapi(constant = "IMPORT_RULE", value = CSS_RULE_IMPORT_RULE_TYPE)]
    pub import_rule: (),

    #[webapi(constant = "MEDIA_RULE", value = CSS_RULE_MEDIA_RULE_TYPE)]
    pub media_rule: (),

    #[webapi(constant = "FONT_FACE_RULE", value = CSS_RULE_FONT_FACE_RULE_TYPE)]
    pub font_face_rule: (),

    #[webapi(constant = "PAGE_RULE", value = CSS_RULE_PAGE_RULE_TYPE)]
    pub page_rule: (),

    #[webapi(constant = "KEYFRAMES_RULE", value = CSS_RULE_KEYFRAMES_RULE_TYPE)]
    pub keyframes_rule: (),

    #[webapi(constant = "KEYFRAME_RULE", value = CSS_RULE_KEYFRAME_RULE_TYPE)]
    pub keyframe_rule: (),

    #[webapi(constant = "MARGIN_RULE", value = CSS_RULE_MARGIN_RULE_TYPE)]
    pub margin_rule: (),

    #[webapi(constant = "NAMESPACE_RULE", value = CSS_RULE_NAMESPACE_RULE_TYPE)]
    pub namespace_rule: (),

    #[webapi(
        constant = "COUNTER_STYLE_RULE",
        value = CSS_RULE_COUNTER_STYLE_RULE_TYPE
    )]
    pub counter_style_rule: (),

    #[webapi(constant = "SUPPORTS_RULE", value = CSS_RULE_SUPPORTS_RULE_TYPE)]
    pub supports_rule: (),

    #[webapi(
        constant = "FONT_FEATURE_VALUES_RULE",
        value = CSS_RULE_FONT_FEATURE_VALUES_RULE_TYPE
    )]
    pub font_feature_values_rule: (),

    #[webapi(constant = "VIEWPORT_RULE", value = 15u32)]
    pub viewport_rule: (),

    #[webapi(constant = "REGION_STYLE_RULE", value = 16u32)]
    pub region_style_rule: (),

    #[webapi(constant = "CONTAINER_RULE", value = CSS_RULE_CONTAINER_RULE_TYPE)]
    pub container_rule: (),
}
