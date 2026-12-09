use super::*;
use graph::{OfflineRender, OfflineRenderError, OfflineRenderSession};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const RENDER_HEAD: &str = "__moliOfflineRenderHead";
const RENDER_PROMISE: &str = "__moliOfflineRenderPromise";
const SUSPENSIONS: &str = "__moliOfflineSuspensions";
const SESSION_ID: &str = "__moliOfflineRenderSession";
const PAUSED: &str = "__moliOfflineRenderPaused";
const RESULT_CONTEXT: &str = "__moliOfflineRenderResultContext";
const RESULT_BUFFER: &str = "__moliOfflineRenderResultBuffer";
const RESULT_OBSERVATIONS: &str = "__moliOfflineRenderResultObservations";

#[derive(WebApiObject)]
#[webapi(plain)]
struct RenderResult<'s> {
    #[webapi(slot = RESULT_CONTEXT)]
    context: v8::Local<'s, v8::Object>,
    #[webapi(slot = RESULT_BUFFER)]
    buffer: v8::Local<'s, v8::Value>,
    #[webapi(slot = RESULT_OBSERVATIONS)]
    observations: v8::Local<'s, v8::Array>,
}

#[derive(Default)]
struct RenderSessions {
    next_id: u64,
    suspended: HashMap<u64, (v8::Weak<v8::Object>, OfflineRenderSession)>,
}

type SessionStore = Rc<RefCell<RenderSessions>>;

fn store_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: OfflineRenderSession,
) {
    let store = if let Some(store) = scope.get_slot::<SessionStore>() {
        store.clone()
    } else {
        let store = SessionStore::default();
        scope.set_slot(store.clone());
        store
    };
    let id = {
        let mut store = store.borrow_mut();
        store.next_id = store
            .next_id
            .checked_add(1)
            .expect("OfflineAudioContext session identity");
        store.next_id
    };
    let weak_store = Rc::downgrade(&store);
    let owner = v8::Weak::with_finalizer(
        scope,
        context,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store.borrow_mut().suspended.remove(&id);
            }
        }),
    );
    store.borrow_mut().suspended.insert(id, (owner, session));
    let id = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, context, SESSION_ID, id.into());
}

fn take_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<OfflineRenderSession> {
    let id = get_private_value(scope, context, SESSION_ID)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())?
        .u64_value()
        .0;
    set_private_value(scope, context, SESSION_ID, v8::undefined(scope).into());
    scope
        .get_slot::<SessionStore>()?
        .borrow_mut()
        .suspended
        .remove(&id)
        .map(|(_, session)| session)
}

fn suspensions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private_value(scope, context, SUSPENSIONS).and_then(|value| v8::Local::try_from(value).ok())
}

fn render_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    get_private_value(scope, context, RENDER_PROMISE).and_then(private_resolver)
}

fn private_resolver(value: v8::Local<'_, v8::Value>) -> Option<v8::Local<'_, v8::PromiseResolver>> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    // Both the resolver slot and the private suspension map store only native resolvers.
    Some(unsafe { v8::Local::cast_unchecked(object) })
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "OfflineAudioContext.suspend")]
struct SuspendArgs {
    #[webidl(required, converter = "double")]
    time: f64,
}

