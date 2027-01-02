use crate::{
    RendererPendingPopupActivation, RendererPendingWindowOpenEvent, RendererPopupDisposition,
    context_bootstrap::{
        LocationNavigationKind, begin_top_level_element_navigation,
        dispatch_cross_document_navigation_navigate_event_for_window,
        navigate_location_object_with_source_element, runtime_window_dispatch_scope,
        sandbox_blocks_ancestor_or_top_navigation_from_source, window_location_for_holder,
    },
    document_runtime::{DocumentPolicyContainer, DomHandle},
    native_bridge::context_host::{
        ChildBrowsingContextNavigationRequest, LocationNavigationSource,
    },
    runtime::RendererNavigationInitiator,
    util::{node_wrapper_from_handle, v8str},
};
use moli_page_types::NavigationHistoryMutation;

use super::super::super::PageScriptHost;

/// A browsing-context keyword whose meaning is fixed by HTML.
///
/// Parsing happens once, at the DOM navigation boundary. Downstream routing
/// consumes this type instead of matching raw strings, so ASCII case variants
/// cannot accidentally fall through to named-frame or popup creation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpecialBrowsingContextTarget {
    Current,
    Parent,
    Top,
    Blank,
}

impl SpecialBrowsingContextTarget {
    pub(crate) fn parse(target_name: &str) -> Option<Self> {
        if target_name.eq_ignore_ascii_case("_self") {
            Some(Self::Current)
        } else if target_name.eq_ignore_ascii_case("_parent") {
            Some(Self::Parent)
        } else if target_name.eq_ignore_ascii_case("_top") {
            Some(Self::Top)
        } else if target_name.eq_ignore_ascii_case("_blank") {
            Some(Self::Blank)
        } else {
            None
        }
    }

    // As in Blink's FrameTree, resolve keywords first, then search the source
    // frame before its descendants. Child lookup already includes the source
    // iframe, but the top-level window is absent from the child frame map.
    pub(in crate::native_bridge) fn names_top_level_source(
        runtime: &PageScriptHost,
        element: DomHandle,
        name: &str,
    ) -> bool {
        Self::parse(name).is_none()
            && runtime.dom_host().owner_document_handle(element) == Some(runtime.document_handle())
            && runtime.browsing_context_name().get() == name
    }
}

// Resolve keywords from the native form Document, independently of the realm
// from which its submission method was called. Both GET and POST use this.
pub(in crate::native_bridge) fn form_navigation_target_document(
    runtime: &PageScriptHost,
    source: crate::document_runtime::DomHandle,
    target_name: Option<&str>,
) -> Option<crate::document_runtime::DomHandle> {
    // Lightweight popups retain their existing navigation routing.
    if source != runtime.document_handle()
        && runtime
            .child_browsing_context_host_for_document_handle(source)
            .is_none()
    {
        return None;
    }
    let target = target_name.and_then(SpecialBrowsingContextTarget::parse);
    match (target_name, target) {
        (None, _) | (_, Some(SpecialBrowsingContextTarget::Current)) => Some(source),
        (_, Some(SpecialBrowsingContextTarget::Top)) => Some(runtime.document_handle()),
        (_, Some(SpecialBrowsingContextTarget::Parent)) => Some(
            runtime
                .child_browsing_context_host_for_document_handle(source)
                .and_then(|child| runtime.dom_host().owner_document_handle(child))
                .unwrap_or(source),
        ),
        _ => None,
    }
}

fn navigate_target_window_location(
    scope: &mut v8::PinScope<'_, '_>,
    window: v8::Local<'_, v8::Object>,
    resolved_url: &str,
) -> bool {
    let Some(value) = crate::util::v8_string(scope, resolved_url) else {
        return false;
    };
    window
        .set(scope, v8str(scope, "location").into(), value.into())
        .unwrap_or(false)
}

pub(super) fn queue_top_level_location_navigation(
    runtime_ptr: *mut PageScriptHost,
    url: url::Url,
    history: NavigationHistoryMutation,
    source: Option<LocationNavigationSource>,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    runtime.record_pending_location_navigation_with_kind(
        url,
        None,
        moli_fetch::BrowserNavigationRequestKind::Navigate,
        source,
    );
    runtime.set_pending_location_navigation_history(history);
}

