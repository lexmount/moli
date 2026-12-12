use super::history_mutation::document_can_have_url_rewritten;
use super::history_runtime::cancel_pending_precommit_history_traversal;
use super::location_navigation::LocationNavigationKind;
use super::location_runtime::{is_same_document_fragment_navigation, location_href_slot};
use super::navigation_activation::{
    install_navigation_transition, navigation_transition_matches_resolver,
    precommit_transition_resolver_from_event, resolve_navigation_transition_committed,
    take_navigation_transition_committed_resolver,
};
use super::navigation_callbacks::{
    cancel_active_intercepted_same_document_navigation,
    cancel_pending_precommit_same_document_navigation, commit_navigation_navigate_same_document,
    queue_pending_precommit_same_document_navigation, settle_intercepted_same_document_navigation,
};
use super::navigation_entry::navigation_current_entry;
use super::navigation_entry_state::clone_navigation_entry_state;
use super::navigation_events::{
    NavigationDispatchOutcome, cancel_active_navigation_event,
    dispatch_navigation_currententrychange,
    dispatch_navigation_navigate_event_with_form_data_and_outcome, finish_navigation_precommit,
};
use super::navigation_lifecycle::settle_navigation_transition_finished_local;
use super::navigation_result::{
    cancel_active_cross_document_navigation, cancel_pending_same_document_navigation_finishes,
    cancel_pending_same_document_navigation_finishes_including_reentrant, navigation_dom_exception,
};
use super::navigation_window::{
    navigation_document_has_disabled_entries, navigation_document_is_live,
    should_dispatch_hash_change, window_location_for_holder, window_navigation_for_holder,
};
use crate::script_cleanup::ScriptExecutionScope;

fn abort_superseded_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) {
    let _ = cancel_active_navigation_event(scope, navigation);
    cancel_pending_precommit_same_document_navigation(scope, navigation);
    cancel_pending_precommit_history_traversal(scope, navigation);
    cancel_active_intercepted_same_document_navigation(scope, navigation);
    cancel_active_cross_document_navigation(scope, navigation, None);
    cancel_pending_same_document_navigation_finishes_including_reentrant(scope, navigation);
}

