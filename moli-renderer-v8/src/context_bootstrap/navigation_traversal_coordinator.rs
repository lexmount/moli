//! Admit, reserve and commit complete traversal plans, including zero or one participant.

use super::history_runtime::{apply, results, traversal};
use super::navigation_activation::{
    navigation_transition_matches_resolver, precommit_transition_resolver_from_event,
    take_navigation_transition_committed_resolver,
};
use super::navigation_entry::{history_entries, navigation_current_entry};
use super::navigation_events::{
    NavigationDispatchOutcome, dispatch_navigation_traverse_event_with_outcome,
};
use super::navigation_result::navigation_dom_exception;
use super::navigation_seed::history_entry_seed_for_traversal;
use super::navigation_traversal_execution::TraversalTarget;
use super::navigation_traversal_plan::JointTraversalPlan;
use super::navigation_window::{
    child_browsing_context_handle_for_runtime_owner, navigation_document_has_opaque_origin,
    navigation_document_is_live, window_navigation_for_holder,
    window_task_target_for_runtime_owner,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::history_traversal::{
    HistoryTraversalId, HistoryTraversalParticipant, PendingHistoryTraversalAdmission,
    TraversalParticipantOutcome,
};
use crate::native_bridge::{NavigationHistoryEntrySeed, PendingNavigationResult};
use crate::util::context_host_ptr_from_global_bridge;
use moli_session_history::SessionHistoryEntry;

fn entry_reference<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    history: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<SessionHistoryEntry> {
    let entries = history_entries(scope, history)?;
    let entry = entries.get(index as usize)?;
    Some(super::session_history::native_entry_reference(
        &entry.borrow(),
    ))
}

impl TraversalParticipantOutcome {
    fn capture(scope: &mut v8::PinScope<'_, '_>, outcome: &NavigationDispatchOutcome<'_>) -> Self {
        Self {
            intercepted: outcome.intercepted,
            destination: outcome
                .destination
                .map(|value| v8::Global::new(scope, value)),
            signal: outcome.signal.map(|value| v8::Global::new(scope, value)),
            event: outcome
                .precommit_event
                .map(|value| v8::Global::new(scope, value)),
            intercept_result: outcome
                .intercept_result
                .map(|value| v8::Global::new(scope, value)),
            intercept_error: outcome
                .intercept_error
                .map(|value| v8::Global::new(scope, value)),
        }
    }

    fn local<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> NavigationDispatchOutcome<'s> {
        let mut outcome = NavigationDispatchOutcome::proceed();
        outcome.intercepted = self.intercepted;
        outcome.destination = self
            .destination
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        outcome.signal = self
            .signal
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        outcome.precommit_event = self
            .event
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        outcome.intercept_result = self
            .intercept_result
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        outcome.intercept_error = self
            .intercept_error
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        outcome
    }
}

fn capture_participants<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: &JointTraversalPlan<'s>,
) -> Option<Vec<HistoryTraversalParticipant>> {
    let host = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
    plan.targets
        .iter()
        .map(|target| {
            let navigation = (!navigation_document_has_opaque_origin(scope, target.owner))
                .then(|| window_navigation_for_holder(scope, target.owner))
                .flatten();
            Some(HistoryTraversalParticipant {
                execution_owner: window_task_target_for_runtime_owner(scope, host, target.owner)?
                    .owner(),
                history: v8::Global::new(scope, target.history),
                navigation: navigation.map(|value| v8::Global::new(scope, value)),
                source: entry_reference(scope, target.history, target.current_index)?,
                source_url: history_entries(scope, target.history)
                    .and_then(|entries| entries.get(target.current_index as usize).cloned())
                    .map(|entry| entry.borrow().url.clone())
                    .unwrap_or_default(),
                destination: entry_reference(scope, target.history, target.target_index)?,
                results: Vec::new(),
                outcome: Default::default(),
            })
        })
        .collect()
}

