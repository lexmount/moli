use crate::web_api_interfaces;
use moli_css_parse::cssom_property_name_for_stylo;
use std::{collections::HashSet, sync::LazyLock};

use super::{
    css_style::{
        CssStyleDeclarationItemArgs, CssStyleDeclarationPropertyArgs,
        CssStyleDeclarationSetPropertyArgs, camel_case_style_property_name,
        canonical_style_property_identifier,
    },
    util::{set_private_value, throw_type_error, v8_string},
    webidl,
};
use moli_webapi::css_declarations::{
    initialize_lightweight_css_style_declaration, is_lightweight_style_object, set_style_interface,
};
use moli_webapi_declare::WebApiFunctionTemplate;

use crate::context_bootstrap::css_stylesheet_runtime::{
    remove_rule_style_property, replace_rule_style_css_text, set_rule_style_property,
    with_cssom_declarations,
};

const STYLE_RULE_OWNER: &str = "__moliStyleRuleOwner";

pub(crate) fn bind_style_declaration_to_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    rule: v8::Local<'s, v8::Object>,
) {
    set_private_value(scope, style, STYLE_RULE_OWNER, rule.into());
}

fn style_rule_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    crate::util::get_private_object(scope, style, STYLE_RULE_OWNER)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleDeclaration)]
struct LightweightCssStylePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = style_length_getter_callback,
        enumerable
    )]
    length: (),
    #[webapi(
        accessor_property = "cssText",
        getter = style_css_text_getter_callback,
        setter = style_css_text_setter_callback,
        enumerable
    )]
    css_text: (),
    #[webapi(method = "setProperty", length = 2, callback = style_set_property_callback)]
    set_property: (),
    #[webapi(
        method = "getPropertyValue",
        length = 1,
        callback = style_get_property_value_callback
    )]
    get_property_value: (),
    #[webapi(
        method = "removeProperty",
        length = 1,
        callback = style_remove_property_callback
    )]
    remove_property: (),
    #[webapi(
        method = "getPropertyPriority",
        length = 1,
        callback = style_get_property_priority_callback
    )]
    get_property_priority: (),
    #[webapi(method, length = 1, callback = style_item_callback)]
    item: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleProperties, enumerable)]
struct CssStylePropertiesPrototypeDeclaration {
    #[webapi(
        accessor_property = "cssFloat",
        getter = style_named_property_getter_callback,
        setter = style_named_property_setter_callback,
        data = crate::util::v8str(scope, "float")
    )]
    css_float: (),
}

