use super::*;
use crate::native_bridge::WindowExecutionContextIdentity;
use crate::util::context_host_ptr_from_context_slot;
use graph::{
    AudioRender, AudioRenderSession, AudioRenderTargets, RealtimeAudioRenderCache, RenderError,
};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};
use worklet_render::{PendingWorkletRender, WorkletRenderCompletion, WorkletRenderMode};

const CONTEXT_ID: &str = "__moliRealtimeAudioContextId";
const INACTIVE_DOCUMENT: &str = "The audio context document is no longer active.";
const RENDER_BATCH: usize = 4 * DEFAULT_AUDIO_RENDER_QUANTUM as usize;
const MAX_CATCH_UP: usize = 4 * RENDER_BATCH;

// Keep the frame budget for small quanta, but never split a quantum across tasks.
fn batch_frames(budget: usize, quantum: usize) -> usize {
    (budget / quantum).max(1) * quantum
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Suspended,
    Running,
    Closed,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Suspended => "suspended",
            Self::Running => "running",
            Self::Closed => "closed",
        }
    }
}

struct Transition {
    state: State,
    resolver: Option<v8::Global<v8::PromiseResolver>>,
}

struct RealtimeContext {
    wrapper: v8::Weak<v8::Object>,
    state: State,
    closing: bool,
    task_pending: bool,
    transitions: VecDeque<Transition>,
    render: Option<AudioRenderSession>,
    render_cache: RealtimeAudioRenderCache,
    render_task_pending: bool,
    worklet_render: Option<PendingWorkletRender>,
    transition_waits_for_render: bool,
    playing: Option<v8::Global<v8::Object>>,
}

impl RealtimeContext {
    fn can_render(&self) -> bool {
        self.state == State::Running
            && !self.closing
            && self.worklet_render.is_none()
            && self
                .transitions
                .iter()
                .all(|transition| transition.state == State::Running)
    }
}

#[derive(Default)]
struct RealtimeContexts {
    next_id: u64,
    contexts: HashMap<u64, RealtimeContext>,
}

type ContextStore = RefCell<RealtimeContexts>;

pub(super) fn register_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    #[cfg(feature = "audio-ext")]
    if moli_audio::output::web_audio_enabled() {
        super::realtime::initialize(scope, context);
        set_audio_context_state(scope, context, State::Running.name());
        return;
    }
    let realm = context
        .get_creation_context(scope)
        .expect("AudioContext realm");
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
            .expect("AudioContext identity exhausted");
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
        RealtimeContext {
            wrapper,
            state: State::Suspended,
            closing: false,
            task_pending: true,
            transitions: VecDeque::from([Transition {
                state: State::Running,
                resolver: None,
            }]),
            render: None,
            render_cache: RealtimeAudioRenderCache::default(),
            render_task_pending: false,
            worklet_render: None,
            transition_waits_for_render: false,
            playing: None,
        },
    );
    let key = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, context, CONTEXT_ID, key.into());
    schedule(scope, context, &store, id, TaskPhase::Transition);
}

fn context_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<(Rc<ContextStore>, u64)> {
    let key =
        v8::Local::<v8::BigInt>::try_from(get_private_value(scope, context, CONTEXT_ID)?).ok()?;
    let store = context
        .get_creation_context(scope)?
        .get_slot::<ContextStore>()?;
    Some((store, key.u64_value().0))
}

pub(super) fn suspend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    request_transition(scope, instance.target(), rv, State::Suspended);
}

pub(super) fn resume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    request_transition(scope, instance.target(), rv, State::Running);
}

pub(super) fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    request_transition(scope, instance.target(), rv, State::Closed);
}

