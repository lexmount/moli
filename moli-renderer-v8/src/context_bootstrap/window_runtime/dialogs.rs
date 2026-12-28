use super::super::{
    location_navigation::{LocationNavigationKind, navigate_location_object},
    navigation_cancellation::inform_about_canceled_navigation_for_window,
};
use crate::{
    context_bootstrap::{CHILD_BROWSING_CONTEXT_HANDLE_SLOT, is_window_receiver},
    document_runtime::{DocumentPolicyContainer, DomHandle},
    native_bridge::{
        InputNavigationPolicy, OwnerDispatchScope, child_window_handle_from_marker_data,
        element::{
            SpecialBrowsingContextTarget, navigate_existing_browsing_context_target,
            navigate_iframe_target,
        },
        entered_child_window_handle,
    },
    runtime::{
        RendererPendingJavaScriptDialog, RendererPendingPopupActivation,
        RendererPendingWindowOpenEvent,
    },
    util::{
        context_host_ptr_from_context_slot, context_host_ptr_from_global_bridge, get_private_value,
        throw_type_error,
    },
    webidl,
};
use moli_window_features::{WindowOpenFeatures, WindowOpenGeometry};
use url::Url;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window dialog")]
struct WindowDialogMessageArgs {
    #[webidl(default = "")]
    message: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.prompt")]
struct WindowPromptArgs {
    #[webidl(default = "")]
    message: String,
    #[webidl(default = "")]
    default_prompt: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.open")]
pub(crate) struct WindowOpenArgs {
    #[webidl(default = "", converter = "usv_string")]
    raw_url: String,
    #[webidl(default = "")]
    target_name: String,
    #[webidl(default = "")]
    features: String,
}

pub(in crate::context_bootstrap) fn window_alert_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WindowDialogMessageArgs>(scope, &args) else {
        return;
    };
    let _ = open_dialog(scope, "alert", &parsed.message, "");
}

pub(crate) fn window_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !is_window_receiver(scope, args.this()) {
        throw_type_error(scope, "Window.close called on incompatible receiver.");
        return;
    }
    if window_receiver_child_handle(scope, args.this()).is_some() {
        return;
    }
    let current_context = scope.get_current_context();
    let receiver_context = args.this().get_creation_context(scope).or_else(|| {
        args.this()
            .strict_equals(current_context.global(scope).into())
            .then_some(current_context)
    });
    if let Some(host_ptr) = receiver_context.and_then(context_host_ptr_from_context_slot) {
        let host = unsafe { &mut *host_ptr };
        if let Some(window) = host.auxiliary_window() {
            host.request_auxiliary_window_close(window);
        }
    }
}

pub(crate) fn window_noop_callback(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}

pub(crate) fn window_focus_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    if !crate::context_bootstrap::is_window_receiver(scope, receiver) {
        webidl::throw_type_error(scope, "Window.focus called on incompatible receiver.");
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    if let Some(crate::native_bridge::OwnerDispatchScope::Child(handle)) =
        super::super::navigation_window::runtime_window_dispatch_scope(scope, receiver)
    {
        crate::native_bridge::element::focus_element(scope, host_ptr, handle);
    }
    rv.set_undefined();
}

pub(crate) fn window_blur_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !crate::context_bootstrap::is_window_receiver(scope, args.this()) {
        webidl::throw_type_error(scope, "Window.blur called on incompatible receiver.");
        return;
    }
    rv.set_undefined();
}

pub(crate) fn window_stop_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    inform_about_canceled_navigation_for_window(
        scope,
        args.this(),
        super::super::NavigationCancellationReason::WindowStop,
    );
}

pub(in crate::context_bootstrap) fn window_confirm_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WindowDialogMessageArgs>(scope, &args) else {
        return;
    };
    let accepted =
        open_dialog(scope, "confirm", &parsed.message, "").is_some_and(|result| result.accepted);
    rv.set(v8::Boolean::new(scope, accepted).into());
}

pub(in crate::context_bootstrap) fn window_prompt_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WindowPromptArgs>(scope, &args) else {
        return;
    };
    if let Some(result) = open_dialog(scope, "prompt", &parsed.message, &parsed.default_prompt)
        && result.accepted
    {
        if let Some(user_input) = v8::String::new(scope, &result.user_input) {
            rv.set(user_input.into());
        }
        return;
    }
    rv.set(v8::null(scope).into());
}