const LIGHTWEIGHT_STYLE_PROPERTIES: &[&str] = &[
    "accent-color",
    "all",
    "align-content",
    "align-items",
    "align-self",
    "alignment-baseline",
    "aspect-ratio",
    "baseline-shift",
    "animation",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-fill-mode",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-range",
    "animation-range-end",
    "animation-range-start",
    "animation-timeline",
    "animation-timing-function",
    "appearance",
    "backface-visibility",
    "background",
    "background-attachment",
    "background-blend-mode",
    "background-clip",
    "background-color",
    "background-image",
    "background-origin",
    "background-position",
    "background-repeat",
    "background-size",
    "baseline-source",
    "block-size",
    "bookmark-level",
    "bookmark-state",
    "border",
    "border-block-end-color",
    "border-block-start-color",
    "border-bottom",
    "border-bottom-color",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-color",
    "border-image",
    "border-image-outset",
    "border-image-repeat",
    "border-image-slice",
    "border-image-source",
    "border-image-width",
    "border-inline-end-color",
    "border-inline-start-color",
    "border-left",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-radius",
    "border-right",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-spacing",
    "border-style",
    "border-top",
    "border-top-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-top-style",
    "border-top-width",
    "border-width",
    "bottom",
    "box-shadow",
    "box-sizing",
    "caption-side",
    "caret-color",
    "clear",
    "clip",
    "clip-path",
    "color",
    "color-scheme",
    "column-gap",
    "column-rule-width",
    "column-span",
    "column-width",
    "container",
    "container-name",
    "container-type",
    "content",
    "content-visibility",
    "cursor",
    "direction",
    "display",
    "empty-cells",
    "filter",
    "flex",
    "flex-basis",
    "flex-direction",
    "flex-flow",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "float",
    "font",
    "font-family",
    "font-kerning",
    "font-size",
    "font-style",
    "font-variant",
    "font-variant-alternates",
    "font-variant-caps",
    "font-variant-east-asian",
    "font-variant-emoji",
    "font-variant-ligatures",
    "font-variant-numeric",
    "font-variant-position",
    "font-weight",
    "forced-color-adjust",
    "gap",
    "grid-column",
    "grid-column-end",
    "grid-column-start",
    "height",
    "inset",
    "isolation",
    "justify-content",
    "justify-self",
    "left",
    "letter-spacing",
    "line-height",
    "link-parameters",
    "list-style",
    "list-style-image",
    "list-style-position",
    "list-style-type",
    "margin",
    "margin-block",
    "margin-block-end",
    "margin-block-start",
    "margin-bottom",
    "margin-inline",
    "margin-inline-end",
    "margin-inline-start",
    "margin-left",
    "margin-right",
    "margin-top",
    "mask",
    "mask-clip",
    "mask-composite",
    "mask-image",
    "mask-mode",
    "mask-origin",
    "mask-position",
    "mask-repeat",
    "mask-size",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "mix-blend-mode",
    "object-position",
    "opacity",
    "order",
    "orphans",
    "overscroll-behavior",
    "overscroll-behavior-block",
    "overscroll-behavior-inline",
    "overscroll-behavior-x",
    "overscroll-behavior-y",
    "overflow",
    "overflow-x",
    "overflow-y",
    "outline",
    "outline-color",
    "outline-style",
    "outline-width",
    "padding",
    "padding-bottom",
    "padding-block-end",
    "padding-block-start",
    "padding-inline-end",
    "padding-inline-start",
    "padding-left",
    "padding-right",
    "padding-top",
    "page-break-after",
    "page-break-before",
    "page-break-inside",
    "perspective",
    "perspective-origin",
    "place-content",
    "pointer-events",
    "position",
    "print-color-adjust",
    "quotes",
    "reading-flow",
    "reading-order",
    "right",
    "rotate",
    "row-gap",
    "scale",
    "scroll-margin-top",
    "scroll-padding-bottom",
    "scroll-snap-align",
    "scrollbar-color",
    "scrollbar-width",
    "shape-margin",
    "table-layout",
    "text-align",
    "text-decoration",
    "text-decoration-color",
    "text-decoration-fill",
    "text-decoration-inset",
    "text-decoration-line",
    "text-decoration-skip-ink",
    "text-decoration-skip-spaces",
    "text-decoration-stroke",
    "text-decoration-style",
    "text-decoration-thickness",
    "text-emphasis",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-emphasis-style",
    "text-indent",
    "text-shadow",
    "text-size-adjust",
    "text-transform",
    "text-underline-offset",
    "text-underline-position",
    "tab-size",
    "top",
    "touch-action",
    "transform",
    "transform-origin",
    "transform-style",
    "transition",
    "transition-behavior",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing-function",
    "unicode-bidi",
    "user-select",
    "visibility",
    "widows",
    "will-change",
    "zoom",
    "-webkit-text-fill-color",
    "-webkit-text-stroke",
    "-webkit-text-stroke-color",
    "-webkit-text-stroke-width",
    "white-space",
    "width",
    "z-index",
    "word-spacing",
    "writing-mode",
];
const CSS_STYLE_DECLARATION_PROPERTY_ALIASES: &[&str] = &["color-adjust", "font-width"];
const CSS_STYLE_DECLARATION_WEBKIT_ALIASES: &[&str] = &[
    "webkitAlignContent",
    "webkitAlignItems",
    "webkitAlignSelf",
    "webkitAnimation",
    "webkitAnimationDelay",
    "webkitAnimationDirection",
    "webkitAnimationDuration",
    "webkitAnimationFillMode",
    "webkitAnimationIterationCount",
    "webkitAnimationName",
    "webkitAnimationPlayState",
    "webkitAnimationTimingFunction",
    "webkitAppearance",
    "webkitBackfaceVisibility",
    "WebKitBackgroundClip",
    "webkitBackgroundOrigin",
    "webkitBackgroundSize",
    "webkitBorderBottomLeftRadius",
    "webkitBorderBottomRightRadius",
    "webkitBorderRadius",
    "webkitBorderTopLeftRadius",
    "webkitBorderTopRightRadius",
    "webkitBoxShadow",
    "webkitBoxSizing",
    "webkitFilter",
    "webkitFlex",
    "webkitFlexBasis",
    "webkitFlexDirection",
    "webkitFlexFlow",
    "webkitFlexGrow",
    "webkitFlexShrink",
    "webkitFlexWrap",
    "webkitJustifyContent",
    "webkitMask",
    "webkitMaskBoxImage",
    "webkitMaskBoxImageOutset",
    "webkitMaskBoxImageRepeat",
    "webkitMaskBoxImageSlice",
    "webkitMaskBoxImageSource",
    "webkitMaskBoxImageWidth",
    "webkitMaskClip",
    "webkitMaskComposite",
    "webkitMaskImage",
    "webkitMaskOrigin",
    "webkitMaskPosition",
    "webkitMaskRepeat",
    "webkitMaskSize",
    "webkitOrder",
    "webkitPerspective",
    "webkitPerspectiveOrigin",
    "webkitTransform",
    "webkitTransformOrigin",
    "webkitTransformStyle",
    "webkitTransition",
    "webkitTransitionDelay",
    "webkitTransitionDuration",
    "webkitTransitionProperty",
    "webkitTransitionTimingFunction",
    "webkitUserSelect",
];

