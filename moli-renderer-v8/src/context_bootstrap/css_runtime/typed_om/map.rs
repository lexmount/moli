use super::*;
use crate::{detached_css_style, web_api_interfaces};

mod writable;
use crate::webidl_iterator::{
    SnapshotWebIdlIteratorKind, invoke_webidl_collection_for_each_callback,
    new_snapshot_webidl_iterator, prepare_webidl_collection_for_each_callback,
};
use moli_webapi::css_values::{
    STYLE_PROPERTY_MAP_STYLE_SLOT, new_style_property_map_read_only, style_property_map_style,
};

const ELEMENT_COMPUTED_STYLE_MAP_SLOT: &str = "__moliElementComputedStyleMap";
const STYLE_PROPERTY_MAP_ELEMENT_SLOT: &str = "__moliStylePropertyMapElement";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, enumerable)]
struct ElementComputedStyleMapPrototypeDeclaration {
    #[webapi(
        method = "computedStyleMap",
        callback = element_computed_style_map_callback,
        length = 0
    )]
    computed_style_map: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::StylePropertyMapReadOnly, enumerable)]
struct StylePropertyMapReadOnlyPrototypeDeclaration {
    #[webapi(method, callback = style_property_map_get_callback, length = 1)]
    get: (),
    #[webapi(method = "getAll", callback = style_property_map_get_all_callback, length = 1)]
    get_all: (),
    #[webapi(method, callback = style_property_map_has_callback, length = 1)]
    has: (),
    #[webapi(method, callback = style_property_map_entries_callback, length = 0)]
    entries: (),
    #[webapi(method, callback = style_property_map_keys_callback, length = 0)]
    keys: (),
    #[webapi(method, callback = style_property_map_values_callback, length = 0)]
    values: (),
    #[webapi(method = "forEach", callback = style_property_map_for_each_callback, length = 1)]
    for_each: (),
    #[webapi(alias = "entries", symbol = "iterator")]
    iterator: (),
    #[webapi(accessor_property, getter = style_property_map_size_getter_callback)]
    size: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "StylePropertyMapReadOnly")]
struct StylePropertyMapPropertyArgs {
    #[webidl(required, converter = "usv_string")]
    property: String,
}

pub(super) fn install_computed_style_map_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    writable::install(scope, template, interface_name);
    let prototype = template.prototype_template(scope);
    match interface_name {
        "Element" => {
            ElementComputedStyleMapPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "StylePropertyMapReadOnly" => {
            StylePropertyMapReadOnlyPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        _ => {}
    }
}

fn element_computed_style_map_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((host_ptr, handle)) =
        native_bridge::node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        throw_computed_style_map_illegal_invocation(scope);
        return;
    };
    if !unsafe { &*host_ptr }
        .dom_host()
        .node(handle)
        .is_some_and(|node| node.is_element())
    {
        throw_computed_style_map_illegal_invocation(scope);
        return;
    }
    if let Some(map) = get_private_object(scope, args.this(), ELEMENT_COMPUTED_STYLE_MAP_SLOT) {
        rv.set(map.into());
        return;
    }
    let context = args
        .this()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(style) = window_host::build_computed_style_object(
        scope,
        host_ptr,
        handle,
        None,
        window_host::ComputedStylePseudoArgument::originating_element(),
    ) else {
        rv.set_undefined();
        return;
    };
    let map = new_style_property_map_read_only(scope, style);
    set_private_value(
        scope,
        args.this(),
        ELEMENT_COMPUTED_STYLE_MAP_SLOT,
        map.into(),
    );
    rv.set(map.into());
}

fn style_property_map_get_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((style, property)) = map_style_and_property(scope, &args) else {
        return;
    };
    let values = style_values_for_property(scope, args.this(), style, &property);
    if let Some(value) = values.first() {
        rv.set((*value).into());
    } else {
        rv.set_undefined();
    }
}

fn style_property_map_get_all_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((style, property)) = map_style_and_property(scope, &args) else {
        return;
    };
    rv.set(style_values_array(scope, args.this(), style, &property).into());
}

fn style_property_map_has_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((style, property)) = map_style_and_property(scope, &args) else {
        return;
    };
    let has = style_property_text(scope, style, &property).is_some();
    rv.set_bool(has);
}

