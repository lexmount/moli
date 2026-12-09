use super::*;
use crate::native_bridge::WindowExecutionContextIdentity;
use crate::util::context_host_ptr_from_context_slot;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

const CONTEXT_ID: &str = "__moliRealtimeAudioContextId";
const INACTIVE_DOCUMENT: &str = "The audio context document is no longer active.";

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
            record.transitions.push_back(Transition {
                state,
                resolver: Some(saved_resolver),
            });
            !std::mem::replace(&mut record.task_pending, true)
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
                let transition = record.transitions.pop_front()?;
                let changed =
                    std::mem::replace(&mut record.state, transition.state) != transition.state;
                Some((transition, changed))
            });
            let Some((transition, changed)) = transition else {
                return false;
            };
            if changed {
                set_realtime_audio_clock_running(
                    scope,
                    context,
                    transition.state == State::Running,
                );
                set_audio_context_state(scope, context, transition.state.name());
                if transition.state == State::Closed {
                    release_audio_worklets(scope, context);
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
    record: RealtimeContext,
) {
    if let Some(context) = context {
        set_realtime_audio_clock_running(scope, context, false);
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