static CSS_STYLE_DECLARATION_EXPOSED_PROPERTY_NAMES: LazyLock<HashSet<String>> =
    LazyLock::new(|| {
        let mut names = HashSet::new();
        for_each_css_style_declaration_exposed_property_name(&mut |name| {
            names.insert(name.to_owned());
        });
        names
    });

static CSS_STYLE_DECLARATION_STANDARD_PROPERTY_NAMES: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| {
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        let mut names = Vec::from(LIGHTWEIGHT_STYLE_PROPERTIES);
        let mut seen = names.iter().copied().collect::<HashSet<_>>();
        for name in moli_css_parse::stylo_enabled_style_rule_property_names() {
            if seen.insert(name) {
                names.push(name);
            }
        }
        names
    });

pub(crate) fn css_style_declaration_exposes_property_name(property: &str) -> bool {
    CSS_STYLE_DECLARATION_EXPOSED_PROPERTY_NAMES.contains(property)
}

pub(crate) fn css_style_declaration_standard_property_names() -> &'static [&'static str] {
    &CSS_STYLE_DECLARATION_STANDARD_PROPERTY_NAMES
}

fn for_each_css_style_declaration_exposed_property_name(visit: &mut impl FnMut(&str)) {
    let mut seen = HashSet::new();
    for name in css_style_declaration_standard_property_names() {
        for_each_css_property_accessor_name(name, &mut |name| {
            if seen.insert(name.to_owned()) {
                visit(name);
            }
        });
    }
    for_each_css_style_declaration_compat_alias_name_with_seen(&mut seen, visit);
}

fn for_each_css_style_declaration_compat_alias_name_with_seen(
    seen: &mut HashSet<String>,
    visit: &mut impl FnMut(&str),
) {
    for name in CSS_STYLE_DECLARATION_PROPERTY_ALIASES {
        for_each_css_property_accessor_name(name, &mut |name| {
            if seen.insert(name.to_owned()) {
                visit(name);
            }
        });
    }
    for alias in CSS_STYLE_DECLARATION_WEBKIT_ALIASES {
        if seen.insert((*alias).to_owned()) {
            visit(alias);
        }
        if let Some(property_name) = webkit_css_property_name_for_alias(alias) {
            for_each_css_property_accessor_name(&property_name, &mut |name| {
                if seen.insert(name.to_owned()) {
                    visit(name);
                }
            });
        }
    }
}

