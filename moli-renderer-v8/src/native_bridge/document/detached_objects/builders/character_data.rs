use super::*;
use crate::dom::native::DomStringValue;
use crate::util::{context_host_ptr_from_global_bridge, v8_string_from_utf16_units};

pub(in crate::native_bridge::document) fn build_detached_text_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    data: impl Into<DomStringValue>,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = data.into();
    let context = owner_document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = new_detached_node_object(scope, "Text")?;
    let state = new_detached_state_object(scope, "text", 3, "#text")?;
    let _ = state.set(
        scope,
        v8str(scope, "ownerDocument").into(),
        owner_document.into(),
    );
    if let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(owner_document_handle) = detached_native_handle(scope, owner_document)
    {
        define_detached_state(scope, object, state);
        let host = unsafe { &mut *runtime_ptr };
        let handle = match data.as_str() {
            Some(data) => host.create_text_node_for_document(owner_document_handle, data),
            None => host.create_text_node_with_utf16(
                Some(owner_document_handle),
                data.utf16_units().into_owned(),
            ),
        };
        define_detached_native_handle(scope, object, handle);
    } else {
        let value = match data.as_str() {
            Some(data) => v8_string(scope, data)?,
            None => v8_string_from_utf16_units(scope, &data.utf16_units())?,
        };
        let _ = state.set(scope, v8str(scope, "data").into(), value.into());
        define_detached_state(scope, object, state);
    }
    install_detached_character_data_instance_properties(scope, object);
    Some(object)
}

pub(in crate::native_bridge::document) fn build_detached_comment_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    data: moli_dom::native::DomStringValue,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = owner_document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = new_detached_node_object(scope, "Comment")?;
    let state = new_detached_state_object(scope, "comment", 8, "#comment")?;
    let _ = state.set(
        scope,
        v8str(scope, "ownerDocument").into(),
        owner_document.into(),
    );
    if let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(owner_document_handle) = detached_native_handle(scope, owner_document)
    {
        define_detached_state(scope, object, state);
        let runtime = unsafe { &mut *runtime_ptr };
        let handle = if let Some(data) = data.as_str() {
            runtime.create_comment_for_document(owner_document_handle, data)
        } else {
            runtime
                .create_comment_with_utf16(owner_document_handle, data.utf16_units().into_owned())
        };
        define_detached_native_handle(scope, object, handle);
    } else {
        let value = crate::util::v8_string_from_utf16_units(scope, &data.utf16_units())?;
        let _ = state.set(scope, v8str(scope, "data").into(), value.into());
        define_detached_state(scope, object, state);
    }
    install_detached_character_data_instance_properties(scope, object);
    Some(object)
}

pub(crate) fn build_detached_cdata_section_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    data: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = owner_document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = new_detached_node_object(scope, "CDATASection")?;
    let state = new_detached_state_object(scope, "cdataSection", 4, "#cdata-section")?;
    let _ = state.set(
        scope,
        v8str(scope, "ownerDocument").into(),
        owner_document.into(),
    );
    if let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(owner_document_handle) = detached_native_handle(scope, owner_document)
    {
        define_detached_state(scope, object, state);
        let handle = unsafe { &mut *runtime_ptr }
            .create_cdata_section_for_document(owner_document_handle, data);
        define_detached_native_handle(scope, object, handle);
    } else {
        let _ = state.set(
            scope,
            v8str(scope, "data").into(),
            v8_string(scope, data)?.into(),
        );
        define_detached_state(scope, object, state);
    }
    install_detached_character_data_instance_properties(scope, object);
    Some(object)
}

pub(in crate::native_bridge::document) fn build_detached_processing_instruction_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    target: &str,
    data: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = owner_document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = new_detached_node_object(scope, "ProcessingInstruction")?;
    let state = new_detached_state_object(scope, "processingInstruction", 7, target)?;
    let _ = state.set(
        scope,
        v8str(scope, "ownerDocument").into(),
        owner_document.into(),
    );
    let _ = state.set(
        scope,
        v8str(scope, "target").into(),
        v8_string(scope, target)?.into(),
    );
    if let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(owner_document_handle) = detached_native_handle(scope, owner_document)
    {
        define_detached_state(scope, object, state);
        let handle = unsafe { &mut *runtime_ptr }.create_processing_instruction_for_document(
            owner_document_handle,
            target,
            data,
        );
        define_detached_native_handle(scope, object, handle);
    } else {
        let _ = state.set(
            scope,
            v8str(scope, "data").into(),
            v8_string(scope, data)?.into(),
        );
        define_detached_state(scope, object, state);
    }
    install_detached_processing_instruction_instance_properties(scope, object);
    Some(object)
}
