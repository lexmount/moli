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
    intersection, invoke_intersection_delivery, invoke_mutation_delivery,
    node_is_intersection_root, node_is_intersection_target,
    schedule::{self, ObserverTask},
};

pub(crate) fn active_resize_observer_callbacks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    owner: Option<WindowExecutionContextOwner>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let mut access = ObserverHostAccess::new(host_ptr);
    let common = access.read(|host| std::rc::Rc::clone(&host.common));
    common.callbacks.active_resize_observers(scope, owner)
}

pub(crate) fn queue_resize_observer_rendering_updates(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let common = access.read(|host| std::rc::Rc::clone(&host.common));
    let identities = common.callbacks.resize_observer_identities();
    for identity in identities {
        access.mutate(|host| host.queue_document_observer_update(scope, identity.dispatch_scope()));
    }
}

/// CSSOM and adopted-sheet edits bypass DOM MutationRecords but invalidate
/// observer geometry and can make the focused element unavailable.
pub(crate) fn queue_style_rendering_update(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    queue_resize_observer_rendering_updates(scope, host_ptr);
    queue_intersection_checks(scope, host_ptr);
    ObserverHostAccess::new(host_ptr).mutate(|host| host.queue_focused_document_fixup(scope));
}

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
    let enabled = access.store(|store| {
        let _ = store.observe_mutation_target(scope, observer, target, options);
        store.has_active_mutation_observation()
    });
    access.read(|host| {
        host.dom_host()
            .set_mutation_observer_records_enabled(enabled)
    });
}

pub(super) fn disconnect_mutation_observer(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let enabled = access.store(|store| {
        store.disconnect_mutation_observer(scope, observer);
        store.has_active_mutation_observation()
    });
    access.read(|host| {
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
        request_task_with_access(&mut access, scope, ObserverTask::MutationDelivery);
    }
    let realtime = access.read(|host| host.layout_policy().is_realtime());
    match intersection {
        IntersectionMutationPlan::None => {}
        IntersectionMutationPlan::ScheduleCheck => {
            queue_intersection_checks(scope, host_ptr);
        }
    }
    // The source commit already requested a frame in Realtime.
    if !realtime {
        crate::context_bootstrap::queue_resize_observer_checks(scope);
    }
}

pub(crate) fn coalesce_child_list_replacement_records(
    host_ptr: *mut PageScriptHost,
    target: NativeNodeId,
    added_nodes: &[NativeNodeId],
    removed_nodes: &[NativeNodeId],
    previous_sibling: Option<NativeNodeId>,
    next_sibling: Option<NativeNodeId>,
) {
    ObserverHostAccess::new(host_ptr).store(|store| {
        store.coalesce_child_list_replacement_records(
            target,
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
        );
    });
}

pub(crate) fn queue_focus_reset(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    document: NativeNodeId,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    // Coalesce removals per document. A focus update, even one followed by
    // blur, invalidates the reset unless a later removal replaces it.
    let epoch = access.read(|host| host.focus_change_epoch(document));
    access.store(|store| {
        store.pending_focus_resets.insert(document, epoch);
    });
    request_task_with_access(&mut access, scope, ObserverTask::MutationDelivery);
}

pub(super) fn flush_mutation_observers(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let (observers, focus_resets) = access.mutate(|host| {
        host.begin_mutation_observer_delivery();
        let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
        store.begin_task(ObserverTask::MutationDelivery);
        // Removals from callbacks belong to the next microtask.
        (
            store.take_mutation_notification_observers(),
            std::mem::take(&mut store.pending_focus_resets),
        )
    });

    for id in observers {
        // Earlier callbacks can mutate, drain, or disconnect a later observer.
        // Only the observer list is frozen at the start of the microtask.
        let delivery = access.store(|store| store.take_mutation_delivery(scope, host_ptr, id));
        if let Some(delivery) = delivery {
            // No host reference is live while page JavaScript executes.
            invoke_mutation_delivery(scope, host_ptr, delivery);
        }
    }

    access.mutate(PageScriptHost::end_mutation_observer_delivery);
    dispatch_pending_slotchange_events(&mut access, scope, host_ptr);
    for (document, epoch) in focus_resets {
        if !access.read(|host| {
            host.document_has_focus(document)
                && !host.focus_changed_since(document, epoch)
                && host.document_focused_area(document).is_none()
        }) {
            continue;
        }
        let Some(event) = crate::native_bridge::element::construct_simple_event_for_target(
            scope,
            host_ptr,
            document,
            "focusreset",
            false,
            false,
            false,
        ) else {
            continue;
        };
        let _ =
            crate::native_bridge::element::dispatch_public_event(scope, host_ptr, document, event);
    }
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
    let (retired, mutation_records_enabled) = {
        let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
        let retired = store.retire_execution_context_owner(owner);
        (retired, store.has_active_mutation_observation())
    };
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
    let (retired, mutation_records_enabled) = {
        let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
        let retired = store.retire_context_token(context_token);
        (retired, store.has_active_mutation_observation())
    };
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
        access.read(|host| super::intersection_has_rendering_document(host, target, options))
    });
    if should_check {
        queue_intersection_checks(scope, host_ptr);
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
    let identities = access.store(|store| {
        let mut identities = Vec::new();
        for state in store.intersection_observers.values() {
            if !state.observed_targets.is_empty()
                && let Some(identity) = state.callback.observer_identity()
                && !identities.contains(&identity)
            {
                identities.push(identity);
            }
        }
        identities
    });
    for identity in identities {
        if access.read(|host| host.window_execution_context_identity_is_current(identity)) {
            access.mutate(|host| {
                host.queue_document_observer_update(scope, identity.dispatch_scope())
            });
        }
    }
}