fn for_each_css_property_accessor_name(css_property_name: &str, visit: &mut impl FnMut(&str)) {
    visit(css_property_name);
    if let Some(camel_name) = camel_case_style_property_name(css_property_name)
        && camel_name != css_property_name
    {
        visit(&camel_name);
    }
    if let Some(webkit_name) = webkit_cased_style_property_name(css_property_name) {
        visit(&webkit_name);
    }
}

fn webkit_cased_style_property_name(property: &str) -> Option<String> {
    let suffix = property.strip_prefix("-webkit-")?;
    let camel = camel_case_style_property_name(suffix)?;
    Some(format!("webkit{}", uppercase_ascii_head(&camel)))
}

fn webkit_css_property_name_for_alias(alias: &str) -> Option<String> {
    for prefix in ["WebKit", "Webkit", "webkit"] {
        let Some(rest) = alias.strip_prefix(prefix) else {
            continue;
        };
        if rest
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            return Some(format!(
                "-webkit-{}",
                moli_css_parse::camel_to_kebab(&lowercase_ascii_head(rest))
            ));
        }
    }
    None
}

fn uppercase_ascii_head(input: &str) -> String {
    let mut chars = input.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::new();
    out.push(first.to_ascii_uppercase());
    out.extend(chars);
    out
}

use moli_css_parse::decapitalize_ascii_head as lowercase_ascii_head;

pub(crate) fn build_lightweight_css_font_face_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let style = new_rule_declaration_object(scope);
    moli_webapi::css_declarations::initialize_lightweight_css_font_face_descriptors(scope, style);
    style
}

pub(crate) fn build_lightweight_css_page_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let style = new_rule_declaration_object(scope);
    moli_webapi::css_declarations::initialize_lightweight_css_page_descriptors(scope, style);
    style
}

pub(crate) fn build_lightweight_css_rule_style_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let style = new_rule_declaration_object(scope);
    initialize_lightweight_css_style_declaration(scope, style);
    style
}

fn new_rule_declaration_object<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(rule_style_indexed_getter)
            .query(rule_style_indexed_query)
            .enumerator(rule_style_indexed_enumerator),
    );
    template
        .new_instance(scope)
        .expect("rule style declaration object")
}

pub(crate) fn build_lightweight_css_keyframe_style_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let style = build_lightweight_css_rule_style_declaration(scope);
    set_style_interface(scope, style, "CSSKeyframeProperties");
    style
}

fn rule_style_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let name = style_rule_owner(scope, args.holder()).and_then(|rule| {
        with_cssom_declarations(scope, rule, |block| block.item(index as usize)).flatten()
    });
    let Some(value) = name.as_deref().and_then(|name| v8_string(scope, name)) else {
        return v8::Intercepted::kNo;
    };
    rv.set(value.into());
    v8::Intercepted::kYes
}

fn rule_style_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    let exists = style_rule_owner(scope, args.holder()).and_then(|rule| {
        with_cssom_declarations(scope, rule, |block| (index as usize) < block.len())
    });
    if exists == Some(true) {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        v8::Intercepted::kYes
    } else {
        v8::Intercepted::kNo
    }
}

fn rule_style_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let length = style_rule_owner(scope, args.holder())
        .and_then(|rule| with_cssom_declarations(scope, rule, |block| block.len()))
        .unwrap_or_default();
    let keys = (0..length)
        .map(|index| v8::Integer::new_from_unsigned(scope, index as u32).into())
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}

pub(crate) fn install_css_style_declaration_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "CSSStyleDeclaration" => {
            install_lightweight_style_template_getter(
                scope,
                prototype,
                "parentRule",
                None,
                style_parent_rule_getter_callback,
            );
        }
        "CSSStyleProperties" => {
            install_lightweight_css_style_prototype_template(scope, prototype, false);
            CssStylePropertiesPrototypeDeclaration::initialize_prototype_template(scope, prototype);
            for_each_css_style_declaration_exposed_property_name(&mut |name| {
                if name != "cssFloat" {
                    install_style_property_template_accessor(
                        scope,
                        prototype,
                        name,
                        css_style_properties_property_getter_callback,
                        css_style_properties_property_setter_callback,
                    );
                }
            });
        }
        "CSSFontFaceDescriptors" => {
            install_lightweight_css_style_prototype_template(scope, prototype, true);
            install_descriptor_prototype_template_properties(
                scope,
                prototype,
                moli_css_parse::font_face_descriptor_property_names_with_stylo(),
            );
        }
        "CSSPageDescriptors" => {
            install_lightweight_css_style_prototype_template(scope, prototype, false);
            install_descriptor_prototype_template_properties(
                scope,
                prototype,
                moli_css_parse::page_descriptor_property_names_with_stylo(),
            );
        }
        _ => {}
    }
}

