use super::history_runtime::require_fully_active_history_owner;
use super::history_runtime::state::{push_history_entry, replace_history_entry};
use super::location_navigation::LocationNavigationKind;
use super::location_runtime::{location_href_slot, sync_location_object};
use super::navigation_callbacks::{
    cancel_active_intercepted_same_document_navigation,
    cancel_pending_precommit_same_document_navigation,
    queue_pending_precommit_same_document_navigation,
};
use super::navigation_entry::{
    cache_current_history_state, copy_navigation_entry_document_id, create_navigation_entry,
    navigation_current_entry, navigation_current_entry_index, navigation_entry_key_value,
    new_navigation_entry_id, new_navigation_entry_key,
    sync_navigation_current_entry_from_history_entry,
};
use super::navigation_entry_state::clone_history_entry_state;
use super::navigation_events::{
    cancel_active_navigation_event, dispatch_navigation_currententrychange,
    dispatch_navigation_entry_dispose, dispatch_navigation_navigate_event_with_outcome,
    dispatch_navigation_success, run_navigation_precommit_deferred_handlers,
};
use super::navigation_lifecycle::finish_navigation_error_events;
use super::navigation_mutation::sync_same_document_navigation_commit;
use super::navigation_result::{
    abort_cross_document_navigation_api, cancel_pending_same_document_navigation_finishes,
    cancel_pending_same_document_navigation_finishes_including_reentrant,
    queue_same_document_navigation_success,
};
use super::navigation_serialize::sync_navigation_entry_seed_from_owner;
use super::navigation_window::{
    child_browsing_context_handle_for_runtime_owner, runtime_window_dispatch_scope,
    runtime_window_is_global, window_history_for_holder, window_location_for_holder,
    window_navigation_for_holder,
};
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::structured_clone::{deserialize_history_state, serialize_history_state};
use crate::webidl;

/// The URL/history update used by document.open() replaces the current entry
/// without running history API argument conversion or firing a navigate event.
/// A missing serialized state preserves both history.state and its snapshot.
pub(crate) fn update_history_for_document_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    url: &url::Url,
) {
    let Some(location) = window_location_for_holder(scope, window) else {
        return;
    };
    sync_location_object(scope, location, url.as_str());
    let Some(history) = window_history_for_holder(scope, window) else {
        return;
    };
    let Some(history_record) = super::history_runtime::native::history(scope, history) else {
        return;
    };
    let Some(previous_record) = history_record.borrow().current_entry().cloned() else {
        return;
    };
    let previous = entry_wrappers::for_window(scope, window, previous_record.clone());
    let mut record = previous_record.borrow().clone();
    record.url = url.as_str().to_owned();
    record.id =
        super::navigation_entry::navigation_entry_public_token(new_navigation_entry_id().as_str());
    let entry = entry_wrappers::for_window(scope, window, record.into_ref());
    let state = super::history_runtime::state::history_state_value(scope, history);
    replace_history_entry(scope, history, entry);
    cache_current_history_state(scope, history, state);
    sync_navigation_current_entry_from_history_entry(scope, window, entry);
    super::session_history::commit(
        scope,
        window,
        entry,
        moli_page_types::SessionHistoryCommit::Replace,
    );
    sync_navigation_entry_seed_from_owner(scope, window);
    if let Some(navigation) = window_navigation_for_holder(scope, window) {
        dispatch_navigation_currententrychange(scope, navigation, Some(previous), Some("replace"));
        dispatch_navigation_entry_dispose(scope, previous);
    }
}

struct ParsedHistoryMutationArgs<'s> {
    state: v8::Local<'s, v8::Value>,
    unused: String,
    url: Option<String>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "History.pushState")]
struct HistoryPushStateArgs<'s> {
    #[webidl(
        required,
        converter = "raw",
        missing_message = "Failed to execute 'pushState' on 'History': 2 arguments required."
    )]
    state: v8::Local<'s, v8::Value>,
    #[webidl(
        required,
        missing_message = "Failed to execute 'pushState' on 'History': 2 arguments required."
    )]
    unused: String,
    #[webidl(index = 2, converter = "usv_string", nullable)]
    url: Option<String>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "History.replaceState")]