pub(crate) fn document_has_rendering_observers(
    host: &mut PageScriptHost,
    owner: WindowExecutionContextOwner,
) -> bool {
    let common = std::rc::Rc::clone(&host.common);
    let store = host.observers_mut(&OBSERVER_STORE_ACCESS);
    let has_intersection = store.intersection_observers.values().any(|state| {
        !state.observed_targets.is_empty()
            && state
                .callback
                .observer_identity()
                .is_some_and(|identity| identity.owner() == owner)
    });
    has_intersection
        || common
            .callbacks
            .resize_observer_identities()
            .iter()
            .any(|identity| identity.owner() == owner)
}

/// Collect the independent layout roots needed by this Document's observers.
/// This reads native target identity only; layout publication and callbacks
/// remain separate phases owned by ScriptVm's rendering update.
pub(crate) fn rendering_observer_documents(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    owner: WindowExecutionContextOwner,
) -> Vec<NativeNodeId> {
    let mut access = ObserverHostAccess::new(host_ptr);
    let common = access.read(|host| std::rc::Rc::clone(&host.common));
    let mut targets = access.store(|store| {
        let mut targets = Vec::new();
        for state in store.intersection_observers.values() {
            if !state.observed_targets.is_empty()
                && state
                    .callback
                    .observer_identity()
                    .is_some_and(|identity| identity.owner() == owner)
            {
                targets.extend(state.observed_targets.iter().copied());
                targets.extend(state.options.root);
            }
        }
        targets
    });
    let observers = common.callbacks.active_resize_observers(scope, Some(owner));
    for observer in observers {
        targets.extend(crate::context_bootstrap::resize_observer_observed_targets(
            scope, observer,
        ));
    }
    access.read(|host| {
        targets
            .into_iter()
            .filter_map(|target| {
                let document = host.dom_host().owner_document_handle(target)?;
                host.top_level_document_for_document(document)
            })
            .collect()
    })
}

/// Sample intersections after the ResizeObserver loop and focus fixup. Delivery
/// receives its own exact-Document task, so callback cleanup cannot run it in
/// the middle of another rendering phase.
pub(crate) fn update_document_intersections(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    target: crate::native_bridge::WindowDocumentTaskTarget,
    owner: WindowExecutionContextOwner,
) -> Result<(), moli_layout::LayoutError> {
    let mut access = ObserverHostAccess::new(host_ptr);
    if !access.read(|host| {
        host.window_document_owner_is_current_for_dispatch_scope(
            target.owner(),
            target.dispatch_scope(),
        )
    }) {
        return Ok(());
    }
    let Some(batch) = access.store(|store| {
        store.take_intersection_check_batch(intersection::IntersectionSampling::Document(owner))
    }) else {
        return Ok(());
    };
    let completed = access.read(|host| {
        intersection::compute_intersection_check_batch(host, host.dom_host(), batch)
    })?;
    if access.store(|store| store.apply_intersection_check_batch(completed, None)) {
        access.mutate(|host| host.queue_document_intersection_delivery(target, owner));
    }
    let _ = scope;
    Ok(())
}

pub(crate) fn deliver_document_intersections(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    owner: WindowExecutionContextOwner,
    target: crate::native_bridge::WindowDocumentTaskTarget,
) {
    let mut access = ObserverHostAccess::new(host_ptr);
    let observers = access.store(|store| store.intersection_notification_observers(owner));
    for id in observers {
        if moli_v8_util::js::is_stopping(scope)
            || !access.read(|host| {
                host.window_document_owner_is_current_for_dispatch_scope(
                    target.owner(),
                    target.dispatch_scope(),
                )
            })
        {
            break;
        }
        // Snapshot the notification list, but drain each queue immediately
        // before its callback. Earlier callbacks and their microtasks can
        // takeRecords(), cancel targets, or retire an observer's realm.
        let delivery = access.store(|store| store.take_intersection_delivery(scope, host_ptr, id));
        if let Some(delivery) = delivery {
            invoke_intersection_delivery(scope, host_ptr, delivery);
        }
    }
}
