use std::ptr::NonNull;

use crate::{
    dom::native::{DomHost, DomMutationEffects, NativeNodeId},
    native_bridge::{PageScriptHost, RuntimeObservableContextToken, WindowExecutionContextOwner},
};
use moli_webidl_callback::WebIdlCallbackFunction;

mod resize;
pub(crate) use resize::*;
mod realtime_intersection;
pub(crate) use realtime_intersection::*;

use super::{
    IntersectionMutationPlan, IntersectionObserverOptions, MutationObserverOptions,
    ObserverMutationPlan, ObserverStore, build_intersection_entries_array,
    build_mutation_records_array,
    callback::ObserverCallback,
    intersection::{self, IntersectionCheckBatch},
    invoke_intersection_deliveries, invoke_mutation_delivery, node_is_intersection_root,
    node_is_intersection_target,
    schedule::{self, ObserverTask},
    target_is_intersection_observable,
};

pub(crate) struct ObserverStoreAccessToken {
    _private: (),
}

const OBSERVER_STORE_ACCESS: ObserverStoreAccessToken = ObserverStoreAccessToken { _private: () };

/// The only raw `PageScriptHost` reborrow boundary in the observer runtime.
///
/// Each operation returns an owned value (`bool`, handles, options, entries, or
/// a check batch). The higher-ranked closure prevents a host reference from
/// escaping a phase, while `&mut self` prevents nested reborrows through this
/// façade. No closure passed here may call page JavaScript or a V8 callback.
struct ObserverHostAccess {
    host: NonNull<PageScriptHost>,
}

impl ObserverHostAccess {
    fn new(host_ptr: *mut PageScriptHost) -> Self {
        Self {
            host: NonNull::new(host_ptr).expect("observer host pointer must be non-null"),
        }
    }

    fn read<R>(&mut self, read: impl for<'host> FnOnce(&'host PageScriptHost) -> R) -> R {
        // SAFETY: `ObserverHostAccess` stays private to this module. Its
        // higher-ranked closure cannot return a reference tied to the host,
        // and `&mut self` prevents a nested access while this borrow is live.
        unsafe { read(self.host.as_ref()) }
    }

    fn mutate<R>(&mut self, mutate: impl for<'host> FnOnce(&'host mut PageScriptHost) -> R) -> R {
        // SAFETY: see `read`. Every call ends before another access phase or
        // any page/V8 callback is entered.
        unsafe { mutate(self.host.as_mut()) }
    }

    fn store<R>(&mut self, mutate: impl for<'store> FnOnce(&'store mut ObserverStore) -> R) -> R {
        self.mutate(|host| mutate(host.observers_mut(&OBSERVER_STORE_ACCESS)))
    }
}

fn request_task_with_access(
    access: &mut ObserverHostAccess,
    scope: &mut v8::PinScope<'_, '_>,
    task: ObserverTask,
) {
    if !matches!(task, ObserverTask::MutationDelivery)
        && access.read(|host| host.layout_policy().is_realtime())
    {
        access.read(PageScriptHost::request_realtime_rendering_opportunity);
        return;
    }
    let should_enqueue = access.store(|store| store.request_task(task));
    if should_enqueue && !schedule::enqueue(scope, task) {
        access.store(|store| store.cancel_task(task));
    }
}

pub(super) fn init_mutation_observer(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
    callback: WebIdlCallbackFunction,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let callback = access.read(|host| ObserverCallback::new(scope, host, observer, callback));
    access.store(|store| {
        store.init_mutation_observer(scope, observer, callback);
    });
}

pub(super) fn observe_mutation_target(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
    target: NativeNodeId,
    options: MutationObserverOptions,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let observes_children = options.child_list;
    let Some(id) = super::mutation_observer_id_from_object(scope, observer) else {
        return;
    };
    // Re-observing updates the options in place. Only a new target
    // needs a barriered edge, and it always points to the canonical object.
    let owner = access.store(|store| {
        let state = store.mutation_observers.get(&id)?;
        if state.registrations.iter().any(|r| r.target == target) {
            return None;
        }
        state.callback.owner(scope)
    });
    let traced = owner.is_some_and(|owner| {
        access.read(|host| host.trace_mutation_registration(scope, target, owner, id))
    });
    let (enabled, registered) = access.store(|store| {
        let registered = store.observe_mutation_target(scope, id, target, options, traced);
        store.observed_child_list |= registered && observes_children;
        (store.has_active_mutation_observation(), registered)
    });
    access.read(|host| {
        let dom = host.dom_host();
        if registered && observes_children {
            note_child_list_document(dom, target);
        }
        dom.set_mutation_observer_records_enabled(enabled);
    });
}

