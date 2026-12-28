use super::*;
use crate::dom::native::DomStringValue;
use crate::util::v8_string_from_utf16_units;
use moli_webapi_declare::WebApiInstance;

pub(super) fn node_node_type_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(kind) = NativeNodeReference::read(
        scope,
        receiver,
        "nodeType",
        |_, _| 2,
        |_, _, node| node.data().node_type() as i32,
    ) {
        rv.set_int32(kind);
    }
}

pub(super) fn node_node_name_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let name = NativeNodeReference::read(
        scope,
        receiver,
        "nodeName",
        |scope, attr| attr.name(scope),
        |_, _, node| Some(element_name_for_owner_document(node)),
    )
    .flatten();
    if let Some(name) = name.and_then(|name| v8_string(scope, &name)) {
        rv.set(name.into());
    }
}

pub(super) fn node_node_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = NativeNodeReference::read(
        scope,
        receiver,
        "nodeValue",
        |scope, attr| attribute_value_string(&attr.value(scope), scope),
        |host, scope, node| host.character_data_string(scope, node),
    ) else {
        return;
    };
    match value {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

fn attribute_value_string<'s>(
    value: &DomStringValue,
    scope: &v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::String>> {
    if let Some(text) = value.as_str()
        && text.len() <= v8::String::MAX_LENGTH
    {
        return v8_string(scope, text);
    }
    v8_string_from_utf16_units(scope, &value.utf16_units())
}

// Keep the converted argument as DOMString code units until we know
// whether the receiver needs a scalar view for a container or an Attr.
fn nullable_node_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    member: &'static str,
) -> Option<Vec<u16>> {
    if value.is_null_or_undefined() {
        return Some(Vec::new());
    }
    match webidl::convert::<webidl::DomString16>(
        scope,
        value,
        webidl::Context::member("Node", member),
    ) {
        Ok(value) => Some(value.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

pub(super) fn node_node_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    // Receiver validation is generated. Conversion precedes native resolution
    // because toString can adopt the node into another document.
    let Some(units) = nullable_node_units(scope, args.get(0), "nodeValue") else {
        return;
    };
    let Some(node) = NativeNodeReference::receiver(scope, args.this(), "nodeValue") else {
        return;
    };
    match node {
        NativeNodeReference::Attr(attr) => {
            attr.set_value(scope, DomStringValue::from_utf16(&units))
        }
        NativeNodeReference::Tree { node, .. } => {
            let runtime = unsafe { &mut *node.runtime_ptr };
            let Some(removed_count) = runtime
                .dom_host()
                .node(node.handle)
                .and_then(|value| runtime.character_data_length(value))
            else {
                return;
            };
            runtime.set_character_data_utf16_units_for_edit(
                scope,
                node.runtime_ptr,
                node.handle,
                &units,
            );
            context_bootstrap::live_ranges_character_data_reset(
                scope,
                node.handle,
                removed_count as u32,
                units.len() as u32,
            );
        }
    }
}

pub(super) fn node_is_connected_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(node) = NativeNodeReference::resolved_receiver(scope, receiver, "isConnected") else {
        return;
    };
    rv.set_bool(node.tree_node().is_some_and(|node| {
        unsafe { &*node.runtime_ptr }.node_is_connected_for_web_api(node.handle)
    }));
}

pub(super) fn node_owner_document_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(node) = NativeNodeReference::resolved_receiver(scope, receiver, "ownerDocument")
    else {
        return;
    };
    match node {
        NativeNodeReference::Attr(attr) => match attr.owner_document(scope) {
            Some(document) => rv.set(document.into()),
            None => rv.set_null(),
        },
        NativeNodeReference::Tree { node, object } => {
            let owner = unsafe { &*node.runtime_ptr }
                .read_receiver_node(scope, object, node.handle, |n| {
                    n.owner_document().map(|doc| doc.id())
                })
                .flatten();
            set_wrapped_handle_or_null_for_receiver(
                scope,
                &mut rv,
                node.runtime_ptr,
                args.this(),
                owner,
            );
        }
    }
}

pub(super) fn node_base_uri_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(node) = NativeNodeReference::resolved_receiver(scope, receiver, "baseURI") else {
        return;
    };
    let node = match node {
        NativeNodeReference::Tree { node, .. } => Some(node),
        NativeNodeReference::Attr(attr) => attr
            .owner_document(scope)
            .and_then(|document| reference::TreeNodeReference::from_object(scope, document)),
    };
    let Some(node) = node else {
        return;
    };
    let runtime = unsafe { &*node.runtime_ptr };
    let Some(document) = runtime.dom_host().owner_document_handle(node.handle) else {
        return;
    };
    let url = runtime.document_base_url_for_handle(document);
    if let Some(value) = v8_string(scope, url.as_str()) {
        rv.set(value.into());
    }
}

enum NodeTreeRelation {
    Parent,
    ParentElement,
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
}