pub(crate) fn window_const_false_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Boolean::new(scope, false).into());
}

pub(crate) fn window_open_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<WindowOpenArgs>(scope, &args) else {
        return;
    };
    open_window(scope, args.this(), parsed, rv);
}

/// Both Window.open and the three-argument Document.open run the window open
/// steps. The receiver selects the target, while URLs use the entry settings.
pub(crate) fn open_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    parsed: WindowOpenArgs,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set(v8::null(scope).into());
        return;
    };
    let entered_window = {
        let host = unsafe { &*host_ptr };
        window_open_entered_window(scope, host).unwrap_or(receiver)
    };
    let special_target = SpecialBrowsingContextTarget::parse(&parsed.target_name);
    let entered_base_url = {
        let host = unsafe { &*host_ptr };
        entered_window_api_base_url(scope, host)
    };
    let mut url = if parsed.raw_url.is_empty() {
        Url::parse("about:blank").expect("about:blank should parse")
    } else {
        match Url::options()
            .base_url(Some(&entered_base_url))
            .parse(&parsed.raw_url)
        {
            Ok(url) => url,
            Err(_) => {
                webidl::throw_dom_exception(
                    scope,
                    "SyntaxError",
                    "Unable to open a window with an invalid URL.",
                );
                return;
            }
        }
    };
    if url.scheme() == "file" {
        let host = unsafe { &*host_ptr };
        let source = host
            .document_resource_loader_for_dispatch_scope(host.entered_owner_dispatch_scope(scope));
        let client = source.as_ref().map(|loader| loader.request_client());
        if !client.is_some_and(|client| client.has_document_file_access()) {
            let open_empty = special_target != Some(SpecialBrowsingContextTarget::Current)
                && client.is_some_and(|client| {
                    client.web_security_disabled()
                        && !client.local_file_policy().blocks_host_file_access()
                });
            if !open_empty {
                rv.set_null();
                return;
            }
            url = Url::parse("about:blank").expect("about:blank should parse");
        }
    }
    if special_target == Some(SpecialBrowsingContextTarget::Current) {
        if parsed.raw_url.is_empty() {
            rv.set(receiver.into());
        } else {
            navigate_window_open_self(scope, receiver, url.as_str(), &mut rv);
        }
        return;
    }
    let parsed_features = WindowOpenFeatures::parse(&parsed.features);
    let suppress_opener = parsed_features.suppresses_opener();
    let mut creator_policy_container = {
        let host = unsafe { &*host_ptr };
        window_open_entered_policy_container(scope, host, entered_window)
    };
    creator_policy_container.referrer_policy =
        crate::context_bootstrap::current_document_referrer_policy(scope, entered_window)
            .or(creator_policy_container.referrer_policy);
    let host = unsafe { &*host_ptr };
    let initiator_url = host
        .document_referrer_source_url_for_dispatch_scope(host.entered_owner_dispatch_scope(scope))
        .unwrap_or_else(|| window_open_entered_document_url(scope, host));
    let initiator_origin = if creator_policy_container.sandbox.forces_opaque_origin {
        moli_url::WebOrigin::Opaque
    } else {
        let host = unsafe { &*host_ptr };
        host.document_resource_loader_for_dispatch_scope(host.entered_owner_dispatch_scope(scope))
            .map(|loader| loader.fetch_context().request_origin())
            .unwrap_or(moli_url::WebOrigin::Opaque)
    };
    let navigation_initiator = crate::runtime::RendererNavigationInitiator::new(
        initiator_url.clone(),
        initiator_origin,
        if parsed_features.suppresses_referrer() {
            Some("no-referrer".to_owned())
        } else {
            creator_policy_container.referrer_policy.clone()
        },
        host.document_resource_loader_for_dispatch_scope(host.entered_owner_dispatch_scope(scope))
            .is_some_and(|loader| loader.request_client().has_document_file_access()),
    );
    creator_policy_container.document_referrer = if suppress_opener {
        navigation_initiator.document_referrer(&url)
    } else {
        navigation_initiator.outgoing_referrer()
    };
    if url.scheme() == "javascript" {
        let source = crate::javascript_url::csp_source(&url);
        let host = unsafe { &mut *host_ptr };
        let owner = host.entered_owner_dispatch_scope(scope);
        if !host.allows_inline_javascript_navigation_by_csp(scope, owner, &source) {
            rv.set(v8::null(scope).into());
            return;
        }
    }
    let url = url.to_string();
    if let Some(
        target @ (SpecialBrowsingContextTarget::Parent | SpecialBrowsingContextTarget::Top),
    ) = special_target
    {
        let navigation_url = if parsed.raw_url.is_empty() { "" } else { &url };
        match navigate_existing_browsing_context_target(scope, receiver, target, navigation_url) {
            Some(window) => rv.set(window.into()),
            None => rv.set(v8::null(scope).into()),
        }
        return;
    }
    if !suppress_opener
        && let Some(receiver_scope) =
            super::super::navigation_window::runtime_window_dispatch_scope(scope, receiver)
        && let Some((target_handle, target_window)) = existing_named_child_window_for_window_open(
            scope,
            host_ptr,
            receiver_scope,
            &parsed.target_name,
        )
        && (parsed.raw_url.is_empty()
            || navigate_iframe_target(scope, host_ptr, target_handle, &url, None, None))
    {
        rv.set(target_window.into());
        return;
    }
    let host = unsafe { &mut *host_ptr };
    let source_scope = entered_window_dispatch_scope(scope, host);
    let user_gesture = host.scope_has_transient_user_activation(source_scope);
    let window_open_event = RendererPendingWindowOpenEvent {
        url: url.clone(),
        window_name: if parsed.target_name.is_empty() {
            "_blank".to_owned()
        } else {
            parsed.target_name.clone()
        },
        window_features: parsed_features.enabled_feature_strings(),
        user_gesture,
    };
    let Some((_, root_document, source)) =
        host.renderer_window_document_source_for_dispatch_scope(source_scope)
    else {
        rv.set(v8::null(scope).into());
        return;
    };
    let opener = (!suppress_opener).then_some(entered_window);
    let opener_child_handle = opener.and_then(|opener| window_receiver_child_handle(scope, opener));
    let popup_disposition = match host
        .current_input_event()
        .map(crate::native_bridge::CurrentInputEvent::navigation_policy)
    {
        Some(InputNavigationPolicy::NewBackgroundSurface) => {
            crate::RendererPopupDisposition::Background
        }
        Some(InputNavigationPolicy::NewWindow) => crate::RendererPopupDisposition::NewWindow,
        _ if parsed_features.is_popup() => crate::RendererPopupDisposition::NewWindow,
        _ => crate::RendererPopupDisposition::Foreground,
    };
    let navigation_owner = host.auxiliary_page_navigation_owner();
    if let Some(navigation_owner) = navigation_owner {
        let viewport = match navigation_owner {
            crate::runtime::AuxiliaryNavigationOwner::Browser => {
                host.browser_context_runtime().default_viewport_surface()
            }
            _ => host.viewport_surface(),
        };
        let viewport =
            window_open_viewport(viewport.unwrap_or_default(), parsed_features.geometry());
        let creator_child_handle = window_receiver_child_handle(scope, entered_window);
        match host.open_renderer_owned_auxiliary_window(
            scope,
            entered_window,
            !suppress_opener,
            creator_child_handle,
            &parsed.target_name,
            if parsed.raw_url.is_empty() { "" } else { &url },
            popup_disposition,
            &navigation_initiator.origin(),
            entered_base_url,
            creator_policy_container,
            true,
            Some(viewport),
        ) {
            Ok(opened) => {
                if opened.pending_page.is_some() {
                    host.consume_transient_user_activation(source_scope);
                    if let Some(window) = opened.window.as_ref() {
                        window.set_is_popup(parsed_features.is_popup());
                    }
                }
                let disposition = if opened.pending_page.is_some() || user_gesture {
                    popup_disposition
                } else {
                    crate::RendererPopupDisposition::Background
                };
                let javascript_navigation = opened.queue_navigation(
                    scope,
                    if parsed.raw_url.is_empty() { "" } else { &url },
                    &navigation_initiator,
                    Some(navigation_owner),
                    None,
                    false,
                );
                let window_event = opened.pending_page.is_some().then_some(window_open_event);
                let window_proxy = opened.window_proxy;
                let activation = RendererPendingPopupActivation::window(
                    root_document,
                    source,
                    !suppress_opener,
                    opened.window.as_ref().map(|window| window.id()),
                    if javascript_navigation {
                        "about:blank".to_owned()
                    } else {
                        url
                    },
                    parsed.target_name,
                    disposition,
                )
                .with_navigation_requested(!parsed.raw_url.is_empty() && !javascript_navigation);
                unsafe { &mut *host_ptr }.record_pending_popup_activation(
                    opened.into_activation(activation, navigation_initiator),
                    window_event,
                );
                if suppress_opener {
                    rv.set_null();
                } else {
                    rv.set(window_proxy.into());
                }
            }
            Err(error) => {
                tracing::warn!(%error, "failed to create synchronous auxiliary Page");
                rv.set_null();
            }
        }
        return;
    }
    if popup_target_can_use_lightweight_window(&parsed.target_name, &url)
        && let Some(opened_popup) = host.open_lightweight_popup_window(
            scope,
            host_ptr,
            opener,
            opener_child_handle,
            &parsed.target_name,
            if parsed.raw_url.is_empty() { "" } else { &url },
            entered_base_url,
            creator_policy_container,
            true,
        )
    {
        let disposition = if opened_popup.created_new_browsing_context || user_gesture {
            popup_disposition
        } else {
            crate::RendererPopupDisposition::Background
        };
        let popup_id = opened_popup.popup_id;
        if opened_popup.created_new_browsing_context {
            host.consume_transient_user_activation(source_scope);
            host.set_lightweight_popup_is_popup(popup_id, parsed_features.is_popup());
            host.initialize_lightweight_popup_screen_position(
                scope,
                opened_popup.window,
                parsed_features.geometry(),
            );
        }
        let session_storage_store = host.lightweight_popup_session_storage_store(popup_id);
        let initial_empty_document_storage_key =
            host.lightweight_popup_initial_empty_document_storage_key(popup_id);
        let window_open_event = opened_popup
            .created_new_browsing_context
            .then_some(window_open_event);
        host.record_pending_popup_activation(
            RendererPendingPopupActivation::window(
                root_document,
                source,
                !suppress_opener,
                Some(popup_id),
                url,
                parsed.target_name,
                disposition,
            )
            .with_navigation_requested(!parsed.raw_url.is_empty())
            .with_navigation_initiator(navigation_initiator)
            .with_document_response(opened_popup.document_response)
            .with_initial_auxiliary_state(
                session_storage_store,
                initial_empty_document_storage_key,
            ),
            window_open_event,
        );
        if suppress_opener {
            rv.set(v8::null(scope).into());
        } else {
            rv.set(opened_popup.window.into());
        }
        return;
    }
    host.consume_transient_user_activation(source_scope);
    host.record_pending_popup_activation(
        RendererPendingPopupActivation::window(
            root_document,
            source,
            !suppress_opener,
            None,
            url,
            parsed.target_name,
            popup_disposition,
        )
        .with_navigation_initiator(navigation_initiator)
        .with_initial_auxiliary_state(None, None),
        Some(window_open_event),
    );
    rv.set(v8::null(scope).into());
}

