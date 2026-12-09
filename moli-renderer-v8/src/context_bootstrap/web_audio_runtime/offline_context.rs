//! OfflineAudioContext construction and rendering.

use super::*;
pub(super) use moli_webapi::web_audio::context::render_quantum;
mod rendering;
pub(crate) use rendering::retire_offline_audio_contexts_in_current_realm;
pub(super) use rendering::{close, complete_worklet_render, resume, start_rendering, suspend};

pub(in crate::context_bootstrap) fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(context) = context::initialize_offline(scope, &args) else {
        return;
    };
    reset_worklets(scope, context);
    rendering::register_context(scope, context);
    rv.set(context.into());
}