fn node_tree_relation_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    relation: NodeTreeRelation,
) {
    if receiver.ty().name() == web_api_interfaces::Attr::NAME {
        if NativeNodeReference::tree_receiver(scope, receiver, "tree relation").is_some() {
            rv.set_null();
        }
        return;
    }
    let Ok((runtime, related)) = PageScriptHost::read_related_node(
        scope,
        args.this(),
        receiver.target(),
        NodeAccess::Tree,
        |node| {
            Some(match relation {
                NodeTreeRelation::Parent => node.parent(),
                NodeTreeRelation::ParentElement => {
                    node.parent().filter(|p| p.data().as_element().is_some())
                }
                NodeTreeRelation::FirstChild => node.first_child(),
                NodeTreeRelation::LastChild => node.last_child(),
                NodeTreeRelation::PreviousSibling => node.previous_sibling(),
                NodeTreeRelation::NextSibling => node.next_sibling(),
            })
        },
    ) else {
        throw_incompatible_method_receiver(scope, "Node", "tree relation");
        return;
    };
    related
        .unwrap_or(RelatedNode::Null)
        .set(scope, &mut rv, runtime, args.this());
}

pub(super) fn node_parent_node_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_tree_relation_getter(scope, receiver, args, rv, NodeTreeRelation::Parent);
}
pub(super) fn node_parent_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_tree_relation_getter(scope, receiver, args, rv, NodeTreeRelation::ParentElement);
}
pub(super) fn node_first_child_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_tree_relation_getter(scope, receiver, args, rv, NodeTreeRelation::FirstChild);
}
pub(super) fn node_last_child_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_tree_relation_getter(scope, receiver, args, rv, NodeTreeRelation::LastChild);
}
pub(super) fn node_previous_sibling_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_tree_relation_getter(scope, receiver, args, rv, NodeTreeRelation::PreviousSibling);
}
pub(super) fn node_next_sibling_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_tree_relation_getter(scope, receiver, args, rv, NodeTreeRelation::NextSibling);
}

pub(super) fn node_child_nodes_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if receiver.ty().name() == web_api_interfaces::Attr::NAME {
        if let Some(NativeNodeReference::Attr(attr)) =
            NativeNodeReference::resolved_receiver(scope, receiver, "childNodes")
            && let Some(list) = attr.child_nodes(scope)
        {
            rv.set(list.into());
        }
        return;
    }
    let target = receiver.target();
    match child_list_for_receiver(scope, target, target, LiveCollectionQueryKind::ChildNodes) {
        Ok(Some(list)) => rv.set(list.into()),
        Ok(None) => {}
        Err(_) => throw_incompatible_method_receiver(scope, "Node", "childNodes"),
    }
}

// The native marker proves the complete Node binding of a primary tree
// node. Attr, proxies and other worlds require the Web IDL check instead.
pub(super) fn node_text_content_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    if let Some(text) = PageScriptHost::inline_text_content(scope, receiver) {
        match text {
            Some(value) => rv.set(value.into()),
            None => rv.set_null(),
        }
        return;
    }
    let Some(instance) = web_api_interfaces::Node::DESCRIPTOR.resolve_instance(scope, receiver)
    else {
        moli_webapi_declare::__private::throw_illegal_invocation(scope);
        return;
    };
    node_text_content_getter_function(scope, instance, args, rv);
}

pub(in crate::native_bridge) fn node_text_content_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = NativeNodeReference::read(
        scope,
        instance,
        "textContent",
        |scope, attr| attribute_value_string(&attr.value(scope), scope),
        |host, scope, node| host.text_content_string(scope, node),
    ) else {
        return;
    };
    match value {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

pub(super) fn node_text_content_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    // This accessor handles both receiver checks. Reject an invalid
    // receiver before argument conversion, which can run script.
    if !web_api_interfaces::Node::is_instance(scope, args.this()) {
        moli_webapi_declare::__private::throw_illegal_invocation(scope);
        return;
    }
    let Some(units) = nullable_node_units(scope, args.get(0), "textContent") else {
        return;
    };
    let Some(node) = NativeNodeReference::receiver(scope, args.this(), "textContent") else {
        return;
    };
    match node {
        NativeNodeReference::Attr(attr) => {
            attr.set_value(scope, DomStringValue::from_utf16(&units))
        }
        NativeNodeReference::Tree { node, .. } => {
            let runtime = unsafe { &*node.runtime_ptr };
            let Some(native) = runtime.dom_host().node(node.handle) else {
                return;
            };
            if native.is_document() || native.as_document_type().is_some() {
                return;
            }
            if let Some(removed_count) = runtime.character_data_length(native) {
                unsafe { &mut *node.runtime_ptr }.set_character_data_utf16_units_for_edit(
                    scope,
                    node.runtime_ptr,
                    node.handle,
                    &units,
                );
                context_bootstrap::live_ranges_character_data_reset(
                    scope,
                    node.handle,
                    removed_count as u32,
                    units.len() as u32,
                );
            } else {
                set_text_content_in_reaction_scope(
                    scope,
                    node.runtime_ptr,
                    node.handle,
                    DomStringValue::from_utf16(&units),
                );
            }
        }
    }
}
