pub(super) use moli_webapi::navigation_values::options::NavigationNavigateHistoryKind;

use super::history_runtime::cancel_pending_precommit_history_traversal;
use super::location_runtime::{
    is_same_document_fragment_navigation, location_has_relevant_document, location_href_slot,
    resolve_location_navigation_target, sync_location_object,
};
use super::navigation_activation::install_navigation_transition;
use super::navigation_callbacks::{
    cancel_active_intercepted_same_document_navigation,
    cancel_pending_precommit_same_document_navigation,
    queue_pending_precommit_same_document_navigation,
};
use super::navigation_cancellation::clear_pending_cross_document_navigation_for_window;
use super::navigation_entry::history_state_value;
use super::navigation_entry::{
    history_index, navigation_current_entry, navigation_current_entry_index,
};
use super::navigation_entry_state::{
    clone_navigation_entry_state, navigation_entry_serialized_state,
};
use super::navigation_events::{
    NavigationDispatchOutcome, cancel_active_navigation_event,
    dispatch_cross_document_navigation_navigate_event_for_window_with_type_form_data_and_intercept,
    dispatch_navigation_navigate_event_with_form_data_and_outcome,
    dispatch_navigation_navigate_event_with_outcome, dispatch_popstate_event,
    finish_navigation_precommit, queue_hash_change_for_runtime_owner,
};
use super::navigation_lifecycle::finish_navigation_error_events;
use super::navigation_mutation::{
    apply_navigation_navigate_same_document, update_navigation_current_entry_for_same_document,
};
use super::navigation_reload::{NavigationReloadAdmission, navigation_reload_admission};
use super::navigation_result::{
    abort_cross_document_navigation_api, cancel_pending_same_document_navigation_finishes,
    cancel_pending_same_document_navigation_finishes_including_reentrant, navigation_dom_exception,
    queue_same_document_navigation_success,
};
use super::navigation_seed::history_entry_seed_for_reload;
use super::navigation_serialize::{
    apply_current_document_referrer_policy_to_entry_snapshots, serialize_history_entries,
};
use super::navigation_window::{
    child_browsing_context_handle_for_runtime_owner, navigation_document_has_disabled_entries,
    navigation_document_is_live, navigation_unload_event_active, runtime_window_is_global,
    runtime_window_owner, window_history_for_holder, window_location_for_holder,
};
use super::*;
use crate::native_bridge::{LocationNavigationSource, NavigationHistoryEntrySeed};
use crate::structured_clone::deserialize_history_state;
use crate::util::context_host_ptr_for_navigation_owner;
use moli_fetch::BrowserNavigationRequestKind;
use moli_page_types::{
    NavigationHistoryMutation, apply_child_browsing_context_navigation_to_entry_seed,
    cross_document_navigation_seed, reload_navigation_seed,
    replace_child_browsing_context_navigation_in_entry_seed,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocationNavigationKind {
    Assign,
    Replace,
    Reload,
}

#[derive(Default)]
struct LocationNavigationOptions<'s> {
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
    from_address_bar: bool,
    dispatch_child_navigate_event_for_all_kinds: bool,
    // Location uses automatic history handling. Browser, refresh and
    // Navigation API callers have already chosen their history behavior.
    auto_history: bool,
    explicit_navigation_initiator: Option<crate::runtime::RendererNavigationInitiator>,
    download_source_document: Option<crate::document_runtime::DomHandle>,
    source_can_access_target: Option<bool>,
    hyperlink: bool,
    named_hyperlink_popup: Option<crate::native_bridge::element::NamedHyperlinkPopup>,
}

pub(crate) fn resolve_cross_window_location_target(
    scope: &mut v8::PinScope<'_, '_>,
    raw: &str,
) -> Option<String> {
    let entry = scope.get_entered_or_microtask_context();
    let host = crate::util::context_host_ptr_from_context_slot(entry)
        .or_else(|| {
            scope
                .get_incumbent_context()
                .and_then(crate::util::context_host_ptr_from_context_slot)
        })
        .or_else(|| context_host_ptr_from_global_bridge(scope))?;
    super::window_runtime::parse_entered_window_api_url(scope, unsafe { &*host }, raw)
        .ok()
        .map(|url| url.to_string())
}

pub(crate) struct HyperlinkNavigationOptions {
    pub(crate) kind: LocationNavigationKind,
    pub(crate) source_document: crate::document_runtime::DomHandle,
    pub(crate) user_initiated: bool,
    pub(crate) source_can_access_target: bool,
    pub(crate) initiator: crate::runtime::RendererNavigationInitiator,
    pub(crate) named_popup: Option<crate::native_bridge::element::NamedHyperlinkPopup>,
}

pub(crate) fn navigate_location_object_for_hyperlink<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    href: &str,
    source_element: v8::Local<'s, v8::Object>,
    options: HyperlinkNavigationOptions,
) {
    navigate_location_object_with_options(
        scope,
        location,
        options.kind,
        Some(href.to_owned()),
        LocationNavigationOptions {
            source_element: Some(source_element),
            download_source_document: Some(options.source_document),
            auto_history: true,
            user_initiated: options.user_initiated,
            source_can_access_target: Some(options.source_can_access_target),
            hyperlink: true,
            explicit_navigation_initiator: Some(options.initiator),
            named_hyperlink_popup: options.named_popup,
            ..LocationNavigationOptions::default()
        },
    );
}

pub(crate) fn navigate_location_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    kind: LocationNavigationKind,
    raw_target: Option<String>,
) {
    let owner = runtime_window_owner(scope, location);
    let replaces_unloaded_document = kind == LocationNavigationKind::Assign
        && location_document_is_before_load_complete(scope, owner)
        && !context_host_ptr_for_navigation_owner(scope, owner).is_some_and(|host| {
            let host = unsafe { &*host };
            host.scope_has_transient_user_activation(location_navigation_initiator_scope(
                scope, host,
            ))
        });
    let kind = if replaces_unloaded_document {
        LocationNavigationKind::Replace
    } else {
        kind
    };
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        raw_target,
        LocationNavigationOptions {
            dispatch_child_navigate_event_for_all_kinds: replaces_unloaded_document,
            auto_history: true,
            ..LocationNavigationOptions::default()
        },
    );
}

/// Executes a navigation already classified as same-document by its caller.
/// An exact URL match must still honor the requested history mutation.
pub(crate) fn navigate_location_object_for_same_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    href: &str,
    kind: LocationNavigationKind,
) {
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        Some(href.to_owned()),
        LocationNavigationOptions::default(),
    );
}

pub(crate) fn navigate_location_object_for_element_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    href: &str,
    kind: LocationNavigationKind,
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
    source_can_access_target: bool,
) {
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        Some(href.to_owned()),
        LocationNavigationOptions {
            source_element,
            user_initiated,
            source_can_access_target: Some(source_can_access_target),
            ..LocationNavigationOptions::default()
        },
    );
}