pub(super) fn prepare_javascript_url_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(navigation) = window_navigation_for_holder(scope, owner) else {
        return true;
    };
    let context = navigation
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let _execution = ScriptExecutionScope::enter(scope);
    abort_superseded_navigation(scope, navigation);
    // An abort listener can remove the frame or close the popup.
    navigation_document_is_live(scope, owner)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_cross_document_navigation_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    href: &str,
    navigation_type: &str,
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
    download_request: Option<&str>,
    form_data: Option<v8::Local<'s, v8::Value>>,
    can_intercept: bool,
) -> bool {
    let Some(navigation) = window_navigation_for_holder(scope, owner) else {
        return true;
    };
    let context = navigation
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let _execution = ScriptExecutionScope::enter(scope);
    if navigation_document_has_disabled_entries(scope, owner) {
        return true;
    }
    abort_superseded_navigation(scope, navigation);
    if !navigation_document_is_live(scope, owner) {
        return false;
    }
    let current_href = window_location_for_holder(scope, owner)
        .and_then(|location| location_href_slot(scope, location))
        .unwrap_or_default();
    let current_url = url::Url::parse(&current_href).ok();
    let target_url = url::Url::parse(href).ok();
    let same_document = navigation_type != "reload"
        && download_request.is_none()
        // A POST resource loads a new Document even when its URL is unchanged.
        && form_data.is_none()
        && target_url.as_ref().is_some_and(|target| {
            is_same_document_fragment_navigation(current_url.as_ref(), target)
        });
    let hash_change = same_document && should_dispatch_hash_change(&current_href, href);
    let can_intercept = can_intercept
        && current_url
            .as_ref()
            .zip(target_url.as_ref())
            .is_some_and(|(current, target)| document_can_have_url_rewritten(current, target));
    let state = if download_request.is_some() {
        Some(v8::null(scope).into())
    } else if navigation_type == "reload" {
        navigation_current_entry(scope, owner)
            .and_then(|entry| clone_navigation_entry_state(scope, entry))
    } else {
        None
    };
    let outcome = dispatch_navigation_navigate_event_with_form_data_and_outcome(
        scope,
        navigation,
        href,
        navigation_type,
        hash_change,
        same_document,
        can_intercept,
        user_initiated,
        download_request,
        state,
        None,
        form_data,
        source_element,
    );
    if outcome.abort_error.is_some() {
        return false;
    }
    if !outcome.proceed || !navigation_document_is_live(scope, owner) {
        let error = navigation_dom_exception(scope, "Navigation was canceled", "AbortError");
        finish_cross_document_navigation_error(scope, navigation, &outcome, error, &current_href);
        return false;
    }
    if let Some(error) = outcome.precommit_error {
        finish_cross_document_navigation_error(scope, navigation, &outcome, error, &current_href);
        return false;
    }
    if !outcome.intercepted {
        if !same_document && download_request.is_none() {
            super::navigation_result::track_cross_document_location_navigation(
                scope,
                navigation,
                outcome.signal,
                href,
            );
        }
        return true;
    }
    cancel_pending_same_document_navigation_finishes(scope, navigation);
    let effective_href = outcome.redirected_url.as_deref().unwrap_or(href).to_owned();
    let effective_kind = match outcome
        .redirected_history
        .as_deref()
        .unwrap_or(navigation_type)
    {
        "replace" => LocationNavigationKind::Replace,
        "reload" => LocationNavigationKind::Reload,
        _ => LocationNavigationKind::Assign,
    };
    // Browser-initiated navigations have no API method tracker supplying state.
    let effective_state = None;
    if let Some(event) = outcome.precommit_event
        && queue_pending_precommit_same_document_navigation(
            scope,
            owner,
            event,
            &outcome,
            &current_href,
            &effective_href,
            effective_kind,
            effective_state,
            None,
            None,
            None,
            None,
        )
    {
        return false;
    }
    if let Some(event) = outcome.precommit_event {
        finish_navigation_precommit(scope, event);
    }
    let transition_resolver = outcome
        .precommit_event
        .and_then(|event| precommit_transition_resolver_from_event(scope, event))
        .or_else(|| {
            navigation_current_entry(scope, owner).and_then(|from| {
                install_navigation_transition(
                    scope,
                    navigation,
                    from,
                    outcome.destination,
                    match effective_kind {
                        LocationNavigationKind::Assign => "push",
                        LocationNavigationKind::Replace => "replace",
                        LocationNavigationKind::Reload => "reload",
                    },
                )
            })
        });
    let resolved_value = commit_navigation_navigate_same_document(
        scope,
        owner,
        &current_href,
        &effective_href,
        effective_kind,
        effective_state,
        true,
    );
    if matches!(effective_kind, LocationNavigationKind::Reload) {
        let current_entry = navigation_current_entry(scope, owner);
        dispatch_navigation_currententrychange(scope, navigation, current_entry, Some("reload"));
    }
    resolve_navigation_transition_committed(scope, navigation);
    settle_intercepted_same_document_navigation(
        scope,
        navigation,
        outcome,
        None,
        None,
        None,
        transition_resolver,
        resolved_value,
        &current_href,
    );
    false
}

fn finish_cross_document_navigation_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    outcome: &NavigationDispatchOutcome<'s>,
    error: v8::Local<'s, v8::Value>,
    href: &str,
) {
    let transition_resolver = outcome
        .precommit_event
        .and_then(|event| precommit_transition_resolver_from_event(scope, event));
    let committed_resolver = transition_resolver
        .filter(|resolver| navigation_transition_matches_resolver(scope, navigation, *resolver))
        .and_then(|_| take_navigation_transition_committed_resolver(scope, navigation));
    super::navigation_page_swap::abort_navigation(
        scope,
        navigation,
        outcome.signal,
        error,
        href,
        true,
    );
    if let Some(resolver) = committed_resolver {
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
    settle_navigation_transition_finished_local(
        scope,
        navigation,
        transition_resolver,
        Some(error),
    );
}
