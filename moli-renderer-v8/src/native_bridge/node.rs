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
pub(in crate::native_bridge) mod reference;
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
pub(crate) use self::mutation::validate_pre_insert_handles;
pub(super) use self::mutation::*;
pub(super) use self::tree::*;

// Document and named form properties can route these getters through
// V8's interceptor path. A Node signature there adds a template walk on
// top of the concrete brand check needed to distinguish Attr from tree nodes.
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
        receiver = false,
        getter = node_text_content_read,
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
    ($declaration:ident, $owner:ident) => {
        declare_parent_node_prototype!(
            $declaration, $owner,
            parent_node_children_getter_function,
            parent_node_element_child
        );
    };
    ($declaration:ident, $owner:ident, $children:ident, $edge:ident $(, receiver = $check:literal)?) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$owner, enumerable)]
        struct $declaration {
            #[webapi(accessor_property, getter = $children $(, receiver = $check)?)]
            children: (),
            #[webapi(accessor_property, getter = $edge::<true> $(, receiver = $check)?)]
            first_element_child: (),
            #[webapi(accessor_property, getter = $edge::<false> $(, receiver = $check)?)]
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

// The mixin shares callbacks. Each prototype requires its own receiver.
declare_parent_node_prototype!(DocumentParentNodePrototypeDeclaration, Document);
declare_parent_node_prototype!(
    DocumentFragmentParentNodePrototypeDeclaration,
    DocumentFragment
);
// These three getters validate the Element while reading its traced children.
// All other members retain the declaration's receiver check.
declare_parent_node_prototype!(
    ElementParentNodePrototypeDeclaration,
    Element,
    element_children_read,
    element_child_read,
    receiver = false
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
#[webapi(interface = web_api_interfaces::DocumentType, enumerable, signature)]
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
    value: Option<String>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = value else {
        rv.set_undefined();
        return;
    };
    let Some(value) = v8_string(scope, &value) else {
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
    call_global_bridge_method(scope, method, &[receiver.into()]).ok()
}

fn detached_node_backing_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let receiver = node_backing_object(receiver)?;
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
    value: for<'a> fn(&'a DocumentType) -> &'a str,
) -> std::result::Result<String, ()> {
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
        .map(str::to_owned)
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
        .or_else(|| live_document_type_value(scope, &args, "name", DocumentType::name).ok());
    set_document_type_string_value(scope, value, rv);
}

fn document_type_public_id_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let value = super::document::detached_doctype_public_id(scope, args.this()).or_else(|| {
        live_document_type_value(scope, &args, "publicId", DocumentType::public_id).ok()
    });
    set_document_type_string_value(scope, value, rv);
}

fn document_type_system_id_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let value = super::document::detached_doctype_system_id(scope, args.this()).or_else(|| {
        live_document_type_value(scope, &args, "systemId", DocumentType::system_id).ok()
    });
    set_document_type_string_value(scope, value, rv);
}

pub(super) fn element_name_for_owner_document(node: moli_dom::native::NodeRef<'_>) -> String {
    if let Some(element) = node.data().as_element()
        && let Some(owner) = node.owner_document()
        && !owner
            .data()
            .as_document()
            .is_some_and(|d| d.is_html_document())
    {
        return element.qualified_name();
    }
    node.data().node_name()
}

pub(super) enum RelatedNode<'s> {
    Null,
    Wrapper(v8::Local<'s, v8::Object>),
    Handle(DomHandle),
}

impl<'s> RelatedNode<'s> {
    pub(super) fn set(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        rv: &mut v8::ReturnValue<'_, v8::Value>,
        runtime_ptr: *mut PageScriptHost,
        receiver: v8::Local<'_, v8::Object>,
    ) {
        match self {
            Self::Null => rv.set_null(),
            // The direct path has already excluded foreign aliases.
            Self::Wrapper(live) => rv.set(live.into()),
            Self::Handle(id) => {
                set_wrapped_handle_or_null_for_receiver(scope, rv, runtime_ptr, receiver, Some(id))
            }
        }
    }
}

pub(super) struct NodeCollectionContext<'s> {
    pub(super) owner: v8::Local<'s, v8::Context>,
    pub(super) receiver: v8::Local<'s, v8::Context>,
}