/// Applies a browser-initiated top-level navigation that protocol already
/// classified as same-document.
///
/// Keep this as a native renderer command rather than evaluating a synthetic
/// `location = ...` expression: CDP navigation must not depend on page-visible
/// properties being unmodified.
pub(crate) fn navigate_top_level_same_document_from_browser(
    scope: &mut v8::PinScope<'_, '_>,
    target: String,
    replace_current: bool,
) -> bool {
    navigate_top_level_same_document(
        scope,
        target,
        replace_current,
        LocationNavigationOptions::default(),
    )
}

fn navigate_top_level_same_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: String,
    replace_current: bool,
    options: LocationNavigationOptions<'s>,
) -> bool {
    let kind = if replace_current {
        LocationNavigationKind::Replace
    } else {
        LocationNavigationKind::Assign
    };
    let owner = scope.get_current_context().global(scope);
    let Some(location) = window_location_for_holder(scope, owner) else {
        return false;
    };
    let Some(current_href) = location_href_slot(scope, location) else {
        return false;
    };
    let Some(resolved) =
        resolve_location_navigation_target(scope, &current_href, kind, Some(target.clone()))
    else {
        return false;
    };
    let current = url::Url::parse(&current_href).ok();
    if !is_same_document_fragment_navigation(current.as_ref(), &resolved) {
        return false;
    }

    navigate_location_object_with_options(scope, location, kind, Some(target), options);
    true
}

pub(crate) fn queue_related_popup_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    target: url::Url,
    same_origin: bool,
    navigation_source: LocationNavigationSource,
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
) {
    let Some(context) = window.get_creation_context(scope) else {
        return;
    };
    let Some(host) = crate::util::context_host_ptr_from_context_slot(context) else {
        return;
    };
    let can_dispatch_navigate_event =
        same_origin && crate::native_bridge::caller_can_access_window(scope, window);
    let scope = &mut v8::ContextScope::new(scope, context);
    let window = context.global(scope);
    if navigation_unload_event_active(scope, window) {
        return;
    }
    let current_url = unsafe { &*host }.document_url().clone();
    let initial_empty =
        super::navigation_window::navigation_document_is_initial_empty(scope, window);
    let replace_current = initial_empty || (same_origin && current_url == target);
    if same_origin
        && navigate_top_level_same_document(
            scope,
            target.to_string(),
            replace_current,
            LocationNavigationOptions {
                source_element: source_element.filter(|_| can_dispatch_navigate_event),
                user_initiated: can_dispatch_navigate_event && user_initiated,
                ..Default::default()
            },
        )
    {
        return;
    }
    let kind = if replace_current {
        LocationNavigationKind::Replace
    } else {
        LocationNavigationKind::Assign
    };
    // Same-origin access is checked in the source realm before entering the
    // target context. The initial about:blank Document has no navigate event.
    let navigate_event = (can_dispatch_navigate_event
        && !initial_empty
        && matches!(
            target.scheme(),
            "about" | "blob" | "data" | "file" | "http" | "https"
        ))
    .then(|| LocationNavigateEvent {
        form_data: None,
        source_element,
        user_initiated,
        can_intercept: can_intercept_navigation(&current_url, &target),
    });
    navigate_top_level_cross_document_location(
        scope,
        window,
        current_url.as_str(),
        target,
        kind,
        navigate_event,
        Some(navigation_source),
        false,
        None,
        None,
    );
}

#[cfg(feature = "molio")]
pub(crate) fn navigate_top_level_from_browser(
    scope: &mut v8::PinScope<'_, '_>,
    target: Option<String>,
) -> bool {
    if let Some(target) = target.as_ref()
        && navigate_top_level_same_document_from_browser(scope, target.clone(), false)
    {
        return true;
    }
    let window = scope.get_current_context().global(scope);
    let Some(location) = window_location_for_holder(scope, window) else {
        return false;
    };
    let kind = if target.is_some() {
        LocationNavigationKind::Assign
    } else {
        LocationNavigationKind::Reload
    };
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        target,
        LocationNavigationOptions {
            from_address_bar: true,
            ..Default::default()
        },
    );
    context_host_ptr_from_global_bridge(scope)
        .is_some_and(|host_ptr| unsafe { &*host_ptr }.has_pending_location_navigation())
}

pub(crate) fn meta_refresh_navigation_kind(
    current_url: &url::Url,
    target_url: &url::Url,
    delay_ms: u32,
) -> LocationNavigationKind {
    if moli_url::equal_ignoring_fragment(current_url, target_url) {
        if target_url.fragment().is_some() {
            LocationNavigationKind::Assign
        } else {
            LocationNavigationKind::Reload
        }
    } else if delay_ms <= 1_000 {
        LocationNavigationKind::Replace
    } else {
        LocationNavigationKind::Assign
    }
}

/// Activates a top-level refresh through the normal Location/Navigation path.
/// This preserves reload/replace history semantics and page-visible navigate
/// cancellation instead of writing a browser handoff directly.
pub(crate) fn navigate_top_level_meta_refresh(
    scope: &mut v8::PinScope<'_, '_>,
    target: &url::Url,
    delay_ms: u32,
) -> bool {
    let window = scope.get_current_context().global(scope);
    let Some(location) = window_location_for_holder(scope, window) else {
        return false;
    };
    let Some(current_href) = location_href_slot(scope, location) else {
        return false;
    };
    let Some(current_url) = url::Url::parse(&current_href).ok() else {
        return false;
    };
    let kind = meta_refresh_navigation_kind(&current_url, target, delay_ms);
    let same_document_fragment = kind == LocationNavigationKind::Assign
        && is_same_document_fragment_navigation(Some(&current_url), target);
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        Some(target.to_string()),
        LocationNavigationOptions::default(),
    );
    context_host_ptr_from_global_bridge(scope)
        .is_some_and(|host_ptr| unsafe { &*host_ptr }.has_pending_location_navigation())
        || (same_document_fragment
            && location_href_slot(scope, location).as_deref() == Some(target.as_str()))
}

/// Classify a delayed child refresh against the URL at execution time, including
/// exact fragment targets that must keep the current Document.
pub(crate) fn navigate_child_meta_refresh<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    target: &url::Url,
    delay_ms: u32,
    initiator: crate::runtime::RendererNavigationInitiator,
) {
    let Some(current_href) = location_href_slot(scope, location) else {
        return;
    };
    let Ok(current_url) = url::Url::parse(&current_href) else {
        return;
    };
    let kind = meta_refresh_navigation_kind(&current_url, target, delay_ms);
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        Some(target.to_string()),
        LocationNavigationOptions {
            dispatch_child_navigate_event_for_all_kinds: true,
            explicit_navigation_initiator: Some(initiator),
            ..LocationNavigationOptions::default()
        },
    );
}

pub(crate) fn navigate_location_object_with_source_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    kind: LocationNavigationKind,
    raw_target: Option<String>,
    source_element: Option<v8::Local<'s, v8::Object>>,
    source_document: Option<crate::document_runtime::DomHandle>,
) {
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        raw_target,
        LocationNavigationOptions {
            source_element,
            dispatch_child_navigate_event_for_all_kinds: true,
            download_source_document: source_document,
            ..Default::default()
        },
    );
}

