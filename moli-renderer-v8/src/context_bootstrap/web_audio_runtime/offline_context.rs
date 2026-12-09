//! OfflineAudioContext construction and rendering.

use super::*;
use crate::{document_runtime::DomHandle, native_bridge::WindowEnvironmentSettings};
use moli_webapi::web_audio::offline_context_options::{
    RenderSizeCategory, RenderSizeHint, parse_offline_audio_context_options,
};
mod rendering;
pub(super) use rendering::{close, resume, start_rendering, suspend};

const RENDER_QUANTUM_SIZE: &str = "__moliAudioRenderQuantumSize";
const DEFAULT_QUANTUM: u32 = 128;
const OWNER_DOCUMENT: &str = "__moliOfflineAudioOwnerDocument";

pub(in crate::context_bootstrap) fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "OfflineAudioContext requires new.");
        return;
    }
    let Some(options) = parse_offline_audio_context_options(scope, &args) else {
        return;
    };
    if !format::validate(
        scope,
        options.number_of_channels,
        options.length.unwrap_or(1),
        options.sample_rate,
    ) {
        return;
    }
    let quantum = match options.render_size_hint {
        RenderSizeHint::Category(RenderSizeCategory::Default | RenderSizeCategory::Hardware) => {
            DEFAULT_QUANTUM
        }
        RenderSizeHint::Frames(frames) => {
            let maximum = (6.0 * f64::from(options.sample_rate)).floor() as u32;
            if !(1..=maximum).contains(&frames) {
                throw_dom_exception(
                    scope,
                    "NotSupportedError",
                    9,
                    "Unsupported audio render quantum size.",
                );
                return;
            }
            frames
        }
    };

    let context = args.this();
    let destination = audio_destination_node(scope, context);
    let modules = new_web_audio_map_object(scope);
    let module_list = v8::Array::new(scope, 0);
    let processors = new_web_audio_map_object(scope);
    set_private_value(scope, context, AUDIO_CONTEXT_MODULES_SLOT, modules.into());
    set_private_value(
        scope,
        context,
        AUDIO_CONTEXT_MODULE_LIST_SLOT,
        module_list.into(),
    );
    set_private_value(
        scope,
        context,
        AUDIO_CONTEXT_PROCESSORS_SLOT,
        processors.into(),
    );
    set_web_audio_number_slot(scope, context, RENDER_QUANTUM_SIZE, f64::from(quantum));
    let length: v8::Local<v8::Value> = match options.length {
        Some(length) => v8::Integer::new_from_unsigned(scope, length).into(),
        None => v8::null(scope).into(),
    };
    let sample_rate = f64::from(options.sample_rate);
    OfflineAudioContextObjectDeclaration::new(
        length,
        sample_rate,
        length,
        sample_rate,
        f64::from(options.number_of_channels),
        destination,
    )
    .initialize(scope, context)
    .expect("OfflineAudioContext declaration should initialize object");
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

pub(super) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_double(
        web_audio_number_slot(scope, args.this(), OFFLINE_AUDIO_CURRENT_TIME_SLOT).unwrap_or(0.0),
    );
}

pub(super) fn render_quantum_size_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_uint32(render_quantum(scope, args.this()) as u32);
}

pub(super) fn render_quantum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> usize {
    web_audio_number_slot(scope, context, RENDER_QUANTUM_SIZE).unwrap_or(f64::from(DEFAULT_QUANTUM))
        as usize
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

pub(super) fn state_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let context = args.this();
    let closed = !owner_document_is_active(scope, context)
        || get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some();
    rv.set(v8str(scope, if closed { "closed" } else { "suspended" }).into());
}
