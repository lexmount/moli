//! Owner-local registrations for callbacks whose values and pending records
//! live on JavaScript objects. Window and Worker share identity lookup,
//! activation, ordering and cleanup; only execution authorization differs.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use indexmap::IndexMap;
use moli_webidl_callback::{PreparedWebIdlCallbackFunction, WebIdlCallbackFunction};

use super::{CommonRuntimeBinding, RuntimeExecutionContext};
use crate::{
    native_bridge::{
        RuntimeObservableContextToken, WindowExecutionContextIdentity, WindowExecutionContextOwner,
    },
    webidl_callback_execution::PreparedWebIdlCallbackExecution,
};

mod resize;
pub(crate) use resize::RealtimeResizeObserverSampling;

const RESOURCE_INITIATOR_SLOT: &str = "__lmObserverResourceInitiator";

/// IDs are local to one common runtime and never reused. Lookup also checks
/// the exact JS owner, so an ID from another runtime cannot alias a binding.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct CallbackRegistrationId(u32);

impl CallbackRegistrationId {
    pub(crate) const fn as_u32(self) -> u32 {
        self.0
    }

    pub(crate) fn from_number(value: f64) -> Option<Self> {
        if !value.is_finite() || value.fract() != 0.0 || !(1.0..=(u32::MAX as f64)).contains(&value)
        {
            return None;
        }
        Some(Self(value as u32))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum CallbackRegistrationKind {
    ResizeObserver,
    PerformanceObserver,
    ReportingObserver,
}

/// V8-traced callback and conversion-time context anchors, temporarily read
/// from the API object's private slots. The registry retains none of them.
pub(crate) struct CallbackResidence<'s> {
    id: CallbackRegistrationId,
    callback: v8::Local<'s, v8::Object>,
    relevant_global: v8::Local<'s, v8::Object>,
    incumbent_global: v8::Local<'s, v8::Object>,
}

impl<'s> CallbackResidence<'s> {
    pub(crate) fn from_parts(
        id: CallbackRegistrationId,
        callback: v8::Local<'s, v8::Object>,
        relevant_global: v8::Local<'s, v8::Object>,
        incumbent_global: v8::Local<'s, v8::Object>,
    ) -> Self {
        Self {
            id,
            callback,
            relevant_global,
            incumbent_global,
        }
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        CallbackRegistrationId,
        v8::Local<'s, v8::Object>,
        v8::Local<'s, v8::Object>,
        v8::Local<'s, v8::Object>,
    ) {
        (
            self.id,
            self.callback,
            self.relevant_global,
            self.incumbent_global,
        )
    }
}

#[derive(Clone, Copy)]
enum RegistrationIdentity {
    Window {
        observer: Option<WindowExecutionContextIdentity>,
        callback: Option<WindowExecutionContextIdentity>,
    },
    Worker,
}

#[derive(Clone)]
struct CallbackBinding {
    kind: CallbackRegistrationKind,
    observer: Rc<v8::Weak<v8::Object>>,
    // This binding contains only weak owner references, never a V8 Context
    // root. It does not keep a callback-observer cycle alive.
    execution: Rc<CommonRuntimeBinding>,
    identity: RegistrationIdentity,
}

impl CallbackBinding {
    fn window_observer_identity(&self) -> Option<WindowExecutionContextIdentity> {
        match self.identity {
            RegistrationIdentity::Window { observer, .. } => observer,
            RegistrationIdentity::Worker => None,
        }
    }

    /// Native frame demand must authorize the same Window identities without
    /// entering V8 or allocating callback values during scheduling.
    fn is_current_window(&self, host: &crate::native_bridge::PageScriptHost) -> bool {
        let RegistrationIdentity::Window { observer, callback } = self.identity else {
            return false;
        };
        self.kind == CallbackRegistrationKind::ResizeObserver
            && self
                .execution
                .window_host_ptr()
                .is_some_and(|ptr| std::ptr::eq(ptr, host))
            && observer
                .is_some_and(|identity| host.window_execution_context_identity_is_current(identity))
            && callback
                .is_some_and(|identity| host.window_execution_context_identity_is_current(identity))
    }

    fn is_current(&self, scope: &mut v8::PinScope<'_, '_>) -> bool {
        match self.identity {
            RegistrationIdentity::Window { observer, callback } => {
                let Some(host_ptr) = self.execution.window_host_ptr() else {
                    return false;
                };
                // The binding verifies the original host's backing lifetime.
                // No host borrow or registry borrow survives into author JS.
                let host = unsafe { &*host_ptr };
                observer.is_some_and(|identity| {
                    host.window_execution_context_identity_is_current(identity)
                }) && callback.is_some_and(|identity| {
                    host.window_execution_context_identity_is_current(identity)
                })
            }
            RegistrationIdentity::Worker => {
                let context = scope.get_current_context();
                context
                    .get_slot::<CommonRuntimeBinding>()
                    .is_some_and(|binding| Rc::ptr_eq(&binding, &self.execution))
                    && self.execution.worker_can_deliver_task()
                    && !moli_v8_util::js::is_stopping(scope)
            }
        }
    }