pub(super) fn execute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: JointTraversalPlan<'s>,
    initiator_info: Option<v8::Local<'s, v8::Value>>,
    results: Vec<PendingNavigationResult>,
) {
    let captured = capture_participants(scope, &plan).and_then(|participants| {
        let host = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
        let owner = window_task_target_for_runtime_owner(scope, host, plan.owner)?.owner();
        Some((participants, owner))
    });
    let Some((participants, execution_owner)) = captured else {
        let error = navigation_dom_exception(scope, "Navigation was canceled", "AbortError");
        results::reject_pending_navigation_results(scope, &results, error);
        super::session_history_traversal::cancel_step(scope, plan.owner, plan.step());
        return;
    };
    let mut admission = PendingHistoryTraversalAdmission {
        id: HistoryTraversalId::allocate(),
        active: true.into(),
        plan: plan.core,
        initiator: v8::Global::new(scope, plan.owner),
        execution_owner,
        participants,
        results,
        remaining_precommit: 0.into(),
    };
    let mut precommit = Vec::new();
    for (index, target) in plan.targets.iter().enumerate() {
        if history_entry_seed_for_traversal(
            scope,
            target.owner,
            target.current_index,
            target.target_index,
        )
        .is_some()
        {
            if let Some(handle) =
                child_browsing_context_handle_for_runtime_owner(scope, target.owner)
                && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
            {
                unsafe { &mut *host_ptr }
                    .dispatch_child_document_tree_beforeunload_for_traversal(scope, handle);
            } else if let Some(popup_id) =
                crate::native_bridge::lightweight_popup_id_from_window(scope, target.owner)
                && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
            {
                unsafe { &mut *host_ptr }
                    .dispatch_lightweight_popup_tree_beforeunload(scope, popup_id);
            } else if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
                && !unsafe { &mut *host_ptr }.dispatch_main_document_tree_beforeunload(scope)
            {
                abort(scope, &admission, None);
                return;
            }
            if validate(scope, &admission).is_none() {
                abort(scope, &admission, None);
                return;
            }
        }
        let navigation = admission.participants[index]
            .navigation
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        // Every changing navigable supersedes its older navigation, including
        // same-document traversals and opaque Documents without API trackers.
        // Retire the physical load before abort callbacks can start a successor.
        if !navigation.is_some_and(|navigation| {
            super::navigation_result::cancel_active_cross_document_navigation(
                scope, navigation, None,
            )
        }) {
            super::navigation_cancellation::clear_pending_cross_document_navigation_for_window(
                scope,
                target.owner,
                false,
            );
        }
        if validate(scope, &admission).is_none() {
            abort(scope, &admission, None);
            return;
        }
        if let Some(navigation) = navigation {
            super::navigation_callbacks::cancel_pending_precommit_same_document_navigation(
                scope, navigation,
            );
            if validate(scope, &admission).is_none() {
                abort(scope, &admission, None);
                return;
            }
        }
        // Each changing Window promotes its own upcoming tracker immediately
        // before navigate. Another Window can initiate the shared traversal;
        // its tracker and info must not replace this Window's API method.
        let initiator = target.owner.strict_equals(plan.owner.into());
        if initiator {
            admission.participants[index].results = std::mem::take(&mut admission.results);
        }
        let mut upcoming_info = None;
        if navigation.is_some()
            && admission.participants[index].results.is_empty()
            && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
        {
            let host = unsafe { &mut *host_ptr };
            let key = &admission.participants[index].destination.key;
            if let Some(target) = window_task_target_for_runtime_owner(scope, host, target.owner)
                && let Some((info, upcoming)) =
                    host.take_upcoming_history_traversal_tracker(target, key.as_str())
            {
                upcoming_info = info;
                admission.participants[index].results = upcoming;
            }
        }
        let info = initiator_info.filter(|_| initiator).or_else(|| {
            upcoming_info
                .as_ref()
                .map(|info| v8::Local::new(scope, info))
        });
        let outcome = navigation
            .map(|navigation| {
                dispatch_navigation_traverse_event_with_outcome(
                    scope,
                    navigation,
                    target.history,
                    target.target_index,
                    info,
                )
            })
            .unwrap_or_else(NavigationDispatchOutcome::proceed);
        for value in [outcome.precommit_result, outcome.intercept_result]
            .into_iter()
            .flatten()
        {
            if let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) {
                super::navigation_result::suppress_unhandled_rejection(scope, promise);
            }
        }
        admission.participants[index].outcome =
            TraversalParticipantOutcome::capture(scope, &outcome);
        if !outcome.proceed
            || outcome.abort_error.is_some()
            || outcome.precommit_error.is_some()
            || validate(scope, &admission).is_none()
        {
            super::navigation_events::mark_navigation_outcome_default_prevented(scope, &outcome);
            abort(
                scope,
                &admission,
                outcome.abort_error.or(outcome.precommit_error),
            );
            return;
        }
        if let Some((url, _)) = history_entry_seed_for_traversal(
            scope,
            target.owner,
            target.current_index,
            target.target_index,
        ) && let Some(navigation) = navigation
        {
            super::navigation_result::track_cross_document_traversal_navigation(
                scope,
                navigation,
                outcome.signal,
                url.as_str(),
                &admission.participants[index].results,
            );
        }
        if let Some(promise) = outcome.precommit_result {
            precommit.push(promise);
        }
    }
    if precommit.is_empty() {
        commit(scope, &admission);
        return;
    }
    for participant in &admission.participants {
        if let Some(navigation) = &participant.navigation {
            let navigation = v8::Local::new(scope, navigation);
            cancel_pending(scope, navigation);
        }
    }
    if validate(scope, &admission).is_none() {
        abort(scope, &admission, None);
        return;
    }
    admission.remaining_precommit.set(precommit.len());
    let Some(host) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let id = unsafe { &mut *host }
        .pending_history_traversal_admissions
        .insert(admission);
    let data = v8::BigInt::new_from_u64(scope, id.raw());
    for value in precommit {
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            if let Some(admission) = unsafe { &mut *host }
                .pending_history_traversal_admissions
                .take(id)
            {
                abort(scope, &admission, None);
            }
            return;
        };
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        let fulfilled = v8::Function::builder(precommit_fulfilled)
            .data(data.into())
            .build(scope)
            .unwrap();
        let rejected = v8::Function::builder(precommit_rejected)
            .data(data.into())
            .build(scope)
            .unwrap();
        let _ = moli_v8_util::js::pending::then2(
            scope,
            resolver.get_promise(scope),
            fulfilled,
            rejected,
        );
    }
}