fn install_lightweight_css_style_prototype_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    install_standard_properties: bool,
) {
    LightweightCssStylePrototypeDeclaration::initialize_prototype_template(scope, prototype);
    if install_standard_properties {
        install_lightweight_style_property_template_accessors(scope, prototype);
    }
}

fn install_lightweight_style_template_getter<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    name: &str,
    data: Option<v8::Local<'s, v8::Value>>,
    getter: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let getter = build_lightweight_style_accessor_template(scope, getter, data, 0);
    set_lightweight_style_accessor_template_name(scope, getter, &format!("get {name}"));
    define_lightweight_style_template_accessor(scope, prototype, name, getter, None);
}

fn install_lightweight_style_template_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    name: &str,
    data: Option<v8::Local<'s, v8::Value>>,
    getter: impl v8::MapFnTo<v8::FunctionCallback>,
    setter: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let getter = build_lightweight_style_accessor_template(scope, getter, data, 0);
    set_lightweight_style_accessor_template_name(scope, getter, &format!("get {name}"));
    let setter = build_lightweight_style_accessor_template(scope, setter, data, 1);
    set_lightweight_style_accessor_template_name(scope, setter, &format!("set {name}"));
    define_lightweight_style_template_accessor(scope, prototype, name, getter, Some(setter));
}

fn define_lightweight_style_template_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    name: &str,
    getter: v8::Local<'s, v8::FunctionTemplate>,
    setter: Option<v8::Local<'s, v8::FunctionTemplate>>,
) {
    let Some(key) = v8_string(scope, name) else {
        return;
    };
    prototype.set_accessor_property(
        key.into(),
        Some(getter),
        setter,
        v8::PropertyAttribute::NONE,
    );
}

fn build_lightweight_style_accessor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    data: Option<v8::Local<'s, v8::Value>>,
    length: i32,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let builder = v8::FunctionTemplate::builder(callback)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    match data {
        Some(data) => builder.data(data).build(scope),
        None => builder.build(scope),
    }
}

fn set_lightweight_style_accessor_template_name(
    scope: &mut v8::PinScope<'_, '_, ()>,
    function: v8::Local<'_, v8::FunctionTemplate>,
    name: &str,
) {
    if let Some(name) = v8_string(scope, name) {
        function.set_class_name(name);
    }
}

fn install_lightweight_style_property_template_accessors<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    target: v8::Local<'s, v8::ObjectTemplate>,
) {
    for_each_css_style_declaration_exposed_property_name(&mut |name| {
        install_style_property_template_accessor(
            scope,
            target,
            name,
            style_named_property_getter_callback,
            style_named_property_setter_callback,
        );
    });
}

fn install_style_property_template_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    target: v8::Local<'s, v8::ObjectTemplate>,
    name: &str,
    getter: impl v8::MapFnTo<v8::FunctionCallback>,
    setter: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    // Preserve the public accessor spelling and store its CSS name as
    // callback data. Aliases and camel case are fixed at installation.
    if let Some(name_value) = v8_string(scope, &canonical_style_property_identifier(name)) {
        let data = name_value.into();
        install_lightweight_style_template_accessor(
            scope,
            target,
            name,
            Some(data),
            getter,
            setter,
        );
    }
}

fn install_descriptor_prototype_template_properties<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    properties: &[&str],
) {
    let mut define = |name: &str| {
        install_style_property_template_accessor(
            scope,
            prototype,
            name,
            style_named_property_getter_callback,
            style_named_property_setter_callback,
        );
    };
    for name in properties {
        define(name);
        if let Some(camel_name) = camel_case_style_property_name(name)
            && camel_name != *name
        {
            define(&camel_name);
        }
    }
}