struct HistoryReplaceStateArgs<'s> {
    #[webidl(
        required,
        converter = "raw",
        missing_message = "Failed to execute 'replaceState' on 'History': 2 arguments required."
    )]
    state: v8::Local<'s, v8::Value>,
    #[webidl(
        required,
        missing_message = "Failed to execute 'replaceState' on 'History': 2 arguments required."
    )]
    unused: String,
    #[webidl(index = 2, converter = "usv_string", nullable)]
    url: Option<String>,
}

#[derive(Clone, Copy)]
enum HistoryMutationKind {
    Push,
    Replace,
}

pub(super) fn history_push_state_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    mutate_history_object(scope, args.this(), &args, HistoryMutationKind::Push);
}

pub(super) fn history_replace_state_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    mutate_history_object(scope, args.this(), &args, HistoryMutationKind::Replace);
}

fn mutate_history_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    history: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    kind: HistoryMutationKind,
) {
    let Some(parsed) = parse_history_mutation_args(scope, args, kind) else {
        return;
    };
    let _ = &parsed.unused;
    let Some(owner) = require_fully_active_history_owner(scope, history) else {
        return;
    };
    let initial_empty =
        super::navigation_window::navigation_document_is_initial_empty(scope, owner);
    let kind = if initial_empty {
        HistoryMutationKind::Replace
    } else {
        effective_history_mutation_kind(scope, owner, kind)
    };
    let Some(snapshot) = serialize_history_state(scope, parsed.state) else {
        return;
    };
    let Some(location) = window_location_for_holder(scope, owner) else {
        return;
    };
    let current_href =
        location_href_slot(scope, location).unwrap_or_else(|| "about:blank".to_owned());
    let current_url = match history_document_url(scope, owner, &current_href) {
        Some(url) => url,
        None => {
            throw_history_security_error(
                scope,
                "Failed to execute 'pushState' or 'replaceState' on 'History': The current URL is invalid.",
            );
            return;
        }
    };
    let api_base_url = history_api_base_url(scope, owner, &current_url);
    let url = match parsed.url {
        Some(target) if !target.is_empty() => resolve_history_state_url(&api_base_url, &target),
        _ => Some(current_url.clone()),
    };
    let Some(url) = url else {
        throw_history_security_error(
            scope,
            "Failed to execute 'pushState' or 'replaceState' on 'History': The provided URL is invalid.",
        );
        return;
    };
    let can_rewrite = if initial_empty {
        let mut current = current_url.clone();
        let mut next = url.clone();
        current.set_fragment(None);
        next.set_fragment(None);
        current == next
    } else {
        document_can_have_url_rewritten(&current_url, &url)
    };
    if !can_rewrite {
        throw_history_security_error(
            scope,
            "Failed to execute 'pushState' or 'replaceState' on 'History': A history state object with URL of a different origin cannot be created in a document with origin.",
        );
        return;
    }

    // Admission follows argument conversion, state serialization and URL
    // validation, but precedes navigation cancellation and event dispatch.
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#shared-history-push/replace-state-steps
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return;
    };
    let Some(dispatch_scope) = runtime_window_dispatch_scope(scope, owner) else {
        return;
    };
    let Some(_admission) = unsafe { &mut *host_ptr }.begin_history_update(dispatch_scope) else {
        return;
    };

    // Web IDL conversion, serialization and URL validation must create errors in
    // the binding's realm. Only the Window's commit/dispatch machinery runs in
    // its owning context; listeners enter their own callback realms.
    let Some(context) = owner.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(state) = deserialize_history_state(scope, &snapshot) else {
        return;
    };
    let mut navigate_outcome = None;
    if let Some(navigation) = window_navigation_for_holder(scope, owner) {
        let _ = cancel_active_navigation_event(scope, navigation);
        abort_cross_document_navigation_api(scope, navigation);
        cancel_pending_precommit_same_document_navigation(scope, navigation);
        cancel_active_intercepted_same_document_navigation(scope, navigation);
        cancel_pending_same_document_navigation_finishes_including_reentrant(scope, navigation);
        let navigation_type = match kind {
            HistoryMutationKind::Push => "push",
            HistoryMutationKind::Replace => "replace",
        };
        let mut outcome = dispatch_navigation_navigate_event_with_outcome(
            scope,
            navigation,
            url.as_str(),
            navigation_type,
            false,
            true,
            true,
            false,
            None,
            Some(state),
            None,
            None,
        );
        if !outcome.proceed || outcome.abort_error.is_some() {
            return;
        }
        if let Some(error) = outcome.precommit_error {
            finish_navigation_error_events(scope, navigation, error, &current_href);
            return;
        }
        cancel_pending_same_document_navigation_finishes(scope, navigation);
        if let Some(event) = outcome.precommit_event
            && outcome.precommit_result.is_some()
        {
            outcome.classic_history_state = Some(snapshot);
            let kind = match kind {
                HistoryMutationKind::Push => LocationNavigationKind::Assign,
                HistoryMutationKind::Replace => LocationNavigationKind::Replace,
            };
            queue_pending_precommit_same_document_navigation(
                scope,
                owner,
                event,
                &outcome,
                &current_href,
                url.as_str(),
                kind,
                None,
                None,
                None,
                None,
                None,
            );
            return;
        }
        navigate_outcome = Some(outcome);
    }

    let pruned = commit_history_update(
        scope,
        owner,
        history,
        location,
        url.as_str(),
        kind,
        snapshot,
    );
    if let Some(navigation) = window_navigation_for_holder(scope, owner) {
        if navigate_outcome
            .as_ref()
            .is_some_and(|outcome| outcome.intercepted)
        {
            let mut outcome = navigate_outcome
                .take()
                .expect("checked intercepted outcome");
            if let Some(precommit_event) = outcome.precommit_event {
                let (intercept_error, intercept_result) =
                    run_navigation_precommit_deferred_handlers(scope, precommit_event);
                outcome.intercept_error = intercept_error;
                outcome.intercept_result = intercept_result.or(outcome.intercept_result);
            }
            if let Some(error) = outcome.intercept_error {
                finish_navigation_error_events(scope, navigation, error, url.as_str());
            } else {
                dispatch_navigation_success(scope, navigation);
            }
        } else {
            // History API updates preserve scroll, even when the new URL has a
            // fragment. Only queue completion, without a fragment/top fallback.
            queue_same_document_navigation_success(
                scope,
                navigation,
                navigate_outcome.as_ref().and_then(|outcome| outcome.signal),
                None,
            );
        }
    }
    for entry in pruned {
        dispatch_navigation_entry_dispose(scope, entry);
    }
}