fn queue_popup_target_navigation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: &str,
    resolved_url: &str,
    exposes_opener: bool,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let dispatch_scope = runtime.entered_owner_dispatch_scope(scope);
    let Some((_, root_document, source)) =
        runtime.renderer_window_document_source_for_dispatch_scope(dispatch_scope)
    else {
        return false;
    };
    let window_open_event = RendererPendingWindowOpenEvent::browser_window(
        resolved_url,
        target_name,
        runtime.scope_has_transient_user_activation(dispatch_scope),
    );
    runtime.record_pending_popup_activation(
        RendererPendingPopupActivation::window(
            root_document,
            source,
            exposes_opener,
            None,
            resolved_url.to_owned(),
            target_name.to_owned(),
            RendererPopupDisposition::Foreground,
        )
        .with_initial_auxiliary_state(None, None),
        Some(window_open_event),
    );
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HyperlinkPopupRelations {
    suppress_opener: bool,
    suppress_referrer: bool,
}

fn hyperlink_popup_relations(
    runtime: &PageScriptHost,
    source_handle: DomHandle,
    target_name: &str,
) -> HyperlinkPopupRelations {
    let rel = runtime
        .dom_host()
        .node(source_handle)
        .and_then(crate::dom::native::Node::as_element)
        .and_then(|element| element.attribute("rel"))
        .unwrap_or_default();
    let mut has_opener = false;
    let mut has_noopener = false;
    let mut has_noreferrer = false;
    for token in rel.split_ascii_whitespace() {
        if token.eq_ignore_ascii_case("opener") {
            has_opener = true;
        } else if token.eq_ignore_ascii_case("noopener") {
            has_noopener = true;
        } else if token.eq_ignore_ascii_case("noreferrer") {
            has_noreferrer = true;
        }
    }
    HyperlinkPopupRelations {
        suppress_opener: has_noreferrer
            || has_noopener
            || (target_name.eq_ignore_ascii_case("_blank") && !has_opener),
        suppress_referrer: has_noreferrer,
    }
}

struct HyperlinkPopupCreator<'s> {
    opener: v8::Local<'s, v8::Object>,
    base_url: url::Url,
    policy_container: DocumentPolicyContainer,
    document_url: url::Url,
}

fn hyperlink_navigation_initiator(
    runtime: &PageScriptHost,
    source_handle: DomHandle,
    dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    document_url: &url::Url,
    policy: &DocumentPolicyContainer,
    suppress_referrer: bool,
) -> crate::runtime::RendererNavigationInitiator {
    let initiator_origin = if policy.sandbox.forces_opaque_origin {
        moli_url::WebOrigin::Opaque
    } else {
        runtime
            .document_resource_loader_for_dispatch_scope(dispatch_scope)
            .map(|loader| loader.fetch_context().request_origin())
            .unwrap_or(moli_url::WebOrigin::Opaque)
    };
    let referrer_policy = if suppress_referrer {
        Some("no-referrer".to_owned())
    } else {
        runtime
            .dom_host()
            .node(source_handle)
            .and_then(crate::dom::native::Node::as_element)
            .and_then(|element| element.attribute("referrerpolicy"))
            .and_then(crate::referrer_policy::normalize_referrer_policy)
            .or_else(|| policy.referrer_policy.clone())
    };
    crate::runtime::RendererNavigationInitiator::new(
        runtime
            .document_referrer_source_url_for_dispatch_scope(dispatch_scope)
            .unwrap_or_else(|| document_url.clone()),
        initiator_origin,
        referrer_policy,
        runtime
            .document_resource_loader_for_dispatch_scope(dispatch_scope)
            .is_some_and(|loader| loader.request_client().has_document_file_access()),
    )
}