/// Resolve the collection in its native host, preserving the receiver's
/// world. Related Pages share an isolate but not node IDs or wrapper caches.
/// After cross-Page adoption the original wrapper forwards to a delegate
/// in the destination host. Its creation context also keeps that host live.
pub(super) fn node_collection_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    receiver: v8::Local<'_, v8::Object>,
) -> Option<NodeCollectionContext<'s>> {
    let requested = receiver.get_creation_context(scope)?;
    if context_host_ptr_from_context_slot(requested) == Some(runtime) {
        return Some(NodeCollectionContext {
            owner: requested,
            receiver: requested,
        });
    }

    let receiver = v8::Local::new(scope, receiver);
    let backing = node_backing_object(receiver)?;
    let delegate = live_delegate(scope, backing)?;
    let owner = delegate.get_creation_context(scope)?;
    if context_host_ptr_from_context_slot(owner) != Some(runtime) {
        return None;
    }
    let owner = super::window_context_in_wrapper_world(scope, owner, requested)
        .ok()
        .flatten()
        .filter(|&context| context_host_ptr_from_context_slot(context) == Some(runtime))?;
    Some(NodeCollectionContext {
        owner,
        receiver: requested,
    })
}

/// A direct primary wrapper already identifies the owner and its world.
/// Other receivers retain the descriptor-based factory and realm routing.
fn child_list_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
    kind: LiveCollectionQueryKind,
) -> anyhow::Result<Option<v8::Local<'s, v8::Object>>> {
    if receiver == target
        && let Some(view) = PageScriptHost::primary_child_for_target(scope, target, kind, false)
    {
        return Ok(Some(view));
    }
    let (runtime, source) =
        PageScriptHost::read_node_target(scope, target, |_, _, node, canonical| {
            if kind == LiveCollectionQueryKind::Children && !node.data().can_have_children() {
                return None;
            }
            Some((node.id(), canonical.filter(|_| receiver == target)))
        })?;
    let Some((root, context)) = source.flatten() else {
        return Ok(None);
    };
    let Some(context) = context else {
        let collection_kind = match kind {
            LiveCollectionQueryKind::Children => CollectionKind::HtmlCollection,
            LiveCollectionQueryKind::ChildNodes => CollectionKind::NodeList,
            _ => unreachable!("only child lists have this binding"),
        };
        return Ok(super::collections::build_live_collection_for_receiver(
            scope,
            receiver,
            (runtime, root),
            collection_kind,
            kind,
            None,
            false,
        ));
    };
    let build = |scope: &mut v8::PinScope<'s, '_>| match kind {
        LiveCollectionQueryKind::Children => {
            super::collections::build_live_html_children_collection_for_node(scope, runtime, root)
        }
        LiveCollectionQueryKind::ChildNodes => {
            super::collections::build_live_child_node_list_for_node(scope, runtime, root)
        }
        _ => unreachable!("only child lists have this binding"),
    };
    Ok(Some(if scope.get_current_context() == context {
        build(scope)
    } else {
        let scope = &mut v8::ContextScope::new(scope, context);
        build(scope)
    }))
}

// The private graph marker and the native node kind together prove Element
// identity. Keep the full Web IDL check for every other kind of wrapper.
fn element_children_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    if !receiver.is_proxy()
        && let Some(view) = PageScriptHost::primary_child_for_target(
            scope,
            receiver,
            LiveCollectionQueryKind::Children,
            true,
        )
    {
        rv.set(view.into());
    } else if web_api_interfaces::Element::is_instance(scope, receiver) {
        parent_node_children_getter_function(scope, args, rv);
    } else {
        moli_webapi_declare::__private::throw_illegal_invocation(scope);
    }
}

fn element_child_read<'s, const FIRST: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    if !receiver.is_proxy()
        && let Some(child) = PageScriptHost::primary_element_child(scope, receiver, FIRST)
    {
        match child {
            Some(wrapper) => rv.set(wrapper.into()),
            None => rv.set_null(),
        }
    } else if web_api_interfaces::Element::is_instance(scope, receiver) {
        parent_node_element_child::<FIRST>(scope, args, rv);
    } else {
        moli_webapi_declare::__private::throw_illegal_invocation(scope);
    }
}

fn parent_node_children_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let list = node_backing_object(receiver)
        .context("Node receiver has no backing")
        .and_then(|target| {
            child_list_for_receiver(scope, receiver, target, LiveCollectionQueryKind::Children)
        });
    match list {
        Ok(Some(wrapper)) => {
            rv.set(wrapper.into());
            return;
        }
        Err(_) => {
            if let Some(value) =
                detached_bridge_value_for_this(scope, receiver, "__detachedChildren")
            {
                rv.set(value);
                return;
            }
        }
        Ok(None) => {}
    }
    throw_incompatible_getter_receiver(scope, "ParentNode", "children");
    rv.set_null();
}

#[derive(Clone, Copy)]
enum ElementRelation {
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
}