pub(super) fn commit_deferred_history_update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    href: &str,
    kind: LocationNavigationKind,
    snapshot: moli_history::SerializedScriptValue,
) -> v8::Local<'s, v8::Value> {
    let Some(history) = window_history_for_holder(scope, owner) else {
        return v8::undefined(scope).into();
    };
    let Some(location) = window_location_for_holder(scope, owner) else {
        return v8::undefined(scope).into();
    };
    let kind = match kind {
        LocationNavigationKind::Assign => HistoryMutationKind::Push,
        LocationNavigationKind::Replace => HistoryMutationKind::Replace,
        LocationNavigationKind::Reload => unreachable!("a History API mutation cannot reload"),
    };
    for entry in commit_history_update(scope, owner, history, location, href, kind, snapshot) {
        dispatch_navigation_entry_dispose(scope, entry);
    }
    navigation_current_entry(scope, owner)
        .map(v8::Local::<v8::Value>::from)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

fn commit_history_update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    history: v8::Local<'s, v8::Object>,
    location: v8::Local<'s, v8::Object>,
    href: &str,
    kind: HistoryMutationKind,
    snapshot: moli_history::SerializedScriptValue,
) -> Vec<v8::Local<'s, v8::Object>> {
    let current_navigation_index = navigation_current_entry_index(scope, owner).unwrap_or(0);
    let previous_entry = navigation_current_entry(scope, owner);
    let mut pruned = Vec::new();
    let entry = match kind {
        HistoryMutationKind::Push => {
            let next_navigation_index = current_navigation_index + 1;
            let entry = create_navigation_entry(
                scope,
                owner,
                href,
                None,
                next_navigation_index,
                &new_navigation_entry_id(),
                &new_navigation_entry_key(),
            );
            if let Some(previous_entry) = previous_entry {
                copy_navigation_entry_document_id(scope, previous_entry, entry);
            }
            pruned = push_history_entry(scope, history, entry);
            entry
        }
        HistoryMutationKind::Replace => {
            let key = previous_entry
                .and_then(|entry| navigation_entry_key_value(scope, entry))
                .unwrap_or_else(|| new_navigation_entry_key().as_str().to_owned());
            let entry = create_navigation_entry(
                scope,
                owner,
                href,
                None,
                current_navigation_index,
                &new_navigation_entry_id(),
                &key,
            );
            if let Some(previous_entry) = previous_entry {
                copy_navigation_entry_document_id(scope, previous_entry, entry);
            }
            replace_history_entry(scope, history, entry);
            entry
        }
    };
    // Keep the pre-event serialized snapshot authoritative even if a callback
    // has modified an exposed JS value during the navigation.
    if let Some(record) = super::history_runtime::native::entry(scope, entry) {
        record.borrow_mut().history_state = Some(snapshot);
    }
    let current_state =
        clone_history_entry_state(scope, entry).unwrap_or_else(|| v8::null(scope).into());
    cache_current_history_state(scope, history, current_state);
    sync_location_object(scope, location, href);
    sync_navigation_current_entry_from_history_entry(scope, owner, entry);
    super::session_history::commit(
        scope,
        owner,
        entry,
        match kind {
            HistoryMutationKind::Push => moli_page_types::SessionHistoryCommit::Push,
            HistoryMutationKind::Replace => moli_page_types::SessionHistoryCommit::Replace,
        },
    );
    pruned.extend(super::session_history::prune_views(scope, owner));
    sync_same_document_navigation_commit(scope, owner, href, "historyApi", true);
    // A currententrychange listener may immediately start another navigation.
    // Its source Document and frame owner must already reflect this commit.
    sync_navigation_entry_seed_from_owner(scope, owner);
    if let Some(navigation) = window_navigation_for_holder(scope, owner) {
        dispatch_navigation_currententrychange(
            scope,
            navigation,
            previous_entry,
            Some(match kind {
                HistoryMutationKind::Push => "push",
                HistoryMutationKind::Replace => "replace",
            }),
        );
        if matches!(kind, HistoryMutationKind::Replace)
            && let Some(previous_entry) = previous_entry
        {
            dispatch_navigation_entry_dispose(scope, previous_entry);
        }
    }
    pruned
}

