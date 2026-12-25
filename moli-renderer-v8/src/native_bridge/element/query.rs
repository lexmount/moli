use super::super::{
    CollectionKind, DomHandle, LiveCollectionQueryKind, PageScriptHost, collections,
    encode_tag_name_ns_query,
    node::{
        node_is_document, node_runtime_and_handle_from_args,
        node_runtime_and_handle_from_args_or_detached,
        node_runtime_and_handle_from_object_or_detached, receiver_has_detached_state,
        require_element_method_receiver, require_parent_node_receiver,
        throw_incompatible_method_receiver, throw_native_selector_error_for_selector,
    },
};
use std::collections::HashMap;

use super::forms::{control_matches_validity_pseudo, control_validity_pseudo_state};
use crate::native_bridge::set_wrapped_handle_or_null_for_receiver;
use crate::{dom::native::Node, webidl};

pub(super) fn map_areas_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_html_descendant_collection(scope, args.this(), "area", rv);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.querySelector")]
struct ElementQuerySelectorArgs {
    #[webidl(required)]
    selectors: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.querySelectorAll")]
struct ElementQuerySelectorAllArgs {
    #[webidl(required)]
    selectors: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.matches")]
struct ElementMatchesArgs {
    #[webidl(required)]
    selectors: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.closest")]
struct ElementClosestArgs {
    #[webidl(required)]
    selectors: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.getElementsByTagName")]
struct ElementGetElementsByTagNameArgs {
    #[webidl(required)]
    qualified_name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.getElementsByTagNameNS")]
struct ElementGetElementsByTagNameNsArgs {
    #[webidl(required, nullable)]
    namespace: Option<String>,
    #[webidl(required)]
    local_name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.getElementsByClassName")]
struct ElementGetElementsByClassNameArgs {
    #[webidl(required)]
    class_names: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.getElementsByName")]
struct DocumentGetElementsByNameArgs {
    #[webidl(required)]
    element_name: String,
}

pub(in crate::native_bridge) fn node_query_selector_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args(scope, &args) else {
        if let Ok((runtime_ptr, handle)) =
            node_runtime_and_handle_from_args_or_detached(scope, &args)
        {
            if !require_parent_node_receiver(
                scope,
                unsafe { &*runtime_ptr },
                handle,
                "querySelector",
                true,
            ) {
                return;
            }
            super::super::document::detached_query_selector_method_callback(scope, args, rv);
        } else if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_query_selector_method_callback(scope, args, rv);
        } else {
            throw_incompatible_method_receiver(scope, "ParentNode", "querySelector");
        }
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "querySelector",
        true,
    ) {
        return;
    }
    if super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
        .is_some()
    {
        super::super::document::detached_query_selector_method_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<ElementQuerySelectorArgs>(scope, &args) else {
        return;
    };
    let validity_states = selector_validity_states(scope, runtime_ptr, &parsed.selectors);
    let result = match validity_states.as_ref() {
        Some(states) => unsafe { &*runtime_ptr }.query_selector_with_validity_states(
            Some(handle),
            &parsed.selectors,
            states,
        ),
        None => unsafe { &*runtime_ptr }.query_selector(Some(handle), &parsed.selectors),
    };
    match result {
        Ok(handle) => set_wrapped_handle_or_null_for_receiver(
            scope,
            &mut rv,
            runtime_ptr,
            args.this(),
            handle,
        ),
        Err(error) => throw_native_selector_error_for_selector(scope, &parsed.selectors, &error),
    }
}

pub(in crate::native_bridge) fn node_query_selector_all_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args(scope, &args) else {
        if let Ok((runtime_ptr, handle)) =
            node_runtime_and_handle_from_args_or_detached(scope, &args)
        {
            if !require_parent_node_receiver(
                scope,
                unsafe { &*runtime_ptr },
                handle,
                "querySelectorAll",
                true,
            ) {
                return;
            }
            super::super::document::detached_query_selector_all_method_callback(scope, args, rv);
        } else if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_query_selector_all_method_callback(scope, args, rv);
        } else {
            throw_incompatible_method_receiver(scope, "ParentNode", "querySelectorAll");
        }
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "querySelectorAll",
        true,
    ) {
        return;
    }
    if super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
        .is_some()
    {
        super::super::document::detached_query_selector_all_method_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<ElementQuerySelectorAllArgs>(scope, &args) else {
        return;
    };
    let validity_states = selector_validity_states(scope, runtime_ptr, &parsed.selectors);
    let result = match validity_states.as_ref() {
        Some(states) => unsafe { &*runtime_ptr }.query_selector_all_with_validity_states(
            Some(handle),
            &parsed.selectors,
            states,
        ),
        None => unsafe { &*runtime_ptr }.query_selector_all(Some(handle), &parsed.selectors),
    };
    match result {
        Ok(handles) => {
            let Some(context) = args.this().get_creation_context(scope) else {
                rv.set_null();
                return;
            };
            let scope = &mut v8::ContextScope::new(scope, context);
            let list = collections::build_node_list_from_handles(scope, runtime_ptr, &handles);
            rv.set(list.into());
        }
        Err(error) => throw_native_selector_error_for_selector(scope, &parsed.selectors, &error),
    }
}

pub(in crate::native_bridge) fn node_matches_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(runtime_ptr) = crate::util::context_host_ptr_from_global_bridge(scope)
        && super::super::document::detached_native_handle_for_runtime(
            scope,
            runtime_ptr,
            args.this(),
        )
        .is_some()
    {
        super::super::document::detached_matches_method_callback(scope, args, rv);
        return;
    }
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_matches_method_callback(scope, args, rv);
            return;
        }
        throw_incompatible_method_receiver(scope, "Element", "matches");
        rv.set_bool(false);
        return;
    };
    if !require_element_method_receiver(scope, unsafe { &*runtime_ptr }, handle, "matches") {
        return;
    }
    if super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
        .is_some()
    {
        super::super::document::detached_matches_method_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<ElementMatchesArgs>(scope, &args) else {
        return;
    };
    if let Some(is_match) =
        control_matches_validity_pseudo(scope, runtime_ptr, handle, &parsed.selectors)
    {
        rv.set_bool(is_match);
        return;
    }
    // The selector engine uses the receiver's native element and its document,
    // including for borrowed methods. A document query would change :scope
    // and invoke author-supplied JS on a negative match.
    let validity_states = selector_validity_states(scope, runtime_ptr, &parsed.selectors);
    let runtime = unsafe { &*runtime_ptr };
    let result = match validity_states.as_ref() {
        Some(states) => runtime.matches_with_validity_states(handle, &parsed.selectors, states),
        None => runtime.matches(handle, &parsed.selectors),
    };
    match result {
        Ok(matches) => rv.set_bool(matches),
        Err(error) => throw_native_selector_error_for_selector(scope, &parsed.selectors, &error),
    }
}

pub(in crate::native_bridge) fn node_closest_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        throw_incompatible_method_receiver(scope, "Element", "closest");
        rv.set_null();
        return;
    };
    if !require_element_method_receiver(scope, unsafe { &*runtime_ptr }, handle, "closest") {
        return;
    }
    let receiver_is_detached =
        super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
            .is_some();
    let Some(parsed) = webidl::parse_args::<ElementClosestArgs>(scope, &args) else {
        return;
    };
    let validity_states = selector_validity_states(scope, runtime_ptr, &parsed.selectors);
    let result = match validity_states.as_ref() {
        Some(states) => {
            unsafe { &*runtime_ptr }.closest_with_validity_states(handle, &parsed.selectors, states)
        }
        None => unsafe { &*runtime_ptr }.closest(handle, &parsed.selectors),
    };
    match result {
        Ok(Some(handle)) if receiver_is_detached => {
            match super::super::document::detached_native_object_for_handle(
                scope,
                runtime_ptr,
                handle,
            ) {
                Some(node) => rv.set(node.into()),
                None => rv.set_null(),
            }
        }
        Ok(handle) => set_wrapped_handle_or_null_for_receiver(
            scope,
            &mut rv,
            runtime_ptr,
            args.this(),
            handle,
        ),
        Err(error) => throw_native_selector_error_for_selector(scope, &parsed.selectors, &error),
    }
}

pub(in crate::native_bridge) fn selector_validity_states(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    selector: &str,
) -> Option<HashMap<DomHandle, bool>> {
    if !crate::selector::dom_api_selector_uses_validity_pseudo(selector) {
        return None;
    }
    let handles = unsafe { &*runtime_ptr }
        .dom_host()
        .dom()
        .nodes()
        .filter(|node| node.is_element())
        .map(Node::id)
        .collect::<Vec<_>>();
    Some(
        handles
            .into_iter()
            .filter_map(|handle| {
                control_validity_pseudo_state(scope, runtime_ptr, handle)
                    .map(|invalid| (handle, invalid))
            })
            .collect(),
    )
}

pub(in crate::native_bridge) fn node_get_elements_by_tag_name_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_get_elements_by_tag_name_method_callback(
                scope, args, rv,
            );
        } else {
            throw_incompatible_method_receiver(scope, "Element", "getElementsByTagName");
        }
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "getElementsByTagName",
        true,
    ) {
        return;
    };
    if super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
        .is_some()
    {
        super::super::document::detached_get_elements_by_tag_name_method_callback(scope, args, rv);
        return;
    }
    let Some(parsed) = webidl::parse_args::<ElementGetElementsByTagNameArgs>(scope, &args) else {
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagName,
        Some(parsed.qualified_name),
        include_root,
    );
    rv.set(collection.into());
}