pub(crate) fn navigate_location_object_with_child_navigate_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    kind: LocationNavigationKind,
    raw_target: Option<String>,
) {
    navigate_location_object_with_options(
        scope,
        location,
        kind,
        raw_target,
        LocationNavigationOptions {
            dispatch_child_navigate_event_for_all_kinds: true,
            auto_history: true,
            ..Default::default()
        },
    );
}

fn navigate_location_object_with_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Object>,
    kind: LocationNavigationKind,
    raw_target: Option<String>,
    options: LocationNavigationOptions<'s>,
) {
    if let Some(context) = location.get_creation_context(scope)
        && context != scope.get_current_context()
        && is_native_location(scope, location)
        && crate::util::context_host_ptr_from_context_slot(context)
            != context_host_ptr_from_global_bridge(scope)
    {
        // URL parsing retains the entry settings before entering the native
        // receiver's realm. The incumbent source remains available for the
        // initiator, origin and about-document inheritance checks below.
        let raw_target =
            raw_target.map(|raw| resolve_cross_window_location_target(scope, &raw).unwrap_or(raw));
        let scope = &mut v8::ContextScope::new(scope, context);
        navigate_location_object_with_options(scope, location, kind, raw_target, options);
        return;
    }
    let LocationNavigationOptions {
        source_element,
        user_initiated,
        from_address_bar,
        dispatch_child_navigate_event_for_all_kinds,
        auto_history,
        explicit_navigation_initiator,
        download_source_document,
        source_can_access_target,
        hyperlink,
        named_hyperlink_popup,
    } = options;
    // The Location setters and methods return before URL parsing when their
    // relevant Document is null, including when argument conversion removed it.
    if !location_has_relevant_document(scope, location) {
        return;
    }
    let owner = runtime_window_owner(scope, location);
    if let Some(context) = location.get_creation_context(scope)
        && let Some(host_ptr) = crate::util::context_host_ptr_from_context_slot(context)
    {
        let host = unsafe { &*host_ptr };
        if host
            .window_execution_context_identity_for_access_check(context)
            .is_none_or(|identity| !host.window_execution_context_identity_is_current(identity))
        {
            return;
        }
    }
    let location = window_location_for_holder(scope, owner).unwrap_or(location);
    let current_href = location_href_slot(scope, location).unwrap_or_default();
    let current_url = url::Url::parse(&current_href).ok();
    let resolved = match resolve_location_navigation_target(scope, &current_href, kind, raw_target)
    {
        Some(url) => url,
        None => {
            // Location APIs report an invalid URL synchronously. Element activation
            // resolves its target before entering this boundary and silently aborts
            // if an unresolved target nevertheless reaches it.
            if source_element.is_none() && !matches!(kind, LocationNavigationKind::Reload) {
                crate::context_bootstrap::throw_dom_exception_value(
                    scope,
                    "The provided value is not a valid URL.",
                    "SyntaxError",
                );
            }
            return;
        }
    };
    // Freeze the incumbent Document before navigation events can run script.
    let explicit_initiator_url = explicit_navigation_initiator
        .as_ref()
        .map(|source| source.url().clone());
    let navigation_source = match (kind, download_source_document, resolved.scheme()) {
        (_, Some(document), "file") => context_host_ptr_for_navigation_owner(scope, owner)
            .and_then(|host_ptr| {
                let host = unsafe { &*host_ptr };
                let source = host.owner_dispatch_scope_for_node(document)?;
                host.local_file_navigation_source(source)
            }),
        (LocationNavigationKind::Assign, _, "http" | "https" | "file") if from_address_bar => {
            Some(LocationNavigationSource::BrowserUi)
        }
        (LocationNavigationKind::Reload, _, scheme) if scheme != "file" => None,
        _ => {
            let captured = capture_location_navigation_source(scope, owner, &resolved);
            match (explicit_navigation_initiator, captured) {
                (Some(initiator), captured)
                    if resolved.scheme() != "file" || initiator.allows_local_file_navigation() =>
                {
                    Some(LocationNavigationSource::Document {
                        initiator,
                        initial_document_environment: captured.and_then(|source| match source {
                            LocationNavigationSource::Document {
                                initial_document_environment,
                                ..
                            } => initial_document_environment,
                            LocationNavigationSource::BrowserUi => None,
                        }),
                    })
                }
                (Some(_), _) => None,
                (None, captured) => captured,
            }
        }
    };
    if resolved.scheme() == "javascript" {
        let source_context = scope
            .get_incumbent_context()
            .unwrap_or_else(|| scope.get_entered_or_microtask_context());
        let source_context = v8::Local::new(scope, source_context);
        if let Some(source_host) = crate::util::context_host_ptr_from_context_slot(source_context) {
            let host = unsafe { &mut *source_host };
            let dispatch = host
                .window_execution_context_identity_for_access_check(source_context)
                .map(|identity| identity.dispatch_scope())
                .unwrap_or(crate::native_bridge::OwnerDispatchScope::Top);
            let scope = &mut v8::ContextScope::new(scope, source_context);
            if !host.allows_inline_javascript_navigation_by_csp(
                scope,
                dispatch,
                &crate::javascript_url::csp_source(&resolved),
            ) {
                return;
            }
        }
    }
    let exact_same_href = current_href == resolved.as_str();
    let about_document_state = context_host_ptr_from_global_bridge(scope).and_then(|host_ptr| {
        let host = unsafe { &*host_ptr };
        let source_handle = source_element
            .and_then(|element| {
                crate::native_bridge::node_runtime_and_handle_from_object(scope, element).ok()
            })
            .map(|(_, handle)| handle);
        host.capture_about_document_state(
            location_navigation_initiator_scope(scope, host),
            &resolved,
            source_handle,
        )
    });
    let owner = runtime_window_owner(scope, location);
    let source_can_access_target = source_can_access_target.unwrap_or_else(|| {
        if runtime_window_is_global(scope, owner)
            && let Some(context) = owner.get_creation_context(scope)
        {
            let source = scope
                .get_incumbent_context()
                .unwrap_or_else(|| scope.get_current_context());
            return crate::native_bridge::window_contexts_allow_access(scope, source, context);
        }
        let Some(host_ptr) = context_host_ptr_for_navigation_owner(scope, owner) else {
            return true;
        };
        let Some(target) = super::navigation_window::runtime_window_dispatch_scope(scope, owner)
        else {
            return true;
        };
        let host = unsafe { &*host_ptr };
        host.window_scopes_have_same_origin_domain(
            location_navigation_initiator_scope(scope, host),
            target,
        )
    });
    // Child navigations capture the source origin and recheck the target when
    // their queued task executes. Preserve that check instead of rejecting the
    // Location write synchronously as for a top-level related Page.
    if resolved.scheme() == "javascript"
        && !source_can_access_target
        && runtime_window_is_global(scope, owner)
    {
        crate::native_bridge::throw_cross_origin_location_security_error(scope);
        return;
    }
    let event_source_element = source_element.filter(|_| source_can_access_target);
    if navigation_unload_event_active(scope, owner)
        || super::navigation_cancellation::window_navigation_is_stopping(scope, owner)
    {
        return;
    }
    if blocks_ancestor_location_navigation(scope, owner, &resolved) {
        crate::context_bootstrap::throw_dom_exception_value(
            scope,
            "The source frame is not allowed to navigate this ancestor browsing context.",
            "SecurityError",
        );
        return;
    }
    if matches!(kind, LocationNavigationKind::Reload)
        && matches!(
            navigation_reload_admission(scope, owner),
            NavigationReloadAdmission::PendingInitialAttributeNavigation
        )
    {
        return;
    }
    let popup_id = crate::native_bridge::lightweight_popup_id_from_window(scope, owner);
    // Replacing an entry and replacing a Document are separate decisions.
    // An automatic same-URL navigation replaces the entry in either case.
    let replace_same_url = kind == LocationNavigationKind::Assign
        && exact_same_href
        && popup_id.map_or(auto_history && source_can_access_target, |popup_id| {
            context_host_ptr_from_global_bridge(scope).is_some_and(|host_ptr| {
                let host = unsafe { &*host_ptr };
                host.window_scopes_have_same_origin(
                    location_navigation_initiator_scope(scope, host),
                    crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id),
                )
            })
        });
    let kind = if replace_same_url {
        LocationNavigationKind::Replace
    } else {
        kind
    };
    // The hash setter filters equivalent fragments before navigation. Full
    // URL assignments and fragment references still navigate to the anchor
    // when the resolved URL exactly matches the current one.
    if !matches!(kind, LocationNavigationKind::Reload)
        && is_same_document_fragment_navigation(current_url.as_ref(), &resolved)
    {
        let popup_document_owner = popup_id.and_then(|popup_id| {
            context_host_ptr_from_global_bridge(scope).and_then(|host_ptr| {
                unsafe { &*host_ptr }.current_lightweight_popup_document_owner(popup_id)
            })
        });
        let entries_disabled = navigation_document_has_disabled_entries(scope, owner);
        let navigation = if entries_disabled {
            None
        } else {
            super::navigation_window::window_navigation_for_holder(scope, owner)
        };
        let child_handle = if runtime_window_is_global(scope, owner) {
            None
        } else {
            child_browsing_context_handle_for_runtime_owner(scope, owner)
        };
        // Fragment navigations never install a new child Document, but
        // navigating still cancels a deferred iframe attribute navigation.
        if let Some(handle) = child_handle
            && let Some(host_ptr) = context_host_ptr_for_navigation_owner(scope, owner)
        {
            unsafe { &mut *host_ptr }.cancel_deferred_iframe_navigation(handle);
        }
        let cross_origin_child =
            child_handle
                .filter(|_| !source_can_access_target)
                .and_then(|handle| {
                    let host_ptr = context_host_ptr_for_navigation_owner(scope, owner)?;
                    let document =
                        unsafe { &*host_ptr }.current_child_document_task_owner(handle)?;
                    Some((handle, document))
                });
        let replaces_initial_about_blank =
            super::navigation_window::navigation_document_is_initial_empty(scope, owner)
                || child_handle.is_some_and(|handle| {
                    context_host_ptr_for_navigation_owner(scope, owner).is_some_and(|host_ptr| {
                        unsafe { &*host_ptr }.child_current_document_is_initial_empty(handle)
                    })
                })
                || popup_id.is_some_and(|popup_id| {
                    context_host_ptr_for_navigation_owner(scope, owner).is_some_and(|host_ptr| {
                        unsafe { &*host_ptr }
                            .lightweight_popup_current_document_is_initial_empty(popup_id)
                    })
                });
        let effective_kind = match kind {
            LocationNavigationKind::Assign if replaces_initial_about_blank => {
                LocationNavigationKind::Replace
            }
            _ => kind,
        };
        let navigation_type = match effective_kind {
            LocationNavigationKind::Assign => "push",
            LocationNavigationKind::Replace => "replace",
            LocationNavigationKind::Reload => "reload",
        };
        // A navigate listener can mutate the previous entry before the commit.
        let fragment_state = navigation
            .and_then(|_| navigation_current_entry(scope, owner))
            .and_then(|entry| navigation_entry_serialized_state(scope, entry));
        let destination_state = fragment_state
            .as_ref()
            .and_then(|state| deserialize_history_state(scope, state));
        let mut navigate_outcome = navigation.map(|navigation| {
            let _ = cancel_active_navigation_event(scope, navigation);
            abort_cross_document_navigation_api(scope, navigation);
            cancel_pending_precommit_same_document_navigation(scope, navigation);
            cancel_pending_precommit_history_traversal(scope, navigation);
            cancel_active_intercepted_same_document_navigation(scope, navigation);
            cancel_pending_same_document_navigation_finishes_including_reentrant(scope, navigation);
            let state = destination_state.unwrap_or_else(|| v8::undefined(scope).into());
            dispatch_navigation_navigate_event_with_outcome(
                scope,
                navigation,
                resolved.as_str(),
                navigation_type,
                super::navigation_window::should_dispatch_hash_change(
                    &current_href,
                    resolved.as_str(),
                ),
                true,
                true,
                user_initiated,
                None,
                Some(state),
                None,
                event_source_element,
            )
        });
        if navigate_outcome
            .as_ref()
            .and_then(|outcome| outcome.abort_error)
            .is_some()
        {
            return;
        }
        // Detect a close/removal from navigate handlers. Disabled entries have
        // no such callback, and a popup's retained Document can still accept a
        // fragment change before its queued close task retires the Document.
        if !location_has_relevant_document(scope, location)
            || (navigate_outcome.is_some() && !navigation_document_is_live(scope, owner))
        {
            return;
        }
        if let Some(document_owner) = popup_document_owner
            && !context_host_ptr_from_global_bridge(scope).is_some_and(|host_ptr| {
                unsafe { &*host_ptr }.lightweight_popup_document_owner_is_current(document_owner)
            })
        {
            return;
        }
        if navigate_outcome
            .as_ref()
            .is_some_and(|outcome| !outcome.proceed)
        {
            return;
        }
        if let Some(navigation) = navigation {
            cancel_pending_same_document_navigation_finishes(scope, navigation);
        }
        if navigate_outcome
            .as_ref()
            .is_some_and(|outcome| outcome.intercepted)
        {
            clear_pending_cross_document_navigation_for_window(scope, owner, false);
        }
        if let Some(outcome) = navigate_outcome.as_ref()
            && let Some(event) = outcome.precommit_event
        {
            let redirected_kind = match outcome.redirected_history.as_deref() {
                Some("replace") => LocationNavigationKind::Replace,
                Some("push") => LocationNavigationKind::Assign,
                _ => effective_kind,
            };
            if queue_pending_precommit_same_document_navigation(
                scope,
                owner,
                event,
                outcome,
                &current_href,
                outcome
                    .redirected_url
                    .as_deref()
                    .unwrap_or(resolved.as_str()),
                redirected_kind,
                destination_state,
                None,
                None,
                None,
                None,
            ) {
                return;
            }
            finish_navigation_precommit(scope, event);
        }
        let transition_resolver = navigation.and_then(|navigation| {
            navigate_outcome
                .as_ref()
                .is_some_and(|outcome| outcome.intercepted)
                .then(|| {
                    navigation_current_entry(scope, owner).and_then(|from| {
                        install_navigation_transition(
                            scope,
                            navigation,
                            from,
                            navigate_outcome
                                .as_ref()
                                .and_then(|outcome| outcome.destination),
                            navigation_type,
                        )
                    })
                })
                .flatten()
        });
        let intercepted = navigate_outcome
            .as_ref()
            .is_some_and(|outcome| outcome.intercepted);
        let protocol_navigation_type = if intercepted { "other" } else { "fragment" };
        sync_location_object(scope, location, resolved.as_str());
        if entries_disabled {
            apply_navigation_navigate_same_document(
                scope,
                owner,
                resolved.as_str(),
                effective_kind,
                None,
                protocol_navigation_type,
            );
        } else {
            update_navigation_current_entry_for_same_document(
                scope,
                owner,
                resolved.as_str(),
                effective_kind,
                fragment_state,
                protocol_navigation_type,
            );
        }
        if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
            if !location_has_relevant_document(scope, location)
                || !navigation_document_is_live(scope, owner)
            {
                return;
            }
            if let Some(document_owner) = popup_document_owner
                && !unsafe { &*host_ptr }
                    .lightweight_popup_document_owner_is_current(document_owner)
            {
                return;
            }
            let state = window_history_for_holder(scope, owner)
                .map(|history| history_state_value(scope, history))
                .unwrap_or_else(|| v8::null(scope).into());
            dispatch_popstate_event(scope, host_ptr, owner, state);
            if !location_has_relevant_document(scope, location)
                || !navigation_document_is_live(scope, owner)
            {
                return;
            }
            if let Some(document_owner) = popup_document_owner
                && !unsafe { &*host_ptr }
                    .lightweight_popup_document_owner_is_current(document_owner)
            {
                return;
            }
            queue_hash_change_for_runtime_owner(
                scope,
                owner,
                Some(&current_href),
                resolved.as_str(),
            );
            if !intercepted
                && let Some((handle, document_owner)) = cross_origin_child
                && location_href_slot(scope, location).as_deref() == Some(resolved.as_str())
            {
                unsafe { &mut *host_ptr }.queue_cross_origin_child_fragment_load(
                    scope,
                    handle,
                    document_owner,
                );
            }
        }
        if let Some(navigation) = navigation
            && let Some(outcome) = navigate_outcome.take_if(|outcome| outcome.intercepted)
        {
            settle_location_intercepted_same_document_navigation(
                scope,
                navigation,
                outcome,
                transition_resolver,
                &current_href,
            );
            return;
        }

        if location_href_slot(scope, location).as_deref() != Some(resolved.as_str()) {
            return;
        }
        // Commit the URL and fire popstate before the synchronous fragment scroll.
        // A second scroll at navigatesuccess would overwrite subsequent script scrolls.
        // Opaque origins take this same path without Navigation API events.
        if let Some((host, document)) =
            super::window_accessors::window_current_document(scope, owner)
            && let Err(error) = crate::native_bridge::element::scroll_to_url_fragment_or_top(
                scope, host, document, &resolved,
            )
        {
            crate::native_bridge::element::throw_scroll_layout_error(
                scope,
                "fragment navigation",
                error,
            );
            return;
        }
        if location_href_slot(scope, location).as_deref() != Some(resolved.as_str())
            || !location_has_relevant_document(scope, location)
            || !navigation_document_is_live(scope, owner)
        {
            return;
        }
        if let Some(navigation) = navigation {
            queue_same_document_navigation_success(
                scope,
                navigation,
                navigate_outcome.as_ref().and_then(|outcome| outcome.signal),
            );
        }
        return;
    }

    // Child frames and popups skip navigate event dispatch for javascript:
    // URLs, but the new navigation still supersedes the old one before evaluation.
    if resolved.scheme() == "javascript"
        && !runtime_window_is_global(scope, owner)
        && !super::navigation_interception::prepare_javascript_url_navigation(scope, owner)
    {
        return;
    }

    if let Some(popup_id) = popup_id
        && resolved.scheme() == "javascript"
    {
        if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
            if let Some(popup) = named_hyperlink_popup {
                popup.navigate(scope, host_ptr, resolved.as_str());
            } else {
                let _ = unsafe { &mut *host_ptr }
                    .navigate_lightweight_popup_window_to_url(scope, popup_id, resolved, kind);
            }
        }
        return;
    }

    let kind = if kind == LocationNavigationKind::Assign
        && resolved.scheme() != "javascript"
        && runtime_window_is_global(scope, owner)
        && context_host_ptr_for_navigation_owner(scope, owner)
            .is_some_and(|host| unsafe { &*host }.main_document_is_initial_empty())
    {
        LocationNavigationKind::Replace
    } else {
        kind
    };
    let can_intercept = current_url
        .as_ref()
        .is_some_and(|current| can_intercept_navigation(current, &resolved));
    let child_handle = if runtime_window_is_global(scope, owner) {
        None
    } else {
        child_browsing_context_handle_for_runtime_owner(scope, owner)
    };
    if popup_id.is_none()
        && let Some(handle) = child_handle
    {
        if resolved.scheme() == "file" && navigation_source.is_none() {
            return;
        }
        let is_javascript_url = resolved.scheme() == "javascript";
        let host_ptr = context_host_ptr_for_navigation_owner(scope, owner);
        // Check before publishing Location or changing the entry in the child Window.
        if host_ptr.is_some_and(|host_ptr| {
            !unsafe { &*host_ptr }.child_navigation_url_is_handled(&resolved)
        }) {
            return;
        }
        let replaces_initial_empty_document = !is_javascript_url
            && matches!(kind, LocationNavigationKind::Assign)
            && host_ptr.is_some_and(|host_ptr| {
                unsafe { &*host_ptr }.child_current_document_is_initial_empty(handle)
            });
        let kind = if replaces_initial_empty_document {
            LocationNavigationKind::Replace
        } else {
            kind
        };
        if (matches!(kind, LocationNavigationKind::Assign)
            || replace_same_url
            || dispatch_child_navigate_event_for_all_kinds)
            && source_can_access_target
            && !is_javascript_url
            && let Some(window) = window_for_child_cross_document_location_navigation(scope, owner)
            && !dispatch_cross_document_navigation_navigate_event_for_window_with_type_form_data_and_intercept(
                scope,
                window,
                resolved.as_str(),
                match kind {
                    LocationNavigationKind::Assign => "push",
                    LocationNavigationKind::Replace => "replace",
                    LocationNavigationKind::Reload => "reload",
                },
                event_source_element,
                user_initiated,
                None,
                None,
                can_intercept,
            )
        {
            return;
        }
        if let Some(host_ptr) = host_ptr {
            let host = unsafe { &mut *host_ptr };
            let initiator_url =
                explicit_initiator_url.or_else(|| location_navigation_initiator_url(scope, host));
            let initiator = location_navigation_initiator_scope(scope, host);
            let queued = if is_javascript_url {
                host.queue_child_browsing_context_navigation_without_seed_update(
                    scope,
                    handle,
                    resolved.as_str(),
                    initiator_url,
                    Some(initiator),
                )
            } else {
                // A cross-document navigation only prepares the next history
                // entry. The old Document's Location, history state and entry
                // identity remain visible until the replacement commits.
                let entry_seed =
                    child_history_entry_seed_for_location(host, handle, &resolved, kind);
                if let Some(entry_seed) = entry_seed {
                    host.queue_deferred_child_browsing_context_navigation_from_entry_seed(
                        scope,
                        handle,
                        resolved.as_str(),
                        entry_seed,
                        if matches!(kind, LocationNavigationKind::Reload) {
                            moli_fetch::BrowserNavigationRequestKind::Reload
                        } else {
                            moli_fetch::BrowserNavigationRequestKind::Navigate
                        },
                        initiator_url,
                        navigation_source.as_ref().and_then(|source| match source {
                            LocationNavigationSource::Document { initiator, .. } => {
                                Some(initiator.clone())
                            }
                            LocationNavigationSource::BrowserUi => None,
                        }),
                        Some(initiator),
                    )
                } else {
                    false
                }
            };
            if queued && let Some(document) = download_source_document {
                host.set_pending_child_navigation_download_source(handle, document);
            }
            if queued
                && !is_javascript_url
                && let Some(navigation_load) = host.current_child_navigation_load(handle)
            {
                host.check_child_navigation_beforeunload(scope, handle, navigation_load);
            }
        }
        return;
    }

    let browser_owned_hyperlink = hyperlink && !exact_same_href;
    let navigate_event = source_can_access_target.then(|| LocationNavigateEvent {
        form_data: None,
        source_element: event_source_element,
        user_initiated,
        can_intercept: current_url.as_ref().is_some_and(|current| {
            super::history_mutation::document_can_have_url_rewritten(current, &resolved)
        }),
    });
    navigate_top_level_cross_document_location(
        scope,
        owner,
        &current_href,
        resolved,
        kind,
        navigate_event,
        navigation_source,
        browser_owned_hyperlink,
        named_hyperlink_popup,
        about_document_state,
    );
}

