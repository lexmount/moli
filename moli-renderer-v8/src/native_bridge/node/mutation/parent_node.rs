use super::core::{
    node_can_contain_children, node_is_host_including_inclusive_ancestor, node_type_is_insertable,
    pre_insert_validation_handles,
};
use super::fragment::{
    build_insertion_fragment_from_handles, insert_fragment_with_validation,
    validate_document_sequence, value_to_inserted_handle,
};
use super::*;
use crate::custom_elements;

pub(in crate::native_bridge) fn node_append_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, parent)) = node_backing_object(scope, args.this())
        .and_then(|object| node_from_target_with_access(scope, object, NodeAccess::Tree).ok())
    else {
        throw_incompatible_method_receiver(scope, "ParentNode", "append");
        return;
    };
    if !require_parent_node_receiver(scope, unsafe { &*runtime_ptr }, parent, "append", true) {
        return;
    }
    let document_handle = insertion_document_handle(unsafe { &*runtime_ptr }, parent);
    let Some(inserted) = parent_node_insertion_handles(scope, runtime_ptr, document_handle, &args)
    else {
        return;
    };
    insert_parent_node_arguments(scope, runtime_ptr, document_handle, parent, None, &inserted);
}

pub(in crate::native_bridge) fn node_prepend_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, parent)) = node_backing_object(scope, args.this())
        .and_then(|object| node_from_target_with_access(scope, object, NodeAccess::Tree).ok())
    else {
        throw_incompatible_method_receiver(scope, "ParentNode", "prepend");
        return;
    };
    if !require_parent_node_receiver(scope, unsafe { &*runtime_ptr }, parent, "prepend", true) {
        return;
    }
    let document_handle = insertion_document_handle(unsafe { &*runtime_ptr }, parent);
    let Some(inserted) = parent_node_insertion_handles(scope, runtime_ptr, document_handle, &args)
    else {
        return;
    };
    // Find the first sibling left in place. This also handles prepending
    // the first child to itself, where pre-insert uses its next sibling.
    let reference_child = {
        let runtime = unsafe { &*runtime_ptr };
        runtime.dom_host().node(parent).and_then(|node| {
            node.child_ids(runtime.dom_host().dom())
                .find(|child| !inserted.contains(child))
        })
    };
    insert_parent_node_arguments(
        scope,
        runtime_ptr,
        document_handle,
        parent,
        reference_child,
        &inserted,
    );
}

fn insert_parent_node_arguments(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: Option<DomHandle>,
    parent: DomHandle,
    reference_child: Option<DomHandle>,
    inserted: &[DomHandle],
) {
    if !validate_parent_node_insertion(
        scope,
        unsafe { &*runtime_ptr },
        parent,
        reference_child,
        inserted,
    ) {
        return;
    }
    let changed =
        custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            // A single detached node needs no temporary fragment. Moving it
            // through one would create an extra removal and disconnect value
            // ranges that were created while the control was detached.
            let dom = unsafe { &*runtime_ptr }.dom_host();
            if let [child] = inserted
                && (dom.dom().parent_node(*child).is_none()
                    || dom.can_reinsert_plain_child_at(parent, *child, reference_child))
            {
                return unsafe { &mut *runtime_ptr }
                    .insert_before_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        parent,
                        *child,
                        reference_child,
                    );
            }
            let Some(fragment) = build_insertion_fragment_from_handles(
                scope,
                runtime_ptr,
                document_handle,
                inserted,
            ) else {
                return false;
            };
            insert_fragment_with_validation(
                scope,
                runtime_ptr,
                parent,
                reference_child,
                &[],
                fragment,
                inserted,
            )
        });
    if !changed {
        throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
    }
}

fn parent_node_insertion_handles(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: Option<DomHandle>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Option<Vec<DomHandle>> {
    let mut inserted = Vec::new();
    for index in 0..args.length() {
        let handle =
            value_to_inserted_handle(scope, runtime_ptr, document_handle, args.get(index))?;
        inserted.push(handle);
    }
    Some(inserted)
}

fn validate_parent_node_insertion(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    parent: DomHandle,
    reference_child: Option<DomHandle>,
    inserted: &[DomHandle],
) -> bool {
    if !node_can_contain_children(runtime, parent) {
        throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
        return false;
    }
    for child in inserted {
        if node_is_host_including_inclusive_ancestor(runtime, *child, parent) {
            throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
            return false;
        }
        let Some(child_node_type) = runtime.dom_host().node(*child).map(Node::node_type) else {
            throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
            return false;
        };
        if !node_type_is_insertable(child_node_type)
            || (child_node_type == NodeType::Text && node_is_document(runtime, parent))
            || (child_node_type == NodeType::DocumentType && !node_is_document(runtime, parent))
        {
            throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
            return false;
        }
    }
    let document_inserted = inserted
        .iter()
        .flat_map(|handle| pre_insert_validation_handles(runtime, *handle))
        .collect::<Vec<_>>();
    if !validate_document_sequence(
        runtime,
        parent,
        reference_child,
        &document_inserted,
        inserted,
    ) {
        throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
        return false;
    }
    true
}

pub(in crate::native_bridge) fn node_replace_children_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, parent)) = node_backing_object(scope, args.this())
        .and_then(|object| node_from_target_with_access(scope, object, NodeAccess::Tree).ok())
    else {
        throw_incompatible_method_receiver(scope, "ParentNode", "replaceChildren");
        return;
    };
    if !require_parent_node_receiver(
        scope,
        unsafe { &*runtime_ptr },
        parent,
        "replaceChildren",
        true,
    ) {
        return;
    }
    let document_handle = insertion_document_handle(unsafe { &*runtime_ptr }, parent);
    let Some(inserted) = parent_node_insertion_handles(scope, runtime_ptr, document_handle, &args)
    else {
        return;
    };
    let existing_children = unsafe { &*runtime_ptr }
        .dom_host()
        .node(parent)
        .map(|node| {
            node.child_ids(unsafe { &*runtime_ptr }.dom_host().dom())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !validate_parent_node_insertion(scope, unsafe { &*runtime_ptr }, parent, None, &inserted) {
        return;
    }
    let Some(()) =
        custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            let fragment = build_insertion_fragment_from_handles(
                scope,
                runtime_ptr,
                document_handle,
                &inserted,
            )?;
            let added_children = unsafe { &*runtime_ptr }
                .dom_host()
                .child_handles(fragment)
                .collect::<Vec<_>>();
            let records_enabled = unsafe { &*runtime_ptr }
                .dom_host()
                .mutation_records_enabled();
            let runtime = unsafe { &mut *runtime_ptr };
            let removes_existing_children = !existing_children.is_empty();
            runtime.remove_children_for_replacement(scope, runtime_ptr, parent, &existing_children);
            let changed = runtime.append_child_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                fragment,
            ) || removes_existing_children;
            if changed && records_enabled {
                crate::observer_runtime::coalesce_child_list_replacement_records(
                    runtime_ptr,
                    parent,
                    &added_children,
                    &existing_children,
                    None,
                    None,
                );
            }
            Some(())
        })
    else {
        throw_dom_exception(scope, "HierarchyRequestError", 3, "Hierarchy Error");
        return;
    };
}
