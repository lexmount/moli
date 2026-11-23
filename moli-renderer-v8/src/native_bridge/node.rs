use crate::web_api_interfaces;
use crate::{
    context_bootstrap,
    dom::native::{DocumentType, Node, NodeType},
    webidl,
};
use anyhow::{Context, bail};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance};

use super::super::{
    document_runtime::DomHandle,
    util::{
        call_global_bridge_method, context_host_ptr_from_context_slot, get_private_value,
        throw_type_error, v8_string, v8str,
    },
};
use super::{
    CollectionKind, LiveCollectionQueryKind, PageScriptHost, callback_arg_string,
    runtime_ptr_from_object, set_wrapped_handle_or_null, set_wrapped_handle_or_null_for_receiver,
    throw_dom_exception,
};

mod accessors;
mod arguments;
mod bridge_callbacks;
mod character_data;
mod errors;
mod foreign;
mod metadata;
mod mutation;
pub(crate) mod reference;
mod tree;

pub(in crate::native_bridge) use accessors::node_text_content_getter_function;
use accessors::*;
use reference::NativeNodeReference;

pub(super) use self::arguments::*;
pub(super) use self::bridge_callbacks::*;
pub(crate) use self::character_data::install_character_data_template_bindings;
pub(super) use self::character_data::*;
pub(super) use self::errors::*;
pub(crate) use self::foreign::node_or_foreign_arg_handle_allow_detached;
pub(super) use self::foreign::*;
use self::metadata::*;
pub(super) use self::mutation::*;
pub(crate) use self::mutation::{validate_document_sequence, validate_pre_insert_handles};
pub(super) use self::tree::*;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Node, enumerable)]
struct NodePrototypeReflectionDeclaration {
    #[webapi(accessor_property = "nodeType", resolved_getter = node_node_type_getter_function)]
    node_type: (),
    #[webapi(accessor_property = "nodeName", resolved_getter = node_node_name_getter_function)]
    node_name: (),
    #[webapi(
        accessor_property = "nodeValue",
        resolved_getter = node_node_value_getter_function,
        setter = node_node_value_setter_function
    )]
    node_value: (),
    #[webapi(accessor_property = "isConnected", resolved_getter = node_is_connected_getter_function)]
    is_connected: (),
    #[webapi(
        accessor_property = "ownerDocument",
        resolved_getter = node_owner_document_getter_function
    )]
    owner_document: (),
    #[webapi(accessor_property = "baseURI", resolved_getter = node_base_uri_getter_function)]
    base_uri: (),
    #[webapi(accessor_property, resolved_getter = node_parent_node_getter_function)]
    parent_node: (),
    #[webapi(accessor_property, resolved_getter = node_parent_element_getter_function)]
    parent_element: (),
    #[webapi(accessor_property, resolved_getter = node_child_nodes_getter_function)]
    child_nodes: (),
    #[webapi(accessor_property, resolved_getter = node_first_child_getter_function)]
    first_child: (),
    #[webapi(accessor_property, resolved_getter = node_last_child_getter_function)]
    last_child: (),
    #[webapi(accessor_property, resolved_getter = node_previous_sibling_getter_function)]
    previous_sibling: (),
    #[webapi(accessor_property, resolved_getter = node_next_sibling_getter_function)]
    next_sibling: (),
    #[webapi(
        accessor_property,
        resolved_getter = node_text_content_getter_function,
        setter = node_text_content_setter_function
    )]
    text_content: (),
    #[webapi(method, length = 1, resolved_callback = node_append_child_callback)]
    append_child: (),
    #[webapi(method, length = 2, resolved_callback = node_insert_before_callback)]
    insert_before: (),
    #[webapi(method, length = 1, resolved_callback = node_remove_child_callback)]
    remove_child: (),
    #[webapi(method, length = 2, resolved_callback = node_replace_child_callback)]
    replace_child: (),
    #[webapi(method, length = 0, resolved_callback = node_clone_node_callback)]
    clone_node: (),
    #[webapi(method, length = 1, resolved_callback = node_contains_callback)]
    contains: (),
    #[webapi(method, length = 0, resolved_callback = node_has_child_nodes_callback)]
    has_child_nodes: (),
    #[webapi(method, length = 1, resolved_callback = node_is_same_node_callback)]
    is_same_node: (),
    #[webapi(method, length = 1, resolved_callback = node_is_equal_node_callback)]
    is_equal_node: (),
    #[webapi(method, length = 1, resolved_callback = node_compare_document_position_callback)]
    compare_document_position: (),
    #[webapi(method, length = 0, resolved_callback = node_get_root_node_callback)]
    get_root_node: (),
    #[webapi(method, length = 1, resolved_callback = node_lookup_prefix_callback)]
    lookup_prefix: (),
    #[webapi(method = "lookupNamespaceURI", length = 1, resolved_callback = node_lookup_namespace_uri_callback)]
    lookup_namespace_uri: (),
    #[webapi(method, length = 1, resolved_callback = node_is_default_namespace_callback)]
    is_default_namespace: (),
    #[webapi(method, length = 0, resolved_callback = node_normalize_callback)]
    normalize: (),
}