pub(in crate::native_bridge::element) fn hyperlink_download_initiator(
    runtime: &PageScriptHost,
    source_handle: DomHandle,
) -> Option<crate::runtime::RendererNavigationInitiator> {
    let dispatch_scope = runtime.owner_dispatch_scope_for_node(source_handle)?;
    let policy = runtime.document_policy_container_for_inheritance(dispatch_scope)?;
    let document = runtime.dom_host().owner_document_handle(source_handle)?;
    let document_url = runtime.document_url_for_handle(document);
    Some(hyperlink_navigation_initiator(
        runtime,
        source_handle,
        dispatch_scope,
        &document_url,
        &policy,
        hyperlink_popup_relations(runtime, source_handle, "_self").suppress_referrer,
    ))
}

fn hyperlink_popup_creator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    source_handle: DomHandle,
) -> Option<HyperlinkPopupCreator<'s>> {
    let runtime = unsafe { &mut *runtime_ptr };
    let document = runtime.dom_host().owner_document_handle(source_handle)?;
    let base_url = runtime.document_base_url_for_handle(document);
    let document_url = runtime.document_url_for_handle(document);
    let owner = runtime.owner_dispatch_scope_for_node(document)?;
    let policy_container = runtime.document_policy_container_for_inheritance(owner)?;
    let opener = match owner {
        crate::native_bridge::OwnerDispatchScope::Child(child) => {
            runtime.child_browsing_context_window_wrapper(scope, child)?
        }
        _ => browsing_context_window_for_dispatch_scope(scope, runtime_ptr, owner)?,
    };
    Some(HyperlinkPopupCreator {
        opener,
        base_url,
        policy_container,
        document_url,
    })
}