fn note_child_list_document(dom: &DomHost, target: NativeNodeId) {
    if let Some(document) = dom
        .owner_document_handle(target)
        .and_then(|id| dom.node(id)?.as_document())
    {
        document.note_child_list_observation();
    }
}

/// Cross-document adoption retargets registered descendants, including
/// shadow trees and template contents. Look up their final node document
/// after commit, without retaining any additional node or document roots.
pub(crate) fn sync_observed_documents_after_adoption(host_ptr: *mut PageScriptHost) {
    ObserverHostAccess::new(host_ptr).read(|host| {
        let store = host.observers(&OBSERVER_STORE_ACCESS);
        if !store.observed_child_list {
            return;
        }
        for observer in store.mutation_observers.values() {
            for registration in &observer.registrations {
                if registration.options.child_list {
                    note_child_list_document(host.dom_host(), registration.target);
                    for &root in &registration.transient_roots {
                        note_child_list_document(host.dom_host(), root);
                    }
                }
            }
        }
    });
}

pub(super) fn disconnect_mutation_observer(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let (enabled, unlinks) = access.store(|store| {
        let unlinks = store.disconnect_mutation_observer(scope, observer);
        (store.has_active_mutation_observation(), unlinks)
    });
    access.read(|host| {
        for (node, id) in unlinks {
            host.unlink_mutation_registration(node, id);
        }
        host.dom_host()
            .set_mutation_observer_records_enabled(enabled)
    });
}

pub(super) fn take_mutation_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let records = ObserverHostAccess::new(host_ptr)
        .store(|store| store.take_mutation_records(scope, observer))?;
    Some(build_mutation_records_array(scope, host_ptr, &records))
}

pub(crate) fn observes_attribute_old_value(
    host_ptr: *mut PageScriptHost,
    target: NativeNodeId,
    name: &str,
) -> bool {
    ObserverHostAccess::new(host_ptr).read(|host| {
        host.observers(&OBSERVER_STORE_ACCESS)
            .observes_attribute_old_value(host.dom_host(), target, name)
    })
}

pub(crate) fn queue_mutation_records(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    dom_host: &DomHost,
    effects: &DomMutationEffects,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let ObserverMutationPlan {
        queue_mutation_delivery,
        intersection,
    } = access.store(|store| store.queue_mutation_records(dom_host, effects));

    if queue_mutation_delivery {
        access.store(|store| store.retain_pending_observers(scope));
        request_task_with_access(&mut access, scope, ObserverTask::MutationDelivery);
    }
    let realtime = access.read(|host| host.layout_policy().is_realtime());
    match intersection {
        IntersectionMutationPlan::None => {}
        _ if realtime => {
            access.read(PageScriptHost::request_realtime_rendering_opportunity);
        }
        IntersectionMutationPlan::CheckNow => {
            queue_intersection_checks_with_dom(&mut access, scope, dom_host)
        }
        IntersectionMutationPlan::ScheduleCheck => {
            request_task_with_access(&mut access, scope, ObserverTask::IntersectionCheck)
        }
    }
    // The source commit already requested a frame in Realtime.
    if !realtime {
        crate::context_bootstrap::queue_resize_observer_checks(scope);
    }
}

/// Keep replacement child-list records private until the outermost scope
/// closes. Each store borrow ends before script entry or task scheduling.
pub(crate) fn with_child_list_scope<'s, 'i, T>(
    scope: &mut v8::PinScope<'s, 'i>,
    host_ptr: *mut PageScriptHost,
    target: NativeNodeId,
    enabled: bool,
    replace: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> T,
) -> T {
    let mut access = ObserverHostAccess::new(host_ptr);
    let Some(interested) = access.read(|host| {
        host.observers(&OBSERVER_STORE_ACCESS)
            .child_list_interest(host.dom_host(), target, enabled)
    }) else {
        return replace(scope);
    };
    // The accumulator captures its recipients before the first removal.
    // Keep them through a nested disconnect or GC until records have
    // been handed to the pending set.
    let _owners = access.store(|store| {
        let owners = interested
            .iter()
            .filter_map(|id| {
                let owner = store.mutation_observers.get(id)?.callback.owner(scope)?;
                Some(v8::Global::new(scope, owner))
            })
            .collect::<Vec<_>>();
        store.begin_child_list_scope(target, interested);
        owners
    });
    let result = replace(scope);
    let (queued, enabled) = access.store(|store| {
        let queued = store.end_child_list_scope(target);
        if queued {
            store.retain_pending_observers(scope);
        }
        (queued, store.has_active_mutation_observation())
    });
    access.read(|host| {
        host.dom_host()
            .set_mutation_observer_records_enabled(enabled)
    });
    if queued {
        request_task_with_access(&mut access, scope, ObserverTask::MutationDelivery);
    }
    result
}