macro_rules! declare_parent_node_prototype {
    ($declaration:ident, $($binding:tt)*) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi($($binding)*)]
        struct $declaration {
            #[webapi(accessor_property, getter = parent_node_children_getter_function)]
            children: (),
            #[webapi(accessor_property, getter = parent_node_first_element_child_getter_function)]
            first_element_child: (),
            #[webapi(accessor_property, getter = parent_node_last_element_child_getter_function)]
            last_element_child: (),
            #[webapi(accessor_property, getter = parent_node_child_element_count_getter_function)]
            child_element_count: (),
            #[webapi(method, length = 0, callback = node_prepend_callback)]
            prepend: (),
            #[webapi(method, length = 0, callback = node_append_callback)]
            append: (),
            #[webapi(method, length = 0, callback = node_replace_children_callback)]
            replace_children: (),
            #[webapi(method = "moveBefore", length = 2, callback = node_move_before_callback)]
            move_before: (),
            #[webapi(method, length = 1, callback = super::element::node_query_selector_callback)]
            query_selector: (),
            #[webapi(method, length = 1, callback = super::element::node_query_selector_all_callback)]
            query_selector_all: (),
        }
    };
}

declare_parent_node_prototype!(
    ElementParentNodePrototypeDeclaration,
    interface = web_api_interfaces::Element,
    enumerable,
);
declare_parent_node_prototype!(
    DocumentFragmentParentNodePrototypeDeclaration,
    interface = web_api_interfaces::DocumentFragment,
    enumerable,
);
// A mixin member must validate the interface whose prototype owns it.
declare_parent_node_prototype!(
    DocumentParentNodePrototypeDeclaration,
    interface = web_api_interfaces::Document,
    enumerable
);

macro_rules! declare_child_node {
    ($($declaration:ident => $owner:ident),+ $(,)?) => {
        $(
            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$owner, enumerable)]
            struct $declaration {
                #[webapi(method, length = 0, callback = node_before_callback)]
                before: (),
                #[webapi(method, length = 0, callback = node_after_callback)]
                after: (),
                #[webapi(method, length = 0, callback = node_replace_with_callback)]
                replace_with: (),
                #[webapi(method, length = 0, callback = node_remove_callback)]
                remove: (),
            }
        )+
    };
}

declare_child_node! {
    DocumentTypeChildNodeDeclaration => DocumentType,
    ElementChildNodeDeclaration => Element,
    CharacterDataChildNodeDeclaration => CharacterData,
}

macro_rules! declare_sibling_accessors {
    ($($declaration:ident => $owner:ident),+ $(,)?) => {
        $(
            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$owner, enumerable)]
            struct $declaration {
                #[webapi(accessor_property, getter = non_document_type_child_node_previous_element_sibling_getter_function)]
                previous_element_sibling: (),
                #[webapi(accessor_property, getter = non_document_type_child_node_next_element_sibling_getter_function)]
                next_element_sibling: (),
            }
        )+
    };
}

declare_sibling_accessors! {
    ElementSiblingDeclaration => Element,
    CharacterDataSiblingDeclaration => CharacterData,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DocumentType, enumerable)]