fn navigate_hyperlink_popup_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    source_handle: DomHandle,
    target_name: &str,
    resolved_url: &str,
    disposition: RendererPopupDisposition,
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
) -> bool {
    let relations = hyperlink_popup_relations(unsafe { &*runtime_ptr }, source_handle, target_name);
    let Some(dispatch_scope) =
        unsafe { &*runtime_ptr }.owner_dispatch_scope_for_node(source_handle)
    else {
        return false;
    };
    let Some((_, root_document, source)) =
        unsafe { &*runtime_ptr }.renderer_window_document_source_for_dispatch_scope(dispatch_scope)
    else {
        return false;
    };
    let user_gesture = unsafe { &*runtime_ptr }.scope_has_transient_user_activation(dispatch_scope);
    let Some(mut creator) = hyperlink_popup_creator(scope, runtime_ptr, source_handle) else {
        let runtime = unsafe { &mut *runtime_ptr };
        let window_open_event =
            RendererPendingWindowOpenEvent::browser_window(resolved_url, target_name, user_gesture);
        runtime.record_pending_popup_activation(
            RendererPendingPopupActivation::window(
                root_document,
                source,
                !relations.suppress_opener,
                None,
                resolved_url.to_owned(),
                target_name.to_owned(),
                disposition,
            )
            .with_initial_auxiliary_state(None, None),
            Some(window_open_event),
        );
        return true;
    };
    creator.policy_container.referrer_policy =
        crate::context_bootstrap::current_document_referrer_policy(scope, creator.opener)
            .or(creator.policy_container.referrer_policy);
    let navigation_initiator = hyperlink_navigation_initiator(
        unsafe { &*runtime_ptr },
        source_handle,
        dispatch_scope,
        &creator.document_url,
        &creator.policy_container,
        relations.suppress_referrer,
    );
    creator.policy_container.document_referrer = if relations.suppress_opener {
        navigation_initiator
            .document_referrer(&url::Url::parse(resolved_url).expect("resolved hyperlink URL"))
    } else {
        navigation_initiator.outgoing_referrer()
    };
    let opener = (!relations.suppress_opener).then_some(creator.opener);
    let runtime = unsafe { &mut *runtime_ptr };
    let navigation_owner = runtime.auxiliary_page_navigation_owner();
    if navigation_owner.is_some() {
        let child_handle = match dispatch_scope {
            crate::native_bridge::OwnerDispatchScope::Child(handle) => Some(handle),
            _ => None,
        };
        let opened = match runtime.open_renderer_owned_auxiliary_window(
            scope,
            creator.opener,
            !relations.suppress_opener,
            child_handle,
            target_name,
            resolved_url,
            disposition,
            &navigation_initiator.origin(),
            creator.base_url,
            creator.policy_container,
            false,
        ) {
            Ok(opened) => opened,
            Err(error) => {
                tracing::warn!(?error, "failed to create hyperlink auxiliary Page");
                return false;
            }
        };
        let disposition = if opened.pending_page.is_some()
            || user_gesture
            || runtime.current_input_event().is_some()
        {
            disposition
        } else {
            RendererPopupDisposition::Background
        };
        let window_open_event = opened.pending_page.is_some().then(|| {
            RendererPendingWindowOpenEvent::browser_window(resolved_url, target_name, user_gesture)
        });
        let javascript_navigation = opened.queue_navigation(
            scope,
            resolved_url,
            &navigation_initiator,
            navigation_owner,
            source_element,
            user_initiated,
        );
        let activation = RendererPendingPopupActivation::window(
            root_document,
            source,
            !relations.suppress_opener,
            opened.window.as_ref().map(|window| window.id()),
            if javascript_navigation {
                "about:blank".to_owned()
            } else {
                resolved_url.to_owned()
            },
            target_name.to_owned(),
            disposition,
        )
        .with_navigation_requested(!javascript_navigation);
        unsafe { &mut *runtime_ptr }.record_pending_popup_activation(
            opened.into_activation(activation, navigation_initiator),
            window_open_event,
        );
        return true;
    }
    let Some(opened_popup) = runtime.open_lightweight_popup_window(
        scope,
        runtime_ptr,
        opener,
        None,
        target_name,
        Some(resolved_url),
        creator.base_url,
        creator.policy_container,
        false,
    ) else {
        let window_open_event =
            RendererPendingWindowOpenEvent::browser_window(resolved_url, target_name, user_gesture);
        runtime.record_pending_popup_activation(
            RendererPendingPopupActivation::window(
                root_document,
                source,
                !relations.suppress_opener,
                None,
                resolved_url.to_owned(),
                target_name.to_owned(),
                disposition,
            )
            .with_navigation_initiator(navigation_initiator)
            .with_initial_auxiliary_state(None, None),
            Some(window_open_event),
        );
        return true;
    };
    let popup_id = opened_popup.popup_id;
    let disposition = if opened_popup.created_new_browsing_context
        || user_gesture
        || runtime.current_input_event().is_some()
    {
        disposition
    } else {
        RendererPopupDisposition::Background
    };
    let session_storage_store = runtime.lightweight_popup_session_storage_store(popup_id);
    let initial_empty_document_storage_key =
        runtime.lightweight_popup_initial_empty_document_storage_key(popup_id);
    let window_open_event = opened_popup.created_new_browsing_context.then(|| {
        RendererPendingWindowOpenEvent::browser_window(resolved_url, target_name, user_gesture)
    });
    runtime.record_pending_popup_activation(
        RendererPendingPopupActivation::window(
            root_document,
            source,
            !relations.suppress_opener,
            Some(popup_id),
            resolved_url.to_owned(),
            target_name.to_owned(),
            disposition,
        )
        .with_document_response(opened_popup.document_response)
        .with_navigation_initiator(navigation_initiator)
        .with_initial_auxiliary_state(session_storage_store, initial_empty_document_storage_key),
        window_open_event,
    );
    true
}

fn hyperlink_javascript_url_allowed_by_csp(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source_handle: DomHandle,
    resolved_url: &str,
) -> bool {
    let Ok(url) = url::Url::parse(resolved_url) else {
        return true;
    };
    if url.scheme() != "javascript" {
        return true;
    }
    let Some(owner) = (unsafe { &*runtime_ptr }).owner_dispatch_scope_for_node(source_handle)
    else {
        return false;
    };
    let source = crate::javascript_url::csp_source(&url);
    unsafe { &mut *runtime_ptr }.allows_inline_javascript_navigation_by_csp(scope, owner, &source)
}

pub(in crate::native_bridge) fn browsing_context_window_for_dispatch_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    dispatch_scope: crate::native_bridge::OwnerDispatchScope,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime = unsafe { &*runtime_ptr };
    match dispatch_scope {
        crate::native_bridge::OwnerDispatchScope::Top => {
            // A borrowed submission method can run in a different Window realm.
            let owner = runtime.current_window_execution_context_owner(dispatch_scope)?;
            let (_, context) = runtime.window_execution_context(scope, owner, dispatch_scope)?;
            Some(context.global(scope))
        }
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            runtime.existing_child_browsing_context_window_wrapper(scope, handle)
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            runtime.lightweight_popup_window(scope, popup_id)
        }
    }
}

