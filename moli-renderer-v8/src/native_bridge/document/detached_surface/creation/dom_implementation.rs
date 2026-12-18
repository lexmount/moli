use super::super::*;
use crate::web_api_interfaces;

fn value_is_document_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    v8::Local::<v8::Object>::try_from(value)
        .is_ok_and(|object| web_api_interfaces::DocumentType::is_instance(scope, object))
}

pub(in crate::native_bridge) fn bridge_create_detached_document_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    _args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(document) = build_detached_document_object(scope, "plain", None, None, None) else {
        rv.set_null();
        return;
    };
    rv.set(document.into());
}

pub(in crate::native_bridge) fn bridge_create_detached_document_type_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = crate::webidl::parse_args::<DetachedDocumentTypeArgs>(scope, &args) else {
        return;
    };
    let name = moli_dom::native::DomStringValue::from_utf16(&parsed.name);
    let public_id = moli_dom::native::DomStringValue::from_utf16(&parsed.public_id);
    let system_id = moli_dom::native::DomStringValue::from_utf16(&parsed.system_id);
    match build_detached_document_type_object(scope, &name, &public_id, &system_id) {
        Some(doctype) => {
            if let Ok(owner_document) = v8::Local::<v8::Object>::try_from(args.get(3)) {
                detached_set_owner_document(scope, doctype, owner_document);
            }
            rv.set(doctype.into());
        }
        None => rv.set_null(),
    }
}

#[derive(crate::webidl::WebIdlArgs)]
struct DetachedDocumentTypeArgs {
    #[webidl(required, converter = "dom_string16")]
    name: Vec<u16>,
    #[webidl(required, converter = "dom_string16")]
    public_id: Vec<u16>,
    #[webidl(required, converter = "dom_string16")]
    system_id: Vec<u16>,
}

pub(in crate::native_bridge) fn bridge_create_detached_html_document_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let title = if args.length() == 0 || args.get(0).is_undefined() {
        None
    } else {
        let Some(value) = crate::util::v8_value_to_dom_string_u16(scope, args.get(0), false) else {
            return;
        };
        Some(value.into_vec())
    };
    let Some(document) = build_detached_html_document_object(scope, title) else {
        rv.set_null();
        return;
    };
    rv.set(document.into());
}

pub(in crate::native_bridge) fn bridge_create_detached_xml_document_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let namespace_uri = normalize_namespace(callback_arg_namespace(scope, &args, 0));
    let qualified_name = if args.get(1).is_null_or_undefined() {
        None
    } else {
        callback_arg_string(scope, &args, 1).filter(|name| !name.is_empty())
    };
    if let Some(qualified_name) = qualified_name.as_deref()
        && let Err((name, code, message)) =
            validate_qualified_element_name_and_namespace(namespace_uri.as_deref(), qualified_name)
    {
        throw_dom_exception(scope, name, code, message);
        return;
    }
    let doctype = if args.get(2).is_null_or_undefined() {
        None
    } else {
        let value = args.get(2);
        if !value_is_document_type(scope, value) {
            throw_type_error(
                scope,
                "Failed to execute 'createDocument' on 'DOMImplementation': parameter 3 is not of type 'DocumentType'.",
            );
            return;
        }
        v8::Local::<v8::Object>::try_from(value).ok()
    };
    match build_detached_document_object(scope, "xml", namespace_uri, qualified_name, doctype) {
        Some(document) => rv.set(document.into()),
        None => rv.set_null(),
    }
}
