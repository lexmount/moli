//! Shared owner-local Web API state and its Context entry point.
//!
//! A Context locates its owner through a weak binding. Window Realm tokens and
//! Worker run state remain the authoritative execution identities; retaining a
//! Context must not independently root its host or its callback graph.

mod callback_registry;
mod inspector_values;

pub(crate) use callback_registry::{
    CallbackRegistrationId, CallbackRegistrationKind, CallbackResidence,
    RealtimeResizeObserverSampling,
};

pub(crate) use callback_registry::CallbackRegistry;
pub(crate) use inspector_values::opaque_platform_object;

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    native_bridge::PageScriptHost,
    text_codec::TextCodecStore,
    util::{ContextHostLifecycle, page_context_is_disconnected},
    v8_finalizer::V8FinalizerRegistry,
    worker::WorkerGlobalState,
};

#[derive(Default)]
pub(crate) struct CommonRuntimeState {
    pub(crate) finalizers: RefCell<V8FinalizerRegistry>,
    pub(crate) text_codecs: Rc<TextCodecStore>,
    pub(crate) animation_clock: crate::animation_clock::AnimationClock,
    pub(crate) animations: crate::animation_bindings::AnimationBindings,
    pub(crate) callbacks: CallbackRegistry,
}

impl CommonRuntimeState {
    /// Resolve native components without borrowing the Window or Worker
    /// host. Retained backing state and callback execution permission remain
    /// separate: asynchronous callbacks must still revalidate their identities.
    pub(crate) fn from_scope(scope: &mut v8::PinScope<'_, '_>) -> Option<Rc<Self>> {
        Self::from_context(scope.get_current_context())
    }

    /// Native components for an explicit target Realm. Borrowed methods must
    /// resolve the receiver's owner rather than the method's current Context.
    pub(crate) fn from_context(context: v8::Local<'_, v8::Context>) -> Option<Rc<Self>> {
        let binding = CommonRuntimeBinding::installed(context)?;
        let (runtime, _) = binding.resolve_owner(context)?;
        Some(runtime)
    }

    pub(crate) fn clear_for_context_teardown(&self) {
        self.callbacks.clear_for_context_teardown();
        self.text_codecs.clear_for_context_teardown();
        // Cleanup may reenter native components. Drop the component borrow
        // before executing any cleanup, just as registration releases owner
        // borrows before allocating a V8 weak handle.
        let mut finalizers = std::mem::take(&mut *self.finalizers.borrow_mut());
        finalizers.clear_for_context_teardown();
    }

    #[cfg(test)]
    pub(crate) fn finalizer_count(&self) -> usize {
        self.finalizers.borrow().len()
    }
}

/// One signal per Page. A retained Context can observe a forced close without
/// keeping the Page's executor, target or Document alive.
#[derive(Debug, Default)]
pub(crate) struct PageExecutionStop(Cell<bool>);

impl PageExecutionStop {
    pub(crate) fn install(self: &Rc<Self>, context: v8::Local<'_, v8::Context>) {
        if let Some(current) = context.get_slot::<Self>() {
            assert!(
                Rc::ptr_eq(&current, self),
                "a Context must keep its Page stop signal"
            );
            return;
        }
        // The inspector can register before or after the Window. Keep the
        // slot for inspector-only contexts and for later Window installation.
        context.set_slot(Rc::clone(self));
        if let Some(binding) = CommonRuntimeBinding::installed(context)
            && let RuntimeOwner::Window { stop, .. } = &binding.owner
        {
            stop.set(Rc::clone(self))
                .expect("a Window can only acquire its Page stop signal once");
        }
    }

    pub(crate) fn request(&self) {
        self.0.set(true);
    }

    pub(crate) fn active(&self) -> bool {
        self.0.get()
    }
}

pub(crate) struct CommonRuntimeBinding {
    common: Weak<CommonRuntimeState>,
    owner: RuntimeOwner,
}

// Only the Context holds this registration. Callbacks can retain the inner
// binding after teardown, but that must not keep the registration alive.
struct InstalledBinding(Rc<CommonRuntimeBinding>);