fn special_target_window_from_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source_window: v8::Local<'s, v8::Object>,
    target: Option<SpecialBrowsingContextTarget>,
) -> Option<v8::Local<'s, v8::Object>> {
    match target {
        None | Some(SpecialBrowsingContextTarget::Current) => Some(source_window),
        Some(SpecialBrowsingContextTarget::Top) => source_window
            .get(scope, v8str(scope, "top").into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok()),
        Some(SpecialBrowsingContextTarget::Parent) => source_window
            .get(scope, v8str(scope, "parent").into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok()),
        Some(SpecialBrowsingContextTarget::Blank) => None,
    }
}

fn navigate_special_target_from_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source_window: v8::Local<'s, v8::Object>,
    target: Option<SpecialBrowsingContextTarget>,
    resolved_url: Option<&str>,
) -> Option<v8::Local<'s, v8::Object>> {
    let target_window = special_target_window_from_window(scope, source_window, target)?;
    let Some(resolved_url) = resolved_url else {
        return Some(target_window);
    };
    let navigated = navigate_target_window_location(scope, target_window, resolved_url);
    if navigated { Some(target_window) } else { None }
}

pub(crate) fn navigate_existing_browsing_context_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source_window: v8::Local<'s, v8::Object>,
    target: SpecialBrowsingContextTarget,
    resolved_url: Option<&str>,
) -> Option<v8::Local<'s, v8::Object>> {
    assert_ne!(
        target,
        SpecialBrowsingContextTarget::Blank,
        "a new-context target cannot use existing-context navigation"
    );
    navigate_special_target_from_window(scope, source_window, Some(target), resolved_url)
}

pub(super) fn navigate_hyperlink_source_browsing_context(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source_handle: DomHandle,
    resolved_url: &str,
) -> bool {
    let Some(dispatch_scope) =
        unsafe { &*runtime_ptr }.owner_dispatch_scope_for_node(source_handle)
    else {
        return false;
    };
    match dispatch_scope {
        crate::native_bridge::OwnerDispatchScope::Top => false,
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            let source_element = node_wrapper_from_handle(scope, source_handle);
            let source_document = unsafe { &*runtime_ptr }
                .dom_host()
                .owner_document_handle(source_handle);
            if let Ok(target) = url::Url::parse(resolved_url)
                && navigate_child_to_current_url(
                    scope,
                    runtime_ptr,
                    handle,
                    &target,
                    source_document,
                    source_element,
                )
            {
                return true;
            }

            let runtime = unsafe { &mut *runtime_ptr };
            let queued =
                runtime.navigate_child_browsing_context_to_url(scope, handle, resolved_url);
            if queued {
                runtime.set_pending_child_navigation_download_source(handle, source_handle);
            }
            queued
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            let Some(source_window) =
                unsafe { &*runtime_ptr }.lightweight_popup_window(scope, popup_id)
            else {
                return false;
            };
            navigate_special_target_from_window(
                scope,
                source_window,
                Some(SpecialBrowsingContextTarget::Current),
                Some(resolved_url),
            )
            .is_some()
        }
    }
}

