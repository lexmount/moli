use super::*;
use graph::{AudioRender, AudioRenderSession, AudioRenderTargets, RenderError};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use worklet_render::{PendingWorkletRender, WorkletRenderCompletion, WorkletRenderMode};

const RENDER_HEAD: &str = "__moliAudioRenderHead";
const COMMITTED: &str = "__moliOfflineCommittedFrames";
const DELIVERED: &str = "__moliOfflineDeliveredFrames";
const REQUESTS: &str = "__moliAudioRenderRequests";
const REQUEST_LENGTH: &str = "__moliOfflineRequestLength";
const REQUEST_RESOLVER: &str = "__moliOfflineRequestResolver";
const STARTED: &str = "__moliAudioRenderStarted";
const BUSY: &str = "__moliAudioRenderBusy";
const SUSPENSIONS: &str = "__moliOfflineSuspensions";
const CONTEXT_ID: &str = "__moliOfflineAudioContextId";
const PAUSED: &str = "__moliAudioRenderPaused";
const RESULT_CONTEXT: &str = "__moliAudioRenderResultContext";
const RESULT_BUFFER: &str = "__moliAudioRenderResultBuffer";
const RESULT_OBSERVATIONS: &str = "__moliAudioRenderResultObservations";
const RESULT_ENDED: &str = "__moliAudioRenderResultEnded";
const RESULT_SCRIPT_EVENTS: &str = "__moliAudioRenderResultScriptEvents";
const MAX_EXACT_FRAME: u64 = (1 << 53) - 1;

#[derive(WebApiObject)]
#[webapi(plain)]
struct RenderRequest<'s> {
    #[webapi(slot = REQUEST_LENGTH)]
    length: f64,
    #[webapi(slot = REQUEST_RESOLVER)]
    resolver: v8::Local<'s, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct RenderResult<'s> {
    #[webapi(slot = RESULT_CONTEXT)]
    context: v8::Local<'s, v8::Object>,
    #[webapi(slot = RESULT_BUFFER)]
    buffer: v8::Local<'s, v8::Value>,
    #[webapi(slot = RESULT_OBSERVATIONS)]
    observations: v8::Local<'s, v8::Array>,
    #[webapi(slot = RESULT_ENDED)]
    ended: v8::Local<'s, v8::Array>,
    #[webapi(slot = RESULT_SCRIPT_EVENTS)]
    script_events: v8::Local<'s, v8::Array>,
}

#[derive(Default)]
struct OfflineAudioContexts {
    next_id: u64,
    contexts: HashMap<u64, OfflineAudioContextState>,
}

struct OfflineAudioContextState {
    wrapper: v8::Weak<v8::Object>,
    session: Option<AudioRenderSession>,
    worklet_render: Option<PendingWorkletRender>,
}

type ContextStore = RefCell<OfflineAudioContexts>;

pub(super) fn register_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let realm = context
        .get_creation_context(scope)
        .expect("OfflineAudioContext creation realm");
    let store = realm.get_slot::<ContextStore>().unwrap_or_else(|| {
        let store = Rc::new(ContextStore::default());
        let _ = realm.set_slot(store.clone());
        store
    });
    let id = {
        let mut store = store.borrow_mut();
        store.next_id = store
            .next_id
            .checked_add(1)
            .expect("OfflineAudioContext identity exhausted");
        store.next_id
    };
    let weak_store = Rc::downgrade(&store);
    let wrapper = v8::Weak::with_finalizer(
        scope,
        context,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store.borrow_mut().contexts.remove(&id);
            }
        }),
    );
    store.borrow_mut().contexts.insert(
        id,
        OfflineAudioContextState {
            wrapper,
            session: None,
            worklet_render: None,
        },
    );
    let id = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, context, CONTEXT_ID, id.into());
}

fn context_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<(Rc<ContextStore>, u64)> {
    let id = get_private_value(scope, context, CONTEXT_ID)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())?
        .u64_value()
        .0;
    let store = context
        .get_creation_context(scope)?
        .get_slot::<ContextStore>()?;
    Some((store, id))
}

