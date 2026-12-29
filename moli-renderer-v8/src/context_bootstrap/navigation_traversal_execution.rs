use super::history_runtime::results::reject_pending_navigation_results;
use super::history_runtime::route_history_traversal_task;
use super::navigation_entry::history_entries;
use super::navigation_result::navigation_dom_exception;
use super::navigation_result::{
    navigation_pending_result, navigation_rejected_dom_exception_result,
};
use super::navigation_seed::history_entry_seed_for_traversal;
use super::navigation_window::{
    child_browsing_context_handle_for_runtime_owner, runtime_window_is_global,
    window_task_target_for_runtime_owner,
};
use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{PendingHistoryTraversalAction, PendingNavigationResult};
use moli_history::HistoryEntryRef;

pub(super) struct TraversalTarget<'s> {
    pub(super) owner: v8::Local<'s, v8::Object>,
    pub(super) history: v8::Local<'s, v8::Object>,
    pub(super) current_index: u32,
    pub(super) target_index: u32,
    pub(super) joint_step: Option<moli_session_history::SessionHistoryStepId>,
}

pub(super) fn queue_navigation_traversal_with_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mut target: TraversalTarget<'s>,
    info: Option<v8::Local<'s, v8::Value>>,
) -> Option<v8::Local<'s, v8::Object>> {
    target.joint_step = target.joint_step.or_else(|| {
        traversal_target_entry(scope, &target)
            .and_then(|entry| super::session_history::step_for_entry(scope, target.owner, &entry))
    });
    let child_handle = child_browsing_context_handle_for_traversal(scope, target.owner);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return Some(navigation_rejected_dom_exception_result(
            scope,
            "Navigation was canceled",
            "AbortError",
        ));
    };
    let host = unsafe { &mut *host_ptr };
    let Some(exact_target) = window_task_target_for_runtime_owner(scope, host, target.owner) else {
        return Some(navigation_rejected_dom_exception_result(
            scope,
            "Navigation was canceled",
            "AbortError",
        ));
    };
    if let Some((target_url, mut seed)) = history_entry_seed_for_traversal(
        scope,
        target.owner,
        target.current_index,
        target.target_index,
    ) {
        seed.session_history.target_step = target.joint_step;
        super::session_history::capture_for_navigation(scope, target.owner, &mut seed);
        if runtime_window_is_global(scope, target.owner) {
            host.record_pending_location_navigation(target_url, Some(seed.clone()));
            return Some(navigation_pending_result(scope));
        }
        if let Some(popup_id) =
            crate::native_bridge::lightweight_popup_id_from_window(scope, target.owner)
        {
            host.queue_lightweight_popup_cross_document_traversal(
                scope,
                popup_id,
                target_url.as_str(),
                seed,
            );
            return Some(navigation_pending_result(scope));
        }
        if child_handle.is_none() {
            return Some(navigation_pending_result(scope));
        };
        let target_key = traversal_target_entry(scope, &target)
            .map(|entry| entry.borrow().key.as_str().to_owned());
        let receiver_context = target
            .history
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context());
        let receiver_scope = &mut v8::ContextScope::new(scope, receiver_context);
        let (result, producer) = host.queue_child_cross_document_traversal_with_result(
            receiver_scope,
            exact_target,
            target.target_index,
            target_key,
            seed,
            info,
        )?;
        route_history_traversal_task(receiver_scope, host, producer);
        return Some(result);
    }
    let target_entry = traversal_target_entry(scope, &target);
    if !traversal_target_entry_still_available(scope, &target, target_entry.as_ref()) {
        return Some(navigation_rejected_dom_exception_result(
            scope,
            "Navigation was canceled",
            "AbortError",
        ));
    }
    let target_key = target_entry.map(|entry| entry.borrow().key.as_str().to_owned());
    let receiver_context = target
        .history
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let receiver_scope = &mut v8::ContextScope::new(scope, receiver_context);
    let (result, producer) = host.queue_history_traversal_with_result(
        receiver_scope,
        exact_target,
        target.target_index,
        target.joint_step,
        target_key,
        info,
    )?;
    if let Some(producer) = producer {
        route_history_traversal_task(receiver_scope, host, producer);
    }
    Some(result)
}