pub(in super::super) fn suspend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<SuspendArgs>(scope, &args) else {
        return;
    };
    let context = instance.target();
    let rate = web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT)
        .expect("OfflineAudioContext sample rate");
    let length = web_audio_number_slot(scope, context, OFFLINE_AUDIO_LENGTH_SLOT)
        .expect("OfflineAudioContext length");
    let quantum = render_quantum(scope, context) as f64;
    let boundary = (parsed.time * rate / quantum).floor() * quantum;
    let frame = if parsed.time > boundary / rate {
        boundary + quantum
    } else {
        boundary
    };
    let head = web_audio_number_slot(scope, context, RENDER_HEAD).unwrap_or(0.0);
    if parsed.time < 0.0
        || frame < head
        || frame >= length
        || get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some()
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The suspension must occur within the remaining offline render.",
        );
        return;
    }
    let scheduled = suspensions(scope, context).unwrap_or_else(|| {
        let map = v8::Map::new(scope);
        set_private_value(scope, context, SUSPENSIONS, map.into());
        map
    });
    let key = v8::Number::new(scope, frame);
    if scheduled.has(scope, key.into()).unwrap_or(false) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "An offline suspension is already scheduled for this render quantum.",
        );
        return;
    }
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        let _ = scheduled.set(scope, key.into(), resolver.into());
        rv.set(resolver.get_promise(scope).into());
    }
}

fn next_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    processing_length: usize,
) -> usize {
    let Some(scheduled) = suspensions(scope, context) else {
        return processing_length;
    };
    let entries = scheduled.as_array(scope);
    (0..entries.length())
        .step_by(2)
        .filter_map(|index| {
            entries
                .get_index(scope, index)
                .and_then(|value| value.number_value(scope))
        })
        .fold(processing_length, |next, frame| next.min(frame as usize))
}

pub(in super::super) fn start_rendering<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = instance.target();
    if render_resolver(scope, context).is_some()
        || get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some()
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Offline audio has already started rendering.",
        );
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let quantum = render_quantum(scope, context);
    let result = OfflineRenderSession::new(scope, context, quantum)
        .and_then(|session| render_segment(scope, context, session));
    let (session, rendered) = match result {
        Ok(result) => result,
        Err(error) => {
            let exception = render_exception(scope, error);
            scope.throw_exception(exception);
            return;
        }
    };
    set_private_value(scope, context, RENDER_PROMISE, resolver.into());
    rv.set(resolver.get_promise(scope).into());
    queue_result(scope, context, session, rendered, false);
}

pub(in super::super) fn resume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = instance.target();
    let Some(resolver) = render_resolver(scope, context) else {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Offline rendering is not in progress.",
        );
        return;
    };
    if get_private_value(scope, context, PAUSED).is_some() {
        set_private_value(scope, context, PAUSED, v8::undefined(scope).into());
        let session = take_session(scope, context).expect("paused OfflineAudioContext renderer");
        match render_segment(scope, context, session) {
            Ok((session, rendered)) => queue_result(scope, context, session, rendered, true),
            Err(error) => {
                let exception = render_exception(scope, error);
                finish_context(scope, context);
                let _ = resolver.reject(scope, exception);
                if let Some(scheduled) = suspensions(scope, context) {
                    let entries = scheduled.as_array(scope);
                    scheduled.clear();
                    for index in (1..entries.length()).step_by(2) {
                        if let Some(resolver) =
                            entries.get_index(scope, index).and_then(private_resolver)
                        {
                            let _ = resolver.reject(scope, exception);
                        }
                    }
                }
                scope.throw_exception(exception);
                return;
            }
        }
    }
    if let Some(promise) = resolved_undefined_promise(scope) {
        rv.set(promise.into());
    }
}

fn render_segment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    mut session: OfflineRenderSession,
) -> Result<(OfflineRenderSession, OfflineRender<'s>), OfflineRenderError> {
    let end = next_boundary(scope, context, session.processing_length());
    let rendered = if end == session.frame() {
        OfflineRender {
            buffer: None,
            observations: v8::Array::new(scope, 0),
            ended_sources: Vec::new(),
        }
    } else {
        graph::render_offline(scope, context, &mut session, end)?
    };
    Ok((session, rendered))
}

fn render_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    error: OfflineRenderError,
) -> v8::Local<'s, v8::Value> {
    let message = match error {
        OfflineRenderError::Unsupported => {
            "Offline PCM rendering for this audio graph is not implemented."
        }
        OfflineRenderError::Capacity => "The requested offline audio render is too large.",
    };
    new_most_derived_dom_exception_value(scope, message, "NotSupportedError")
}