fn store_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: AudioRenderSession,
) {
    let (store, id) = context_record(scope, context).expect("OfflineAudioContext registry");
    store
        .borrow_mut()
        .contexts
        .get_mut(&id)
        .expect("registered OfflineAudioContext")
        .session = Some(session);
}

fn take_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<AudioRenderSession> {
    let (store, id) = context_record(scope, context)?;
    store.borrow_mut().contexts.get_mut(&id)?.session.take()
}

fn suspensions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private_value(scope, context, SUSPENSIONS).and_then(|value| v8::Local::try_from(value).ok())
}

fn requests<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private_value(scope, context, REQUESTS).and_then(|value| v8::Local::try_from(value).ok())
}

fn current_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<(
    v8::Local<'s, v8::Map>,
    v8::Local<'s, v8::Number>,
    v8::Local<'s, v8::Object>,
)> {
    let requests = requests(scope, context)?;
    let key = web_audio_number_slot(scope, context, DELIVERED).unwrap_or(0.0);
    let key = v8::Number::new(scope, key);
    let request = v8::Local::try_from(requests.get(scope, key.into())?).ok()?;
    Some((requests, key, request))
}

fn request_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::PromiseResolver> {
    get_private_value(scope, request, REQUEST_RESOLVER)
        .and_then(private_resolver)
        .expect("Offline rendering request has a promise resolver")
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
    let length = graph::offline_audio_length(scope, context);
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
        || frame > MAX_EXACT_FRAME as f64
        || length.is_some_and(|length| frame >= length as f64)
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
    chunk_end: usize,
) -> usize {
    let Some(scheduled) = suspensions(scope, context) else {
        return chunk_end;
    };
    let entries = scheduled.as_array(scope);
    (0..entries.length())
        .step_by(2)
        .filter_map(|index| {
            entries
                .get_index(scope, index)
                .and_then(|value| value.number_value(scope))
        })
        .fold(chunk_end, |next, frame| next.min(frame as usize))
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "OfflineAudioContext.startRendering")]
struct StartArgs {
    #[webidl(nullable)]
    chunk_size: Option<u32>,
}

pub(in super::super) fn start_rendering<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<StartArgs>(scope, &args) else {
        return;
    };
    let context = instance.target();
    let committed = web_audio_number_slot(scope, context, COMMITTED).unwrap_or(0.0) as usize;
    let remaining =
        graph::offline_audio_length(scope, context).map(|total| total.saturating_sub(committed));
    if remaining == Some(0)
        || get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some()
        || active_audio_context_realm(scope, context).is_none()
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Offline audio is closed, detached or already committed through its length.",
        );
        return;
    }
    let quantum = render_quantum(scope, context);
    let remaining = remaining.unwrap_or(usize::MAX);
    let requested = parsed
        .chunk_size
        .map(|size| size as usize)
        .unwrap_or_else(|| {
            if remaining == usize::MAX {
                quantum
            } else {
                remaining
            }
        })
        .min(remaining);
    let length = requested
        .checked_next_multiple_of(quantum)
        .map_or(0, |rounded| rounded.min(remaining));
    // Frame indexes cross the native/WebIDL boundary as exact JS numbers.
    let end = committed.checked_add(length);
    if length == 0
        || u32::try_from(length).is_err()
        || end.is_none_or(|end| end as u64 > MAX_EXACT_FRAME)
    {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Unsupported offline audio chunk size.",
        );
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let queue = requests(scope, context).unwrap_or_else(|| {
        let queue = v8::Map::new(scope);
        set_private_value(scope, context, REQUESTS, queue.into());
        queue
    });
    let request = RenderRequest::new(length as f64, resolver.into())
        .bind(scope)
        .expect("Offline audio rendering request");
    let key = v8::Number::new(scope, committed as f64);
    let _ = queue.set(scope, key.into(), request.into());
    set_web_audio_number_slot(
        scope,
        context,
        COMMITTED,
        end.expect("validated frame index") as f64,
    );
    rv.set(resolver.get_promise(scope).into());
    let _ = render_next(scope, context, false);
}

