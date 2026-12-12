use super::navigation_activation::{
    clear_navigation_transition, navigation_transition_matches_resolver,
    resolve_navigation_transition_committed, schedule_settle_navigation_transition,
};
use super::navigation_events::{
    NAVIGATE_EVENT_SCROLL_AFTER_TRANSITION_SLOT, NAVIGATE_EVENT_SCROLL_CALLED_SLOT,
    clear_navigation_focus_reset_state, clear_navigation_scroll_state, dispatch_navigation_error,
    dispatch_navigation_success, navigation_active_scroll_event, navigation_focus_reset_state,
    navigation_scroll_target_href,
};
use super::*;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::native_bridge::element::{
    reset_document_navigation_focus, scroll_to_url_fragment_or_top,
};
use crate::{native_bridge::NavigationAttemptId, util::get_private_value};
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(plain)]
struct NavigationFinishedResolveDataDeclaration<'scope> {
    #[webapi(slot = NAVIGATION_FINISH_RESOLVE_SLOT)]
    resolve: v8::Local<'scope, v8::Function>,

    #[webapi(slot = NAVIGATION_FINISH_VALUE_SLOT)]
    value: v8::Local<'scope, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct NavigationFinishedRejectDataDeclaration<'scope> {
    #[webapi(slot = NAVIGATION_FINISH_REJECT_SLOT)]
    reject: v8::Local<'scope, v8::Function>,

    #[webapi(slot = NAVIGATION_FINISH_VALUE_SLOT)]
    value: v8::Local<'scope, v8::Value>,
}

pub(super) fn enqueue_navigation_lifecycle_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: v8::Local<'s, v8::Function>,
) {
    scope.enqueue_microtask(callback);
}

pub(super) fn begin_navigation_attempt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &'static str,
    classic_history_state: Option<moli_history::SerializedScriptValue>,
) -> Option<NavigationAttemptId> {
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    Some(unsafe { &mut *host_ptr }.begin_navigation_attempt_with_state(kind, classic_history_state))
}

pub(super) fn navigation_attempt_is_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attempt_id: NavigationAttemptId,
) -> bool {
    context_host_ptr_from_global_bridge(scope).is_some_and(|host_ptr| {
        unsafe { &*host_ptr }.navigation_lifecycle_attempt_is_active(attempt_id)
    })
}

pub(super) fn complete_navigation_attempt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attempt_id: NavigationAttemptId,
) -> Option<moli_history::SerializedScriptValue> {
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    unsafe { &mut *host_ptr }.complete_navigation_lifecycle_attempt(attempt_id)
}

pub(super) fn cancel_navigation_attempt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attempt_id: NavigationAttemptId,
) {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host_ptr }.cancel_navigation_lifecycle_attempt(attempt_id);
    }
}

pub(super) fn navigation_attempt_id_from_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<NavigationAttemptId> {
    let value = get_private_value(scope, object, slot)
        .filter(|value| !value.is_undefined())
        .or_else(|| object.get(scope, v8str(scope, slot).into()))?;
    let value = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (raw, lossless) = value.u64_value();
    lossless
        .then_some(raw)
        .and_then(NavigationAttemptId::from_raw)
}

pub(super) fn finish_navigation_success_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    href: &str,
) {
    perform_navigation_scroll_if_needed(scope, navigation, href, true);
    reset_navigation_focus_if_unchanged(scope, navigation);
    dispatch_navigation_success(scope, navigation);
}

pub(super) fn finish_navigation_error_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    error: v8::Local<'s, v8::Value>,
    href: &str,
) {
    perform_navigation_scroll_if_needed(scope, navigation, href, false);
    reset_navigation_focus_if_unchanged(scope, navigation);
    dispatch_navigation_error(scope, navigation, error, href);
}

pub(super) fn settle_navigation_committed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    resolve: v8::Local<'s, v8::Function>,
    value: v8::Local<'s, v8::Value>,
) {
    settle_navigation_finished_resolved_immediately(scope, resolve, value);
    resolve_navigation_transition_committed(scope, navigation);
}

pub(super) fn settle_navigation_finished_resolved_immediately<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolve: v8::Local<'s, v8::Function>,
    value: v8::Local<'s, v8::Value>,
) {
    let context = resolve
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let value = entry_wrappers::value_in_realm(scope, value, context);
    let receiver = v8::undefined(scope).into();
    let _ = moli_v8_util::js::pending::call(scope, resolve, receiver, &[value]);
}

pub(super) fn settle_navigation_finished_resolved_after_reactions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolve: v8::Local<'s, v8::Function>,
    value: v8::Local<'s, v8::Value>,
) {
    schedule_navigation_finished_resolve(scope, resolve, value);
}

pub(super) fn settle_navigation_finished_rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reject: v8::Local<'s, v8::Function>,
    error: v8::Local<'s, v8::Value>,
) {
    let receiver = v8::undefined(scope).into();
    let _ = moli_v8_util::js::pending::call(scope, reject, receiver, &[error]);
}

pub(super) fn settle_navigation_finished_rejected_after_reactions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reject: v8::Local<'s, v8::Function>,
    error: v8::Local<'s, v8::Value>,
) {
    let data = NavigationFinishedRejectDataDeclaration::new(reject, error)
        .bind(scope)
        .expect("navigation finished reject data should bind");
    let Some(callback) = v8::Function::builder(navigation_finished_reject_callback)
        .data(data.into())
        .build(scope)
    else {
        settle_navigation_finished_rejected(scope, reject, error);
        return;
    };
    enqueue_navigation_lifecycle_microtask(scope, callback);
}

