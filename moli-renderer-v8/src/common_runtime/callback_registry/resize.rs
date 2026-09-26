use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget,
};

mod sampling;
pub(crate) use sampling::RealtimeResizeObserverSampling;

#[derive(Default)]
pub(super) struct RealtimeResizeObservers {
    // Controller lifetime belongs to LocalWindow, not a V8 wrapper or Realm.
    // Empty controllers still participate in depth progression after all of
    // their weak observer wrappers have been collected.
    controllers: HashMap<WindowExecutionContextOwner, OwnerDispatchScope>,
    // Only one broadcast batch is active. The guard releases all source IDs
    // on completion or failure; this is not another observation registry.
    sampling: Rc<RefCell<Option<HashMap<DomHandle, bool>>>>,
}

pub(super) struct ActiveResizeObserver {
    observer: Rc<v8::Global<v8::Object>>,
    target: WindowDocumentTaskTarget,
    requested: bool,
}

impl CallbackRegistry {
    pub(crate) fn activate_resize_observer<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        host: &PageScriptHost,
        id: CallbackRegistrationId,
        observer: v8::Local<'s, v8::Object>,
    ) -> Option<WindowExecutionContextIdentity> {
        let identity = self
            .lookup(
                scope,
                id,
                observer,
                CallbackRegistrationKind::ResizeObserver,
            )
            .filter(|binding| binding.is_current_window(host))
            .and_then(|binding| binding.window_observer_identity())?;
        let target =
            host.current_window_document_task_target_for_dispatch_scope(identity.dispatch_scope())?;
        let requested = host.layout_policy().is_realtime();
        if let Some(entry) = self.state.borrow_mut().active_resize.get_mut(&id) {
            if entry.target != target {
                return None;
            }
            entry.requested = requested;
            return Some(identity);
        }
        // Creating the root can run weak finalizers. Recheck the binding
        // after the allocation, outside any borrow of the registry.
        let root = Rc::new(v8::Global::new(scope, observer));
        let mut state = self.state.borrow_mut();
        if !state.bindings.contains_key(&id) {
            return None;
        }
        state.active_resize.insert(
            id,
            ActiveResizeObserver {
                observer: root,
                target,
                requested,
            },
        );
        Some(identity)
    }

    pub(crate) fn deactivate_resize_observer(&self, id: CallbackRegistrationId) {
        let retired = self.state.borrow_mut().active_resize.remove(&id);
        drop(retired);
    }

    pub(crate) fn active_resize_observers<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: Option<WindowExecutionContextOwner>,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        let registrations: Vec<_> = {
            let state = self.state.borrow();
            state
                .active_resize
                .iter()
                .filter_map(|(id, root)| {
                    Some((Rc::clone(&root.observer), state.bindings.get(id)?.clone()))
                })
                .collect()
        };
        registrations
            .into_iter()
            .filter_map(|(root, binding)| {
                let identity = binding.window_identities()[0]?;
                if owner.is_some_and(|owner| owner != identity.owner())
                    || !binding.is_current(scope)
                {
                    return None;
                }
                Some(v8::Local::new(scope, root.as_ref()))
            })
            .collect()
    }

    pub(crate) fn resize_observer_identities(&self) -> Vec<WindowExecutionContextIdentity> {
        let bindings: Vec<_> = {
            let state = self.state.borrow();
            state
                .active_resize
                .keys()
                .filter_map(|id| state.bindings.get(id).cloned())
                .collect()
        };
        let mut identities = Vec::new();
        for binding in bindings {
            let Some(host_ptr) = binding.execution.window_host_ptr() else {
                continue;
            };
            let [Some(observer), Some(callback)] = binding.window_identities() else {
                continue;
            };
            let host = unsafe { &*host_ptr };
            if host.window_execution_context_identity_is_current(observer)
                && host.window_execution_context_identity_is_current(callback)
                && !identities.contains(&observer)
            {
                identities.push(observer);
            }
        }
        identities
    }

    pub(crate) fn register_realtime_resize_observer(
        &self,
        host: &PageScriptHost,
        id: CallbackRegistrationId,
    ) {
        let mut state = self.state.borrow_mut();
        let Some(identity) = state
            .bindings
            .get(&id)
            .filter(|binding| binding.is_current_window(host))
            .and_then(CallbackBinding::window_observer_identity)
        else {
            return;
        };
        state
            .realtime_resize
            .get_or_insert_with(Default::default)
            .controllers
            .insert(identity.owner(), identity.dispatch_scope());
    }

    pub(crate) fn ensure_realtime_resize_observer_controller(
        &self,
        host: &PageScriptHost,
        target: WindowDocumentTaskTarget,
    ) {
        if !host.rendering_target_is_runnable(target) {
            return;
        }
        let Some(owner) = host.current_window_execution_context_owner(target.dispatch_scope())
        else {
            return;
        };
        self.state
            .borrow_mut()
            .realtime_resize
            .get_or_insert_with(Default::default)
            .controllers
            .insert(owner, target.dispatch_scope());
    }

    pub(crate) fn retire_realtime_resize_observer_controller(
        &self,
        owner: WindowExecutionContextOwner,
    ) {
        if let Some(realtime) = self.state.borrow_mut().realtime_resize.as_mut() {
            realtime.controllers.remove(&owner);
        }
    }

    pub(crate) fn request_realtime_resize_observer_checks(&self) {
        for entry in self.state.borrow_mut().active_resize.values_mut() {
            entry.requested = true;
        }
    }

    pub(crate) fn request_realtime_resize_observer_document(
        &self,
        target: WindowDocumentTaskTarget,
    ) {
        for entry in self.state.borrow_mut().active_resize.values_mut() {
            entry.requested |= entry.target == target;
        }
    }

    pub(crate) fn has_pending_realtime_resize_observers(
        &self,
        host: &PageScriptHost,
        target: Option<WindowDocumentTaskTarget>,
    ) -> bool {
        self.any_realtime_resize_observers(host, |entry| {
            entry.requested && target.is_none_or(|target| entry.target == target)
        })
    }

    pub(crate) fn has_active_realtime_resize_observers(&self, host: &PageScriptHost) -> bool {
        self.any_realtime_resize_observers(host, |_| true)
    }

    fn any_realtime_resize_observers(
        &self,
        host: &PageScriptHost,
        matches: impl Fn(&ActiveResizeObserver) -> bool,
    ) -> bool {
        let state = self.state.borrow();
        state.active_resize.iter().any(|(id, entry)| {
            matches(entry)
                && host.rendering_target_is_runnable(entry.target)
                && state
                    .bindings
                    .get(id)
                    .is_some_and(|binding| binding.is_current_window(host))
        })
    }

    pub(crate) fn take_realtime_resize_observers<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        host: &PageScriptHost,
        target: WindowDocumentTaskTarget,
    ) -> (bool, Vec<v8::Local<'s, v8::Object>>) {
        if !host.rendering_target_is_runnable(target) {
            return (false, Vec::new());
        }
        let (has_controller, observers) = {
            let mut state = self.state.borrow_mut();
            let CallbackRegistryState {
                bindings,
                active_resize,
                realtime_resize,
                ..
            } = &mut *state;
            let realtime = realtime_resize.get_or_insert_with(Default::default);
            let has_controller = host
                .current_window_execution_context_owner(target.dispatch_scope())
                .is_some_and(|owner| {
                    realtime.controllers.get(&owner) == Some(&target.dispatch_scope())
                });
            let observers = active_resize
                .iter_mut()
                .filter_map(|(id, entry)| {
                    if entry.target != target
                        || !bindings
                            .get(id)
                            .is_some_and(|binding| binding.is_current_window(host))
                    {
                        return None;
                    }
                    entry.requested = false;
                    Some(Rc::clone(&entry.observer))
                })
                .collect::<Vec<_>>();
            (has_controller, observers)
        };
        (
            has_controller,
            observers
                .into_iter()
                .map(|observer| v8::Local::new(scope, observer.as_ref()))
                .collect(),
        )
    }

    pub(crate) fn rebind_resize_observer_document(
        &self,
        retired: WindowDocumentOwner,
        current: WindowDocumentOwner,
    ) {
        for entry in self.state.borrow_mut().active_resize.values_mut() {
            if entry.target.owner() == retired {
                entry.target =
                    WindowDocumentTaskTarget::new(current, entry.target.dispatch_scope());
                entry.requested = true;
            }
        }
    }

    pub(crate) fn retire_resize_observer_document(&self, retired: WindowDocumentOwner) {
        self.remove_resize_observers(|_, entry, _| entry.target.owner() == retired);
    }

    pub(crate) fn prune_realtime_resize_observers(&self, host: &PageScriptHost) {
        if let Some(realtime) = self.state.borrow_mut().realtime_resize.as_mut() {
            realtime.controllers.retain(|owner, dispatch_scope| {
                host.window_execution_context_owner_is_current(*owner, *dispatch_scope)
            });
        }
        self.remove_resize_observers(|id, entry, bindings| {
            !host.window_document_owner_is_current_for_dispatch_scope(
                entry.target.owner(),
                entry.target.dispatch_scope(),
            ) || !bindings
                .get(&id)
                .is_some_and(|binding| binding.is_current_window(host))
        });
    }

    fn remove_resize_observers(
        &self,
        mut remove: impl FnMut(
            CallbackRegistrationId,
            &ActiveResizeObserver,
            &HashMap<CallbackRegistrationId, CallbackBinding>,
        ) -> bool,
    ) {
        let retired = {
            let mut state = self.state.borrow_mut();
            let CallbackRegistryState {
                bindings,
                active_resize,
                ..
            } = &mut *state;
            active_resize
                .extract_if(.., |id, entry| remove(*id, entry, bindings))
                .collect::<Vec<_>>()
        };
        drop(retired);
    }
}