fn resolve_history_state_url(base_url: &url::Url, target: &str) -> Option<url::Url> {
    if let Ok(absolute) = url::Url::parse(target) {
        return Some(absolute);
    }
    base_url.join(target).ok()
}

fn parse_history_mutation_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    kind: HistoryMutationKind,
) -> Option<ParsedHistoryMutationArgs<'s>> {
    match kind {
        HistoryMutationKind::Push => {
            let parsed = webidl::parse_args::<HistoryPushStateArgs>(scope, args)?;
            Some(ParsedHistoryMutationArgs {
                state: parsed.state,
                unused: parsed.unused,
                url: parsed.url,
            })
        }
        HistoryMutationKind::Replace => {
            let parsed = webidl::parse_args::<HistoryReplaceStateArgs>(scope, args)?;
            Some(ParsedHistoryMutationArgs {
                state: parsed.state,
                unused: parsed.unused,
                url: parsed.url,
            })
        }
    }
}

fn history_api_base_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    current_url: &url::Url,
) -> url::Url {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return current_url.clone();
    };
    let host = unsafe { &*host_ptr };
    if runtime_window_is_global(scope, owner) {
        return host
            .dom_host()
            .document_base_url()
            .unwrap_or_else(|| current_url.clone());
    }
    if let Some(handle) = child_browsing_context_handle_for_runtime_owner(scope, owner) {
        return host
            .child_browsing_context_base_url(handle)
            .unwrap_or_else(|| current_url.clone());
    }
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, owner) {
        return host
            .lightweight_popup_request_base_url(scope, popup_id)
            .unwrap_or_else(|| current_url.clone());
    }
    current_url.clone()
}