pub(crate) fn navigate_target_browsing_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: Option<&str>,
    resolved_url: &str,
    source_element: Option<v8::Local<'s, v8::Object>>,
    exposes_opener: bool,
) -> bool {
    let special_target = target_name.and_then(SpecialBrowsingContextTarget::parse);
    if target_name.is_none()
        || matches!(
            special_target,
            Some(
                SpecialBrowsingContextTarget::Current
                    | SpecialBrowsingContextTarget::Top
                    | SpecialBrowsingContextTarget::Parent
            )
        )
    {
        let dispatch_scope = unsafe { &*runtime_ptr }.entered_owner_dispatch_scope(scope);
        let Some(source_window) =
            browsing_context_window_for_dispatch_scope(scope, runtime_ptr, dispatch_scope)
        else {
            return false;
        };
        return match special_target {
            Some(target) => navigate_existing_browsing_context_target(
                scope,
                source_window,
                target,
                Some(resolved_url),
            )
            .is_some(),
            None => {
                navigate_special_target_from_window(scope, source_window, None, Some(resolved_url))
                    .is_some()
            }
        };
    }
    if special_target == Some(SpecialBrowsingContextTarget::Blank) {
        return queue_popup_target_navigation(
            scope,
            runtime_ptr,
            "_blank",
            resolved_url,
            exposes_opener,
        );
    }
    let Some(target_name) = target_name else {
        unreachable!("missing target was handled as the source browsing context");
    };
    navigate_named_iframe_target(
        scope,
        runtime_ptr,
        target_name,
        resolved_url,
        source_element,
    ) || queue_popup_target_navigation(
        scope,
        runtime_ptr,
        target_name,
        resolved_url,
        exposes_opener,
    )
}

pub(in crate::native_bridge) fn navigate_hyperlink_target_browsing_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    source_handle: DomHandle,
    target_name: Option<&str>,
    resolved_url: &str,
    source_element: Option<v8::Local<'s, v8::Object>>,
    user_initiated: bool,
    popup_disposition: RendererPopupDisposition,
) -> bool {
    if !hyperlink_javascript_url_allowed_by_csp(scope, runtime_ptr, source_handle, resolved_url) {
        return true;
    }
    let special_target = target_name.and_then(SpecialBrowsingContextTarget::parse);
    if special_target == Some(SpecialBrowsingContextTarget::Blank) {
        return navigate_hyperlink_popup_target(
            scope,
            runtime_ptr,
            source_handle,
            "_blank",
            resolved_url,
            popup_disposition,
            source_element,
            user_initiated,
        );
    }
    if let Some(target_name) = target_name
        && special_target.is_none()
    {
        let source_document = unsafe { &*runtime_ptr }
            .dom_host()
            .node(source_handle)
            .and_then(|node| node.owner_document());
        return navigate_named_iframe_target_from_document(
            scope,
            runtime_ptr,
            target_name,
            resolved_url,
            source_document,
            source_element,
        ) || navigate_hyperlink_popup_target(
            scope,
            runtime_ptr,
            source_handle,
            target_name,
            resolved_url,
            popup_disposition,
            source_element,
            user_initiated,
        );
    }
    let Some(dispatch_scope) =
        unsafe { &*runtime_ptr }.owner_dispatch_scope_for_node(source_handle)
    else {
        return false;
    };
    let Some(source_window) =
        browsing_context_window_for_dispatch_scope(scope, runtime_ptr, dispatch_scope)
    else {
        return false;
    };
    let Some(target_window) =
        special_target_window_from_window(scope, source_window, special_target)
    else {
        return false;
    };
    if resolved_url.is_empty() {
        return true;
    }
    if matches!(
        runtime_window_dispatch_scope(scope, target_window),
        Some(crate::native_bridge::OwnerDispatchScope::Top)
    ) {
        // Check the hyperlink's native Document before any event or intercepted commit.
        if let crate::native_bridge::OwnerDispatchScope::Child(source_frame) = dispatch_scope
            && sandbox_blocks_ancestor_or_top_navigation_from_source(
                scope,
                source_frame,
                target_window,
            )
        {
            return true;
        }
        let Ok(url) = url::Url::parse(resolved_url) else {
            return false;
        };
        let runtime = unsafe { &*runtime_ptr };
        let target_document = runtime.document_handle();
        let source_document = runtime.dom_host().owner_document_handle(source_handle);
        let same_url_from_same_origin = &url == runtime.document_url()
            && is_navigation_from_same_origin(scope, runtime, source_document, target_document);
        let history = if runtime.main_document_is_initial_empty()
            || url.scheme() == "javascript"
            || same_url_from_same_origin
        {
            NavigationHistoryMutation::Replace
        } else {
            NavigationHistoryMutation::Push
        };
        if url.fragment().is_some()
            && moli_url::equal_ignoring_fragment(runtime.document_url(), &url)
        {
            let Some(location) = window_location_for_holder(scope, target_window) else {
                return false;
            };
            let kind = match history {
                NavigationHistoryMutation::Push => LocationNavigationKind::Assign,
                NavigationHistoryMutation::Replace => LocationNavigationKind::Replace,
            };
            navigate_location_object_with_source_element(
                scope,
                location,
                kind,
                Some(resolved_url.to_owned()),
                source_element,
            );
            return true;
        }
        let navigation_source = match url.scheme() {
            "file" => runtime.local_file_navigation_source(dispatch_scope),
            "http" | "https" => runtime
                .dom_host()
                .owner_document_handle(source_handle)
                .zip(runtime.document_policy_container_for_inheritance(dispatch_scope))
                .map(|(document, policy)| LocationNavigationSource::Document {
                    initiator: hyperlink_navigation_initiator(
                        runtime,
                        source_handle,
                        dispatch_scope,
                        &runtime.document_url_for_handle(document),
                        &policy,
                        hyperlink_popup_relations(runtime, source_handle, "_self")
                            .suppress_referrer,
                    ),
                    initial_document_environment: None,
                }),
            _ => None,
        };
        let can_intercept = moli_url::same_origin(runtime.document_url(), &url);
        if begin_top_level_element_navigation(
            scope,
            target_window,
            &url,
            history,
            source_element,
            can_intercept,
            user_initiated,
            None,
        ) {
            queue_top_level_location_navigation(runtime_ptr, url, history, navigation_source);
        }
        return true;
    }
    navigate_target_window_location(scope, target_window, resolved_url)
}