enum RuntimeOwner {
    Window {
        host_ptr: *mut PageScriptHost,
        lifecycle: Weak<Cell<ContextHostLifecycle>>,
        stop: OnceCell<Rc<PageExecutionStop>>,
    },
    Worker {
        state: Weak<RefCell<WorkerGlobalState>>,
        termination_requested: Arc<AtomicBool>,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum RuntimeExecutionContext {
    Window(*mut PageScriptHost),
    Worker,
}

impl CommonRuntimeBinding {
    pub(crate) fn install_window(
        context: v8::Local<'_, v8::Context>,
        common: &Rc<CommonRuntimeState>,
        host_ptr: *mut PageScriptHost,
        lifecycle: &Rc<Cell<ContextHostLifecycle>>,
    ) {
        if let Some(existing) = Self::installed(context) {
            let same_window = matches!(
                &existing.owner,
                RuntimeOwner::Window { host_ptr: ptr, lifecycle: current, .. }
                    if *ptr == host_ptr && Weak::ptr_eq(current, &Rc::downgrade(lifecycle))
            );
            assert!(
                same_window && Weak::ptr_eq(&existing.common, &Rc::downgrade(common)),
                "a Context's common runtime owner must not be rebound"
            );
            return;
        }
        TextCodecStore::install(context, &common.text_codecs);
        let previous = Self {
            common: Rc::downgrade(common),
            owner: RuntimeOwner::Window {
                host_ptr,
                lifecycle: Rc::downgrade(lifecycle),
                stop: context.get_slot().map(OnceCell::from).unwrap_or_default(),
            },
        }
        .install(context);
        debug_assert!(previous.is_none());
    }

    pub(crate) fn install_worker(
        context: v8::Local<'_, v8::Context>,
        state: &Rc<RefCell<WorkerGlobalState>>,
    ) {
        let (common, termination_requested) = {
            let state = state.borrow();
            (
                Rc::clone(&state.common),
                Arc::clone(&state.termination_requested),
            )
        };
        TextCodecStore::install(context, &common.text_codecs);
        let previous = Self {
            common: Rc::downgrade(&common),
            owner: RuntimeOwner::Worker {
                state: Rc::downgrade(state),
                termination_requested,
            },
        }
        .install(context);
        assert!(
            previous.is_none(),
            "a Worker Context must have one common runtime binding"
        );
    }

    /// Resolve the current Context and its owner once for immediate native
    /// dispatch. This result is not permission to invoke a later callback:
    /// invocation must revalidate the binding through `callback_execution_context`.
    pub(crate) fn from_scope(
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<(Rc<Self>, RuntimeExecutionContext)> {
        let context = scope.get_current_context();
        let binding = Self::installed(context)?;
        let (_, owner) = binding.resolve_owner(context)?;
        Some((binding, owner))
    }

    pub(crate) fn runtime(&self) -> Option<Rc<CommonRuntimeState>> {
        self.common.upgrade()
    }

    fn resolve_owner(
        &self,
        context: v8::Local<'_, v8::Context>,
    ) -> Option<(Rc<CommonRuntimeState>, RuntimeExecutionContext)> {
        Some((self.runtime()?, self.live_owner(context)?))
    }

    fn live_owner(&self, context: v8::Local<'_, v8::Context>) -> Option<RuntimeExecutionContext> {
        match &self.owner {
            RuntimeOwner::Window {
                host_ptr,
                lifecycle,
                ..
            } => {
                // The binding and pointer slot share the same live lifecycle.
                // Only detached hosts need the per-Context distinction between
                // a retained Document realm and a non-owning facade.
                match lifecycle.upgrade()?.get() {
                    ContextHostLifecycle::Active => {}
                    ContextHostLifecycle::Detached if !page_context_is_disconnected(context) => {}
                    ContextHostLifecycle::Detached | ContextHostLifecycle::Destroyed => {
                        return None;
                    }
                }
                Some(RuntimeExecutionContext::Window(*host_ptr))
            }
            // No state is borrowed or retained for a liveness check. A
            // caller that needs the Worker still upgrades its own reference.
            RuntimeOwner::Worker { state, .. } => {
                (state.strong_count() != 0).then_some(RuntimeExecutionContext::Worker)
            }
        }
    }

    pub(crate) fn execution_context(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<RuntimeExecutionContext> {
        let context = scope.get_current_context();
        let installed = context.get_slot::<InstalledBinding>()?;
        if !std::ptr::eq(self, installed.0.as_ref()) || self.common.strong_count() == 0 {
            return None;
        }
        self.live_owner(context)
    }

    /// Recheck the exact Context and owner immediately before author code.
    /// A graceful close may finish the current task. Once the owner forces
    /// termination, a native catch must not admit another author callback.
    pub(crate) fn callback_execution_context(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<RuntimeExecutionContext> {
        let owner = self.execution_context(scope)?;
        (!self.should_stop()).then_some(owner)
    }

    fn should_stop(&self) -> bool {
        match &self.owner {
            RuntimeOwner::Window { stop, .. } => stop.get().is_some_and(|stop| stop.active()),
            RuntimeOwner::Worker {
                termination_requested,
                ..
            } => termination_requested.load(Ordering::Acquire),
        }
    }

    #[inline]
    pub(crate) fn installed(context: v8::Local<'_, v8::Context>) -> Option<Rc<Self>> {
        Some(Rc::clone(&context.get_slot::<InstalledBinding>()?.0))
    }

    fn install(self, context: v8::Local<'_, v8::Context>) -> Option<Rc<InstalledBinding>> {
        let registration = Rc::new(InstalledBinding(Rc::new(self)));
        // A Context is bound once. Reuse its registration but always
        // read the current stop state and owner lifetime.
        let owner = Rc::downgrade(&registration);
        moli_v8_util::js::install_termination_check_with_context(context, move |_, context| {
            owner.upgrade().is_none_or(|installed| {
                let binding = &installed.0;
                binding.should_stop()
                    || binding.common.strong_count() == 0
                    || binding.live_owner(context).is_none()
            })
        });
        context.set_slot(registration)
    }

    pub(crate) fn window_host_ptr(&self) -> Option<*mut PageScriptHost> {
        self.runtime()?;
        let RuntimeOwner::Window {
            host_ptr,
            lifecycle,
            ..
        } = &self.owner
        else {
            return None;
        };
        (lifecycle.upgrade()?.get() != ContextHostLifecycle::Destroyed).then_some(*host_ptr)
    }

    pub(crate) fn worker_state(&self) -> Option<Rc<RefCell<WorkerGlobalState>>> {
        self.runtime()?;
        let RuntimeOwner::Worker { state, .. } = &self.owner else {
            return None;
        };
        state.upgrade()
    }

    pub(crate) fn worker_can_deliver_task(&self) -> bool {
        self.runtime().is_some()
            && match &self.owner {
                RuntimeOwner::Worker { state, .. } => state
                    .upgrade()
                    .is_some_and(|state| state.borrow().callback_task_delivery_allowed()),
                RuntimeOwner::Window { .. } => false,
            }
    }
}

#[cfg(test)]
mod benchmarks;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_bindings_share_components_without_rooting_or_confusing_owners() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let first = v8::Context::new(scope, Default::default());
        let second = v8::Context::new(scope, Default::default());
        let other = v8::Context::new(scope, Default::default());
        let common = Rc::new(CommonRuntimeState::default());
        let other_common = Rc::new(CommonRuntimeState::default());
        let lifecycle = Rc::new(Cell::new(ContextHostLifecycle::Active));
        let other_lifecycle = Rc::new(Cell::new(ContextHostLifecycle::Active));
        // This test exercises component ownership and Context identity only.
        // The opaque host address is never dereferenced by a host API.
        let host = std::ptr::NonNull::<PageScriptHost>::dangling().as_ptr();
        CommonRuntimeBinding::install_window(first, &common, host, &lifecycle);
        CommonRuntimeBinding::install_window(second, &common, host, &lifecycle);
        CommonRuntimeBinding::install_window(other, &other_common, host, &other_lifecycle);
        let first_binding = {
            let scope = &mut v8::ContextScope::new(scope, first);
            let (binding, owner) = CommonRuntimeBinding::from_scope(scope).unwrap();
            assert!(matches!(owner, RuntimeExecutionContext::Window(ptr) if ptr == host));
            assert!(Rc::ptr_eq(&binding.runtime().unwrap(), &common));
            assert!(Rc::ptr_eq(
                &CommonRuntimeState::from_scope(scope).unwrap(),
                &common
            ));
            assert!(binding.callback_execution_context(scope).is_some());
            assert!(!moli_v8_util::js::is_stopping(scope));
            binding
        };
        {
            let scope = &mut v8::ContextScope::new(scope, second);
            let (binding, _) = CommonRuntimeBinding::from_scope(scope).unwrap();
            assert!(Rc::ptr_eq(&binding.runtime().unwrap(), &common));
            assert!(!Rc::ptr_eq(&binding, &first_binding));
            assert!(first_binding.execution_context(scope).is_none());
            assert!(first_binding.callback_execution_context(scope).is_none());
            assert!(!moli_v8_util::js::is_stopping(scope));
            // Retaining a callback's binding cannot authorize a detached Context.
            drop(second.remove_slot::<InstalledBinding>());
            assert!(binding.runtime().is_some());
            assert!(binding.callback_execution_context(scope).is_none());
            assert!(moli_v8_util::js::is_stopping(scope));
        }
        {
            let scope = &mut v8::ContextScope::new(scope, other);
            let (binding, _) = CommonRuntimeBinding::from_scope(scope).unwrap();
            assert!(!Rc::ptr_eq(&binding.runtime().unwrap(), &common));
            assert!(Rc::ptr_eq(
                &CommonRuntimeState::from_context(first).unwrap(),
                &common
            ));
            other_lifecycle.set(ContextHostLifecycle::Destroyed);
            assert!(CommonRuntimeBinding::from_scope(scope).is_none());
            assert!(CommonRuntimeState::from_scope(scope).is_none());
            assert!(CommonRuntimeState::from_context(other).is_none());
            // A previously resolved owner is not a cached execution permit.
            assert!(binding.callback_execution_context(scope).is_none());
            assert!(moli_v8_util::js::is_stopping(scope));
        }
        drop(common);
        let scope = &mut v8::ContextScope::new(scope, first);
        assert!(CommonRuntimeBinding::from_scope(scope).is_none());
        assert!(first_binding.runtime().is_none());
        assert!(first_binding.callback_execution_context(scope).is_none());
        assert!(moli_v8_util::js::is_stopping(scope));
    }

    #[test]
    #[should_panic(expected = "a Context must keep its Page stop signal")]
    fn page_stop_rejects_rebinding_to_another_page() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let original = Rc::new(PageExecutionStop::default());
        original.install(context);
        original.install(context);
        Rc::new(PageExecutionStop::default()).install(context);
    }

    #[test]
    #[should_panic(expected = "a Context's common runtime owner must not be rebound")]
    fn window_binding_rejects_a_different_lifecycle_for_the_same_host() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let common = Rc::new(CommonRuntimeState::default());
        let host = std::ptr::NonNull::<PageScriptHost>::dangling().as_ptr();
        let lifecycle = Rc::new(Cell::new(ContextHostLifecycle::Active));
        CommonRuntimeBinding::install_window(context, &common, host, &lifecycle);
        let replacement = Rc::new(Cell::new(ContextHostLifecycle::Active));
        CommonRuntimeBinding::install_window(context, &common, host, &replacement);
    }

    #[test]
    fn bound_window_host_lookup_uses_native_owner_and_rejects_destroyed_owner() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let common = Rc::new(CommonRuntimeState::default());
        let lifecycle = Rc::new(Cell::new(ContextHostLifecycle::Active));
        // Owner lookup must not dereference this opaque test address.
        let host = std::ptr::NonNull::<PageScriptHost>::dangling().as_ptr();
        CommonRuntimeBinding::install_window(context, &common, host, &lifecycle);
        let scope = &mut v8::ContextScope::new(scope, context);
        let source = v8::String::new(
            scope,
            "Object.defineProperty(globalThis, '__moliNativeBridge', {get() { throw new Error('author bridge getter'); }});",
        )
        .unwrap();
        let script = v8::Script::compile(scope, source, None).unwrap();
        crate::script_execution::execute_compiled_script(scope, script).unwrap();
        assert_eq!(
            crate::util::context_host_ptr_from_global_bridge(scope),
            Some(host)
        );
        assert!(crate::worker::get_worker_state(scope).is_none());
        {
            let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
            let mut scope = try_catch.init();
            let original = v8::String::new(&scope, "pending Window owner exception").unwrap();
            scope.throw_exception(original.into());
            assert_eq!(
                crate::util::context_host_ptr_from_global_bridge(&mut scope),
                Some(host)
            );
            assert!(crate::worker::get_worker_state(&mut scope).is_none());
            assert!(scope.has_caught());
            assert!(scope.exception().unwrap().strict_equals(original.into()));
        }
        lifecycle.set(ContextHostLifecycle::Destroyed);
        assert!(crate::util::context_host_ptr_from_global_bridge(scope).is_none());
    }

