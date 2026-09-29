use super::*;

pub(in crate::native_bridge) fn node_document_active_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    if !node_is_document(unsafe { &*runtime_ptr }, handle) {
        rv.set_null();
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    // A Document retains its focused area while another Document is focused.
    // activeElement exposes that local area, not the global input-routing target.
    let handle = runtime
        .active_element_handle()
        .or_else(|| runtime.focused_frame_owner())
        .or_else(|| {
            runtime.focused_viewport_document().and_then(|document| {
                runtime.child_browsing_context_host_for_document_handle(document)
            })
        })
        .and_then(|active| retarget_active_element_to_document(runtime, active, handle))
        .or_else(|| {
            runtime
                .document_focused_area(handle)
                .and_then(|active| retarget_active_element_to_document(runtime, active, handle))
        })
        .or_else(|| {
            runtime
                .dom_host()
                .document_body_handle_for_document(handle)
                .or_else(|| {
                    runtime
                        .dom_host()
                        .document_element_handle_for_document(handle)
                })
        });
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), handle);
}

fn retarget_active_element_to_document(
    runtime: &PageScriptHost,
    active: DomHandle,
    target_document: DomHandle,
) -> Option<DomHandle> {
    let mut current = active;
    loop {
        while let Some(root) = runtime.dom_host().containing_shadow_root(current) {
            current = runtime.dom_host().shadow_root_host(root)?;
        }
        let owner_document = runtime.dom_host().owner_document_handle(current)?;
        if owner_document == target_document {
            return Some(current);
        }
        current = runtime.child_browsing_context_host_for_document_handle(owner_document)?;
    }
}