pub(super) fn flush_mutation_observers(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let pending = access.mutate(|host| {
        host.begin_mutation_observer_delivery();
        let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
        store.begin_task(ObserverTask::MutationDelivery);
        store.pending_mutation_observers(scope)
    });

    // `access` holds no host reference here. The callback can safely call
    // observe(), disconnect(), takeRecords(), or mutate the DOM reentrantly.
    for (id, observer) in pending {
        if let Some(delivery) =
            access.store(|store| store.take_mutation_delivery(scope, host_ptr, id, observer))
        {
            invoke_mutation_delivery(scope, host_ptr, delivery);
        }
    }

    access.mutate(PageScriptHost::end_mutation_observer_delivery);
    dispatch_pending_slotchange_events(&mut access, scope, host_ptr);
}

pub(crate) fn flush_slotchange_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    if access.read(PageScriptHost::has_scheduled_mutation_delivery) {
        access.mutate(|host| host.defer_slotchange_flush(scope));
        return;
    }
    dispatch_pending_slotchange_events(&mut access, scope, host_ptr);
}

fn dispatch_pending_slotchange_events(
    access: &mut ObserverHostAccess,
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let slots = access.mutate(PageScriptHost::take_pending_slotchange_slots);
    for slot in slots {
        if !access.read(|host| host.dom_host().is_html_element_named(slot, "slot")) {
            continue;
        }
        let Some(event) = crate::native_bridge::element::construct_simple_event(
            scope,
            "slotchange",
            true,
            false,
            false,
        ) else {
            continue;
        };
        // No host reference is live while event listeners execute.
        let _ = crate::native_bridge::element::dispatch_public_event(scope, host_ptr, slot, event);
    }
    if !access.read(PageScriptHost::has_scheduled_mutation_delivery) {
        access.mutate(|host| host.promote_deferred_slotchange_events(scope));
    }
}

pub(super) fn is_intersection_root(host_ptr: *mut PageScriptHost, root: NativeNodeId) -> bool {
    ObserverHostAccess::new(host_ptr).read(|host| node_is_intersection_root(host.dom_host(), root))
}

pub(super) fn init_intersection_observer(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
    callback: WebIdlCallbackFunction,
    options: IntersectionObserverOptions,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let callback = access.read(|host| ObserverCallback::new(scope, host, observer, callback));
    access.store(|store| {
        store.init_intersection_observer(scope, observer, callback, options);
    });
}

pub(crate) fn retire_execution_context_owner(
    host: &mut PageScriptHost,
    owner: WindowExecutionContextOwner,
) -> usize {
    let mut unlinks = Vec::new();
    let (retired, mutation_records_enabled) = {
        let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
        let retired = store.retire_execution_context_owner(owner, &mut unlinks);
        (retired, store.has_active_mutation_observation())
    };
    for (node, id) in unlinks {
        host.unlink_mutation_registration(node, id);
    }
    host.dom_host()
        .set_mutation_observer_records_enabled(mutation_records_enabled);
    let retired =
        retired.saturating_add(host.common.callbacks.retire_execution_context_owner(owner));
    host.refresh_rendering_opportunity();
    retired
}

pub(crate) fn retire_context_token(
    host: &mut PageScriptHost,
    context_token: RuntimeObservableContextToken,
) -> usize {
    let mut unlinks = Vec::new();
    let (retired, mutation_records_enabled) = {
        let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
        let retired = store.retire_context_token(context_token, &mut unlinks);
        (retired, store.has_active_mutation_observation())
    };
    for (node, id) in unlinks {
        host.unlink_mutation_registration(node, id);
    }
    host.dom_host()
        .set_mutation_observer_records_enabled(mutation_records_enabled);
    let retired = retired.saturating_add(host.common.callbacks.retire_context_token(context_token));
    host.refresh_rendering_opportunity();
    retired
}