pub(super) fn settle_navigation_transition_finished<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    transition_resolver: Option<v8::Global<v8::PromiseResolver>>,
    error: Option<v8::Local<'s, v8::Value>>,
) {
    if let Some(transition_resolver) = transition_resolver {
        let transition_resolver = v8::Local::new(scope, transition_resolver);
        settle_navigation_transition_finished_local(
            scope,
            navigation,
            Some(transition_resolver),
            error,
        );
    }
}

pub(super) fn settle_navigation_transition_finished_local<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    transition_resolver: Option<v8::Local<'s, v8::PromiseResolver>>,
    error: Option<v8::Local<'s, v8::Value>>,
) {
    if let Some(transition_resolver) = transition_resolver {
        if navigation_transition_matches_resolver(scope, navigation, transition_resolver) {
            clear_navigation_transition(scope, navigation);
        }
        schedule_settle_navigation_transition(scope, navigation, transition_resolver, error);
    }
}

pub(super) fn process_traversal_scroll<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    let is_traversal = crate::context_bootstrap::event_attribute(scope, event, "navigationType")
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .is_some_and(|value| value.to_rust_string_lossy(scope) == "traverse");
    if is_traversal {
        super::navigation_entry::restore_current_navigation_entry_scroll_position(scope, owner);
    }
    is_traversal
}

pub(super) fn perform_navigation_scroll_if_needed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    fallback_href: &str,
    succeeded: bool,
) {
    let active_event = navigation_active_scroll_event(scope, navigation);
    let target_href = navigation_scroll_target_href(scope, navigation);
    clear_navigation_scroll_state(scope, navigation);
    if !succeeded || (active_event.is_none() && fallback_href.is_empty()) {
        return;
    }
    let owner = super::navigation_window::runtime_window_owner(scope, navigation);
    let href = if let Some(event) = active_event {
        if crate::context_bootstrap::event_private_value(
            scope,
            event,
            NAVIGATE_EVENT_SCROLL_CALLED_SLOT,
        )
        .is_some_and(|value| value.is_true())
        {
            return;
        }
        if crate::context_bootstrap::event_private_value(
            scope,
            event,
            NAVIGATE_EVENT_SCROLL_AFTER_TRANSITION_SLOT,
        )
        .is_some_and(|value| !value.is_true())
        {
            return;
        }
        if process_traversal_scroll(scope, owner, event) {
            return;
        }
        let Some(target_href) = target_href.as_deref() else {
            return;
        };
        target_href
    } else {
        fallback_href
    };
    if let Ok(url) = url::Url::parse(href)
        && let Err(error) = scroll_navigated_document(scope, owner, &url)
    {
        tracing::warn!(%error, "failed to resolve navigation fragment geometry");
    }
}

// The navigation of a frame can finish in the realm of another window.
pub(super) fn scroll_navigated_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    url: &url::Url,
) -> Result<(), moli_layout::LayoutError> {
    let Some((host_ptr, document)) = window_accessors::window_current_document(scope, owner) else {
        return Ok(());
    };
    // The Navigation API falls back to the start for a missing anchor.
    if !scroll_to_url_fragment_or_top(scope, host_ptr, document, url)? {
        crate::native_bridge::element::scroll_document_to_start(scope, host_ptr, document)?;
    }
    Ok(())
}

pub(super) fn reset_navigation_focus_if_unchanged<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some((expected_epoch, user_initiated)) = navigation_focus_reset_state(scope, navigation)
    else {
        return;
    };
    clear_navigation_focus_reset_state(scope, navigation);
    let owner = super::navigation_window::runtime_window_owner(scope, navigation);
    let Some(document) =
        super::window_accessors::window_document_handle(scope, owner, unsafe { &*host_ptr })
    else {
        return;
    };
    if unsafe { &*host_ptr }.focus_changed_since(document, expected_epoch) {
        return;
    }
    reset_document_navigation_focus(scope, host_ptr, document, user_initiated);
}

const NAVIGATION_FINISH_RESOLVE_SLOT: &str = "__lmNavigationFinishResolve";
const NAVIGATION_FINISH_REJECT_SLOT: &str = "__lmNavigationFinishReject";
const NAVIGATION_FINISH_VALUE_SLOT: &str = "__lmNavigationFinishValue";

fn schedule_navigation_finished_resolve<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolve: v8::Local<'s, v8::Function>,
    value: v8::Local<'s, v8::Value>,
) {
    let data = NavigationFinishedResolveDataDeclaration::new(resolve, value)
        .bind(scope)
        .expect("navigation finished resolve data should bind");
    let Some(callback) = v8::Function::builder(navigation_finished_resolve_callback)
        .data(data.into())
        .build(scope)
    else {
        settle_navigation_finished_resolved_immediately(scope, resolve, value);
        return;
    };
    enqueue_navigation_lifecycle_microtask(scope, callback);
}

fn navigation_finished_resolve_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(data) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(resolve) = get_private_value(scope, data, NAVIGATION_FINISH_RESOLVE_SLOT)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        return;
    };
    let value = get_private_value(scope, data, NAVIGATION_FINISH_VALUE_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    settle_navigation_finished_resolved_immediately(scope, resolve, value);
}

fn navigation_finished_reject_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(data) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(reject) = get_private_value(scope, data, NAVIGATION_FINISH_REJECT_SLOT)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        return;
    };
    let error = get_private_value(scope, data, NAVIGATION_FINISH_VALUE_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let receiver = v8::undefined(scope).into();
    let _ = moli_v8_util::js::pending::call(scope, reject, receiver, &[error]);
}