// Interception can turn a cross-document load into a same-document URL change.
// Use the destination Window's current URL even when another Window initiated it.
pub(super) fn can_intercept_navigation(current: &url::Url, target: &url::Url) -> bool {
    if matches!(current.scheme(), "http" | "https") {
        // The normalized prefix includes the scheme, credentials, host and port.
        // A blob URL can have the same origin but cannot replace this URL.
        current[..url::Position::BeforePath] == target[..url::Position::BeforePath]
    } else {
        moli_url::equal_ignoring_fragment(current, target)
    }
}

struct LocationNavigateEvent<'s> {
    form_data: Option<v8::Local<'s, v8::Value>>,
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
    can_intercept: bool,
}

fn navigate_top_level_cross_document_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    current_href: &str,
    resolved: url::Url,
    kind: LocationNavigationKind,
    navigate_event: Option<LocationNavigateEvent<'s>>,
    navigation_source: Option<LocationNavigationSource>,
    browser_owned_hyperlink: bool,
    named_hyperlink_popup: Option<crate::native_bridge::element::NamedHyperlinkPopup>,
    about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
) {
    let popup_id = crate::native_bridge::lightweight_popup_id_from_window(scope, owner);
    if !begin_top_level_navigation(scope, owner, current_href, &resolved, kind, navigate_event) {
        return;
    }

    if let Some(popup_id) = popup_id {
        if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
            if let Some(popup) = named_hyperlink_popup {
                popup.navigate(scope, host_ptr, resolved.as_str());
            } else {
                let _ = unsafe { &mut *host_ptr }
                    .navigate_lightweight_popup_window_to_url(scope, popup_id, resolved, kind);
            }
        }
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    if resolved.scheme() != "javascript"
        && !unsafe { &mut *host_ptr }.dispatch_main_document_tree_beforeunload(scope)
    {
        return;
    }
    let history_mutation = match kind {
        LocationNavigationKind::Assign => Some(NavigationHistoryMutation::Push),
        LocationNavigationKind::Replace => Some(NavigationHistoryMutation::Replace),
        LocationNavigationKind::Reload => None,
    };
    let entry_seed = if browser_owned_hyperlink {
        None
    } else {
        history_entry_seed_for_location_kind(scope, owner, &resolved, kind)
    };

    // Location keeps the address of the current Document until the new one
    // commits. Script can still change that address in the meantime.
    let host = unsafe { &mut *host_ptr };
    host.record_pending_location_navigation_with_kind(
        resolved,
        entry_seed,
        if matches!(kind, LocationNavigationKind::Reload) {
            BrowserNavigationRequestKind::Reload
        } else {
            BrowserNavigationRequestKind::Navigate
        },
        navigation_source,
        about_document_state,
    );
    if let Some(mutation) = history_mutation {
        host.set_pending_location_navigation_history(mutation);
    }
}

