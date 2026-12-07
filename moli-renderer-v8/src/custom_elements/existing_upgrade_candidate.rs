use super::super::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, wrapped_handle_value},
};

pub(super) fn custom_element_wrapper_for_existing_upgrade<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    wrapped_handle_value(scope, host_ptr, handle)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}
