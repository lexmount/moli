use super::super::*;
use crate::native_bridge::document::{
    parse_import_node_options, validate_registry_association_for_document,
};
use crate::native_bridge::node::node_runtime_and_handle_from_object_or_detached;
use crate::native_bridge::set_wrapped_handle_or_null_for_receiver;

fn clone_detached_document_shell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    deep: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let cloned = build_detached_document_clone_shell(scope, document)?;
    if !deep {
        return Some(cloned);
    }

    let children = detached_child_node_objects(scope, document);
    for child in children {
        let cloned_child = clone_js_node_like_into_document_object(scope, cloned, child, true)?;
        detached_insert_node(scope, cloned, cloned_child, None).ok()?;
    }
    Some(cloned)
}

pub(in crate::native_bridge) fn bridge_clone_node_into_document_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(document) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_null();
        return;
    };
    let Ok(node) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
        rv.set_null();
        return;
    };
    let Some(options) = parse_import_node_options(scope, args.get(2)) else {
        return;
    };
    let deep = options.deep;
    if object_is_shadow_root(scope, node) {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "This operation is not supported for ShadowRoot nodes.",
        );
        return;
    }
    // The detached bridge runs in the method's realm. Resolve both
    // operands in their own hosts before using host-local node handles.
    if let Ok((runtime_ptr, document_handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, document)
        && let Ok((source_runtime, source_handle)) =
            node_runtime_and_handle_from_object_or_detached(scope, node)
        && source_runtime == runtime_ptr
    {
        if let Some(fallback_registry) = options.fallback_registry
            && !validate_registry_association_for_document(
                scope,
                runtime_ptr,
                document_handle,
                Some(fallback_registry),
            )
        {
            return;
        }
        if unsafe { &*runtime_ptr }
            .dom_host()
            .is_shadow_root(source_handle)
        {
            throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "This operation is not supported for ShadowRoot nodes.",
            );
            return;
        }
        let Some(imported) = (unsafe { &mut *runtime_ptr }).import_node(
            scope,
            runtime_ptr,
            document_handle,
            source_handle,
            deep,
            options.fallback_registry,
        ) else {
            rv.set_null();
            return;
        };
        set_wrapped_handle_or_null_for_receiver(
            scope,
            &mut rv,
            runtime_ptr,
            document,
            Some(imported),
        );
        return;
    }
    match clone_js_node_like_into_document_object(scope, document, node, deep) {
        Some(cloned) => rv.set(cloned.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge) fn bridge_adopt_node_into_document_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(document) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_null();
        return;
    };
    let node = args.get(1);
    let Ok(node_object) = v8::Local::<v8::Object>::try_from(node) else {
        rv.set(node);
        return;
    };
    let node_type = detached_node_type(scope, node_object);
    if node_type == Some(9) {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "This operation is not supported for Document nodes.",
        );
        return;
    }
    if object_is_shadow_root(scope, node_object) {
        throw_dom_exception(
            scope,
            "HierarchyRequestError",
            3,
            "ShadowRoot nodes cannot be adopted.",
        );
        return;
    }

    let adopted = with_detached_tree_reaction_scope(scope, |scope| {
        if detached_is_node(scope, node_object) {
            detached_detach_from_parent_appending_to_current_reaction_queue(scope, node_object);
            detached_set_owner_document_appending_to_current_reaction_queue(
                scope,
                node_object,
                document,
            );
            return Some(node_object);
        }

        let adopted = adopt_live_node_as_detached_appending_to_current_reaction_queue(
            scope,
            document,
            node_object,
        )?;
        detached_set_owner_document_appending_to_current_reaction_queue(scope, adopted, document);
        Some(adopted)
    });
    match adopted {
        Some(adopted) => rv.set(adopted.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge) fn bridge_detached_clone_node_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(node) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_null();
        return;
    };
    let deep = args.get(1).boolean_value(scope);
    let cloned = match detached_node_type(scope, node) {
        Some(9) => clone_detached_document_shell(scope, node, deep),
        Some(_) => {
            let owner_document =
                object_property_as_object(scope, node, "ownerDocument").or_else(|| {
                    object_property_as_object(scope, node, "documentElement").map(|_| node)
                });
            owner_document.and_then(|document| {
                clone_js_node_like_into_document_object(scope, document, node, deep)
            })
        }
        None => None,
    };
    match cloned {
        Some(cloned) => rv.set(cloned.into()),
        None => rv.set_null(),
    }
}