/// Cross-origin Location functions are borrowable onto any concrete Location.
/// Validate the native wrapper instead of the function's original receiver.
pub(crate) fn is_native_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    let receiver = moli_webapi_declare::web_api_object_target(scope, receiver).unwrap_or(receiver);
    crate::util::get_private_value(scope, receiver, WINDOW_LOCATION_HREF_SLOT).is_some()
}

pub(crate) fn navigate_borrowed_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    kind: LocationNavigationKind,
) -> bool {
    if !is_native_location(scope, receiver) {
        return false;
    }
    if kind == LocationNavigationKind::Assign {
        let _ = super::location_runtime::set_location_href(scope, receiver, value);
        return true;
    }
    let raw = match crate::webidl::convert::<crate::webidl::UsvString>(
        scope,
        value,
        crate::webidl::Context::member("Location", "href"),
    ) {
        Ok(value) => value.0,
        Err(error) => {
            crate::webidl::throw_error(scope, &error);
            return true;
        }
    };
    // The navigation algorithm resolves the native receiver's owner itself.
    // Preserve the caller's entry/incumbent settings and exception Realm until
    // that boundary has captured them.
    navigate_location_object_with_child_navigate_event(scope, receiver, kind, Some(raw));
    true
}

fn capture_location_navigation_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    url: &url::Url,
) -> Option<LocationNavigationSource> {
    if url.scheme() == "file" {
        let context = scope
            .get_incumbent_context()
            .unwrap_or_else(|| scope.get_entered_or_microtask_context());
        let host_ptr = crate::util::context_host_ptr_from_context_slot(context)?;
        let host = unsafe { &*host_ptr };
        let identity = host.window_execution_context_identity_for_access_check(context)?;
        if !host.window_execution_context_identity_is_current(identity) {
            return None;
        }
        return host.local_file_navigation_source(identity.dispatch_scope());
    }
    let source_context = scope.get_incumbent_context()?;
    let source_host = crate::util::context_host_ptr_from_context_slot(source_context)?;
    let target_host = crate::util::context_host_ptr_from_window_object(scope, target)?;
    let source = source_context.global(scope);
    // Only the browsing context's fixed restrictions survive navigation.
    // Sandbox CSP from its old response belongs to the retiring Document.
    let target_sandbox = unsafe { &*target_host }
        .auxiliary_window()
        .map(|window| window.frame_sandbox());
    let scope = &mut v8::ContextScope::new(scope, source_context);
    let host = unsafe { &mut *source_host };
    let dispatch = host
        .window_execution_context_identity_for_access_check(source_context)?
        .dispatch_scope();
    let loader = host.document_resource_loader_for_dispatch_scope(dispatch)?;
    let initiator_url = host
        .document_referrer_source_url_for_dispatch_scope(dispatch)
        .unwrap_or_else(|| host.document_url().clone());
    let mut policy = host.document_policy_container_for_inheritance(dispatch)?;
    policy.referrer_policy =
        current_document_referrer_policy(scope, source).or(policy.referrer_policy);
    let initiator = crate::runtime::RendererNavigationInitiator::new(
        initiator_url,
        loader.fetch_context().request_origin(),
        policy.referrer_policy.clone(),
        policy.clone(),
        loader.request_client().has_document_file_access(),
    );
    // Same-owner navigation already captures its origin environment separately.
    // Its policy still needs to cross the browser navigation boundary.
    if source_host == target_host {
        return Some(LocationNavigationSource::Document {
            initiator,
            initial_document_environment: None,
        });
    }
    policy.document_referrer = initiator.outgoing_referrer();
    let base_url = super::window_runtime::entered_window_api_base_url(scope, host);
    let child = match dispatch {
        crate::native_bridge::OwnerDispatchScope::Child(handle) => Some(handle),
        _ => None,
    };
    match host.capture_blank_navigation_environment(
        scope,
        source,
        child,
        url.as_str(),
        base_url,
        policy,
        target_sandbox,
    ) {
        Ok(initial_document_environment) => Some(LocationNavigationSource::Document {
            initiator,
            initial_document_environment,
        }),
        Err(error) => {
            tracing::debug!(%error, "Location initiator environment capture failed");
            None
        }
    }
}

