use super::helpers::{
    character_data_utf16_units, require_argument_count, utf16_index_value_or_throw,
};
use super::*;
use crate::{native_bridge::document, webidl};
use moli_dom::native::NodeType;

pub(in crate::native_bridge) fn node_split_text_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_argument_count(scope, &args, "Text", "splitText", 1) {
        return;
    }
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime
        .dom_host()
        .node(handle)
        .is_some_and(|node| matches!(node.node_type(), NodeType::Text | NodeType::CDataSection))
    {
        throw_named_error(
            scope,
            "TypeError",
            "Text.splitText requires a Text node",
            None,
        );
        return;
    }
    let Some(data) = character_data_utf16_units(runtime, handle) else {
        rv.set_undefined();
        return;
    };
    let Some(offset) = utf16_index_value_or_throw(
        scope,
        args.get(0),
        data.len(),
        webidl::Context::argument("Text", 1),
    ) else {
        return;
    };
    let Some(new_handle) = runtime.split_text(scope, runtime_ptr, handle, offset, &data) else {
        rv.set_undefined();
        return;
    };
    document::detached_record_tree_mutation(scope, args.this());
    // Adoption can leave the original Text wrapper in a different realm.
    // A new sibling belongs to the node document at the time of the split.
    let owner = runtime
        .dom_host()
        .owner_document_handle(new_handle)
        .and_then(|document| {
            document::document_associated_window_for_handle(scope, runtime_ptr, document)
        })
        .unwrap_or_else(|| args.this());
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, owner, Some(new_handle));
}