fn lightweight_style_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if is_lightweight_style_object(scope, style) {
        Some(style)
    } else {
        throw_type_error(scope, "Illegal invocation");
        None
    }
}

fn is_css_style_declaration_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> bool {
    is_lightweight_style_object(scope, style)
        || crate::native_bridge::element::is_live_style_declaration_object(scope, style)
}

fn style_property_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    name: &str,
) -> String {
    style_rule_owner(scope, style)
        .and_then(|rule| with_cssom_declarations(scope, rule, |block| block.property_value(name)))
        .flatten()
        .unwrap_or_default()
}

fn set_style_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    name: &str,
    value: &str,
    priority: bool,
) {
    if let Some(rule) = style_rule_owner(scope, style) {
        set_rule_style_property(
            scope,
            rule,
            crate::css_style::CssPropertyInput::cssom(name, value, priority),
        );
    }
}

fn style_length_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_lightweight_style_object(scope, args.this()) {
        crate::native_bridge::element::style_length_getter_callback(scope, args, rv);
        return;
    }
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    let length = style_rule_owner(scope, style)
        .and_then(|rule| with_cssom_declarations(scope, rule, |block| block.len()))
        .unwrap_or_default();
    rv.set(v8::Integer::new(scope, length as i32).into());
}

fn style_parent_rule_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if crate::native_bridge::element::is_live_style_declaration_object(scope, args.this()) {
        rv.set_null();
        return;
    }
    let Some(_) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    if let Some(rule) = style_rule_owner(scope, args.this()) {
        rv.set(rule.into());
        return;
    }
    rv.set_null();
}

fn style_css_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_lightweight_style_object(scope, args.this()) {
        crate::native_bridge::element::style_css_text_getter_callback(scope, args, rv);
        return;
    }
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    let css_text = style_rule_owner(scope, style)
        .and_then(|rule| with_cssom_declarations(scope, rule, |block| block.css_text()))
        .unwrap_or_default();
    if let Some(value) = v8_string(scope, &css_text) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

fn style_css_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_lightweight_style_object(scope, args.this()) {
        crate::native_bridge::element::style_css_text_setter_callback(scope, args, _rv);
        return;
    }
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    let Some(parsed) =
        webidl::parse_args::<crate::css_style::CssStyleDeclarationCssTextArgs>(scope, &args)
    else {
        return;
    };
    if let Some(rule) = style_rule_owner(scope, style) {
        replace_rule_style_css_text(scope, rule, &parsed.value);
    }
}

fn css_style_properties_property_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !web_api_interfaces::CSSStyleProperties::is_instance(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    style_named_property_getter_callback(scope, args, rv);
}

fn css_style_properties_property_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !web_api_interfaces::CSSStyleProperties::is_instance(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    style_named_property_setter_callback(scope, args, rv);
}

fn style_named_property_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(name) = args.data().to_string(scope) else {
        rv.set_empty_string();
        return;
    };
    let name = name.to_rust_string_lossy(scope);
    let value = if is_lightweight_style_object(scope, args.this()) {
        Some(style_property_value(scope, args.this(), &name))
    } else {
        crate::native_bridge::element::live_style_named_property_value(scope, args.this(), &name)
    };
    let Some(value) = value else {
        return;
    };
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

fn style_named_property_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(name) = args.data().to_string(scope) else {
        return;
    };
    let value = args.get(0);
    let name = name.to_rust_string_lossy(scope);
    if !is_lightweight_style_object(scope, args.this()) {
        crate::native_bridge::element::set_live_style_named_property_value(
            scope,
            args.this(),
            &name,
            value,
        );
        return;
    }
    if let Some(value) = crate::css_style::css_style_declaration_property_value(scope, value) {
        set_style_entry(scope, args.this(), &name, &value, false);
    }
}