pub(in super::super) fn resume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = instance.target();
    if get_private_value(scope, context, STARTED).is_none()
        || get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some()
        || active_audio_context_realm(scope, context).is_none()
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Offline rendering is not in progress.",
        );
        return;
    }
    if get_private_value(scope, context, PAUSED).is_some() {
        set_private_value(scope, context, PAUSED, v8::undefined(scope).into());
        if let Err(exception) = render_next(scope, context, true) {
            scope.throw_exception(exception);
            return;
        }
    }
    if let Some(promise) = resolved_undefined_promise(scope) {
        rv.set(promise.into());
    }
}

fn render_next<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    resumed: bool,
) -> Result<(), v8::Local<'s, v8::Value>> {
    if [BUSY, PAUSED, OFFLINE_AUDIO_RENDERED_SLOT]
        .into_iter()
        .any(|slot| get_private_value(scope, context, slot).is_some())
    {
        return Ok(());
    }
    let Some((_, _, request)) = current_request(scope, context) else {
        return Ok(());
    };
    let quantum = render_quantum(scope, context);
    let length = web_audio_number_slot(scope, request, REQUEST_LENGTH)
        .expect("Offline audio chunk length") as usize;
    let result = (|| {
        let mut session = match take_session(scope, context) {
            Some(session) => session,
            None => AudioRenderSession::new(scope, context, quantum)?,
        };
        if session.frame() == session.chunk_end() {
            session.start_chunk(length)?;
        }
        render_segment(scope, context, session, resumed)
    })();
    result.map_err(|error| reject_render(scope, context, error))
}

fn render_segment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    mut session: AudioRenderSession,
    resumed: bool,
) -> Result<(), RenderError> {
    let end = next_boundary(scope, context, session.chunk_end());
    let rendered = if end == session.frame() {
        AudioRender {
            buffer: None,
            observations: v8::Array::new(scope, 0),
            ended_sources: Vec::new(),
            script_events: v8::Array::new(scope, 0),
        }
    } else {
        let (graph, targets) = graph::snapshot_offline_graph(scope, context, &mut session, end)?;
        if graph.has_worklets() {
            let end = graph.end_frame();
            let pending = worklet_render::queue(
                scope,
                context,
                session,
                graph,
                targets,
                WorkletRenderMode::Offline { resumed },
            )?;
            let (store, id) = context_record(scope, context).expect("OfflineAudioContext registry");
            store
                .borrow_mut()
                .contexts
                .get_mut(&id)
                .expect("OfflineAudioContext record")
                .worklet_render = Some(pending);
            set_web_audio_number_slot(scope, context, RENDER_HEAD, end as f64);
            begin_segment(scope, context, resumed);
            return Ok(());
        }
        let rendered = graph.render(&mut session, None)?;
        graph::publish_rendered_graph(rendered, scope, context, &mut session, &targets)
    };
    begin_segment(scope, context, resumed);
    queue_result(scope, context, session, rendered, resumed);
    Ok(())
}

pub(in super::super) fn complete_worklet_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    result: Result<WorkletRenderCompletion, RenderError>,
    targets: AudioRenderTargets<v8::Local<'s, v8::Object>>,
    resumed: bool,
) -> bool {
    let Some((store, id)) = context_record(scope, context) else {
        return false;
    };
    let pending = store
        .borrow_mut()
        .contexts
        .get_mut(&id)
        .and_then(|record| record.worklet_render.take());
    if pending.is_none() {
        return false;
    }
    let WorkletRenderCompletion {
        mut session,
        graph: rendered,
        errors,
    } = match result {
        Ok(completion) => completion,
        Err(error) => {
            let _ = reject_render(scope, context, error);
            return true;
        }
    };
    if worklet_render::report_errors(scope, context, &targets.nodes, errors) {
        let rendered =
            graph::publish_rendered_graph(rendered, scope, context, &mut session, &targets);
        queue_result(scope, context, session, rendered, resumed);
    }
    true
}

fn reject_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    error: RenderError,
) -> v8::Local<'s, v8::Value> {
    let message = match error {
        RenderError::Unsupported => {
            "Offline PCM rendering for this audio graph is not implemented."
        }
        RenderError::Capacity => "The requested offline audio render is too large.",
    };
    let exception = new_most_derived_dom_exception_value(scope, message, "NotSupportedError");
    if get_private_value(scope, context, STARTED).is_some() {
        close_context(scope, context, exception, exception);
        dispatch_audio_context_statechange(scope, context);
    } else {
        // A failed initial graph can be repaired and submitted again.
        set_web_audio_number_slot(scope, context, COMMITTED, 0.0);
        reject_requests(scope, context, exception);
    }
    exception
}