struct DocumentTypePrototypeDeclaration {
    #[webapi(accessor_property, getter = document_type_name_getter_function)]
    name: (),
    #[webapi(accessor_property = "publicId", getter = document_type_public_id_getter_function)]
    public_id: (),
    #[webapi(accessor_property = "systemId", getter = document_type_system_id_getter_function)]
    system_id: (),
}

fn set_document_type_string_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Option<moli_dom::native::DomStringValue>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = value else {
        rv.set_undefined();
        return;
    };
    let Some(value) = crate::util::v8_string_from_dom_string_value(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

fn detached_bridge_value_for_this<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    method: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let receiver = detached_node_backing_object(scope, receiver)?;
    call_global_bridge_method(scope, method, &[receiver.into()])
}

fn detached_node_backing_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let receiver = node_backing_object(scope, receiver)?;
    get_private_value(scope, receiver, super::document::DETACHED_STATE_SLOT)?;
    Some(receiver)
}

pub(crate) fn receiver_has_detached_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    detached_node_backing_object(scope, receiver).is_some()
}

pub(super) fn throw_incompatible_getter_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    interface: &str,
    member: &str,
) {
    webidl::throw_type_error(
        scope,
        &format!("{interface}.{member} getter called on incompatible receiver."),
    );
}

pub(super) fn throw_incompatible_setter_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    interface: &str,
    member: &str,
) {
    webidl::throw_type_error(
        scope,
        &format!("{interface}.{member} setter called on incompatible receiver."),
    );
}

pub(super) fn throw_incompatible_method_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    interface: &str,
    method: &str,
) {
    webidl::throw_type_error(
        scope,
        &format!("Failed to execute '{method}' on '{interface}': Illegal invocation."),
    );
}

fn node_type_for_handle(runtime: &PageScriptHost, handle: DomHandle) -> Option<NodeType> {
    runtime.dom_host().node(handle).map(Node::node_type)
}

fn is_parent_node_receiver(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    node_type_for_handle(runtime, handle).is_some_and(|node_type| {
        matches!(
            node_type,
            NodeType::Document | NodeType::DocumentFragment | NodeType::Element
        )
    })
}

fn is_child_node_receiver(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    node_type_for_handle(runtime, handle).is_some_and(|node_type| {
        matches!(
            node_type,
            NodeType::DocumentType
                | NodeType::Element
                | NodeType::Text
                | NodeType::CDataSection
                | NodeType::Comment
                | NodeType::ProcessingInstruction
        )
    })
}

fn is_non_document_type_child_node_receiver(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    node_type_for_handle(runtime, handle).is_some_and(|node_type| {
        matches!(
            node_type,
            NodeType::Element
                | NodeType::Text
                | NodeType::CDataSection
                | NodeType::Comment
                | NodeType::ProcessingInstruction
        )
    })
}

pub(super) fn require_parent_node_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    member: &str,
    is_method: bool,
) -> bool {
    if is_parent_node_receiver(runtime, handle) {
        return true;
    }
    if is_method {
        throw_incompatible_method_receiver(scope, "ParentNode", member);
    } else {
        throw_incompatible_getter_receiver(scope, "ParentNode", member);
    }
    false
}

pub(super) fn require_child_node_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    member: &str,
) -> bool {
    if is_child_node_receiver(runtime, handle) {
        return true;
    }
    throw_incompatible_method_receiver(scope, "ChildNode", member);
    false
}

pub(super) fn require_non_document_type_child_node_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    member: &str,
) -> bool {
    if is_non_document_type_child_node_receiver(runtime, handle) {
        return true;
    }
    throw_incompatible_getter_receiver(scope, "NonDocumentTypeChildNode", member);
    false
}

pub(super) fn require_element_getter_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    member: &str,
) -> bool {
    if node_is_element(runtime, handle) {
        return true;
    }
    throw_incompatible_getter_receiver(scope, "Element", member);
    false
}

pub(super) fn require_element_setter_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    member: &str,
) -> bool {
    if node_is_element(runtime, handle) {
        return true;
    }
    throw_incompatible_setter_receiver(scope, "Element", member);
    false
}

pub(super) fn require_element_method_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    method: &str,
) -> bool {
    if node_is_element(runtime, handle) {
        return true;
    }
    throw_incompatible_method_receiver(scope, "Element", method);
    false
}