pub(crate) fn blocks_ancestor_location_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    destination: &url::Url,
) -> bool {
    let Some(host_ptr) = context_host_ptr_for_navigation_owner(scope, owner)
        .or_else(|| context_host_ptr_from_global_bridge(scope))
    else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    let Some(target) = super::navigation_window::runtime_window_dispatch_scope(scope, owner) else {
        return false;
    };
    host.blocks_ancestor_navigation(
        location_navigation_initiator_scope(scope, host),
        target,
        destination,
    )
}

fn window_for_child_cross_document_location_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if runtime_window_is_global(scope, owner) {
        return None;
    }
    let host_ptr = context_host_ptr_for_navigation_owner(scope, owner)?;
    let handle = child_browsing_context_handle_for_runtime_owner(scope, owner)?;
    unsafe { &mut *host_ptr }.existing_child_browsing_context_window_wrapper(scope, handle)
}

/// Returns whether the caller should queue a cross-document navigation.
/// Intercepted navigations commit and settle here without redispatching the event.
pub(crate) fn begin_top_level_element_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    target: &url::Url,
    history: NavigationHistoryMutation,
    source_element: Option<v8::Local<'s, v8::Object>>,
    can_intercept: bool,
    user_initiated: bool,
    form_data: Option<v8::Local<'s, v8::Value>>,
) -> bool {
    let current_href = window_location_for_holder(scope, owner)
        .and_then(|location| location_href_slot(scope, location))
        .unwrap_or_default();
    let kind = match history {
        NavigationHistoryMutation::Push => LocationNavigationKind::Assign,
        NavigationHistoryMutation::Replace => LocationNavigationKind::Replace,
    };
    begin_top_level_navigation(
        scope,
        owner,
        &current_href,
        target,
        kind,
        Some(LocationNavigateEvent {
            source_element,
            user_initiated,
            can_intercept,
            form_data,
        }),
    )
}