fn begin_segment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    resumed: bool,
) {
    set_private_value(scope, context, BUSY, v8::Boolean::new(scope, true).into());
    let Some(realm) = context.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if resumed || get_private_value(scope, context, STARTED).is_none() {
        let started = v8::Boolean::new(scope, true);
        set_private_value(scope, context, STARTED, started.into());
        set_audio_context_state(scope, context, "running");
        if let Some(callback) = v8::Function::builder(running_statechange)
            .data(context.into())
            .build(scope)
        {
            scope.enqueue_microtask(callback);
        }
    }
}

fn queue_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: AudioRenderSession,
    rendered: AudioRender<'s>,
    resumed: bool,
) {
    let Some(realm) = context.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    set_web_audio_number_slot(scope, context, RENDER_HEAD, session.frame() as f64);
    let segmented = resumed || rendered.buffer.is_none();
    // Both pauses and delivered chunks retain the same DSP timeline.
    store_session(scope, context, session);
    let buffer = rendered
        .buffer
        .map_or_else(|| v8::undefined(scope).into(), Into::into);
    let ended = rendered
        .ended_sources
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>();
    let ended = v8::Array::new_with_elements(scope, &ended);
    let payload = RenderResult::new(
        context,
        buffer,
        rendered.observations,
        ended,
        rendered.script_events,
    )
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
    if let Ok(context) = v8::Local::<v8::Object>::try_from(args.data())
        && get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_none()
    {
        dispatch_audio_context_statechange(scope, context);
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
    if get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some() {
        return;
    }
    if active_audio_context_realm(scope, context).is_none() {
        close_for_document_unload(scope, context);
        return;
    }
    let frame = web_audio_number_slot(scope, context, RENDER_HEAD)
        .expect("OfflineAudioContext render head");
    let rate = web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT)
        .expect("OfflineAudioContext sample rate");
    set_web_audio_number_slot(
        scope,
        context,
        AUDIO_CONTEXT_CURRENT_TIME_SLOT,
        frame / rate,
    );
    if let Some(observations) = web_audio_array_slot(scope, payload, RESULT_OBSERVATIONS) {
        graph::publish_observations(scope, observations);
    }
    if let Some(events) = web_audio_array_slot(scope, payload, RESULT_SCRIPT_EVENTS)
        && events.length() != 0
    {
        let mut session =
            take_session(scope, context).expect("Offline ScriptProcessor render session");
        if !script_processor::dispatch_events(scope, context, &mut session, events) {
            if active_audio_context_realm(scope, context).is_none() {
                close_for_document_unload(scope, context);
            }
            return;
        }
        store_session(scope, context, session);
    }
    if let Some(ended) = web_audio_array_slot(scope, payload, RESULT_ENDED) {
        for index in 0..ended.length() {
            if let Some(source) = ended
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            {
                // This task delivers the rendered segment. Its sources end
                // before the corresponding rendering promise is fulfilled.
                dispatch_audio_source_ended(scope, source);
                // An ended listener may have closed or detached the context.
                if get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some() {
                    return;
                }
                if active_audio_context_realm(scope, context).is_none() {
                    close_for_document_unload(scope, context);
                    return;
                }
            }
        }
    }
    if let Some(buffer) = web_audio_object_slot(scope, payload, RESULT_BUFFER) {
        let (queue, key, request) =
            current_request(scope, context).expect("Offline audio rendering request");
        let resolver = request_resolver(scope, request);
        let length = web_audio_number_slot(scope, request, REQUEST_LENGTH)
            .expect("Offline audio chunk length");
        let delivered = key.value() + length;
        let _ = queue.delete(scope, key.into());
        set_web_audio_number_slot(scope, context, DELIVERED, delivered);
        // Promise assimilation can run author code synchronously. The current
        // chunk is already consumed, and the next chunk cannot start until this
        // delivery has finished.
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, buffer.into());
        if get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some() {
            return;
        }
        if let Some(total) = graph::offline_audio_length(scope, context) {
            if delivered as usize == total {
                stop_rendering(scope, context);
            }
            if let Some(event) = events::audio::new_offline_audio_completion_event(scope, buffer) {
                let _ = dispatch_simple_event_target_event(scope, context, "complete", event);
            }
        }
    } else if let Some(scheduled) = suspensions(scope, context) {
        let key = v8::Number::new(scope, frame);
        if let Some(resolver) = scheduled.get(scope, key.into()).and_then(private_resolver) {
            let _ = scheduled.delete(scope, key.into());
            set_private_value(scope, context, BUSY, v8::undefined(scope).into());
            set_private_value(scope, context, PAUSED, v8::Boolean::new(scope, true).into());
            set_audio_context_state(scope, context, "suspended");
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
            dispatch_audio_context_statechange(scope, context);
            return;
        }
    }
    set_private_value(scope, context, BUSY, v8::undefined(scope).into());
    if current_request(scope, context).is_some()
        && let Some(callback) = v8::Function::builder(continue_rendering)
            .data(context.into())
            .build(scope)
    {
        scope.enqueue_microtask(callback);
    }
}