pub(super) fn set_html_descendant_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    local_name: &str,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        rv.set_null();
        return;
    };
    let Some(context) = receiver.get_creation_context(scope) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let query = encode_tag_name_ns_query(Some(super::super::document::XHTML_NS), local_name);
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagNameNs,
        Some(query),
        false,
    );
    rv.set(collection.into());
}

pub(in crate::native_bridge) fn node_get_elements_by_tag_name_ns_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_get_elements_by_tag_name_ns_method_callback(
                scope, args, rv,
            );
        } else {
            throw_incompatible_method_receiver(scope, "Element", "getElementsByTagNameNS");
        }
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "getElementsByTagNameNS",
        true,
    ) {
        return;
    };
    if super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
        .is_some()
    {
        super::super::document::detached_get_elements_by_tag_name_ns_method_callback(
            scope, args, rv,
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<ElementGetElementsByTagNameNsArgs>(scope, &args) else {
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagNameNs,
        Some(encode_tag_name_ns_query(
            parsed.namespace.as_deref(),
            &parsed.local_name,
        )),
        include_root,
    );
    rv.set(collection.into());
}

pub(in crate::native_bridge) fn node_get_elements_by_class_name_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_get_elements_by_class_name_method_callback(
                scope, args, rv,
            );
        } else {
            throw_incompatible_method_receiver(scope, "Element", "getElementsByClassName");
        }
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "getElementsByClassName",
        true,
    ) {
        return;
    };
    if super::super::document::detached_native_handle_for_runtime(scope, runtime_ptr, args.this())
        .is_some()
    {
        super::super::document::detached_get_elements_by_class_name_method_callback(
            scope, args, rv,
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<ElementGetElementsByClassNameArgs>(scope, &args) else {
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::ClassName,
        Some(parsed.class_names),
        include_root,
    );
    rv.set(collection.into());
}

pub(in crate::native_bridge) fn node_get_elements_by_name_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        if receiver_has_detached_state(scope, args.this()) {
            super::super::document::detached_get_elements_by_name_method_callback(scope, args, rv);
        } else {
            throw_incompatible_method_receiver(scope, "Element", "getElementsByName");
        }
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        handle,
        "getElementsByName",
        true,
    ) {
        return;
    };
    let Some(parsed) = webidl::parse_args::<DocumentGetElementsByNameArgs>(scope, &args) else {
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::NodeList,
        LiveCollectionQueryKind::Name,
        Some(parsed.element_name),
        include_root,
    );
    rv.set(collection.into());
}