fn history_document_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    current_href: &str,
) -> Option<url::Url> {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return url::Url::parse(current_href).ok();
    };
    let host = unsafe { &*host_ptr };
    if runtime_window_is_global(scope, owner) {
        return Some(host.document_url().clone());
    }
    if let Some(handle) = child_browsing_context_handle_for_runtime_owner(scope, owner) {
        return host.child_browsing_context_current_url(handle);
    }
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, owner) {
        if host.lightweight_popup_current_document_is_initial_empty(popup_id) {
            return url::Url::parse("about:blank").ok();
        }
        return host.lightweight_popup_document_url(popup_id);
    }
    url::Url::parse(current_href).ok()
}

fn effective_history_mutation_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    kind: HistoryMutationKind,
) -> HistoryMutationKind {
    if !matches!(kind, HistoryMutationKind::Push) {
        return kind;
    }
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return kind;
    };
    let host = unsafe { &*host_ptr };
    let is_initial_empty = child_browsing_context_handle_for_runtime_owner(scope, owner)
        .is_some_and(|handle| host.child_current_document_is_initial_empty(handle))
        || crate::native_bridge::lightweight_popup_id_from_window(scope, owner).is_some_and(
            |popup_id| host.lightweight_popup_current_document_is_initial_empty(popup_id),
        );
    if is_initial_empty {
        HistoryMutationKind::Replace
    } else {
        kind
    }
}

pub(super) fn document_can_have_url_rewritten(
    document_url: &url::Url,
    target_url: &url::Url,
) -> bool {
    if document_url.scheme() != target_url.scheme()
        || document_url.username() != target_url.username()
        || document_url.password() != target_url.password()
        || document_url.host() != target_url.host()
        || document_url.port() != target_url.port()
    {
        return false;
    }
    if matches!(target_url.scheme(), "http" | "https") {
        return true;
    }
    if target_url.scheme() == "file" {
        return document_url.path() == target_url.path();
    }
    document_url.path() == target_url.path() && document_url.query() == target_url.query()
}

fn throw_history_security_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    crate::context_bootstrap::throw_dom_exception_value(scope, message, "SecurityError");
}

#[cfg(test)]
mod tests {
    use super::document_can_have_url_rewritten;
    use url::Url;

    fn url(value: &str) -> Url {
        Url::parse(value).expect("test URL should parse")
    }

    #[test]
    fn history_url_rewrite_rules_match_url_component_boundaries() {
        let cases = [
            (
                "https://example.test/home",
                "https://example.test/shop",
                true,
            ),
            (
                "https://example.test/home",
                "https://user:pass@example.test/home",
                false,
            ),
            ("file:///path/to/x", "file:///path/to/x?search", true),
            ("file:///path/to/x", "file:///path/to/y", false),
            ("about:blank", "about:blank#hash", true),
            ("about:blank", "about:blank?search", false),
            ("about:blank", "about:srcdoc", false),
            ("data:text/html,body", "data:text/html,body#hash", true),
            ("data:text/html,body", "data:text/html,body?search", false),
            (
                "blob:https://example.test/00000000-0000-0000-0000-000000000001",
                "blob:https://example.test/00000000-0000-0000-0000-000000000001#hash",
                true,
            ),
            (
                "blob:https://example.test/00000000-0000-0000-0000-000000000001",
                "blob:https://example.test/00000000-0000-0000-0000-000000000001?search",
                false,
            ),
            (
                "blob:https://example.test/00000000-0000-0000-0000-000000000001",
                "blob:https://example.test/00000000-0000-0000-0000-000000000002",
                false,
            ),
        ];
        for (document, target, expected) in cases {
            assert_eq!(
                document_can_have_url_rewritten(&url(document), &url(target)),
                expected,
                "rewrite result for {document} -> {target}"
            );
        }
    }
}