fn continue_rendering<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    if let Ok(context) = v8::Local::<v8::Object>::try_from(args.data()) {
        let _ = render_next(scope, context, false);
    }
}

fn reject_requests<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    exception: v8::Local<'s, v8::Value>,
) {
    if let Some(queue) = requests(scope, context) {
        let pending = queue.as_array(scope);
        queue.clear();
        for index in (1..pending.length()).step_by(2) {
            if let Some(request) = pending
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            {
                let _ = request_resolver(scope, request).reject(scope, exception);
            }
        }
    }
}

fn stop_rendering<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    let aborted = new_most_derived_dom_exception_value(
        scope,
        "Offline audio rendering was stopped.",
        "AbortError",
    );
    let closed = new_most_derived_dom_exception_value(
        scope,
        "Offline audio rendering is closed.",
        "InvalidStateError",
    );
    close_context(scope, context, aborted, closed);
    dispatch_audio_context_statechange(scope, context);
}

fn close_for_document_unload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let error = new_most_derived_dom_exception_value(
        scope,
        "The OfflineAudioContext document was unloaded.",
        "InvalidStateError",
    );
    close_context(scope, context, error, error);
}

pub(crate) fn retire_offline_audio_contexts_in_current_realm(scope: &mut v8::PinScope<'_, '_>) {
    let Some(store) = scope.get_current_context().remove_slot::<ContextStore>() else {
        return;
    };
    let contexts = std::mem::take(&mut store.borrow_mut().contexts);
    // Drop native render state before settling promises belonging to the departing realm.
    for mut record in contexts.into_values() {
        drop(record.worklet_render.take());
        drop(record.session.take());
        if let Some(context) = record.wrapper.to_local(scope) {
            close_for_document_unload(scope, context);
        }
    }
}

fn close_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    render_error: v8::Local<'s, v8::Value>,
    suspension_error: v8::Local<'s, v8::Value>,
) {
    set_private_value(
        scope,
        context,
        OFFLINE_AUDIO_RENDERED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    set_private_value(scope, context, BUSY, v8::undefined(scope).into());
    set_private_value(scope, context, PAUSED, v8::undefined(scope).into());
    if let Some((store, id)) = context_record(scope, context) {
        store.borrow_mut().contexts.remove(&id);
    }
    graph::clear_worklets(scope, context);
    set_audio_context_state(scope, context, "closed");
    reject_requests(scope, context, render_error);
    if let Some(scheduled) = suspensions(scope, context) {
        let entries = scheduled.as_array(scope);
        scheduled.clear();
        for index in (1..entries.length()).step_by(2) {
            if let Some(resolver) = entries.get_index(scope, index).and_then(private_resolver) {
                let _ = moli_v8_util::js::pending::reject(scope, resolver, suspension_error);
            }
        }
    }
}

pub(in super::super) fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = instance.target();
    if get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_some()
        || active_audio_context_realm(scope, context).is_none()
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Offline audio is closed or detached.",
        );
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    stop_rendering(scope, context);
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
}