fn element_relation_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    relation: ElementRelation,
) {
    use ElementRelation::*;
    let (member, detached) = match relation {
        FirstChild => ("firstElementChild", "__detachedFirstElementChild"),
        LastChild => ("lastElementChild", "__detachedLastElementChild"),
        PreviousSibling => ("previousElementSibling", "__detachedPreviousElementSibling"),
        NextSibling => ("nextElementSibling", "__detachedNextElementSibling"),
    };
    let parent = matches!(relation, FirstChild | LastChild);
    let interface = if parent {
        "ParentNode"
    } else {
        "NonDocumentTypeChildNode"
    };
    let Some((runtime_ptr, target)) = node_backing_object(args.this()).and_then(|target| {
        PageScriptHost::read_related_node(scope, args.this(), target, |node| {
            let kind = node.data().node_type();
            let valid = if parent {
                matches!(
                    kind,
                    NodeType::Document | NodeType::DocumentFragment | NodeType::Element
                )
            } else {
                matches!(
                    kind,
                    NodeType::Element
                        | NodeType::Text
                        | NodeType::CDataSection
                        | NodeType::Comment
                        | NodeType::ProcessingInstruction
                )
            };
            if !valid {
                return None;
            }
            Some(match relation {
                FirstChild => node.first_element_child(),
                LastChild => node.last_element_child(),
                PreviousSibling => node.previous_element_sibling(),
                NextSibling => node.next_element_sibling(),
            })
        })
        .ok()
    }) else {
        if let Some(value) = detached_bridge_value_for_this(scope, args.this(), detached) {
            rv.set(value);
            return;
        }
        throw_incompatible_getter_receiver(scope, interface, member);
        rv.set_null();
        return;
    };

    let Some(target) = target else {
        throw_incompatible_getter_receiver(scope, interface, member);
        rv.set_null();
        return;
    };
    target.set(scope, &mut rv, runtime_ptr, args.this());
}

fn parent_node_element_child<'s, const FIRST: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    let relation = if FIRST {
        ElementRelation::FirstChild
    } else {
        ElementRelation::LastChild
    };
    element_relation_getter(scope, args, rv, relation);
}

fn non_document_type_child_node_previous_element_sibling_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    element_relation_getter(scope, args, rv, ElementRelation::PreviousSibling);
}

fn non_document_type_child_node_next_element_sibling_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    element_relation_getter(scope, args, rv, ElementRelation::NextSibling);
}

fn parent_node_child_element_count_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((_, count)) = node_backing_object(args.this()).and_then(|target| {
        PageScriptHost::read_node_target(scope, target, |_, _, node, _| {
            node.data()
                .can_have_children()
                .then(|| node.element_children().count())
        })
        .ok()
    }) else {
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
    let Some(count) = count.flatten() else {
        throw_incompatible_getter_receiver(scope, "ParentNode", "childElementCount");
        rv.set_int32(0);
        return;
    };
    rv.set_int32(count as i32);
}

pub(crate) fn install_node_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "Node" => {
            NodePrototypeReflectionDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Document" => {
            DocumentParentNodePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "DocumentFragment" => {
            DocumentFragmentParentNodePrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "DocumentType" => {
            DocumentTypeChildNodeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Element" => {
            ElementParentNodePrototypeDeclaration::initialize_prototype_template(scope, prototype);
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

// Factories may access a native wrapper while its brand is still being
// installed. Never consult a proxy or its target for private node state.
pub(super) fn node_backing_object(
    object: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'_, v8::Object>> {
    (!object.is_proxy()).then_some(object)
}

pub(crate) fn node_runtime_and_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    let object = v8::Local::new(scope, object);
    let object = node_backing_object(object).context("Node receiver has no native backing")?;
    live_node_from_target(scope, object)
}

fn live_node_from_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    if let Some(delegate) = foreign::live_delegate(scope, object) {
        return node_runtime_and_handle_from_object(scope, delegate);
    }
    let (runtime_ptr, handle) = super::helpers::bridge_handle_from_object(scope, object)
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

pub(crate) fn node_runtime_and_handle_from_object_or_detached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    let object = node_backing_object(object).context("Node receiver has no native backing")?;
    node_runtime_and_handle_from_target_or_detached(scope, object)
}

// Read private slots and the producer's context without entering its realm.
pub(super) fn node_runtime_and_handle_from_target_or_detached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, DomHandle)> {
    if let Ok(node) = live_node_from_target(scope, object) {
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
/// author properties.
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
    let node = runtime.dom_host().node(parent)?;
    if node.is_document() {
        Some(parent)
    } else {
        node.owner_document()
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