fn navigate_named_iframe_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: &str,
    resolved_url: &str,
    source_element: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    navigate_named_iframe_target_from_document(
        scope,
        runtime_ptr,
        target_name,
        resolved_url,
        None,
        source_element,
    )
}

pub(in crate::native_bridge) fn named_iframe_target_handle_for_navigation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: &str,
    source_document: Option<DomHandle>,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(document) = source_document
        && let Some(handle) = runtime
            .child_browsing_context_handle_by_name_for_navigation_from_document(
                scope,
                target_name,
                document,
            )
    {
        return Some(handle);
    }
    runtime.child_browsing_context_handle_by_name_for_navigation(scope, target_name)
}

pub(in crate::native_bridge) fn navigate_named_iframe_target_from_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: &str,
    resolved_url: &str,
    source_document: Option<DomHandle>,
    source_element: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let target_iframe =
        named_iframe_target_handle_for_navigation(scope, runtime_ptr, target_name, source_document);
    let Some(target_iframe) = target_iframe else {
        return false;
    };
    navigate_iframe_target(
        scope,
        runtime_ptr,
        target_iframe,
        resolved_url,
        source_document,
        source_element,
    )
}

/// Route fragment changes and exact repeats through the frame's Location.
/// Repeating a URL without a fragment replaces the entry but loads a new document.
/// A repeat from another origin adds an entry instead.
fn navigate_child_to_current_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    frame: DomHandle,
    target: &url::Url,
    source_document: Option<DomHandle>,
    source_element: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(current) = runtime.child_browsing_context_current_url(frame) else {
        return false;
    };
    let replaces_entry = &current == target
        && runtime
            .child_browsing_context_document_handle(frame)
            .is_some_and(|document| {
                is_navigation_from_same_origin(scope, runtime, source_document, document)
            });
    let kind = if replaces_entry {
        LocationNavigationKind::Replace
    } else if target.fragment().is_some() && moli_url::equal_ignoring_fragment(&current, target) {
        LocationNavigationKind::Assign
    } else {
        return false;
    };
    let Some(window) = runtime.existing_child_browsing_context_window_wrapper(scope, frame) else {
        return false;
    };
    let Some(context) = window.get_creation_context(scope) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(location) = window_location_for_holder(scope, window) else {
        return false;
    };
    navigate_location_object_with_source_element(
        scope,
        location,
        kind,
        Some(target.to_string()),
        source_element,
    );
    true
}

/// `window.open()` has no source document. Its window is the current one.
fn is_navigation_from_same_origin(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    source_document: Option<DomHandle>,
    target_document: DomHandle,
) -> bool {
    let source_document = source_document.or_else(|| {
        let target = runtime.current_window_document_task_target(scope)?;
        runtime.window_document_handle_for_dispatch_scope(target.dispatch_scope())
    });

    source_document.is_some_and(|source_document| {
        source_document == target_document
            || runtime.document_security_origin(source_document)
                == runtime.document_security_origin(target_document)
    })
}

