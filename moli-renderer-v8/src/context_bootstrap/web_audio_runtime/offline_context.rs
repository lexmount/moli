//! Link OfflineAudioContext to its creation document and Worklet workers.

use super::*;
use crate::{document_runtime::DomHandle, native_bridge::WindowEnvironmentSettings};

const OWNER_DOCUMENT: &str = "__moliOfflineAudioOwnerDocument";

pub(in crate::context_bootstrap) fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(context) = context::initialize_offline(scope, &args) else {
        return;
    };
    reset_worklets(scope, context);
    if let Some(document) = creation_document(scope, context) {
        set_web_audio_number_slot(
            scope,
            context,
            OWNER_DOCUMENT,
            f64::from(document.index_u32()),
        );
    }
    rv.set(context.into());
}

fn creation_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    let realm = context.get_creation_context(scope)?;
    if let Some(settings) = realm.get_slot::<WindowEnvironmentSettings>() {
        return Some(settings.document_handle());
    }
    let host = unsafe { &*crate::util::context_host_ptr_from_context_slot(realm)? };
    let identity = host.window_execution_context_identity_for_access_check(realm)?;
    host.window_document_handle_for_dispatch_scope(identity.dispatch_scope())
}

pub(super) fn owner_document_is_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(document) = web_audio_number_slot(scope, context, OWNER_DOCUMENT) else {
        return true;
    };
    context
        .get_creation_context(scope)
        .and_then(crate::util::context_host_ptr_from_context_slot)
        .is_some_and(|host| {
            unsafe { &*host }.document_is_fully_active(DomHandle::new(document as usize))
        })
}
