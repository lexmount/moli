use super::super::{
    CollectionKind, LiveCollectionQueryKind, collections, encode_tag_name_ns_query,
    node::{
        node_is_document, node_runtime_and_handle_from_args,
        node_runtime_and_handle_from_args_or_detached,
        node_runtime_and_handle_from_object_or_detached, receiver_has_detached_state,
        require_element_method_receiver, require_parent_node_receiver,
        throw_incompatible_method_receiver, throw_native_selector_error_for_selector,
    },
};
use super::forms::control_matches_validity_pseudo;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, set_wrapped_handle_or_null_for_receiver};
use crate::webidl;

pub(super) fn map_areas_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let Some(areas) = collections::build_live_collection_for_receiver(
        scope,
        args.this(),
        (runtime_ptr, handle),
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagNameNs,
        Some(encode_tag_name_ns_query(
            Some("http://www.w3.org/1999/xhtml"),
            "area",
        )),
        false,
    ) else {
        rv.set_null();
        return;
    };
    rv.set(areas.into());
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

/// DOMString conversion may have run script and moved the receiver to
/// a related Page. Primitive strings cannot change the validated binding.
fn query_target_after_conversion<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    target: (*mut PageScriptHost, DomHandle),
) -> Option<(*mut PageScriptHost, DomHandle)> {
    if args.get(0).is_object() || args.get(1).is_object() {
        return node_runtime_and_handle_from_object_or_detached(scope, args.this()).ok();
    }
    Some(target)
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
    let Some((runtime_ptr, handle)) =
        query_target_after_conversion(scope, &args, (runtime_ptr, handle))
    else {
        rv.set_null();
        return;
    };
    match unsafe { &*runtime_ptr }.query_selector(Some(handle), &parsed.selectors) {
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
    let Some((runtime_ptr, handle)) =
        query_target_after_conversion(scope, &args, (runtime_ptr, handle))
    else {
        rv.set_null();
        return;
    };
    match collections::query_node_list(scope, runtime_ptr, args.this(), handle, &parsed.selectors) {
        Ok(Some(list)) => rv.set(list.into()),
        Ok(None) => rv.set_null(),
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
    match unsafe { &*runtime_ptr }.matches(handle, &parsed.selectors) {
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
    match unsafe { &*runtime_ptr }.closest(handle, &parsed.selectors) {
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
    let Some((runtime_ptr, handle)) =
        query_target_after_conversion(scope, &args, (runtime_ptr, handle))
    else {
        rv.set_null();
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(collection) = collections::build_live_collection_for_receiver(
        scope,
        args.this(),
        (runtime_ptr, handle),
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagName,
        Some(parsed.qualified_name),
        include_root,
    ) else {
        rv.set_null();
        return;
    };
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
    let Some((runtime_ptr, handle)) =
        query_target_after_conversion(scope, &args, (runtime_ptr, handle))
    else {
        rv.set_null();
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(collection) = collections::build_live_collection_for_receiver(
        scope,
        args.this(),
        (runtime_ptr, handle),
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagNameNs,
        Some(encode_tag_name_ns_query(
            parsed.namespace.as_deref(),
            &parsed.local_name,
        )),
        include_root,
    ) else {
        rv.set_null();
        return;
    };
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
    let Some((runtime_ptr, handle)) =
        query_target_after_conversion(scope, &args, (runtime_ptr, handle))
    else {
        rv.set_null();
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(collection) = collections::build_live_collection_for_receiver(
        scope,
        args.this(),
        (runtime_ptr, handle),
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::ClassName,
        Some(parsed.class_names),
        include_root,
    ) else {
        rv.set_null();
        return;
    };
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
    let Some((runtime_ptr, handle)) =
        query_target_after_conversion(scope, &args, (runtime_ptr, handle))
    else {
        rv.set_null();
        return;
    };
    let include_root = node_is_document(unsafe { &*runtime_ptr }, handle);
    let Some(collection) = collections::build_live_collection_for_receiver(
        scope,
        args.this(),
        (runtime_ptr, handle),
        CollectionKind::NodeList,
        LiveCollectionQueryKind::Name,
        Some(parsed.element_name),
        include_root,
    ) else {
        rv.set_null();
        return;
    };
    rv.set(collection.into());
}