fn request_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'s>,
    state: State,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    #[cfg(feature = "audio-ext")]
    if graph::realtime::has_device_session(scope, context) {
        if active_audio_context_realm(scope, context).is_none() {
            reject_transition(scope, resolver, INACTIVE_DOCUMENT);
            return;
        }
        match state {
            State::Closed => {
                if let Some(time) = graph::realtime::close(scope, context) {
                    set_web_audio_number_slot(
                        scope,
                        context,
                        AUDIO_CONTEXT_CURRENT_TIME_SLOT,
                        time,
                    );
                }
                release_audio_worklets(scope, context);
            }
            State::Running | State::Suspended => {
                graph::realtime::set_running(scope, context, state == State::Running);
            }
        }
        set_audio_context_state(scope, context, state.name());
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    }
    let Some((store, id)) = context_record(scope, context)
        .filter(|_| active_audio_context_realm(scope, context).is_some())
    else {
        reject_transition(scope, resolver, INACTIVE_DOCUMENT);
        return;
    };
    let saved_resolver = v8::Global::new(scope, resolver);
    let needs_task = store
        .borrow_mut()
        .contexts
        .get_mut(&id)
        .filter(|record| !record.closing)
        .map(|record| {
            record.closing = state == State::Closed;
            let unblocked = if record.closing {
                drop(record.worklet_render.take());
                std::mem::take(&mut record.transition_waits_for_render)
            } else {
                false
            };
            record.transitions.push_back(Transition {
                state,
                resolver: Some(saved_resolver),
            });
            !std::mem::replace(&mut record.task_pending, true) || unblocked
        });
    match needs_task {
        Some(true) => schedule(scope, context, &store, id, TaskPhase::Transition),
        Some(false) => {}
        None => reject_transition(scope, resolver, "The audio context is closed."),
    }
}

fn reject_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    message: &str,
) {
    let exception = new_most_derived_dom_exception_value(scope, message, "InvalidStateError");
    let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
}

enum TaskPhase {
    Transition,
    StateChange,
}

pub(crate) struct AudioContextTask {
    identity: WindowExecutionContextIdentity,
    context: v8::Global<v8::Object>,
    phase: TaskPhase,
}

impl AudioContextTask {
    pub(crate) fn identity(&self) -> WindowExecutionContextIdentity {
        self.identity
    }

    pub(crate) fn dispatch(self, scope: &mut v8::PinScope<'_, '_>) -> bool {
        let context = v8::Local::new(scope, &self.context);
        let Some((store, id)) = context_record(scope, context) else {
            return false;
        };
        let Some(realm) = active_audio_context_realm(scope, context) else {
            retire_context(scope, context, &store, id);
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, realm);
        if matches!(self.phase, TaskPhase::StateChange) {
            dispatch_audio_context_statechange(scope, context);
        } else {
            let transition = store.borrow_mut().contexts.get_mut(&id).and_then(|record| {
                if record.worklet_render.is_some()
                    && record
                        .transitions
                        .front()
                        .is_some_and(|transition| transition.state == State::Suspended)
                {
                    // Finish the in-flight samples before freezing the context clock.
                    record.transition_waits_for_render = true;
                    return None;
                }
                let transition = record.transitions.pop_front()?;
                let changed =
                    std::mem::replace(&mut record.state, transition.state) != transition.state;
                // A queued suspend prevents the next quantum, even when a
                // running notification or redundant resume precedes it.
                let run_clock = changed && record.can_render();
                Some((transition, changed, run_clock))
            });
            let Some((transition, changed, run_clock)) = transition else {
                return false;
            };
            if changed {
                set_audio_context_state(scope, context, transition.state.name());
                // Anchor an already connected graph at the suspended frame. For
                // short quanta, setting up the render task can take several blocks.
                if run_clock {
                    wake_render(scope, context);
                }
                set_realtime_audio_clock_running(scope, context, run_clock);
                match transition.state {
                    State::Running => {}
                    State::Suspended => {
                        if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
                            record.playing = None;
                        }
                    }
                    State::Closed => {
                        stop_render(scope, context, &store, id);
                        graph::close_realtime_graph(scope, context);
                        release_audio_worklets(scope, context);
                    }
                }
            }
            if let Some(resolver) = transition.resolver {
                let resolver = v8::Local::new(scope, &resolver);
                let _ = moli_v8_util::js::pending::resolve(
                    scope,
                    resolver,
                    v8::undefined(scope).into(),
                );
            }
            if changed {
                // Promise reactions observe the committed state before its event.
                // The next transition waits until this event has been delivered.
                schedule(scope, context, &store, id, TaskPhase::StateChange);
                return true;
            }
        }
        let more = store
            .borrow_mut()
            .contexts
            .get_mut(&id)
            .is_some_and(|record| {
                record.task_pending = !record.transitions.is_empty();
                record.task_pending
            });
        if more {
            schedule(scope, context, &store, id, TaskPhase::Transition);
        }
        true
    }
}