fn live_document_type_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    member: &str,
    value: for<'a> fn(&'a DocumentType) -> &'a moli_dom::native::DomStringValue,
) -> std::result::Result<moli_dom::native::DomStringValue, ()> {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args(scope, args) else {
        webidl::throw_type_error(
            scope,
            &format!("DocumentType.{member} getter called on incompatible receiver."),
        );
        return Err(());
    };
    let Some(value) = (unsafe { &*runtime_ptr })
        .dom_host()
        .node(handle)
        .and_then(Node::as_document_type)
        .map(value)
        .cloned()
    else {
        webidl::throw_type_error(
            scope,
            &format!("DocumentType.{member} getter called on incompatible receiver."),
        );
        return Err(());
    };
    Ok(value)
}

fn document_type_name_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let value = super::document::detached_doctype_name(scope, args.this())
        .or_else(|| live_document_type_value(scope, &args, "name", DocumentType::name_value).ok());
    set_document_type_string_value(scope, value, rv);
}

fn document_type_public_id_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let value = super::document::detached_doctype_public_id(scope, args.this()).or_else(|| {
        live_document_type_value(scope, &args, "publicId", DocumentType::public_id_value).ok()
    });
    set_document_type_string_value(scope, value, rv);
}

fn document_type_system_id_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let value = super::document::detached_doctype_system_id(scope, args.this()).or_else(|| {
        live_document_type_value(scope, &args, "systemId", DocumentType::system_id_value).ok()
    });
    set_document_type_string_value(scope, value, rv);
}

pub(super) fn element_name_for_owner_document(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<String> {
    let dom_host = runtime.dom_host();
    let node = dom_host.node(handle)?;
    let element = node.as_element()?;
    let owner_document = node.owner_document()?;
    let owner_is_html = dom_host
        .node(owner_document)
        .and_then(Node::as_document)
        .is_some_and(|document| document.is_html_document());
    (!owner_is_html).then(|| element.qualified_name())
}

fn parent_node_children_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if let Some(value) =
            detached_bridge_value_for_this(scope, args.this(), "__detachedChildren")
        {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(scope, "ParentNode", "children");
        rv.set_null();
        return;
    };
    if !require_parent_node_receiver(scope, unsafe { &*runtime_ptr }, handle, "children", false) {
        rv.set_null();
        return;
    }
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let collection = super::collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::Children,
        None,
        false,
    );
    rv.set(collection.into());
}

fn parent_node_first_element_child_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if let Some(value) =
            detached_bridge_value_for_this(scope, args.this(), "__detachedFirstElementChild")
        {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(scope, "ParentNode", "firstElementChild");
        rv.set_null();
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "firstElementChild",
        false,
    ) {
        rv.set_null();
        return;
    }
    let child = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(|node| node.first_element_child(unsafe { &*runtime_ptr }.dom_host().dom()));
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), child);
}

fn parent_node_last_element_child_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if let Some(value) =
            detached_bridge_value_for_this(scope, args.this(), "__detachedLastElementChild")
        {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(scope, "ParentNode", "lastElementChild");
        rv.set_null();
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "lastElementChild",
        false,
    ) {
        rv.set_null();
        return;
    }
    let child = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(|node| node.last_element_child(unsafe { &*runtime_ptr }.dom_host().dom()));
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), child);
}

fn parent_node_child_element_count_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if let Some(value) =
            detached_bridge_value_for_this(scope, args.this(), "__detachedChildElementCount")
        {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(scope, "ParentNode", "childElementCount");
        rv.set(v8::Integer::new(scope, 0).into());
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "childElementCount",
        false,
    ) {
        rv.set(v8::Integer::new(scope, 0).into());
        return;
    }
    let count = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .map(|node| node.child_element_count(unsafe { &*runtime_ptr }.dom_host().dom()))
        .unwrap_or(0);
    rv.set(v8::Integer::new(scope, count as i32).into());
}

