use moli_audio::decode_file::{DecodedAudio, decode_audio_file};
use tokio::sync::oneshot;

use crate::{
    native_bridge::{PageScriptHost, WindowExecutionContextIdentity},
    window_webidl_callback::WindowWebIdlCallbackFunction,
};

use super::{
    active_audio_context_realm, audio_context_sample_rate, buffer,
    new_most_derived_dom_exception_value, webidl,
};

const INACTIVE_DOCUMENT: &str = "The audio context document is no longer active.";

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "BaseAudioContext.decodeAudioData")]
struct DecodeArgs<'s> {
    #[webidl(required)]
    audio_data: v8::Local<'s, v8::ArrayBuffer>,
    #[webidl(nullable, converter = "callback_function")]
    success_callback: Option<webidl::WebIdlCallbackFunction>,
    #[webidl(nullable, converter = "callback_function")]
    error_callback: Option<webidl::WebIdlCallbackFunction>,
}

pub(super) fn decode_audio_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(args_parsed) = webidl::parse_args::<DecodeArgs>(scope, &args) else {
        return;
    };
    let context = args.this();
    let Some(realm) = active_audio_context_realm(scope, context) else {
        reject_inactive_document(scope);
        return;
    };
    let Some(host_ptr) = crate::util::context_host_ptr_from_context_slot(realm) else {
        reject_inactive_document(scope);
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(identity) = host
        .window_execution_context_identity_for_v8_context(scope, realm)
        .filter(|identity| host.window_execution_context_identity_is_current(*identity))
    else {
        reject_inactive_document(scope);
        return;
    };
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());

    let DecodeArgs {
        audio_data,
        success_callback,
        error_callback,
    } = args_parsed;
    let backing = audio_data.get_backing_store();
    if !detach_input(scope, audio_data) {
        let exception = new_most_derived_dom_exception_value(
            scope,
            "The audio data buffer could not be detached.",
            "DataCloneError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
        if let Some(callback) = error_callback {
            let callback = WindowWebIdlCallbackFunction::new(scope, host, callback);
            host.queue_audio_decode_task(
                AudioDecodeTask {
                    identity,
                    realm: v8::Global::new(scope, realm),
                    completion: AudioDecodeCompletion::Detached {
                        exception: v8::Global::new(scope, exception),
                        callback,
                    },
                },
                None,
            );
        }
        return;
    }

    // The blocking decoder owns a plain byte snapshot. V8 handles and the
    // Promise and callback realms stay with the media-element task ledger.
    let sample_rate = audio_context_sample_rate(scope, context);
    #[cfg(feature = "audio-ext")]
    if super::graph::realtime::has_device_session(scope, context) {
        return super::realtime::decode_audio_data(
            scope,
            resolver,
            &backing,
            sample_rate,
            success_callback,
            error_callback,
        );
    }
    let error =
        error_callback.map(|callback| WindowWebIdlCallbackFunction::new(scope, host, callback));
    let (result_tx, result_rx) = oneshot::channel();
    let mut data = Vec::new();
    let job = if data.try_reserve_exact(backing.byte_length()).is_ok() {
        data.extend(backing.iter().map(std::cell::Cell::get));
        Some(AudioDecodeJob {
            data,
            sample_rate,
            result: result_tx,
        })
    } else {
        let _ = result_tx.send(None);
        None
    };
    let success =
        success_callback.map(|callback| WindowWebIdlCallbackFunction::new(scope, host, callback));
    host.queue_audio_decode_task(
        AudioDecodeTask {
            identity,
            realm: v8::Global::new(scope, realm),
            completion: AudioDecodeCompletion::Decode {
                resolver: v8::Global::new(scope, resolver),
                success,
                error,
                sample_rate,
                result: result_rx,
            },
        },
        job,
    );
}

fn detach_input<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffer: v8::Local<'s, v8::ArrayBuffer>,
) -> bool {
    if buffer.was_detached() || !buffer.is_detachable() {
        return false;
    }
    v8::tc_scope!(let tc, scope);
    let detached = buffer.detach(None) == Some(true);
    if tc.has_caught() {
        tc.reset();
        return false;
    }
    detached
}