fn window_receiver_child_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    get_private_value(scope, receiver, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)
        .and_then(|value| child_window_handle_from_marker_data(scope, value))
}

fn entered_window_dispatch_scope(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
) -> OwnerDispatchScope {
    // The HTML entry settings object follows the context that entered the
    // script or microtask, not the borrowed Window method's native realm.
    let ambient_scope = host.entered_owner_dispatch_scope(scope);
    match ambient_scope {
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(_) => ambient_scope,
        crate::native_bridge::OwnerDispatchScope::Top
        | crate::native_bridge::OwnerDispatchScope::Child(_) => {
            let entry_context = scope.get_entered_or_microtask_context();
            host.window_execution_context_identity_for_access_check(entry_context)
                .map(|identity| identity.dispatch_scope())
                .unwrap_or(ambient_scope)
        }
    }
}

pub(in crate::context_bootstrap) fn entered_window_api_base_url(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
) -> Url {
    let entry_scope = entered_window_dispatch_scope(scope, host);
    window_api_base_url(scope, host, entry_scope)
}

pub(in crate::context_bootstrap) fn parse_entered_window_api_url(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
    input: &str,
) -> Result<Url, url::ParseError> {
    let entry_scope = entered_window_dispatch_scope(scope, host);
    let base_url = window_api_base_url(scope, host, entry_scope);
    let options = Url::options().base_url(Some(&base_url));
    let encoding = host
        .window_document_handle_for_dispatch_scope(entry_scope)
        .and_then(|document| host.document_character_set_for_handle(document))
        .and_then(moli_encoding::form_output_encoding_for_label)
        .filter(|encoding| *encoding != encoding_rs::UTF_8);
    if let Some(encoding) = encoding {
        return options
            .encoding_override(Some(&|query| {
                moli_encoding::encode_url_query_for_url_parser(query, encoding)
            }))
            .parse(input);
    }
    options.parse(input)
}