pub(super) fn wake_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let Some((store, id)) = context_record(scope, context) else {
        return;
    };
    let Some(realm) = active_audio_context_realm(scope, context) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if !store
        .borrow()
        .contexts
        .get(&id)
        .is_some_and(RealtimeContext::can_render)
    {
        return;
    }
    if !graph::needs_realtime_render(scope, context) {
        stop_render(scope, context, &store, id);
        return;
    }
    let target = realtime_clock_frame(scope, context);
    let rate = audio_context_sample_rate(scope, context);
    let quantum = context::render_quantum(scope, context);
    let playing =
        graph::has_rendering_sources(scope, context).then(|| v8::Global::new(scope, context));
    let (frame, needs_task) = {
        let mut store = store.borrow_mut();
        let Some(record) = store.contexts.get_mut(&id) else {
            return;
        };
        // A scheduled source can finish even if author code drops its reference.
        record.playing = playing;
        let frame = record
            .render
            .get_or_insert_with(|| AudioRenderSession::realtime(target, quantum, rate))
            .frame();
        (
            frame,
            !std::mem::replace(&mut record.render_task_pending, true),
        )
    };
    set_realtime_rendered_frame(scope, context, Some(frame));
    if !needs_task {
        return;
    }
    let frames_until_batch = frame
        .saturating_add(batch_frames(RENDER_BATCH, quantum))
        .saturating_sub(target);
    let delay = (frames_until_batch as f64 * 1000.0 / rate).ceil() as u64;
    let key = v8::BigInt::new_from_u64(scope, id);
    let queued = v8::Function::builder(render_tick)
        .data(key.into())
        .build(scope)
        .zip(context_host_ptr_from_context_slot(realm))
        .is_some_and(|(task, host)| {
            unsafe { &mut *host }
                .queue_internal_task_after(scope, task, delay)
                .is_some()
        });
    if !queued {
        if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
            record.render_task_pending = false;
        }
        stop_render(scope, context, &store, id);
    }
}

fn render_tick<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let key = v8::Local::<v8::BigInt>::try_from(args.data()).expect("Audio render task ID");
    let id = key.u64_value().0;
    let Some(store) = scope.get_current_context().get_slot::<ContextStore>() else {
        return;
    };
    let (context, mut session, mut cache) = {
        let mut store = store.borrow_mut();
        let Some(record) = store.contexts.get_mut(&id) else {
            return;
        };
        record.render_task_pending = false;
        if !record.can_render() {
            return;
        }
        let (Some(context), Some(session)) = (record.wrapper.to_local(scope), record.render.take())
        else {
            return;
        };
        (context, session, std::mem::take(&mut record.render_cache))
    };
    if active_audio_context_realm(scope, context).is_none() {
        stop_render(scope, context, &store, id);
        return;
    }
    if !graph::needs_realtime_render(scope, context) {
        stop_render(scope, context, &store, id);
        return;
    }
    let target = realtime_clock_frame(scope, context);
    let budget = if graph::has_registered_worklets(scope, context) {
        RENDER_BATCH
    } else {
        MAX_CATCH_UP
    };
    let limit = batch_frames(budget, context::render_quantum(scope, context));
    let end = target.min(session.frame().saturating_add(limit));
    if end > session.frame() {
        let Ok((graph, targets)) = cache.snapshot(scope, context, &mut session, end) else {
            stop_render(scope, context, &store, id);
            return;
        };
        if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
            record.render_cache = cache;
        }
        if graph.has_worklets() {
            match worklet_render::queue(
                scope,
                context,
                session,
                graph,
                targets,
                WorkletRenderMode::Realtime,
            ) {
                Ok(pending) => {
                    if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
                        record.worklet_render = Some(pending);
                    }
                }
                Err(_) => stop_render(scope, context, &store, id),
            }
            return;
        }
        let Ok(rendered) = graph.render(&mut session, None) else {
            tracing::debug!("Realtime audio exceeded the native render budget");
            stop_render(scope, context, &store, id);
            return;
        };
        let rendered =
            graph::publish_rendered_graph(rendered, scope, context, &mut session, &targets);
        finish_render(scope, context, &store, id, session, rendered);
    } else if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
        record.render = Some(session);
        record.render_cache = cache;
    }
    wake_render(scope, context);
}