fn dispatch_iframe_navigate_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &PageScriptHost,
    frame: DomHandle,
    target: &url::Url,
    source_document: Option<DomHandle>,
    source_element: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let same_origin = runtime
        .child_browsing_context_document_handle(frame)
        .is_some_and(|document| {
            runtime.document_security_origin(document) == target.origin()
                && is_navigation_from_same_origin(scope, runtime, source_document, document)
        });
    let same_document = target.fragment().is_some()
        && runtime
            .child_browsing_context_current_url(frame)
            .is_some_and(|current| moli_url::equal_ignoring_fragment(&current, target));
    if !same_origin && !same_document {
        return true;
    }
    let Some(window) = runtime.existing_child_browsing_context_window_wrapper(scope, frame) else {
        return true;
    };
    dispatch_cross_document_navigation_navigate_event_for_window(
        scope,
        window,
        target.as_str(),
        source_element,
        false,
        None,
    )
}

pub(crate) fn navigate_iframe_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_iframe: DomHandle,
    resolved_url: &str,
    source_document: Option<DomHandle>,
    source_element: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let Ok(target) = url::Url::parse(resolved_url) else {
        return false;
    };
    if navigate_child_to_current_url(
        scope,
        runtime_ptr,
        target_iframe,
        &target,
        source_document,
        source_element,
    ) {
        return true;
    }

    let runtime = unsafe { &mut *runtime_ptr };
    if !dispatch_iframe_navigate_event(
        scope,
        runtime,
        target_iframe,
        &target,
        source_document,
        source_element,
    ) {
        return true;
    }
    let queued = runtime.navigate_child_browsing_context_to_url(scope, target_iframe, resolved_url);
    if queued && let Some(document) = source_document {
        runtime.set_pending_child_navigation_download_source(target_iframe, document);
    }
    queued
}

pub(in crate::native_bridge) fn queue_deferred_named_iframe_target_navigation_from_document(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: &str,
    resolved_url: &str,
    source_document: Option<DomHandle>,
    initiator: RendererNavigationInitiator,
) -> Option<DomHandle> {
    let target_iframe = named_iframe_target_handle_for_navigation(
        scope,
        runtime_ptr,
        target_name,
        source_document,
    )?;
    let runtime = unsafe { &mut *runtime_ptr };
    let target_url = url::Url::parse(resolved_url).ok()?;
    if !dispatch_iframe_navigate_event(
        scope,
        runtime,
        target_iframe,
        &target_url,
        source_document,
        None,
    ) {
        return Some(target_iframe);
    }
    let queued = if target_url.scheme() == "file" {
        runtime.queue_deferred_child_browsing_context_navigation_request(
            scope,
            target_iframe,
            ChildBrowsingContextNavigationRequest {
                initiator,
                url: target_url,
                method: "GET".to_owned(),
                body: None,
                request_headers: Vec::new(),
            },
        )
    } else {
        runtime.queue_deferred_child_browsing_context_navigation_to_url(
            scope,
            target_iframe,
            resolved_url,
        )
    };
    if queued && let Some(document) = source_document {
        runtime.set_pending_child_navigation_download_source(target_iframe, document);
    }
    queued.then_some(target_iframe)
}

pub(in crate::native_bridge) fn queue_deferred_named_iframe_target_request(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target_name: &str,
    source_document: Option<DomHandle>,
    request: ChildBrowsingContextNavigationRequest,
) -> Option<DomHandle> {
    let target_iframe = named_iframe_target_handle_for_navigation(
        scope,
        runtime_ptr,
        target_name,
        source_document,
    )?;
    let runtime = unsafe { &mut *runtime_ptr };
    let queued = runtime.queue_deferred_child_browsing_context_navigation_request(
        scope,
        target_iframe,
        request,
    );
    if queued && let Some(document) = source_document {
        runtime.set_pending_child_navigation_download_source(target_iframe, document);
    }
    queued.then_some(target_iframe)
}