fn window_api_base_url(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
    entry_scope: OwnerDispatchScope,
) -> Url {
    match entry_scope {
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            if let Some(url) = host.child_browsing_context_base_url(handle) {
                return url;
            }
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            if let Some(url) = host.lightweight_popup_request_base_url(scope, popup_id) {
                return url;
            }
        }
        crate::native_bridge::OwnerDispatchScope::Top => {}
    }
    host.dom_host()
        .document_base_url()
        .unwrap_or_else(|| host.document_url().clone())
}

fn window_open_entered_document_url(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
) -> Url {
    if let Some(handle) = entered_child_window_handle(scope) {
        return host.document_url_for_child_context(handle);
    }
    if let Some(popup_id) = crate::native_bridge::active_lightweight_popup_id(scope)
        && let Some(url) = host.lightweight_popup_document_url(popup_id)
    {
        return url;
    }
    host.dom_host()
        .document_url()
        .cloned()
        .unwrap_or_else(|| host.document_url().clone())
}

fn window_open_entered_policy_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &crate::native_bridge::PageScriptHost,
    entered_window: v8::Local<'s, v8::Object>,
) -> DocumentPolicyContainer {
    // Use the same creator Window that supplies the opener and its origin;
    // ambient child markers can be absent in a child Document's native realm.
    if let Some(handle) = window_receiver_child_handle(scope, entered_window)
        && let Some(policy_container) =
            host.child_browsing_context_policy_container_snapshot(handle)
    {
        return policy_container;
    }
    if let Some(popup_id) =
        crate::native_bridge::lightweight_popup_id_from_window(scope, entered_window)
        && let Some(policy_container) = host.lightweight_popup_policy_container(popup_id)
    {
        return policy_container.clone();
    }
    host.document_policy_container().clone()
}