pub(super) fn queue_history_traversal_without_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mut target: TraversalTarget<'s>,
) {
    target.joint_step = target.joint_step.or_else(|| {
        traversal_target_entry(scope, &target)
            .and_then(|entry| super::session_history::step_for_entry(scope, target.owner, &entry))
    });
    let child_handle = child_browsing_context_handle_for_traversal(scope, target.owner);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(exact_target) = window_task_target_for_runtime_owner(scope, host, target.owner) else {
        return;
    };
    if let Some((target_url, mut seed)) = history_entry_seed_for_traversal(
        scope,
        target.owner,
        target.current_index,
        target.target_index,
    ) {
        seed.session_history.target_step = target.joint_step;
        super::session_history::capture_for_navigation(scope, target.owner, &mut seed);
        if runtime_window_is_global(scope, target.owner) {
            let binding = super::session_history::binding(scope, host, target.owner);
            let Some(delta) = target
                .joint_step
                .and_then(|step| host.session_histories.get_mut(binding.popup).delta_to(step))
            else {
                return;
            };
            host.record_pending_top_level_history_traversal(delta);
            return;
        }
        if let Some(popup_id) =
            crate::native_bridge::lightweight_popup_id_from_window(scope, target.owner)
        {
            host.queue_lightweight_popup_cross_document_traversal(
                scope,
                popup_id,
                target_url.as_str(),
                seed,
            );
            return;
        }
        if child_handle.is_some() {
            let target_key = traversal_target_entry(scope, &target)
                .map(|entry| entry.borrow().key.as_str().to_owned());
            let receiver_context = target
                .history
                .get_creation_context(scope)
                .unwrap_or_else(|| scope.get_current_context());
            let receiver_scope = &mut v8::ContextScope::new(scope, receiver_context);
            if let Some(producer) = host.queue_child_cross_document_traversal(
                receiver_scope,
                exact_target,
                target.target_index,
                target_key,
                seed,
            ) {
                route_history_traversal_task(receiver_scope, host, producer);
            }
        }
        return;
    }
    let target_entry = traversal_target_entry(scope, &target);
    if !traversal_target_entry_still_available(scope, &target, target_entry.as_ref()) {
        return;
    }
    let receiver_context = target
        .history
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let receiver_scope = &mut v8::ContextScope::new(scope, receiver_context);
    let target_key = target_entry.map(|entry| entry.borrow().key.as_str().to_owned());
    if let Some(producer) = host.queue_history_traversal(
        receiver_scope,
        exact_target,
        target.target_index,
        target.joint_step,
        target_key,
    ) {
        route_history_traversal_task(receiver_scope, host, producer);
    }
}

fn traversal_target_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: &TraversalTarget<'s>,
) -> Option<HistoryEntryRef> {
    history_entries(scope, target.history)?
        .get(target.target_index as usize)
        .cloned()
}

fn traversal_target_entry_still_available<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: &TraversalTarget<'s>,
    expected_entry: Option<&HistoryEntryRef>,
) -> bool {
    let Some(expected_entry) = expected_entry else {
        return true;
    };
    traversal_target_entry(scope, target)
        .is_some_and(|entry| std::rc::Rc::ptr_eq(&entry, expected_entry))
}

pub(crate) fn apply_authorized_history_traversal_task(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    action: PendingHistoryTraversalAction,
) {
    match action {
        PendingHistoryTraversalAction::SameDocument(traversal) => {
            super::history_runtime::apply_pending_history_traversal(scope, host, traversal);
        }
        PendingHistoryTraversalAction::ChildCrossDocument(traversal) => {
            super::history_runtime::apply_pending_history_traversal(
                scope,
                host,
                crate::native_bridge::PendingHistoryTraversal {
                    joint_step: traversal.seed.session_history.target_step,
                    target: traversal.target,
                    target_index: traversal.target_index,
                    target_key: traversal.target_key,
                    info: traversal.info,
                    results: traversal.results,
                },
            );
        }
    }
}

fn child_browsing_context_handle_for_traversal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    if runtime_window_is_global(scope, owner) {
        None
    } else {
        child_browsing_context_handle_for_runtime_owner(scope, owner)
    }
}

pub(crate) fn reject_canceled_history_traversal_results(
    scope: &mut v8::PinScope<'_, '_>,
    results: &[PendingNavigationResult],
) {
    if results.is_empty() {
        return;
    }
    let error = navigation_dom_exception(scope, "Navigation was canceled", "AbortError");
    reject_pending_navigation_results(scope, results, error);
}