fn style_set_property_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_css_style_declaration_receiver(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if crate::native_bridge::element::is_live_style_declaration_object(scope, args.this()) {
        crate::native_bridge::element::style_set_property_callback(scope, args, _rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationSetPropertyArgs>(scope, &args)
    else {
        return;
    };
    if !parsed.priority.is_empty() && !parsed.priority.eq_ignore_ascii_case("important") {
        return;
    }
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    set_style_entry(
        scope,
        style,
        cssom_property_name_for_stylo(&parsed.property),
        &parsed.value,
        parsed.priority.eq_ignore_ascii_case("important"),
    );
}

fn style_get_property_value_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_css_style_declaration_receiver(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if crate::native_bridge::element::is_live_style_declaration_object(scope, args.this()) {
        crate::native_bridge::element::style_get_property_value_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationPropertyArgs>(scope, &args) else {
        rv.set_empty_string();
        return;
    };
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    let value = style_property_value(
        scope,
        style,
        cssom_property_name_for_stylo(&parsed.property),
    );
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

fn style_remove_property_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_css_style_declaration_receiver(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if crate::native_bridge::element::is_live_style_declaration_object(scope, args.this()) {
        crate::native_bridge::element::style_remove_property_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationPropertyArgs>(scope, &args) else {
        rv.set_empty_string();
        return;
    };
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    let previous = style_rule_owner(scope, style)
        .map(|rule| {
            remove_rule_style_property(scope, rule, cssom_property_name_for_stylo(&parsed.property))
        })
        .unwrap_or_default();
    if let Some(previous) = v8_string(scope, &previous) {
        rv.set(previous.into());
    } else {
        rv.set_empty_string();
    }
}

fn style_get_property_priority_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_css_style_declaration_receiver(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if crate::native_bridge::element::is_live_style_declaration_object(scope, args.this()) {
        crate::native_bridge::element::style_get_property_priority_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationPropertyArgs>(scope, &args) else {
        rv.set(v8::String::empty(scope).into());
        return;
    };
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    let priority = if style_property_priority_for_query(
        scope,
        style,
        cssom_property_name_for_stylo(&parsed.property),
    ) {
        "important"
    } else {
        ""
    };
    if let Some(priority) = v8_string(scope, priority) {
        rv.set(priority.into());
    } else {
        rv.set(v8::String::empty(scope).into());
    }
}

fn style_property_priority_for_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    name: &str,
) -> bool {
    if let Some(rule) = style_rule_owner(scope, style) {
        return with_cssom_declarations(scope, rule, |block| block.property_priority(name))
            .unwrap_or_default();
    }
    false
}

fn style_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !is_css_style_declaration_receiver(scope, args.this()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if crate::native_bridge::element::is_live_style_declaration_object(scope, args.this()) {
        crate::native_bridge::element::style_item_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationItemArgs>(scope, &args) else {
        return;
    };
    let Some(style) = lightweight_style_receiver(scope, args.this()) else {
        return;
    };
    if let Some(rule) = style_rule_owner(scope, style) {
        let name = with_cssom_declarations(scope, rule, |block| block.item(parsed.index as usize))
            .flatten();
        let value = name
            .as_deref()
            .and_then(|name| v8_string(scope, name))
            .unwrap_or_else(|| v8::String::empty(scope));
        rv.set(value.into());
        return;
    }
    rv.set_empty_string();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanned_css_property_accessor_exposes_name(
        css_property_name: &str,
        exposed_name: &str,
    ) -> bool {
        css_property_name == exposed_name
            || camel_case_style_property_name(css_property_name)
                .as_deref()
                .is_some_and(|camel_name| camel_name == exposed_name)
            || webkit_cased_style_property_name(css_property_name)
                .as_deref()
                .is_some_and(|webkit_name| webkit_name == exposed_name)
    }

    fn scanned_css_style_declaration_exposes_property_name(property: &str) -> bool {
        css_style_declaration_standard_property_names()
            .iter()
            .any(|name| scanned_css_property_accessor_exposes_name(name, property))
            || CSS_STYLE_DECLARATION_PROPERTY_ALIASES
                .iter()
                .any(|name| scanned_css_property_accessor_exposes_name(name, property))
            || CSS_STYLE_DECLARATION_WEBKIT_ALIASES.contains(&property)
            || CSS_STYLE_DECLARATION_WEBKIT_ALIASES.iter().any(|alias| {
                webkit_css_property_name_for_alias(alias)
                    .as_deref()
                    .is_some_and(|name| scanned_css_property_accessor_exposes_name(name, property))
            })
    }

    fn add_accessor_name_probes(probes: &mut HashSet<String>, property: &str) {
        probes.insert(property.to_owned());
        probes.insert(format!("{property}-unknown"));
        probes.insert(uppercase_ascii_head(property));
        if let Some(camel_name) = camel_case_style_property_name(property) {
            probes.insert(camel_name.clone());
            probes.insert(format!("{camel_name}Unknown"));
            probes.insert(uppercase_ascii_head(&camel_name));
        }
        if let Some(webkit_name) = webkit_cased_style_property_name(property) {
            probes.insert(webkit_name.clone());
            probes.insert(format!("{webkit_name}Unknown"));
            probes.insert(uppercase_ascii_head(&webkit_name));
        }
    }

    #[test]
    fn css_style_declaration_exposed_name_registry_matches_scan_semantics() {
        let mut probes = HashSet::new();
        for property in css_style_declaration_standard_property_names()
            .iter()
            .chain(CSS_STYLE_DECLARATION_PROPERTY_ALIASES)
        {
            add_accessor_name_probes(&mut probes, property);
        }
        for alias in CSS_STYLE_DECLARATION_WEBKIT_ALIASES {
            probes.insert((*alias).to_owned());
            probes.insert(format!("{alias}Unknown"));
            probes.insert(uppercase_ascii_head(alias));
            if let Some(property) = webkit_css_property_name_for_alias(alias) {
                add_accessor_name_probes(&mut probes, &property);
            }
        }
        probes.extend(
            [
                "",
                "notAProperty",
                "FontSize",
                "font_size",
                "WebKitTransform",
                "WebkitTransform",
                "webkitTransform",
                "WebKitBackgroundClip",
                "-webkit-transform",
                "webkit-text-fill-color",
                "webkitTextFillColor",
                "color-adjust",
                "colorAdjust",
            ]
            .into_iter()
            .map(str::to_owned),
        );

        for property in probes {
            assert_eq!(
                css_style_declaration_exposes_property_name(&property),
                scanned_css_style_declaration_exposes_property_name(&property),
                "exposure changed for {property:?}"
            );
        }
    }

    #[test]
    fn css_style_declaration_registry_is_the_accessor_name_set() {
        let mut accessor_names = HashSet::new();
        for_each_css_style_declaration_exposed_property_name(&mut |name| {
            accessor_names.insert(name.to_owned());
        });

        assert_eq!(
            &*CSS_STYLE_DECLARATION_EXPOSED_PROPERTY_NAMES,
            &accessor_names
        );
    }

    #[test]
    fn css_style_declaration_exposes_standard_mask_longhands() {
        for property in [
            "mask-clip",
            "mask-composite",
            "mask-image",
            "mask-mode",
            "mask-origin",
            "mask-position",
            "mask-repeat",
            "mask-size",
        ] {
            assert!(css_style_declaration_exposes_property_name(property));
            let camel = camel_case_style_property_name(property).unwrap();
            assert!(css_style_declaration_exposes_property_name(&camel));
        }

        for property in ["mask-position-x", "mask-position-y"] {
            assert!(!css_style_declaration_exposes_property_name(property));
            let prefixed = format!("-webkit-{property}");
            assert!(css_style_declaration_exposes_property_name(&prefixed));
            let camel = webkit_cased_style_property_name(&prefixed).unwrap();
            assert!(css_style_declaration_exposes_property_name(&camel));
        }
    }

    #[test]
    fn stylo_property_exposure_matches_chromium_for_former_gecko_gates() {
        for property in crate::chromium_property_surface::FORMER_GECKO_GATED_SUPPORTED_PROPERTIES {
            assert!(
                css_style_declaration_exposes_property_name(property),
                "Chromium-supported Stylo property should be exposed: {property}"
            );
        }

        for property in crate::chromium_property_surface::GECKO_ONLY_UNSUPPORTED_PROPERTIES {
            assert!(
                !css_style_declaration_exposes_property_name(property),
                "Gecko-only property must stay hidden: {property}"
            );
        }
    }
}