fn window_open_entered_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &crate::native_bridge::PageScriptHost,
) -> Option<v8::Local<'s, v8::Object>> {
    match host.entered_owner_dispatch_scope(scope) {
        crate::native_bridge::OwnerDispatchScope::Top => {
            Some(scope.get_current_context().global(scope))
        }
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            host.existing_child_browsing_context_window_wrapper(scope, handle)
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            host.lightweight_popup_window(scope, popup_id)
        }
    }
}

fn window_open_viewport(
    mut surface: moli_page_types::ViewportSurface,
    geometry: WindowOpenGeometry,
) -> moli_page_types::ViewportSurface {
    let dimension = |requested: Option<i32>, available: u32| {
        requested
            .filter(|&value| value != 0)
            .map(|value| (value.max(1) as u32).min(available.max(1)))
    };
    let width = dimension(geometry.width, surface.screen_avail_width);
    let height = dimension(geometry.height, surface.screen_avail_height);
    if let Some(width) = width {
        surface.inner_width = width;
        surface.outer_width = width;
    }
    if let Some(height) = height {
        surface.inner_height = height;
        surface.outer_height = height;
    }
    if width.is_some() || height.is_some() {
        // A new widget with explicit dimensions owns its visible extent.
        surface.emulated_view = None;
    }
    let position = |requested: i32, available: u32, extent: u32| {
        let limit = available.saturating_sub(extent).min(i32::MAX as u32) as i32;
        requested.clamp(0, limit)
    };
    if geometry.x.is_some() || width.is_some() {
        surface.window_x = position(
            geometry.x.unwrap_or(surface.window_x),
            surface.screen_avail_width,
            surface.outer_width,
        );
    }
    if geometry.y.is_some() || height.is_some() {
        surface.window_y = position(
            geometry.y.unwrap_or(surface.window_y),
            surface.screen_avail_height,
            surface.outer_height,
        );
    }
    surface
}