pub(super) fn complete_worklet_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    result: Result<WorkletRenderCompletion, RenderError>,
    targets: AudioRenderTargets<v8::Local<'s, v8::Object>>,
) -> bool {
    let Some((store, id)) = context_record(scope, context) else {
        return false;
    };
    let (pending, transition_waiting) = {
        let mut store = store.borrow_mut();
        let Some(record) = store.contexts.get_mut(&id) else {
            return false;
        };
        let Some(pending) = record.worklet_render.take() else {
            return false;
        };
        (
            pending,
            std::mem::take(&mut record.transition_waits_for_render),
        )
    };
    drop(pending);
    let completed = if let Ok(WorkletRenderCompletion {
        mut session,
        graph: rendered,
        errors,
    }) = result
    {
        let rendered =
            graph::publish_rendered_graph(rendered, scope, context, &mut session, &targets);
        finish_render(scope, context, &store, id, session, rendered);
        worklet_render::report_errors(scope, context, &targets.nodes, errors);
        true
    } else {
        tracing::debug!("Realtime Worklet exceeded the native render budget");
        stop_render(scope, context, &store, id);
        false
    };
    if transition_waiting {
        schedule(scope, context, &store, id, TaskPhase::Transition);
    } else if completed {
        wake_render(scope, context);
    }
    true
}

fn finish_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    store: &ContextStore,
    id: u64,
    mut session: AudioRenderSession,
    rendered: AudioRender<'s>,
) {
    set_realtime_rendered_frame(scope, context, Some(session.frame()));
    graph::publish_observations(scope, rendered.observations);
    for source in rendered.ended_sources {
        queue_audio_source_ended(scope, source);
    }
    if !script_processor::dispatch_events(scope, context, &mut session, rendered.script_events) {
        return;
    }
    if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
        record.render = Some(session);
    }
}

fn stop_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    store: &ContextStore,
    id: u64,
) {
    if let Some(record) = store.borrow_mut().contexts.get_mut(&id) {
        record.render = None;
        record.render_cache = RealtimeAudioRenderCache::default();
        record.worklet_render = None;
        record.playing = None;
    }
    set_realtime_rendered_frame(scope, context, None);
}

fn schedule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    store: &ContextStore,
    id: u64,
    phase: TaskPhase,
) {
    let queued = context.get_creation_context(scope).is_some_and(|realm| {
        let Some(host_ptr) = context_host_ptr_from_context_slot(realm) else {
            return false;
        };
        let host = unsafe { &mut *host_ptr };
        let Some(identity) = host
            .window_execution_context_identity_for_v8_context(scope, realm)
            .filter(|identity| host.window_execution_context_identity_is_current(*identity))
        else {
            return false;
        };
        host.queue_audio_context_task(AudioContextTask {
            identity,
            context: v8::Global::new(scope, context),
            phase,
        })
    });
    if !queued {
        retire_context(scope, context, store, id);
    }
}

fn retire_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    store: &ContextStore,
    id: u64,
) {
    let record = store.borrow_mut().contexts.remove(&id);
    if let Some(record) = record {
        retire(scope, Some(context), record);
    }
}

fn retire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: Option<v8::Local<'s, v8::Object>>,
    mut record: RealtimeContext,
) {
    drop(record.worklet_render.take());
    if let Some(context) = context {
        set_realtime_audio_clock_running(scope, context, false);
        set_realtime_rendered_frame(scope, context, None);
        graph::close_realtime_graph(scope, context);
        set_audio_context_state(scope, context, "closed");
    }
    for resolver in record
        .transitions
        .into_iter()
        .filter_map(|transition| transition.resolver)
    {
        let resolver = v8::Local::new(scope, &resolver);
        let Some(realm) = resolver.get_creation_context(scope) else {
            continue;
        };
        let scope = &mut v8::ContextScope::new(scope, realm);
        reject_transition(scope, resolver, INACTIVE_DOCUMENT);
    }
}

pub(super) fn retire_contexts_in_current_realm(scope: &mut v8::PinScope<'_, '_>) {
    let Some(store) = scope.get_current_context().remove_slot::<ContextStore>() else {
        return;
    };
    let contexts = std::mem::take(&mut store.borrow_mut().contexts);
    for record in contexts.into_values() {
        let context = record.wrapper.to_local(scope);
        retire(scope, context, record);
    }
}