    #[test]
    fn unbound_context_cannot_claim_a_window_owner_through_its_global_bridge() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let template = v8::ObjectTemplate::new(scope);
        template.set_internal_field_count(1);
        let bridge = template.new_instance(scope).unwrap();
        // This non-owning carrier must never grant ownership or be dereferenced.
        let host = std::ptr::NonNull::<PageScriptHost>::dangling().as_ptr();
        let external = v8::External::new(scope, host.cast());
        assert!(bridge.set_internal_field(0, external.into()));
        let key = v8::String::new(scope, "__moliNativeBridge").unwrap();
        assert_eq!(
            context.global(scope).set(scope, key.into(), bridge.into()),
            Some(true)
        );
        assert!(crate::util::context_host_ptr_from_global_bridge(scope).is_none());
        assert!(crate::worker::get_worker_state(scope).is_none());

        let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
        let mut scope = try_catch.init();
        let original = v8::String::new(&scope, "pending owner lookup exception").unwrap();
        scope.throw_exception(original.into());
        assert!(crate::worker::get_worker_state(&mut scope).is_none());
        assert!(crate::util::context_host_ptr_from_global_bridge(&mut scope).is_none());
        assert!(scope.has_caught());
        assert!(scope.exception().unwrap().strict_equals(original.into()));
    }

    #[test]
    fn missing_context_binding_rejects_callback_before_reading_its_carrier() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let object = v8::Object::new(scope);
        assert!(CommonRuntimeBinding::from_scope(scope).is_none());
        assert!(
            crate::webidl_callback_execution::PreparedWebIdlCallbackExecution::from_traced(
                scope, object
            )
            .is_none()
        );
    }
}