fn popup_target_can_use_lightweight_window(target_name: &str, href: &str) -> bool {
    Url::parse(href).is_ok()
        && (target_name.is_empty()
            || SpecialBrowsingContextTarget::parse(target_name)
                == Some(SpecialBrowsingContextTarget::Blank)
            || trackable_named_popup_target_name(target_name).is_some())
}

fn trackable_named_popup_target_name(target_name: &str) -> Option<&str> {
    if target_name.is_empty() || SpecialBrowsingContextTarget::parse(target_name).is_some() {
        return None;
    }
    Some(target_name)
}

fn navigate_window_open_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    url: &str,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let Some(location) =
        super::super::navigation_window::window_location_for_holder(scope, receiver)
    else {
        rv.set(v8::null(scope).into());
        return;
    };
    navigate_location_object(
        scope,
        location,
        LocationNavigationKind::Assign,
        Some(url.to_owned()),
    );
    rv.set(receiver.into());
}

fn existing_named_child_window_for_window_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    receiver: OwnerDispatchScope,
    target_name: &str,
) -> Option<(DomHandle, v8::Local<'s, v8::Object>)> {
    if target_name.is_empty() || SpecialBrowsingContextTarget::parse(target_name).is_some() {
        return None;
    }
    let host = unsafe { &mut *host_ptr };
    let document = host.window_document_handle_for_dispatch_scope(receiver)?;
    // Blink searches the receiver's frame tree. URL resolution and referrer
    // still use the entry Window, which may differ for a borrowed method.
    let handle = host
        .child_browsing_context_handle_by_name_for_navigation_from_document(
            scope,
            target_name,
            document,
        )
        .or_else(|| {
            host.child_browsing_context_handle_by_name_for_navigation(scope, target_name)
        })?;
    let window = host.child_browsing_context_window_wrapper(scope, handle)?;
    Some((handle, window))
}

fn open_dialog(
    scope: &mut v8::PinScope<'_, '_>,
    dialog_type: &str,
    message: &str,
    default_prompt: &str,
) -> Option<crate::runtime::RendererJavaScriptDialogResult> {
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let host = unsafe { &mut *host_ptr };
    // Protocol handling starts only after this request is bound to an exact
    // Page/Document source. A standalone or stale realm uses the headless
    // default result instead of claiming a dialog that cannot be emitted.
    let (target, source_document, source) = host.current_renderer_window_document_source(scope)?;
    let allows_modals = match target.dispatch_scope() {
        OwnerDispatchScope::Top => host.document_policy_container().sandbox.allows_modals,
        OwnerDispatchScope::Child(handle) => host
            .child_browsing_context_policy_container_snapshot(handle)
            .is_some_and(|policy| policy.sandbox.allows_modals),
        OwnerDispatchScope::LightweightPopup(popup_id) => host
            .lightweight_popup_policy_container(popup_id)
            .is_some_and(|policy| policy.sandbox.allows_modals),
    };
    if !allows_modals {
        return None;
    }
    let source_url = window_open_entered_document_url(scope, host).to_string();
    let dialog_id = host.allocate_javascript_dialog_id();
    host.open_modal_javascript_dialog(
        target,
        RendererPendingJavaScriptDialog::new(
            dialog_id,
            source_document,
            source,
            source_url,
            dialog_type.to_owned(),
            message.to_owned(),
            default_prompt.to_owned(),
            None,
        ),
    )
}