fn queue_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: OfflineRenderSession,
    rendered: OfflineRender<'s>,
    resumed: bool,
) {
    let Some(realm) = context.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    set_web_audio_number_slot(scope, context, RENDER_HEAD, session.frame() as f64);
    define_non_enumerable_string_property(scope, context, "state", "running");
    if let Some(callback) = v8::Function::builder(running_statechange)
        .data(context.into())
        .build(scope)
    {
        scope.enqueue_microtask(callback);
    }
    for source in rendered.ended_sources {
        queue_offline_source_ended(scope, source);
    }
    let segmented = resumed || rendered.buffer.is_none();
    let buffer = if let Some(buffer) = rendered.buffer {
        buffer.into()
    } else {
        // The task keeps the context alive until its suspension is delivered.
        // Afterwards the retained native renderer follows the context's lifetime.
        store_session(scope, context, session);
        v8::undefined(scope).into()
    };
    let payload = RenderResult::new(context, buffer, rendered.observations)
        .bind(scope)
        .expect("OfflineAudioContext render result");
    if let Some(task) = v8::Function::builder(deliver_result)
        .data(payload.into())
        .build(scope)
    {
        if segmented
            && let Some(host) = context_host_ptr_from_global_bridge(scope)
            && unsafe { &mut *host }.queue_internal_task(scope, task)
        {
            return;
        }
        scope.enqueue_microtask(task);
    }
}

fn running_statechange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    if let Ok(context) = v8::Local::<v8::Object>::try_from(args.data()) {
        dispatch_statechange(scope, context);
    }
}

fn deliver_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Ok(payload) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let context = web_audio_object_slot(scope, payload, RESULT_CONTEXT)
        .expect("OfflineAudioContext render owner");
    let frame = web_audio_number_slot(scope, context, RENDER_HEAD)
        .expect("OfflineAudioContext render head");
    let rate = web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT)
        .expect("OfflineAudioContext sample rate");
    set_web_audio_number_slot(
        scope,
        context,
        OFFLINE_AUDIO_CURRENT_TIME_SLOT,
        frame / rate,
    );
    if let Some(observations) = web_audio_array_slot(scope, payload, RESULT_OBSERVATIONS) {
        graph::publish_offline_observations(scope, observations);
    }
    if let Some(buffer) = web_audio_object_slot(scope, payload, RESULT_BUFFER) {
        let resolver =
            render_resolver(scope, context).expect("OfflineAudioContext rendering promise");
        finish_context(scope, context);
        if let Some(event) = events::audio::new_offline_audio_completion_event(scope, buffer) {
            let _ = dispatch_simple_event_target_event(scope, context, "complete", event);
        }
        let _ = resolver.resolve(scope, buffer.into());
    } else {
        let scheduled = suspensions(scope, context).expect("OfflineAudioContext suspension map");
        let key = v8::Number::new(scope, frame);
        let resolver = scheduled
            .get(scope, key.into())
            .and_then(private_resolver)
            .expect("OfflineAudioContext suspension promise");
        let _ = scheduled.delete(scope, key.into());
        set_private_value(scope, context, PAUSED, v8::Boolean::new(scope, true).into());
        define_non_enumerable_string_property(scope, context, "state", "suspended");
        let _ = resolver.resolve(scope, v8::undefined(scope).into());
        dispatch_statechange(scope, context);
    }
}

fn finish_context<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    set_private_value(
        scope,
        context,
        OFFLINE_AUDIO_RENDERED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    set_private_value(scope, context, RENDER_PROMISE, v8::undefined(scope).into());
    define_non_enumerable_string_property(scope, context, "state", "closed");
    dispatch_statechange(scope, context);
}

fn dispatch_statechange<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    if let Some(event) = events::construct_original_event(scope, "statechange") {
        let _ = dispatch_simple_event_target_event(scope, context, "statechange", event);
    }
}