fn style_property_map_size_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(style) = map_style_object(scope, args.this()) else {
        throw_style_property_map_illegal_invocation(scope, "get size");
        return;
    };
    let Some(names) = map_property_names(scope, style) else {
        return;
    };
    let size = names.len().min(u32::MAX as usize) as u32;
    rv.set(v8::Integer::new_from_unsigned(scope, size).into());
}

fn style_property_map_entries_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(style) = map_style_object(scope, args.this()) else {
        throw_style_property_map_illegal_invocation(scope, "entries");
        return;
    };
    let Some(names) = map_property_names(scope, style) else {
        return;
    };
    let entries = names
        .into_iter()
        .map(|property| {
            let property_value = v8_string(scope, &property)
                .map(v8::Local::<v8::Value>::from)
                .unwrap_or_else(|| v8::undefined(scope).into());
            let values = style_values_array(scope, args.this(), style, &property);
            v8::Array::new_with_elements(scope, &[property_value, values.into()])
        })
        .map(v8::Local::<v8::Value>::from)
        .collect::<Vec<_>>();
    let entries = v8::Array::new_with_elements(scope, &entries);
    set_style_property_map_iterator(scope, entries, &mut rv);
}

fn style_property_map_keys_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(style) = map_style_object(scope, args.this()) else {
        throw_style_property_map_illegal_invocation(scope, "keys");
        return;
    };
    let Some(names) = map_property_names(scope, style) else {
        return;
    };
    let keys = names
        .into_iter()
        .filter_map(|property| v8_string(scope, &property))
        .map(v8::Local::<v8::Value>::from)
        .collect::<Vec<_>>();
    let keys = v8::Array::new_with_elements(scope, &keys);
    set_style_property_map_iterator(scope, keys, &mut rv);
}

fn style_property_map_values_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(style) = map_style_object(scope, args.this()) else {
        throw_style_property_map_illegal_invocation(scope, "values");
        return;
    };
    let Some(names) = map_property_names(scope, style) else {
        return;
    };
    let values = names
        .into_iter()
        .map(|property| style_values_array(scope, args.this(), style, &property))
        .map(v8::Local::<v8::Value>::from)
        .collect::<Vec<_>>();
    let values = v8::Array::new_with_elements(scope, &values);
    set_style_property_map_iterator(scope, values, &mut rv);
}

fn style_property_map_for_each_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(style) = map_style_object(scope, args.this()) else {
        throw_style_property_map_illegal_invocation(scope, "forEach");
        return;
    };
    let Some(callback) = prepare_webidl_collection_for_each_callback(
        scope,
        args.get(0),
        "StylePropertyMapReadOnly forEach",
    ) else {
        return;
    };
    let this_arg = args.get(1);
    let Some(names) = map_property_names(scope, style) else {
        return;
    };
    let snapshot = names
        .into_iter()
        .filter_map(|property| {
            let property_value = v8_string(scope, &property)?;
            let values = style_values_array(scope, args.this(), style, &property);
            Some((property_value, values))
        })
        .collect::<Vec<_>>();
    for (property, values) in snapshot {
        if invoke_webidl_collection_for_each_callback(
            scope,
            &callback,
            this_arg,
            values.into(),
            property.into(),
            args.this(),
        )
        .is_none()
        {
            return;
        }
    }
    rv.set_undefined();
}

fn map_style_and_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(v8::Local<'s, v8::Object>, String)> {
    let parsed = webidl::parse_args::<StylePropertyMapPropertyArgs>(scope, args)?;
    let property = canonical_map_property_name(&parsed.property).or_else(|| {
        throw_type_error(scope, "Invalid CSS property");
        None
    })?;
    let style = map_style_object(scope, args.this())?;
    Some((style, property))
}

fn map_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(element) = get_private_object(scope, map, STYLE_PROPERTY_MAP_ELEMENT_SLOT) {
        // Detached compatibility wrappers can gain a live bridge on insertion.
        // Resolve the owner's actual native declaration on each operation.
        let context = element
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, context);
        return native_bridge::element::style_for_element(scope, element);
    }
    style_property_map_style(scope, map)
}

fn canonical_map_property_name(property: &str) -> Option<String> {
    if property.trim() != property || property.is_empty() {
        return None;
    }
    if property.starts_with("--") {
        return moli_css_parse::is_cssom_custom_property_name(property)
            .then(|| property.to_owned());
    }
    let property = moli_css_parse::canonical_style_property_name(&property.to_ascii_lowercase());
    css_style_declaration_exposes_property_name(&property).then_some(property)
}