fn validate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    admission: &PendingHistoryTraversalAdmission,
) -> Option<Vec<TraversalTarget<'s>>> {
    let owner = v8::Local::new(scope, &admission.initiator);
    if !admission.active.get() || !navigation_document_is_live(scope, owner) {
        return None;
    }
    let targets = super::navigation_traversal_plan::project_traversal_participants(
        scope,
        owner,
        &admission.plan,
    )?;
    if targets.len() != admission.participants.len() {
        return None;
    }
    for (target, participant) in targets.iter().zip(&admission.participants) {
        let history = v8::Local::new(scope, &participant.history);
        if !navigation_document_is_live(scope, target.owner)
            || !history.strict_equals(target.history.into())
            || entry_reference(scope, history, target.current_index).as_ref()
                != Some(&participant.source)
            || entry_reference(scope, history, target.target_index).as_ref()
                != Some(&participant.destination)
        {
            return None;
        }
        if let Some(signal) = &participant.outcome.signal {
            let signal = v8::Local::new(scope, signal);
            let host = context_host_ptr_from_global_bridge(scope)?;
            if unsafe { &mut *host }.abort_signal_aborted(scope, signal) {
                return None;
            }
        }
    }
    Some(targets)
}

fn deactivate(scope: &mut v8::PinScope<'_, '_>, admission: &PendingHistoryTraversalAdmission) {
    admission.active.set(false);
    if let Some(host) = context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host }
            .pending_history_traversal_admissions
            .take(admission.id);
    }
}

fn abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    admission: &PendingHistoryTraversalAdmission,
    error: Option<v8::Local<'s, v8::Value>>,
) {
    if !admission.active.get() {
        return;
    }
    deactivate(scope, admission);
    settle_aborted_admission(scope, admission, error);
}

