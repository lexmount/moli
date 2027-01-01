use crate::dom::native::{Attribute, Element, Node};
use crate::util::v8_string;
use crate::webidl;

use super::super::super::{
    document,
    node::{
        node_runtime_and_handle_from_args_or_detached,
        node_runtime_and_handle_from_object_or_detached, require_element_method_receiver,
        throw_incompatible_method_receiver,
    },
};
use super::super::element_attribute_names;
use super::{AttributeNameArgs, AttributeNamespaceNameArgs};

pub(super) fn element_method_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &str,
) -> Option<(
    *mut super::super::super::PageScriptHost,
    crate::document_runtime::DomHandle,
)> {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, args)
    else {
        throw_incompatible_method_receiver(scope, "Element", method);
        return None;
    };
    if !require_element_method_receiver(scope, unsafe { &*runtime_ptr }, handle, method) {
        return None;
    }
    Some((runtime_ptr, handle))
}

fn parse_attribute_lookup<'s, T: webidl::WebIdlArguments<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    runtime: *mut super::super::super::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<(
    *mut super::super::super::PageScriptHost,
    crate::document_runtime::DomHandle,
    T,
)> {
    let parsed = webidl::parse_args::<T>(scope, args)?;
    // Only object coercion can run script and move the receiver to another tree.
    let (runtime, handle) = if args.get(0).is_object() || args.get(1).is_object() {
        node_runtime_and_handle_from_args_or_detached(scope, args).ok()?
    } else {
        (runtime, handle)
    };
    Some((runtime, handle, parsed))
}

// A primitive string cannot reenter JS during conversion. Keep brand checks
// before coercion on the general path, where script can also move the receiver.
// The outer Option signals whether the direct read handled this call, even
// when the attribute itself is missing.
fn read_string_attribute<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    read: impl FnOnce(&v8::PinScope<'s, '_>, Option<&Attribute>) -> R,
) -> Option<R> {
    if !args.get(0).is_string() {
        return None;
    }
    let receiver = args.this();
    let (runtime, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver).ok()?;
    if document::detached_native_handle_for_runtime(scope, runtime, receiver).is_some() {
        return None;
    }
    let AttributeNameArgs { name } =
        webidl::try_parse_args::<AttributeNameArgs>(scope, args).ok()?;
    let host = unsafe { &*runtime };
    host.with_receiver(scope, receiver, handle, |node, scope, _| {
        let element = node.value().as_element()?;
        // Only ASCII uppercase requires the owner document's HTML folding
        // rules. Both lookups preserve qualified names and attribute order.
        let attribute = if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            host.dom_host()
                .dom()
                .find_attribute_by_qualified_name(handle, &name)
        } else {
            element.find_attribute_by_qualified_name(&name)
        };
        Some(read(scope, attribute))
    })?
}

pub(in crate::native_bridge) fn node_has_attribute_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(present) = read_string_attribute(scope, &args, |_, attr| attr.is_some()) {
        rv.set_bool(present);
        return;
    }
    let Some((runtime_ptr, handle)) = element_method_receiver(scope, &args, "hasAttribute") else {
        rv.set_bool(false);
        return;
    };
    if document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this()).is_some() {
        document::detached_has_attribute_method_callback(scope, args, rv);
        return;
    }
    let Some((runtime_ptr, handle, parsed)) =
        parse_attribute_lookup::<AttributeNameArgs>(scope, &args, runtime_ptr, handle)
    else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(
        unsafe { &*runtime_ptr }
            .dom_host()
            .has_attribute_by_qualified_name(handle, &parsed.name),
    );
}

pub(in crate::native_bridge) fn node_has_attribute_ns_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = element_method_receiver(scope, &args, "hasAttributeNS")
    else {
        rv.set_bool(false);
        return;
    };
    if document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this()).is_some() {
        document::detached_has_attribute_ns_method_callback(scope, args, rv);
        return;
    }
    let Some((runtime_ptr, handle, parsed)) =
        parse_attribute_lookup::<AttributeNamespaceNameArgs>(scope, &args, runtime_ptr, handle)
    else {
        rv.set_bool(false);
        return;
    };
    let namespace = parsed.namespace.filter(|namespace| !namespace.is_empty());
    rv.set_bool(unsafe { &*runtime_ptr }.dom_host().has_attribute_ns(
        handle,
        namespace.as_deref(),
        &parsed.local_name,
    ));
}

pub(in crate::native_bridge) fn node_has_attributes_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = element_method_receiver(scope, &args, "hasAttributes") else {
        rv.set_bool(false);
        return;
    };
    let has_attributes = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .map(Element::has_attributes)
        .unwrap_or(false);
    rv.set_bool(has_attributes);
}

pub(in crate::native_bridge) fn node_get_attribute_names_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = element_method_receiver(scope, &args, "getAttributeNames")
    else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this()).is_some() {
        document::detached_get_attribute_names_method_callback(scope, args, rv);
        return;
    }
    let values = element_attribute_names(unsafe { &*runtime_ptr }, handle)
        .into_iter()
        .filter_map(|name| v8_string(scope, &name).map(Into::into))
        .collect::<Vec<v8::Local<'_, v8::Value>>>();
    rv.set(v8::Array::new_with_elements(scope, &values).into());
}

pub(in crate::native_bridge) fn node_get_attribute_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = read_string_attribute(scope, &args, |scope, attr| {
        attr.and_then(|attr| v8_string(scope, attr.value()))
    }) {
        if let Some(value) = value {
            rv.set(value.into());
        } else {
            rv.set_null();
        }
        return;
    }
    let Some((runtime_ptr, handle)) = element_method_receiver(scope, &args, "getAttribute") else {
        rv.set_null();
        return;
    };
    if document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this()).is_some() {
        document::detached_get_attribute_method_callback(scope, args, rv);
        return;
    }
    let Some((runtime_ptr, handle, parsed)) =
        parse_attribute_lookup::<AttributeNameArgs>(scope, &args, runtime_ptr, handle)
    else {
        rv.set_null();
        return;
    };
    let Some(value) = unsafe { &*runtime_ptr }
        .dom_host()
        .attribute_by_qualified_name(handle, &parsed.name)
    else {
        rv.set_null();
        return;
    };
    let Some(value) = v8_string(scope, value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn node_get_attribute_ns_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = element_method_receiver(scope, &args, "getAttributeNS")
    else {
        rv.set_null();
        return;
    };
    if document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this()).is_some() {
        document::detached_get_attribute_ns_method_callback(scope, args, rv);
        return;
    }
    let Some((runtime_ptr, handle, parsed)) =
        parse_attribute_lookup::<AttributeNamespaceNameArgs>(scope, &args, runtime_ptr, handle)
    else {
        rv.set_null();
        return;
    };
    let namespace = parsed.namespace.filter(|namespace| !namespace.is_empty());
    let Some(value) = unsafe { &*runtime_ptr }.dom_host().get_attribute_ns(
        handle,
        namespace.as_deref(),
        &parsed.local_name,
    ) else {
        rv.set_null();
        return;
    };
    let Some(value) = v8_string(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}