fn non_document_type_child_node_previous_element_sibling_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if let Some(value) =
            detached_bridge_value_for_this(scope, args.this(), "__detachedPreviousElementSibling")
        {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(
            scope,
            "NonDocumentTypeChildNode",
            "previousElementSibling",
        );
        rv.set_null();
        return;
    };
    if !require_non_document_type_child_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "previousElementSibling",
    ) {
        rv.set_null();
        return;
    }
    let sibling = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(|node| node.previous_element_sibling(unsafe { &*runtime_ptr }.dom_host().dom()));
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), sibling);
}

fn non_document_type_child_node_next_element_sibling_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if let Some(value) =
            detached_bridge_value_for_this(scope, args.this(), "__detachedNextElementSibling")
        {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(scope, "NonDocumentTypeChildNode", "nextElementSibling");
        rv.set_null();
        return;
    };
    if !require_non_document_type_child_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "nextElementSibling",
    ) {
        rv.set_null();
        return;
    }
    let sibling = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(|node| node.next_element_sibling(unsafe { &*runtime_ptr }.dom_host().dom()));
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), sibling);
}

pub(crate) fn install_node_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    if interface_name == "Node" {
        NodePrototypeReflectionDeclaration::initialize_prototype_template(scope, prototype);
    }
    if interface_name == "Document" {
        DocumentParentNodePrototypeDeclaration::initialize_prototype_template(scope, prototype);
    } else if interface_name == "DocumentFragment" {
        DocumentFragmentParentNodePrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
    } else if interface_name == "Element" {
        ElementParentNodePrototypeDeclaration::initialize_prototype_template(scope, prototype);
    }
    match interface_name {
        "DocumentType" => {
            DocumentTypeChildNodeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Element" => {
            ElementChildNodeDeclaration::initialize_prototype_template(scope, prototype);
            ElementSiblingDeclaration::initialize_prototype_template(scope, prototype);
        }
        "CharacterData" => {
            CharacterDataChildNodeDeclaration::initialize_prototype_template(scope, prototype);
            CharacterDataSiblingDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
    if interface_name == "DocumentType" {
        DocumentTypePrototypeDeclaration::initialize_prototype_template(scope, prototype);
    }
}

// Native factories read regular wrappers before branding is complete. Proxy
// state comes only from a backing object admitted by the shared brand registry.
pub(super) fn node_backing_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !object.is_proxy() {
        return Some(object);
    }
    let instance = web_api_interfaces::Node::DESCRIPTOR.resolve_instance(scope, object)?;
    Some(instance.target())
}

pub(crate) fn node_runtime_and_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    let object = v8::Local::new(scope, object);
    let object =
        node_backing_object(scope, object).context("Node receiver has no native backing")?;
    live_node_from_target(scope, object)
}

fn live_node_from_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    if let Some(delegate) =
        crate::util::get_private_object(scope, object, super::document::DETACHED_LIVE_DELEGATE_SLOT)
    {
        return node_runtime_and_handle_from_object(scope, delegate);
    }
    let (runtime_ptr, handle) = super::bridge_handle_from_object(scope, object)
        .context("failed to resolve Node wrapper")?;
    match handle {
        super::BridgeHandle::Node(handle) => Ok((runtime_ptr, handle)),
        super::BridgeHandle::Window
        | super::BridgeHandle::ClassList(_, _)
        | super::BridgeHandle::Dataset(_)
        | super::BridgeHandle::Style(_)
        | super::BridgeHandle::ComputedStyle(_, _) => {
            bail!("wrapper did not contain a Node identity")
        }
    }
}

pub(crate) fn node_runtime_and_handle_from_object_or_detached(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    let object = v8::Local::new(scope, object);
    let object =
        node_backing_object(scope, object).context("Node receiver has no native backing")?;
    node_runtime_and_handle_from_target_or_detached(scope, object)
}

// Web IDL has already unwrapped registered native proxies. Identity reads use
// private slots and the producer's context directly, without entering its realm.
fn node_runtime_and_handle_from_target_or_detached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    if let Ok(node) = live_node_from_target(scope, object) {
        return Ok(node);
    }
    if let Some(node) = super::identity::resolve_object_node_ownership(scope, object) {
        return Ok(node);
    }
    // Detached node indices are host-local too. Borrowed bindings and
    // structuredClone can run in another Page, so resolve the producer's
    // lifecycle-checked context instead of looking in the caller's arena.
    let runtime_ptr = object
        .get_creation_context(scope)
        .and_then(context_host_ptr_from_context_slot)
        .context("detached node's context has no PageScriptHost")?;
    let handle = super::document::detached_native_handle_for_runtime(scope, runtime_ptr, object)
        .context("object is neither a Node wrapper nor a detached node")?;
    Ok((runtime_ptr, handle))
}