fn settle_aborted_admission<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    admission: &PendingHistoryTraversalAdmission,
    error: Option<v8::Local<'s, v8::Value>>,
) {
    let _execution = crate::script_cleanup::ScriptExecutionScope::enter(scope);
    let error = error.unwrap_or_else(|| {
        navigation_dom_exception(scope, "History traversal was canceled", "AbortError")
    });
    let mut results_rejected = false;
    for participant in &admission.participants {
        let signal = participant
            .outcome
            .signal
            .as_ref()
            .map(|signal| v8::Local::new(scope, signal));
        // A replacement can abort the event while its dispatch is still on the
        // stack. The coordinator still owns the method promises in that case.
        let Some(signal) = signal.filter(|signal| {
            !context_host_ptr_from_global_bridge(scope)
                .is_some_and(|host| unsafe { &mut *host }.abort_signal_aborted(scope, *signal))
        }) else {
            results::reject_pending_navigation_results(scope, &participant.results, error);
            continue;
        };
        let navigation = participant
            .navigation
            .as_ref()
            .map(|value| v8::Local::new(scope, value));
        let transition_resolver = participant.outcome.event.as_ref().and_then(|event| {
            let event = v8::Local::new(scope, event);
            precommit_transition_resolver_from_event(scope, event)
        });
        let committed_resolver = navigation.and_then(|navigation| {
            transition_resolver
                .filter(|resolver| {
                    navigation_transition_matches_resolver(scope, navigation, *resolver)
                })
                .and_then(|_| take_navigation_transition_committed_resolver(scope, navigation))
        });
        crate::native_bridge::abort::abort_signal(scope, signal, error);
        if !results_rejected {
            results::reject_pending_navigation_results(scope, &admission.results, error);
            results_rejected = true;
        }
        results::reject_pending_navigation_results(scope, &participant.results, error);
        if let Some(navigation) = navigation {
            super::navigation_lifecycle::finish_navigation_error_events(
                scope,
                navigation,
                error,
                &participant.source_url,
            );
            if let Some(resolver) = committed_resolver {
                let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
            }
            super::navigation_lifecycle::settle_navigation_transition_finished_local(
                scope,
                navigation,
                transition_resolver,
                Some(error),
            );
        }
    }
    if !results_rejected {
        results::reject_pending_navigation_results(scope, &admission.results, error);
    }
    let owner = v8::Local::new(scope, &admission.initiator);
    super::session_history_traversal::cancel_step(scope, owner, admission.plan.target_step());
}

pub(super) fn cancel_pending<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(host) = context_host_ptr_from_global_bridge(scope) else {
        return false;
    };
    let admission = unsafe { &mut *host }
        .pending_history_traversal_admissions
        .take_for_navigation(scope, navigation);
    let Some(admission) = admission else {
        return false;
    };
    abort(scope, &admission, None);
    true
}

fn callback_id(value: v8::Local<'_, v8::Value>) -> Option<HistoryTraversalId> {
    let value = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    Some(HistoryTraversalId::from_raw(value.u64_value().0))
}

/// The caller has removed and invalidated the entire batch under a short native
/// borrow. Neither extraction nor further native retirement happens around JS.
pub(crate) fn abort_history_traversal_admissions(
    scope: &mut v8::PinScope<'_, '_>,
    admissions: Vec<std::rc::Rc<PendingHistoryTraversalAdmission>>,
) {
    for admission in admissions {
        debug_assert!(!admission.active.get());
        settle_aborted_admission(scope, &admission, None);
    }
}

fn precommit_fulfilled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(id) = callback_id(args.data()) else {
        return;
    };
    let Some(host) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let admission = unsafe { &mut *host }
        .pending_history_traversal_admissions
        .fulfill_precommit(id);
    if let Some(admission) = admission {
        commit(scope, &admission);
    }
}

fn precommit_rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(id) = callback_id(args.data()) else {
        return;
    };
    let Some(host) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let admission = unsafe { &mut *host }
        .pending_history_traversal_admissions
        .take(id);
    if let Some(admission) = admission {
        abort(scope, &admission, Some(args.get(0)));
    }
}

struct CrossDocumentParticipant<'s> {
    owner: v8::Local<'s, v8::Object>,
    handle: DomHandle,
    url: url::Url,
    seed: NavigationHistoryEntrySeed,
}

