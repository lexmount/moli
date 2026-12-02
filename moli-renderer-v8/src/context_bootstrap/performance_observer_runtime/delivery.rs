use super::observer::{
    array_contains_string, performance_observer_active, performance_observer_entry_types,
    performance_observer_observed_type, performance_observer_pending,
    set_performance_observer_pending,
};
use super::registration::{
    PerformanceObserverRegistration, active_performance_observers,
    performance_observer_callback_is_current,
};
use super::*;
use crate::{
    script_execution::perform_callback_cleanup_microtask_checkpoint,
    v8_execution_watchdog::V8ExecutionWatchdog,
};
use moli_webapi::performance::observer::build_performance_observer_callback_options;

pub(crate) fn clear_performance_observer_task_queued(scope: &mut v8::PinScope<'_, '_>) {
    let global = scope.get_current_context().global(scope);
    let queued = v8::Boolean::new(scope, false);
    set_private_value(
        scope,
        global,
        PERFORMANCE_OBSERVER_TASK_QUEUED_SLOT,
        queued.into(),
    );
}

pub(crate) fn deliver_performance_observer_task(scope: &mut v8::PinScope<'_, '_>) -> bool {
    let context = scope.get_current_context();
    clear_performance_observer_task_queued(scope);
    let mut invoked = false;
    for observer in active_performance_observers(scope, context) {
        if scope.is_execution_terminating()
            || V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
            || crate::worker::worker_termination_requested(scope)
        {
            break;
        }
        invoked |= deliver_performance_observer(scope, observer);
    }
    invoked
}

fn deliver_performance_observer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
) -> bool {
    if !performance_observer_active(scope, observer) {
        return false;
    }
    let Some(pending) = performance_observer_pending(scope, observer) else {
        return false;
    };
    if pending.length() == 0 {
        return false;
    }
    let next_pending = v8::Array::new(scope, 0);
    set_performance_observer_pending(scope, observer, next_pending);
    let Some(delivery) = PerformanceObserverRegistration::from_observer(scope, observer)
        .and_then(|registration| registration.prepare_delivery(scope))
    else {
        return false;
    };
    let dropped_entries_count =
        super::observer::take_performance_observer_dropped_entries_count(scope, observer);
    // Callback arguments are wrapped in the callback's relevant Realm, while
    // subscriptions and cumulative counters belong to the observer's global.
    let (list, options) = {
        let context = delivery.relevant_context(scope);
        let scope = &mut v8::ContextScope::new(scope, context);
        let list = moli_webapi::performance::entry_list::build(scope, pending)
            .expect("PerformanceObserverEntryList declaration should bind");
        let options = build_performance_observer_callback_options(scope, dropped_entries_count);
        (list, options)
    };
    let observer_value: v8::Local<'_, v8::Value> = observer.into();
    let invoked = delivery.invoke_and_report(
        scope,
        "performanceobserver",
        "PerformanceObserver callback",
        observer_value,
        &[list.into(), observer_value, options.into()],
    );
    // Include microtasks queued while reporting an exception from this callback.
    if invoked {
        perform_callback_cleanup_microtask_checkpoint(scope);
    }
    invoked
}

pub(super) fn enqueue_buffered_performance_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    performance: v8::Local<'s, v8::Object>,
    observer: v8::Local<'s, v8::Object>,
) {
    let Some(entries) = performance_slot_array(scope, performance, PERFORMANCE_ENTRIES_SLOT) else {
        return;
    };
    let pending = v8::Array::new(scope, 0);
    for index in 0..entries.length() {
        let Some(entry) = entries.get_index(scope, index) else {
            continue;
        };
        let Ok(entry_obj) = v8::Local::<v8::Object>::try_from(entry) else {
            continue;
        };
        let entry_type =
            performance_entry_slot_string(scope, entry_obj, PERFORMANCE_ENTRY_TYPE_SLOT);
        if performance_observer_matches_entry_type(scope, observer, entry_type.as_deref()) {
            let _ = pending.set_index(scope, pending.length(), entry_obj.into());
        }
    }
    set_performance_observer_pending(scope, observer, pending);
}

pub(in crate::context_bootstrap) fn queue_matching_performance_observers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    performance: v8::Local<'s, v8::Object>,
    entry: v8::Local<'s, v8::Object>,
    entry_type: &str,
) {
    let Some(timeline_context) = performance.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, timeline_context);
    let mut appended = false;
    for observer in active_performance_observers(scope, timeline_context) {
        if !performance_observer_callback_is_current(scope, observer) {
            let pending = v8::Array::new(scope, 0);
            set_performance_observer_pending(scope, observer, pending);
            continue;
        }
        if !performance_observer_active(scope, observer) {
            continue;
        }
        if !performance_observer_matches_entry_type(scope, observer, Some(entry_type)) {
            continue;
        }
        let Some(pending) = performance_observer_pending(scope, observer) else {
            continue;
        };
        let _ = pending.set_index(scope, pending.length(), entry.into());
        appended = true;
    }
    if appended {
        queue_performance_observer_delivery(scope);
    }
}

pub(super) fn queue_performance_observer_delivery(scope: &mut v8::PinScope<'_, '_>) {
    let global = scope.get_current_context().global(scope);
    if get_private_value(scope, global, PERFORMANCE_OBSERVER_TASK_QUEUED_SLOT)
        .is_some_and(|value| value.is_true())
    {
        return;
    }
    let queued = if let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host_ptr }.queue_performance_observer_task(scope)
    } else {
        crate::worker::get_worker_state(scope).is_some_and(|state| {
            let state = state.borrow();
            state.callback_task_delivery_allowed()
                && state
                    .worker_wake_tx
                    .send(crate::worker::WorkerMessage::PerformanceObserver)
                    .is_ok()
        })
    };
    if queued {
        let queued = v8::Boolean::new(scope, true);
        set_private_value(
            scope,
            global,
            PERFORMANCE_OBSERVER_TASK_QUEUED_SLOT,
            queued.into(),
        );
    }
}

fn performance_observer_matches_entry_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
    entry_type: Option<&str>,
) -> bool {
    let Some(entry_type) = entry_type else {
        return false;
    };
    if performance_observer_observed_type(scope, observer).as_deref() == Some(entry_type) {
        return true;
    }
    let Some(entry_types) = performance_observer_entry_types(scope, observer) else {
        return false;
    };
    array_contains_string(scope, entry_types, entry_type)
}