/// Resolve a DOM interface argument using native identity, without consulting
/// author properties. Only registered native proxies can expose a backing node.
pub(crate) fn branded_node_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) -> Option<DomHandle> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let instance = interface.resolve_instance(scope, object)?;
    node_runtime_and_handle_from_target_or_detached(scope, instance.target())
        .ok()
        .map(|(_, handle)| handle)
}

pub(crate) fn current_or_live_delegate_node_arg_handle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    value: v8::Local<'_, v8::Value>,
) -> Option<DomHandle> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    node_or_existing_detached_arg_handle(scope, runtime_ptr, value).or_else(|| {
        let object = v8::Global::new(scope, object);
        let object = v8::Local::new(scope, object);
        live_delegate_arg_handle(scope, runtime_ptr, object)
    })
}

pub(super) fn node_runtime_and_handle_from_args(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    node_runtime_and_handle_from_object(scope, args.this())
}

pub(super) fn node_runtime_and_handle_from_args_or_detached(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    let this = v8::Global::new(scope, args.this());
    let this = v8::Local::new(scope, this);
    node_runtime_and_handle_from_object_or_detached(scope, this)
}

pub(crate) fn node_owner_document_relevant_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Context>> {
    let document_handle = unsafe { &*runtime_ptr }
        .dom_host()
        .owner_document_handle(handle)?;
    if document_handle == unsafe { &*runtime_ptr }.document_handle() {
        return unsafe { &*runtime_ptr }.page_default_context(scope);
    }
    if let Some(child_handle) =
        unsafe { &*runtime_ptr }.child_browsing_context_host_for_document_handle(document_handle)
        && let Some(context) =
            unsafe { &*runtime_ptr }.child_browsing_context_relevant_context(scope, child_handle)
    {
        return Some(context);
    }
    let document = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .wrap_handle(scope, runtime_ptr, document_handle)?;
    document.get_creation_context(scope)
}

/// Native events use the existing target wrapper's relevant Realm. Adoption
/// changes ownerDocument without changing a platform object's creation Realm.
pub(crate) fn node_target_relevant_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Context>> {
    if let Some(wrapper) = unsafe { &*runtime_ptr }
        .native_bridge()
        .cached_handle_wrapper(scope, handle)
        && let Some(context) = wrapper.get_creation_context(scope)
    {
        return Some(context);
    }
    node_owner_document_relevant_context(scope, runtime_ptr, handle)
}

pub(crate) fn node_relevant_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Context>> {
    // Wrappers are created in their owning realm. In particular an isolated
    // world's Document must not resolve back to the frame's default context.
    object.get_creation_context(scope).or_else(|| {
        node_runtime_and_handle_from_object(scope, object)
            .ok()
            .and_then(|(runtime_ptr, handle)| {
                node_owner_document_relevant_context(scope, runtime_ptr, handle)
            })
    })
}

pub(super) fn node_arg_handle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    value: v8::Local<'_, v8::Value>,
) -> Option<DomHandle> {
    if value.is_null_or_undefined() {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let (object_runtime_ptr, handle) = node_runtime_and_handle_from_object(scope, object).ok()?;
    if object_runtime_ptr != runtime_ptr {
        return None;
    }
    Some(handle)
}

pub(super) fn insertion_document_handle(
    runtime: &PageScriptHost,
    parent: DomHandle,
) -> Option<DomHandle> {
    if node_is_document(runtime, parent) {
        Some(parent)
    } else {
        runtime
            .dom_host()
            .node(parent)
            .and_then(Node::owner_document)
    }
}

pub(super) fn node_is_document(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_document)
}

pub(super) fn node_is_element(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_element)
}

pub(super) fn set_wrapped_node_or_null(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    handle: Option<DomHandle>,
) {
    set_wrapped_handle_or_null(scope, rv, runtime_ptr, handle);
}