fn begin_top_level_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    current_href: &str,
    resolved: &url::Url,
    kind: LocationNavigationKind,
    navigate_event: Option<LocationNavigateEvent<'s>>,
) -> bool {
    if navigation_unload_event_active(scope, owner) {
        return false;
    }
    // Like Blink's FrameLoader::StartNavigation, leave javascript: to the
    // current Document before dispatching navigate or starting beforeunload.
    if resolved.scheme() == "javascript" {
        return true;
    }
    if let Some(event) = navigate_event
        && let Some(navigation) =
            super::navigation_window::window_navigation_for_holder(scope, owner)
    {
        super::navigation_result::cancel_active_cross_document_navigation(scope, navigation, None);
        let _ = cancel_active_navigation_event(scope, navigation);
        cancel_pending_precommit_same_document_navigation(scope, navigation);
        cancel_pending_precommit_history_traversal(scope, navigation);
        cancel_active_intercepted_same_document_navigation(scope, navigation);
        cancel_pending_same_document_navigation_finishes_including_reentrant(scope, navigation);
        let navigation_type = match kind {
            LocationNavigationKind::Assign => "push",
            LocationNavigationKind::Replace => "replace",
            LocationNavigationKind::Reload => "reload",
        };
        let destination_state = if matches!(kind, LocationNavigationKind::Reload) {
            navigation_current_entry(scope, owner)
                .and_then(|entry| clone_navigation_entry_state(scope, entry))
        } else {
            None
        };
        let outcome = dispatch_navigation_navigate_event_with_form_data_and_outcome(
            scope,
            navigation,
            resolved.as_str(),
            navigation_type,
            false,
            false,
            event.can_intercept,
            event.user_initiated,
            None,
            destination_state,
            None,
            event.form_data,
            event.source_element,
        );
        if outcome.abort_error.is_some() {
            return false;
        }
        if !outcome.proceed {
            finish_location_navigation_canceled(scope, navigation, &outcome, current_href);
            return false;
        }
        cancel_pending_same_document_navigation_finishes(scope, navigation);
        if let Some(event) = outcome.precommit_event {
            let kind = match outcome
                .redirected_history
                .as_deref()
                .unwrap_or(navigation_type)
            {
                "replace" => LocationNavigationKind::Replace,
                "reload" => LocationNavigationKind::Reload,
                _ => LocationNavigationKind::Assign,
            };
            if queue_pending_precommit_same_document_navigation(
                scope,
                owner,
                event,
                &outcome,
                current_href,
                outcome
                    .redirected_url
                    .as_deref()
                    .unwrap_or(resolved.as_str()),
                kind,
                None,
                None,
                None,
                None,
                None,
            ) {
                return false;
            }
            finish_navigation_precommit(scope, event);
        }
        if outcome.intercepted {
            commit_intercepted_location_navigation(
                scope,
                navigation,
                outcome,
                resolved.as_str(),
                kind,
                current_href,
            );
            return false;
        }
        super::navigation_result::track_cross_document_location_navigation(
            scope,
            navigation,
            outcome.signal,
            resolved.as_str(),
        );
    }

    true
}