pub(super) fn observe_intersection_target(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
    target: NativeNodeId,
) -> bool {
    let mut access = ObserverHostAccess::new(host_ptr);
    if !access.read(|host| node_is_intersection_target(host.dom_host(), target)) {
        return false;
    }
    let options = access.store(|store| store.intersection_observe_target(scope, observer, target));
    if access.read(|host| host.layout_policy().is_realtime()) {
        if options.is_some() {
            access.read(PageScriptHost::request_realtime_rendering_opportunity);
        }
        return true;
    }
    let should_check = options.as_ref().is_some_and(|options| {
        access.read(|host| target_is_intersection_observable(host.dom_host(), target, options))
    });
    if should_check {
        request_task_with_access(&mut access, scope, ObserverTask::IntersectionCheck);
    }
    true
}

pub(super) fn unobserve_intersection_target(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
    target: NativeNodeId,
) -> bool {
    let mut access = ObserverHostAccess::new(host_ptr);
    if !access.read(|host| node_is_intersection_target(host.dom_host(), target)) {
        return false;
    }
    let canceled =
        access.store(|store| store.intersection_unobserve_target(scope, observer, target));
    if canceled {
        access.read(PageScriptHost::refresh_rendering_opportunity);
    }
    true
}

pub(super) fn disconnect_intersection_observer(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let canceled = access.store(|store| store.disconnect_intersection_observer(scope, observer));
    if canceled {
        access.read(PageScriptHost::refresh_rendering_opportunity);
    }
}

pub(super) fn take_intersection_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let (entries, options) = ObserverHostAccess::new(host_ptr)
        .store(|store| store.take_intersection_records(scope, observer))?;
    Some(build_intersection_entries_array(
        scope, host_ptr, &options, &entries,
    ))
}

pub(crate) fn queue_intersection_checks(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    if access.read(|host| host.layout_policy().is_realtime()) {
        // Scroll, capture and mutation entry points only register demand.
        // Sampling belongs to the frame, never to a getter or microtask.
        if access.read(|host| {
            host.observers(&OBSERVER_STORE_ACCESS)
                .intersection_observers
                .values()
                .any(|state| !state.observed_targets.is_empty())
        }) {
            access.read(PageScriptHost::request_realtime_rendering_opportunity);
        }
        return;
    }
    let Some(batch) = access.store(|store| store.take_intersection_check_batch(None)) else {
        return;
    };
    let Ok(completed) = access.read(|runtime| {
        intersection::compute_intersection_check_batch(runtime, runtime.dom_host(), batch)
    }) else {
        return;
    };
    let queued_any = access.store(|store| store.apply_intersection_check_batch(completed, None));
    if queued_any {
        request_task_with_access(&mut access, scope, ObserverTask::IntersectionDelivery);
    }
}

fn queue_intersection_checks_with_dom(
    access: &mut ObserverHostAccess,
    scope: &mut v8::PinScope<'_, '_>,
    dom_host: &DomHost,
) {
    let Some(batch): Option<IntersectionCheckBatch> =
        access.store(|store| store.take_intersection_check_batch(None))
    else {
        return;
    };
    let Ok(completed) = access
        .read(|runtime| intersection::compute_intersection_check_batch(runtime, dom_host, batch))
    else {
        return;
    };
    let queued_any = access.store(|store| store.apply_intersection_check_batch(completed, None));
    if queued_any {
        request_task_with_access(access, scope, ObserverTask::IntersectionDelivery);
    }
}

pub(super) fn flush_intersection_checks(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    access.store(|store| store.begin_task(ObserverTask::IntersectionCheck));
    queue_intersection_checks(scope, host_ptr);
}

pub(super) fn flush_intersection_observers(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let deliveries = ObserverHostAccess::new(host_ptr).store(|store| {
        store.begin_task(ObserverTask::IntersectionDelivery);
        store.collect_intersection_deliveries(scope, host_ptr)
    });

    // Blink likewise removes observers from its controller pending set before
    // invoking `IntersectionObserver::Deliver`, so reentrant observe/disconnect
    // updates fresh owner state instead of aliasing the delivery traversal.
    invoke_intersection_deliveries(scope, host_ptr, deliveries);
}