fn style_values_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> v8::Local<'s, v8::Array> {
    let values = style_values_for_property(scope, map, style, property)
        .into_iter()
        .map(v8::Local::<v8::Value>::from)
        .collect::<Vec<_>>();
    v8::Array::new_with_elements(scope, &values)
}

fn style_values_for_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Vec<v8::Local<'s, v8::Object>> {
    // CSSStyleValue objects belong to the map's realm, even when a
    // method from another realm is borrowed. IDL conversion/errors stay in
    // the callee realm, outside this reification scope.
    let context = map
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(value) =
        detached_css_style::css_declaration_typed_numeric_value(scope, style, property)
    {
        match value {
            moli_css_parse::CssDeclaredNumericValue::Unit(value) => {
                return vec![values::unit_value(scope, value.value, value.unit)];
            }
            moli_css_parse::CssDeclaredNumericValue::RangeRestrictedUnit(value) => {
                return math::range_restricted_unit(scope, value)
                    .into_iter()
                    .collect();
            }
            moli_css_parse::CssDeclaredNumericValue::Expression(source) => {
                let base_url = parse::base_url(scope);
                if let Some(parsed) =
                    moli_css_parse::parse_typed_style_value(property, &source, base_url.as_ref())
                {
                    return values::from_parsed(scope, property, &source, parsed, true);
                }
            }
        }
    }
    if native_bridge::element::style_declaration_is_computed(scope, style)
        && let Some(parsed) =
            native_bridge::element::computed_typed_style_value_from_object(scope, style, property)
    {
        return values::from_computed(scope, property, parsed);
    }
    let Some(text) = style_property_text(scope, style, property) else {
        return Vec::new();
    };
    if !native_bridge::element::style_declaration_is_computed(scope, style) {
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        let base_url = parse::base_url(scope);
        if let Some(parsed) =
            moli_css_parse::parse_typed_style_value(property, &text, base_url.as_ref())
        {
            return values::from_parsed(scope, property, &text, parsed, false);
        }
        if property.starts_with("--")
            && let Some(parts) = moli_css_parse::reify_unparsed_style_value(&text, None)
        {
            return vec![unparsed::from_native(scope, parts)];
        }
        return vec![values::opaque_style_value(scope, property, &text)];
    }
    let components = if property.starts_with("--") {
        vec![text]
    } else {
        top_level_comma_separated_component_values(&text).unwrap_or_else(|| vec![text])
    };
    components
        .into_iter()
        .map(|component| {
            values::style_value_from_text(scope, component.trim(), !property.starts_with("--"))
        })
        .collect()
}

fn style_property_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<String> {
    let text = detached_css_style::css_declaration_property_value(scope, style, property)?;
    if !text.is_empty() {
        return Some(text);
    }
    map_property_names(scope, style)?
        .iter()
        .any(|name| name == property)
        .then_some(text)
}

fn map_property_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<Vec<String>> {
    if !native_bridge::element::style_declaration_is_computed(scope, style) {
        return Some(detached_css_style::css_declaration_property_names(
            scope, style,
        ));
    }
    // Computed CSSStyleDeclaration and Typed OM enumerate one public property list.
    let mut names = native_bridge::element::style_property_names_from_object(scope, style)?;
    names.sort_by(|left, right| {
        typed_om_property_sort_category(left)
            .cmp(&typed_om_property_sort_category(right))
            .then_with(|| left.cmp(right))
    });
    names.dedup();
    Some(names)
}

fn typed_om_property_sort_category(property: &str) -> u8 {
    if property.starts_with("--") {
        2
    } else if property.starts_with('-') {
        1
    } else {
        0
    }
}

fn set_style_property_map_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(iterator) = new_snapshot_webidl_iterator(
        scope,
        array,
        SnapshotWebIdlIteratorKind::StylePropertyMapReadOnly,
    ) {
        rv.set(iterator.into());
    } else {
        rv.set_undefined();
    }
}

fn throw_computed_style_map_illegal_invocation(scope: &mut v8::PinScope<'_, '_>) {
    throw_type_error(
        scope,
        "Failed to execute 'computedStyleMap' on 'Element': Illegal invocation.",
    );
}

fn throw_style_property_map_illegal_invocation(scope: &mut v8::PinScope<'_, '_>, method: &str) {
    throw_type_error(
        scope,
        &format!("Failed to execute '{method}' on 'StylePropertyMapReadOnly': Illegal invocation."),
    );
}