fn location_document_is_before_load_complete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(host_ptr) = context_host_ptr_for_navigation_owner(scope, owner) else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    super::window_accessors::window_document_handle(scope, owner, host)
        .is_some_and(|document| host.document_is_completely_loaded(document) == Some(false))
}

fn finish_location_navigation_canceled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    outcome: &NavigationDispatchOutcome<'s>,
    href: &str,
) {
    let error = navigation_dom_exception(scope, "Navigation was canceled", "AbortError");
    if let Some(signal) = outcome.signal {
        crate::native_bridge::abort::abort_signal(scope, signal, error);
    }
    finish_navigation_error_events(scope, navigation, error, href);
}

fn commit_intercepted_location_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    outcome: NavigationDispatchOutcome<'s>,
    href: &str,
    kind: LocationNavigationKind,
    current_href: &str,
) {
    let context = navigation
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let owner = runtime_window_owner(scope, navigation);
    let effective_href = outcome.redirected_url.as_deref().unwrap_or(href).to_owned();
    let effective_kind = outcome
        .redirected_history
        .as_deref()
        .map(|history| match history {
            "replace" => LocationNavigationKind::Replace,
            _ => LocationNavigationKind::Assign,
        })
        .unwrap_or(kind);
    if let Some(event) = outcome.precommit_event {
        if queue_pending_precommit_same_document_navigation(
            scope,
            owner,
            event,
            &outcome,
            current_href,
            &effective_href,
            effective_kind,
            None,
            None,
            None,
            None,
            None,
        ) {
            return;
        }
        finish_navigation_precommit(scope, event);
    }
    let transition_resolver = navigation_current_entry(scope, owner).and_then(|from| {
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
    });
    if let Some(location) = window_location_for_holder(scope, owner) {
        sync_location_object(scope, location, &effective_href);
    }
    let navigation_state = navigation_current_entry(scope, owner)
        .and_then(|entry| navigation_entry_serialized_state(scope, entry));
    update_navigation_current_entry_for_same_document(
        scope,
        owner,
        &effective_href,
        effective_kind,
        navigation_state,
        "other",
    );
    settle_location_intercepted_same_document_navigation(
        scope,
        navigation,
        outcome,
        transition_resolver,
        current_href,
    );
}

fn settle_location_intercepted_same_document_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    outcome: NavigationDispatchOutcome<'s>,
    transition_resolver: Option<v8::Local<'s, v8::PromiseResolver>>,
    filename: &str,
) {
    let owner = runtime_window_owner(scope, navigation);
    let resolved_value = navigation_current_entry(scope, owner)
        .map(v8::Local::<v8::Value>::from)
        .unwrap_or_else(|| v8::undefined(scope).into());
    super::navigation_callbacks::settle_intercepted_same_document_navigation(
        scope,
        navigation,
        outcome,
        None,
        None,
        None,
        transition_resolver,
        resolved_value,
        filename,
    );
}

fn child_history_entry_seed_for_location(
    host: &PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    destination: &url::Url,
    kind: LocationNavigationKind,
) -> Option<NavigationHistoryEntrySeed> {
    let mut seed = host
        .child_browsing_context_navigation_seed_snapshot(handle)?
        .committed_navigation_entry_seed;
    let source = moli_page_types::NavigationSourceDocument::from_initial_empty(
        host.child_current_document_is_initial_empty(handle),
    );
    match kind {
        LocationNavigationKind::Assign => {
            apply_child_browsing_context_navigation_to_entry_seed(&mut seed, destination, source);
        }
        LocationNavigationKind::Replace => {
            replace_child_browsing_context_navigation_in_entry_seed(&mut seed, destination, source);
        }
        LocationNavigationKind::Reload => {
            return reload_navigation_seed(seed.entries, seed.current_index, source);
        }
    }
    Some(seed)
}

pub(crate) fn history_entry_seed_for_location_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    resolved: &url::Url,
    kind: LocationNavigationKind,
) -> Option<NavigationHistoryEntrySeed> {
    match kind {
        LocationNavigationKind::Assign => history_entry_seed_for_cross_document_location(
            scope,
            owner,
            resolved,
            NavigationHistoryMutation::Push,
        ),
        LocationNavigationKind::Replace => history_entry_seed_for_cross_document_location(
            scope,
            owner,
            resolved,
            NavigationHistoryMutation::Replace,
        ),
        LocationNavigationKind::Reload => history_entry_seed_for_reload(scope, owner),
    }
}

pub(crate) fn history_entry_seed_for_cross_document_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    resolved: &url::Url,
    mutation: NavigationHistoryMutation,
) -> Option<NavigationHistoryEntrySeed> {
    let history = window_history_for_holder(scope, owner)?;
    let current_index = history_index(scope, history);
    let current_navigation_index = navigation_current_entry_index(scope, owner).unwrap_or(0);
    let mut entries = serialize_history_entries(scope, history);
    apply_current_document_referrer_policy_to_entry_snapshots(
        scope,
        owner,
        current_index,
        &mut entries,
    );
    let mut seed = cross_document_navigation_seed(
        entries,
        current_index,
        current_navigation_index,
        resolved,
        mutation,
        super::navigation_window::navigation_source_document(scope, owner),
    );
    super::session_history::capture_for_navigation(scope, owner, &mut seed);
    Some(seed)
}

fn location_navigation_initiator_url(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
) -> Option<url::Url> {
    match location_navigation_initiator_scope(scope, host) {
        crate::native_bridge::OwnerDispatchScope::Top => Some(host.document_url().clone()),
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            host.child_browsing_context_current_url(handle)
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            host.lightweight_popup_document_url(popup_id)
        }
    }
}

fn location_navigation_initiator_scope(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
) -> crate::native_bridge::OwnerDispatchScope {
    scope
        .get_incumbent_context()
        .and_then(|context| host.window_dispatch_scope_for_context(scope, context))
        .or_else(|| host.window_dispatch_scope_for_context(scope, scope.get_current_context()))
        .unwrap_or(crate::native_bridge::OwnerDispatchScope::Top)
}

#[cfg(test)]
mod meta_refresh_tests {
    use super::*;

    #[test]
    fn meta_refresh_uses_reload_replace_and_assign_history_kinds() {
        let current = url::Url::parse("https://example.test/current").unwrap();
        assert_eq!(
            meta_refresh_navigation_kind(&current, &current, 5_000),
            LocationNavigationKind::Reload
        );
        assert_eq!(
            meta_refresh_navigation_kind(
                &current,
                &url::Url::parse("https://example.test/quick").unwrap(),
                1_000,
            ),
            LocationNavigationKind::Replace
        );
        assert_eq!(
            meta_refresh_navigation_kind(
                &current,
                &url::Url::parse("https://example.test/later").unwrap(),
                1_001,
            ),
            LocationNavigationKind::Assign
        );
        assert_eq!(
            meta_refresh_navigation_kind(
                &current,
                &url::Url::parse("https://example.test/current#done").unwrap(),
                0,
            ),
            LocationNavigationKind::Assign,
            "Blink leaves fragment refreshes as standard same-document navigations"
        );
    }
}