    fn is_owned_by(&self, owner: WindowExecutionContextOwner) -> bool {
        self.window_identities()
            .into_iter()
            .flatten()
            .any(|identity| identity.owner() == owner)
    }

    fn belongs_to_context_token(&self, token: RuntimeObservableContextToken) -> bool {
        self.window_identities()
            .into_iter()
            .flatten()
            .any(|identity| identity.realm_token() == token)
    }

    fn window_identities(&self) -> [Option<WindowExecutionContextIdentity>; 2] {
        match self.identity {
            RegistrationIdentity::Window { observer, callback } => [observer, callback],
            RegistrationIdentity::Worker => [None, None],
        }
    }
}

#[derive(Default)]
struct CallbackRegistryState {
    next_id: u32,
    bindings: HashMap<CallbackRegistrationId, CallbackBinding>,
    // Activation order is distinct from construction order. Disconnect
    // removes the root; observing again appends it to the registered set.
    active: IndexMap<CallbackRegistrationId, Rc<v8::Global<v8::Object>>>,
    // ResizeObserver uses construction order even after disconnect/observe.
    // The weak binding keeps its ID. Only live observations need a root.
    active_resize: BTreeMap<CallbackRegistrationId, resize::ActiveResizeObserver>,
    // Legacy/Worker observers allocate no realtime controller or sampling state.
    realtime_resize: Option<Box<resize::RealtimeResizeObservers>>,
}

/// A weak identity table plus roots for registered observers.
/// Callback values remain V8-traced. Native finalizers use a weak reference to
/// this table, avoiding raw host pointers and independent callback GC roots.
#[derive(Default)]
pub(crate) struct CallbackRegistry {
    state: Rc<RefCell<CallbackRegistryState>>,
}

impl CallbackRegistry {
    pub(crate) fn register<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        observer: v8::Local<'s, v8::Object>,
        callback: WebIdlCallbackFunction,
        kind: CallbackRegistrationKind,
    ) -> Option<CallbackResidence<'s>> {
        let context = scope.get_current_context();
        let execution = context.get_slot::<CommonRuntimeBinding>()?;
        let (runtime, owner) = execution.resolve_owner(context)?;
        if !Rc::ptr_eq(&runtime.callbacks.state, &self.state) {
            return None;
        }
        let observer_context = observer.get_creation_context(scope)?;
        let relevant_context = callback.relevant_context(scope);
        let identity = match owner {
            RuntimeExecutionContext::Window(host_ptr) => {
                let host = unsafe { &*host_ptr };
                RegistrationIdentity::Window {
                    observer: host
                        .window_execution_context_identity_for_v8_context(scope, observer_context),
                    callback: host
                        .window_execution_context_identity_for_v8_context(scope, relevant_context),
                }
            }
            RuntimeExecutionContext::Worker => {
                if observer_context != context || relevant_context != context {
                    return None;
                }
                RegistrationIdentity::Worker
            }
        };
        let callback_value = v8::Local::<v8::Object>::try_from(callback.value(scope)).ok()?;
        let relevant_global = relevant_context.global(scope);
        let incumbent_global = callback.incumbent_context(scope).global(scope);
        let initiator = crate::resource_initiator::CallbackInitiator::capture(scope).value(scope);
        crate::util::set_private_value(scope, observer, RESOURCE_INITIATOR_SLOT, initiator);
        // Create weak handles outside the registry borrow: V8 may run native
        // finalizers during allocations, including another binding's cleanup.
        let observer_weak = Rc::new(v8::Weak::new(scope, observer));
        let id = {
            let mut state = self.state.borrow_mut();
            state.next_id = state
                .next_id
                .checked_add(1)
                .expect("callback registration id space exhausted");
            let id = CallbackRegistrationId(state.next_id);
            let replaced = state.bindings.insert(
                id,
                CallbackBinding {
                    kind,
                    observer: observer_weak,
                    execution,
                    identity,
                },
            );
            assert!(replaced.is_none(), "callback registration ID was reused");
            id
        };
        let state = Rc::downgrade(&self.state);
        crate::v8_finalizer::track_context_owned_v8_finalizer(scope, observer, move || {
            if let Some(state) = state.upgrade() {
                let retired = {
                    let mut state = state.borrow_mut();
                    (
                        state.bindings.remove(&id),
                        state.active.shift_remove(&id),
                        state.active_resize.remove(&id),
                    )
                };
                drop(retired);
            }
        });
        Some(CallbackResidence::from_parts(
            id,
            callback_value,
            relevant_global,
            incumbent_global,
        ))
    }

    fn lookup(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: CallbackRegistrationId,
        observer: v8::Local<'_, v8::Object>,
        kind: CallbackRegistrationKind,
    ) -> Option<CallbackBinding> {
        let binding = self.state.borrow().bindings.get(&id)?.clone();
        if binding.kind != kind || binding.observer.to_local(scope)? != observer {
            return None;
        }
        Some(binding)
    }

    pub(crate) fn is_current(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: CallbackRegistrationId,
        observer: v8::Local<'_, v8::Object>,
        kind: CallbackRegistrationKind,
    ) -> bool {
        self.lookup(scope, id, observer, kind)
            .is_some_and(|binding| binding.is_current(scope))
    }

    pub(crate) fn prepare<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        observer: v8::Local<'s, v8::Object>,
        kind: CallbackRegistrationKind,
        residence: CallbackResidence<'s>,
    ) -> Option<PreparedWebIdlCallbackExecution> {
        let binding = self.lookup(scope, residence.id, observer, kind)?;
        if !binding.is_current(scope) {
            return None;
        }
        let value = crate::util::get_private_value(scope, observer, RESOURCE_INITIATOR_SLOT)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let initiator = crate::resource_initiator::CallbackInitiator::from_value(scope, value);
        let relevant = residence.relevant_global.get_creation_context(scope)?;
        let incumbent = residence.incumbent_global.get_creation_context(scope)?;
        let callback = PreparedWebIdlCallbackFunction::try_new(
            scope,
            residence.callback,
            relevant,
            incumbent,
        )?;
        match binding.identity {
            RegistrationIdentity::Window {
                observer,
                callback: callback_identity,
            } => PreparedWebIdlCallbackExecution::window(
                scope,
                callback,
                binding.execution.window_host_ptr()?,
                Some(observer?),
                callback_identity?,
            ),
            RegistrationIdentity::Worker => {
                let context = observer.get_creation_context(scope)?;
                PreparedWebIdlCallbackExecution::worker(scope, callback, context)
            }
        }
        .map(|execution| execution.with_resource_initiator(initiator))
    }

    pub(crate) fn activate_observer(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: CallbackRegistrationId,
        observer: v8::Local<'_, v8::Object>,
        kind: CallbackRegistrationKind,
    ) -> bool {
        if !self.is_current(scope, id, observer, kind) {
            return false;
        }
        let root = Rc::new(v8::Global::new(scope, observer));
        {
            let mut state = self.state.borrow_mut();
            // A native cleanup during V8 allocation may have retired the
            // registration. Never leave an active root without its binding.
            if !state.bindings.contains_key(&id) {
                return false;
            }
            state.active.entry(id).or_insert_with(|| Rc::clone(&root));
        }
        true
    }

    pub(crate) fn deactivate_observer(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: CallbackRegistrationId,
        observer: v8::Local<'_, v8::Object>,
        kind: CallbackRegistrationKind,
    ) {
        if self.lookup(scope, id, observer, kind).is_some() {
            let retired = self.state.borrow_mut().active.shift_remove(&id);
            drop(retired);
        }
    }

    pub(crate) fn active_observers<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        timeline_context: v8::Local<'s, v8::Context>,
        kind: CallbackRegistrationKind,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        let roots: Vec<_> = {
            let state = self.state.borrow();
            state
                .active
                .iter()
                .filter(|(id, _)| {
                    state
                        .bindings
                        .get(id)
                        .is_some_and(|binding| binding.kind == kind)
                })
                .map(|(_, root)| Rc::clone(root))
                .collect()
        };
        roots
            .iter()
            .map(|root| v8::Local::new(scope, root.as_ref()))
            .filter(|observer| observer.get_creation_context(scope) == Some(timeline_context))
            .collect()
    }

    pub(crate) fn retire_execution_context_owner(
        &self,
        owner: WindowExecutionContextOwner,
    ) -> usize {
        self.retire_realtime_resize_observer_controller(owner);
        self.retire_bindings(|binding| binding.is_owned_by(owner))
    }

    pub(crate) fn retire_context_token(&self, token: RuntimeObservableContextToken) -> usize {
        self.retire_bindings(|binding| binding.belongs_to_context_token(token))
    }

    fn retire_bindings(&self, mut retire: impl FnMut(&CallbackBinding) -> bool) -> usize {
        let retired = {
            let mut state = self.state.borrow_mut();
            let ids: Vec<_> = state
                .bindings
                .iter()
                .filter_map(|(id, binding)| retire(binding).then_some(*id))
                .collect();
            ids.into_iter()
                .map(|id| {
                    (
                        state.bindings.remove(&id),
                        state.active.shift_remove(&id),
                        state.active_resize.remove(&id),
                    )
                })
                .collect::<Vec<_>>()
        };
        retired.len()
    }

    pub(super) fn clear_for_context_teardown(&self) {
        let retired = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::take(&mut state.bindings),
                std::mem::take(&mut state.active),
                std::mem::take(&mut state.active_resize),
                state.realtime_resize.take(),
            )
        };
        drop(retired);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.state.borrow().bindings.len()
    }
}