fn reject_inactive_document(scope: &mut v8::PinScope<'_, '_>) {
    super::throw_dom_exception(scope, "InvalidStateError", 11, INACTIVE_DOCUMENT);
}

pub(crate) struct AudioDecodeJob {
    data: Vec<u8>,
    sample_rate: f64,
    result: oneshot::Sender<Option<DecodedAudio>>,
}

impl AudioDecodeJob {
    pub(crate) fn spawn(self, ready: impl FnOnce() + Send + 'static) {
        let decode = move || {
            let decoded =
                decode_audio_file(self.data, self.sample_rate, || self.result.is_closed());
            if self.result.send(decoded).is_ok() {
                ready();
            }
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(decode);
        } else {
            std::thread::spawn(decode);
        }
    }
}

enum AudioDecodeCompletion {
    Decode {
        resolver: v8::Global<v8::PromiseResolver>,
        success: Option<WindowWebIdlCallbackFunction>,
        error: Option<WindowWebIdlCallbackFunction>,
        sample_rate: f64,
        result: oneshot::Receiver<Option<DecodedAudio>>,
    },
    Detached {
        exception: v8::Global<v8::Value>,
        callback: WindowWebIdlCallbackFunction,
    },
}

pub(crate) struct AudioDecodeTask {
    identity: WindowExecutionContextIdentity,
    realm: v8::Global<v8::Context>,
    completion: AudioDecodeCompletion,
}

impl AudioDecodeTask {
    pub(crate) fn identity(&self) -> WindowExecutionContextIdentity {
        self.identity
    }

    pub(crate) fn is_ready(&self) -> bool {
        match &self.completion {
            AudioDecodeCompletion::Decode { result, .. } => !result.is_empty(),
            AudioDecodeCompletion::Detached { .. } => true,
        }
    }

    pub(crate) fn abort(self, scope: &mut v8::PinScope<'_, '_>) {
        if let AudioDecodeCompletion::Decode {
            resolver, result, ..
        } = self.completion
        {
            drop(result);
            let resolver = v8::Local::new(scope, &resolver);
            let exception =
                new_most_derived_dom_exception_value(scope, INACTIVE_DOCUMENT, "InvalidStateError");
            let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
        }
    }

    pub(crate) fn dispatch(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> bool {
        let realm = v8::Local::new(scope, &self.realm);
        let scope = &mut v8::ContextScope::new(scope, realm);
        let dispatch_scope = self.identity.dispatch_scope();
        let previous_scope = dispatch_scope.enter(scope);
        let (callback, argument) = match self.completion {
            AudioDecodeCompletion::Decode {
                resolver,
                success,
                error,
                sample_rate,
                mut result,
            } => {
                let resolver = v8::Local::new(scope, &resolver);
                if let Some(decoded) = result.try_recv().ok().flatten() {
                    let buffer = buffer::from_pcm_bytes(
                        scope,
                        decoded.frames,
                        sample_rate,
                        decoded.channels,
                    );
                    let _ = moli_v8_util::js::pending::resolve(scope, resolver, buffer.into());
                    (success, buffer.into())
                } else {
                    let exception = new_most_derived_dom_exception_value(
                        scope,
                        "The audio data could not be decoded at the context sample rate.",
                        "EncodingError",
                    );
                    let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
                    (error, exception)
                }
            }
            AudioDecodeCompletion::Detached {
                exception,
                callback,
            } => (Some(callback), v8::Local::new(scope, &exception)),
        };
        if let Some(callback) = callback
            && let Some(execution) =
                callback.prepare_execution(scope, host_ptr, Some(self.identity))
        {
            let receiver = v8::undefined(scope).into();
            execution.invoke_and_report(
                scope,
                "webaudio",
                "decodeAudioData callback",
                receiver,
                &[argument],
            );
        }
        dispatch_scope.restore(scope, previous_scope);
        true
    }
}