fn commit(scope: &mut v8::PinScope<'_, '_>, admission: &PendingHistoryTraversalAdmission) {
    let execution = crate::script_cleanup::ScriptExecutionScope::enter(scope);
    for participant in &admission.participants {
        if let Some(event) = &participant.outcome.event {
            let event = v8::Local::new(scope, event);
            super::navigation_events::finish_navigation_precommit(scope, event);
        }
    }
    let Some(targets) = validate(scope, admission) else {
        abort(scope, admission, None);
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let owner = v8::Local::new(scope, &admission.initiator);
    let step = admission.plan.target_step();
    let mut cross_document = Vec::new();
    for target in &targets {
        if let Some((url, mut seed)) = history_entry_seed_for_traversal(
            scope,
            target.owner,
            target.current_index,
            target.target_index,
        ) {
            let Some(handle) = child_browsing_context_handle_for_runtime_owner(scope, target.owner)
            else {
                abort(scope, admission, None);
                return;
            };
            seed.session_history.target_step = Some(step);
            seed.session_history.admitted_entry =
                entry_reference(scope, target.history, target.target_index);
            cross_document.push(CrossDocumentParticipant {
                owner: target.owner,
                handle,
                url,
                seed,
            });
        }
    }
    let mut prepared = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        if cross_document
            .iter()
            .any(|participant| participant.owner.strict_equals(target.owner.into()))
        {
            continue;
        }
        let Some(entry) =
            apply::prepare_local_history_entry_commit(scope, target.history, target.target_index)
        else {
            abort(scope, admission, None);
            return;
        };
        prepared.push((index, entry));
    }
    for participant in &cross_document {
        let host = unsafe { &mut *host_ptr };
        if !host.queue_deferred_child_browsing_context_navigation_from_entry_seed(
            scope,
            participant.handle,
            participant.url.as_str(),
            participant.seed.clone(),
            moli_fetch::BrowserNavigationRequestKind::HistoryTraversal,
            None,
            None,
            Some(crate::native_bridge::OwnerDispatchScope::Child(
                participant.handle,
            )),
        ) {
            for queued in &cross_document {
                host.cancel_joint_child_history_navigation(queued.handle, step);
            }
            abort(scope, admission, None);
            return;
        }
    }
    // Acceptance point: every admission and reservation passed. Installing all
    // same-Document views below runs no author callbacks and cannot fail.
    let Some(delta) = super::session_history::commit_traversal(scope, owner, &admission.plan)
    else {
        for participant in &cross_document {
            unsafe { &mut *host_ptr }
                .cancel_joint_child_history_navigation(participant.handle, step);
        }
        abort(scope, admission, None);
        return;
    };
    let applied = prepared
        .into_iter()
        .map(|(index, entry)| {
            let kind = if admission.participants[index].outcome.intercepted {
                "other"
            } else {
                "fragment"
            };
            (
                index,
                apply::commit_prepared_history_entry(scope, entry, Some(kind)),
            )
        })
        .collect::<Vec<_>>();
    deactivate(scope, admission);
    if delta != 0 {
        super::session_history::publish(
            scope,
            owner,
            moli_page_types::SessionHistoryUpdateKind::Traverse { delta },
        );
    }
    if targets.is_empty() {
        super::session_history_traversal::finish_entry(scope, owner, None);
    }
    let resolved_entry = navigation_current_entry(scope, owner)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let requester_replaces_document = cross_document
        .iter()
        .any(|participant| participant.owner.strict_equals(owner.into()));
    if !requester_replaces_document {
        results::resolve_pending_navigation_committed(scope, &admission.results, resolved_entry);
    }
    let mut completions = Vec::new();
    for (index, entry) in &applied {
        let participant = &admission.participants[*index];
        results::resolve_pending_navigation_committed(
            scope,
            &participant.results,
            entry.resolved_entry,
        );
        let outcome = participant.outcome.local(scope);
        let resolvers = traversal::finished_resolver_array(scope, &participant.results);
        let settlement = traversal::prepare_history_participant(scope, entry, &outcome, resolvers);
        completions.push((outcome, resolvers, settlement));
    }
    for (_, entry) in &applied {
        apply::dispatch_history_entry_currententrychange(scope, entry);
    }
    for (outcome, _, settlement) in &mut completions {
        traversal::run_history_participant_handlers(scope, outcome, *settlement);
    }
    // Finish all currententrychange callbacks and interception handlers before
    // script cleanup and the committed history's popstate events.
    drop(execution);
    crate::script_cleanup::perform_callback_cleanup_checkpoint(scope);
    for ((_, entry), (outcome, resolvers, settlement)) in applied.iter().zip(completions) {
        traversal::finish_history_participant(scope, entry, outcome, resolvers, settlement);
    }
    if !requester_replaces_document
        && !applied
            .iter()
            .any(|(_, entry)| entry.owner.strict_equals(owner.into()))
    {
        results::resolve_pending_navigation_finished(scope, &admission.results, resolved_entry);
    }
}
