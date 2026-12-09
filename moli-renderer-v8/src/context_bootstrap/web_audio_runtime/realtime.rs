//! Window-owned Web Audio tasks. No V8 handle leaves the owner thread.

use super::*;
use crate::context_bootstrap::{OwnerPromiseResult, owner_promise::OwnerPromiseSink};
use crate::v8_traced_webidl_callback::V8TracedWebIdlCallbackFunction;
use crate::webidl_callback_execution::PreparedWebIdlCallbackExecution;
use moli_audio::{decode, dsp::realtime::Completion};
use moli_webapi::web_audio::{audio_context_sample_rate, buffer, graph::realtime};

const SOURCE: &str = "__moliAudioEndSource";
const SUCCESS: &str = "__moliAudioDecodeSuccess";
const FAILURE: &str = "__moliAudioDecodeFailure";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BaseAudioContext, enumerable)]
pub(super) struct BaseMethods {
    #[webapi(method = "decodeAudioData", length = 1, returns_promise, resolved_callback = decode_audio_data)]
    decode_audio_data: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioContext, enumerable)]
pub(super) struct ContextMethods {
    #[webapi(method, length = 0, returns_promise, resolved_callback = suspend)]
    suspend: (),
    #[webapi(method, length = 0, returns_promise, resolved_callback = resume)]
    resume: (),
}

pub(super) fn initialize<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    let audio = realtime::initialize(scope, context, register_end);
    if let Some(host) = crate::util::context_host_ptr_from_global_bridge(scope)
        && let Some(token) = crate::native_bridge::current_runtime_observable_context_token(scope)
    {
        // SAFETY: the bridge points at this Window's live PageScriptHost
        // during the constructor. Retire its output on frame removal even if
        // another Window keeps this AudioContext reachable.
        unsafe { &mut *host }.window_audio.insert(token, audio);
    }
}

fn suspend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    change_state(scope, instance.target(), false, rv);
}

fn resume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    change_state(scope, instance.target(), true, rv);
}

fn change_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    running: bool,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    if realtime::set_running(scope, context, running) {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    } else {
        let error =
            new_dom_exception_value(scope, "The AudioContext is closed.", "InvalidStateError");
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
}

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

fn decode_audio_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<DecodeArgs>(scope, &args) else {
        return;
    };
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    for (key, callback) in [
        (SUCCESS, parsed.success_callback),
        (FAILURE, parsed.error_callback),
    ] {
        if let Some(callback) = callback {
            let carrier = V8TracedWebIdlCallbackFunction::new(scope, callback).into_object();
            set_private_value(scope, resolver.into(), key, carrier.into());
        }
    }
    let input = parsed.audio_data;
    let backing = input.get_backing_store();
    if input.was_detached() || !input.is_detachable() || input.detach(None) != Some(true) {
        let error = new_dom_exception_value(
            scope,
            "The audio data could not be detached.",
            "DataCloneError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        return;
    }
    if !backing.is_empty()
        && backing.len() <= decode::MAX_ENCODED_BYTES
        && let Ok(handle) = tokio::runtime::Handle::try_current()
        && let Some(sink) = OwnerPromiseSink::register(scope, resolver)
    {
        let bytes = backing.iter().map(std::cell::Cell::get).collect();
        let rate = audio_context_sample_rate(scope, instance.target());
        handle.spawn(async move {
            static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
            let _permit = DECODERS.acquire().await.expect("audio decoder semaphore");
            let decoded = tokio::task::spawn_blocking(move || decode::decode(bytes, rate))
                .await
                .ok()
                .flatten();
            sink.send(OwnerPromiseResult::Audio(Reply::Decoded(decoded)));
        });
    } else {
        Reply::Decoded(None).settle(scope, resolver);
    }
}

// Observe natural ends without keeping the page busy for looping sources.
// A closed graph drops the sender and releases the pending owner registration.
fn register_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    event: realtime::SourceEvent,
) -> Option<Completion> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let resolver = v8::PromiseResolver::new(scope)?;
    set_private_value(scope, resolver.into(), SOURCE, source.into());
    let sink = OwnerPromiseSink::bind(scope, resolver, true)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.spawn(async move {
        sink.send(OwnerPromiseResult::Audio(Reply::Source(
            rx.await.ok().map(|()| event),
        )));
    });
    Some(Box::new(move || {
        let _ = tx.send(());
    }))
}

#[derive(Debug)]
pub(crate) enum Reply {
    Decoded(Option<decode::Decoded>),
    Source(Option<realtime::SourceEvent>),
}

impl Reply {
    pub(crate) fn settle<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        resolver: v8::Local<'s, v8::PromiseResolver>,
    ) {
        let (key, value) = match self {
            Self::Source(notification) => {
                let _ = moli_v8_util::js::pending::resolve(
                    scope,
                    resolver,
                    v8::undefined(scope).into(),
                );
                if let Some(notification) = notification
                    && let Some(source) = web_audio_object_slot(scope, resolver.into(), SOURCE)
                    && realtime::finish(scope, source, notification)
                    && let Some(event) = crate::native_bridge::element::construct_simple_event(
                        scope, "ended", false, false, false,
                    )
                {
                    let _ = dispatch_simple_event_target_event(scope, source, "ended", event);
                }
                return;
            }
            Self::Decoded(Some(decoded)) => {
                let value = buffer::decoded(scope, decoded).into();
                let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
                (SUCCESS, value)
            }
            Self::Decoded(None) => {
                let error =
                    new_dom_exception_value(scope, "Could not decode audio data.", "EncodingError");
                let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
                (FAILURE, error)
            }
        };
        if let Some(carrier) = web_audio_object_slot(scope, resolver.into(), key)
            && let Some(callback) = PreparedWebIdlCallbackExecution::from_traced(scope, carrier)
        {
            callback.invoke_and_report(
                scope,
                "decodeAudioData",
                "decodeAudioData callback",
                v8::undefined(scope).into(),
                &[value],
            );
        }
    }
}
