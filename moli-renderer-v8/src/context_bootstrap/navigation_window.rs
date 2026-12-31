use super::location_history_storage::WINDOW_CHILD_CONTEXT_HANDLE_SLOT;
use super::window_lazy_surface::{WindowLazySurface, ensure_window_lazy_surface_object};
use super::*;
use crate::util::{get_private_value, set_private_value};

const WINDOW_UNLOAD_EVENT_ACTIVE_SLOT: &str = "__lmWindowUnloadEventActive";
const NAVIGATION_DOCUMENT_SLOT: &str = "__lmNavigationDocument";
const NAVIGATION_LOCAL_WINDOW_ID_SLOT: &str = "__lmNavigationLocalWindowId";

pub(super) fn bind_navigation_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    // A reused Window keeps its Navigation and listeners across Documents.
    bind_navigation_document(scope, navigation, owner);
    if let Some(local_window_id) = navigation_owner_local_window_id(scope, owner) {
        let value = v8::BigInt::new_from_u64(scope, local_window_id);
        set_private_value(
            scope,
            navigation,
            NAVIGATION_LOCAL_WINDOW_ID_SLOT,
            value.into(),
        );
    }
}

pub(super) fn bind_navigation_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    // Popup history can be installed before the incoming Document has a
    // handle. Clear the outgoing marker even when there is no replacement yet.
    let document = navigation_owner_document(scope, owner)
        .map(|document| v8::BigInt::new_from_u64(scope, document.index() as u64).into())
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(scope, object, NAVIGATION_DOCUMENT_SLOT, document);
}

fn navigation_owner_local_window_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    let dispatch_scope = runtime_window_dispatch_scope(scope, owner)?;
    let host_ptr = super::window_accessors::window_host_ptr(scope, owner)?;
    let owner = unsafe { &*host_ptr }.current_window_execution_context_owner(dispatch_scope)?;
    Some(match owner {
        crate::native_bridge::WindowExecutionContextOwner::Frame(local_window_id) => {
            local_window_id.0
        }
        crate::native_bridge::WindowExecutionContextOwner::LightweightPopup {
            local_window_id,
            ..
        } => local_window_id.as_u64(),
    })
}

pub(super) fn navigation_belongs_to_current_local_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(local_window_id) =
        get_private_value(scope, navigation, NAVIGATION_LOCAL_WINDOW_ID_SLOT)
            .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
            .map(|value| value.u64_value().0)
    else {
        return navigation_has_current_document(scope, navigation);
    };
    let owner = runtime_window_owner(scope, navigation);
    navigation_owner_local_window_id(scope, owner) == Some(local_window_id)
}

fn navigation_owner_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    let host_ptr = super::window_accessors::window_host_ptr(scope, owner)?;
    super::window_accessors::window_document_handle(scope, owner, unsafe { &*host_ptr })
}

fn bound_navigation_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    get_private_value(scope, object, NAVIGATION_DOCUMENT_SLOT)
        .and_then(|value| dom_handle_from_marker_value(scope, value))
}

pub(super) fn navigation_has_current_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(document) = bound_navigation_document(scope, object) else {
        // Bootstrap may create the surface before registering the child realm.
        return true;
    };
    let owner = runtime_window_owner(scope, object);
    navigation_owner_document(scope, owner) == Some(document)
}

pub(super) fn history_document_was_replaced<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    history: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(document) = bound_navigation_document(scope, history) else {
        return false;
    };
    let owner = runtime_window_owner(scope, history);
    // Detaching the Window must preserve its last History object.
    navigation_owner_document(scope, owner).is_some_and(|current| current != document)
}

pub(super) fn navigation_has_disabled_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> bool {
    let owner = runtime_window_owner(scope, navigation);
    !navigation_has_current_document(scope, navigation)
        || navigation_document_has_disabled_entries(scope, owner)
}

pub(super) fn runtime_window_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let object = moli_webapi_declare::web_api_object_target(scope, object).unwrap_or(object);
    get_private_value(
        scope,
        object,
        super::location_history_storage::WINDOW_RUNTIME_OWNER_SLOT,
    )
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    .unwrap_or_else(|| scope.get_current_context().global(scope))
}

pub(super) fn set_runtime_window_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    let object = moli_webapi_declare::web_api_object_target(scope, object).unwrap_or(object);
    set_private_value(
        scope,
        object,
        super::location_history_storage::WINDOW_RUNTIME_OWNER_SLOT,
        owner.into(),
    );
}

pub(super) fn runtime_window_is_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> bool {
    match runtime_window_dispatch_scope(scope, window) {
        Some(crate::native_bridge::OwnerDispatchScope::Top) => true,
        Some(
            crate::native_bridge::OwnerDispatchScope::Child(_)
            | crate::native_bridge::OwnerDispatchScope::LightweightPopup(_),
        ) => false,
        None => window.strict_equals(scope.get_current_context().global(scope).into()),
    }
}

pub(super) fn runtime_window_uses_top_level_history_model<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> bool {
    runtime_window_is_global(scope, window)
        || crate::native_bridge::lightweight_popup_id_from_window(scope, window).is_some()
}

pub(super) fn runtime_top_window_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    // Session-history pruning inspects Windows in other origins. Read the
    // retained top slot in its owner's Realm, preserving its native fallback.
    let context = window
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    get_private_value(scope, window, WINDOW_TOP_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .unwrap_or_else(|| runtime_window_owner(scope, window))
}

pub(super) use super::navigation_bootstrap::window_location_for_holder;

pub(super) fn window_history_for_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    window_runtime_object(scope, window, WindowLazySurface::History)
}

pub(super) fn window_navigation_for_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    window_runtime_object(scope, window, WindowLazySurface::Navigation)
}

fn window_runtime_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    surface: WindowLazySurface,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(value) = super::window_lazy_surface::cached_value(scope, window, surface) {
        return v8::Local::<v8::Object>::try_from(value).ok();
    }
    super::history_runtime::native::window_history(scope, window)?;
    ensure_window_lazy_surface_object(scope, window, surface).ok()
}

pub(in crate::context_bootstrap) fn child_browsing_context_handle_for_runtime_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    get_private_value(scope, owner, WINDOW_CHILD_CONTEXT_HANDLE_SLOT)
        .and_then(|value| dom_handle_from_marker_value(scope, value))
        .or_else(|| match runtime_window_dispatch_scope(scope, owner) {
            Some(crate::native_bridge::OwnerDispatchScope::Child(handle)) => Some(handle),
            _ => None,
        })
}

pub(crate) fn runtime_window_dispatch_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<crate::native_bridge::OwnerDispatchScope> {
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, window) {
        return Some(crate::native_bridge::OwnerDispatchScope::LightweightPopup(
            popup_id,
        ));
    }
    if let Some(handle) = get_private_value(scope, window, WINDOW_CHILD_CONTEXT_HANDLE_SLOT)
        .and_then(|value| dom_handle_from_marker_value(scope, value))
    {
        return Some(crate::native_bridge::OwnerDispatchScope::Child(handle));
    }
    let context = window.get_creation_context(scope)?;
    let host_ptr = crate::util::context_host_ptr_from_context_slot(context)?;
    unsafe { &*host_ptr }
        .window_execution_context_identity_for_access_check(context)
        .map(|identity| identity.dispatch_scope())
}

pub(super) fn window_task_target_for_runtime_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &PageScriptHost,
    owner: v8::Local<'s, v8::Object>,
) -> Option<crate::native_bridge::WindowTaskTarget> {
    let dispatch_scope = runtime_window_dispatch_scope(scope, owner)?;
    let execution_owner = host.current_window_execution_context_owner(dispatch_scope)?;
    Some(crate::native_bridge::WindowTaskTarget::new(
        dispatch_scope,
        execution_owner,
    ))
}

/// Resolve the Window once for the synchronous Navigation accessors. Keep only
/// its location, never a host borrow or a cached decision about liveness.
#[derive(Clone, Copy)]
pub(super) enum NavigationDocument {
    Top,
    Child(crate::document_runtime::DomHandle),
    LightweightPopup(u64),
    Inactive,
}

impl NavigationDocument {
    pub(super) fn for_owner<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        owner: v8::Local<'s, v8::Object>,
    ) -> Self {
        use crate::native_bridge::OwnerDispatchScope;
        match runtime_window_dispatch_scope(scope, owner) {
            Some(OwnerDispatchScope::Top) => Self::Top,
            Some(OwnerDispatchScope::Child(handle)) => Self::Child(handle),
            Some(OwnerDispatchScope::LightweightPopup(id)) => Self::LightweightPopup(id),
            None if owner.strict_equals(scope.get_current_context().global(scope).into()) => {
                Self::Top
            }
            None => Self::Inactive,
        }
    }

    fn is_live<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: v8::Local<'s, v8::Object>,
    ) -> bool {
        let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
            return false;
        };
        let host = unsafe { &*host_ptr };
        match self {
            Self::Top => !host.browsing_context_is_closed(),
            Self::Child(handle) => host.child_browsing_context_is_live(handle),
            Self::LightweightPopup(id) => host.lightweight_popup_is_open(id),
            Self::Inactive => false,
        }
    }

    fn has_opaque_origin<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: v8::Local<'s, v8::Object>,
    ) -> bool {
        let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
            return false;
        };
        let host = unsafe { &*host_ptr };
        match self {
            Self::Top => host.main_document_origin() == "null",
            Self::Child(handle) => host.child_browsing_context_has_opaque_origin(handle),
            Self::LightweightPopup(id) => host
                .lightweight_popup_origin(id)
                .is_some_and(|origin| origin == "null"),
            Self::Inactive => false,
        }
    }
}

/// A closing Window retains its fully active Document until final retirement.
/// Reads of that Document must not use navigation work admission below.
pub(super) fn runtime_window_document_is_fully_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    super::window_accessors::window_document_handle(scope, owner, host).is_some_and(|document| {
        crate::native_bridge::document::document_is_fully_active(host, document)
    })
}

pub(super) fn navigation_can_update_current_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> bool {
    let owner = runtime_window_owner(scope, navigation);
    navigation_document_is_live(scope, owner) && !navigation_has_disabled_entries(scope, navigation)
}

pub(super) fn navigation_source_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> moli_page_types::NavigationSourceDocument {
    moli_page_types::NavigationSourceDocument::from_initial_empty(
        navigation_document_is_initial_empty(scope, owner),
    )
}

pub(super) fn navigation_document_is_initial_empty<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, owner) {
        return host.lightweight_popup_current_document_is_initial_empty(popup_id);
    }
    if runtime_window_is_global(scope, owner) {
        return host.main_document_is_initial_empty();
    }
    // Initialness belongs to the Document, not its URL: document.open() can
    // change that URL, and a later navigation can create a non-initial blank.
    child_browsing_context_handle_for_runtime_owner(scope, owner)
        .is_some_and(|handle| host.child_current_document_is_initial_empty(handle))
}

pub(super) fn navigation_document_has_disabled_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    if navigation_document_has_opaque_origin(scope, owner) {
        return true;
    }
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    // document.open() ends initial about:blank Window reuse, but the existing
    // Navigation object stays uninitialized until a navigation commits.
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, owner) {
        return !host.lightweight_popup_has_committed_navigation(popup_id);
    }
    if runtime_window_is_global(scope, owner) {
        return !host.main_document_has_committed_navigation();
    }
    child_browsing_context_handle_for_runtime_owner(scope, owner)
        .is_some_and(|handle| !host.child_has_committed_navigation(handle))
}

pub(super) fn navigation_document_has_opaque_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    NavigationDocument::for_owner(scope, owner).has_opaque_origin(scope, owner)
}

pub(crate) fn navigation_unload_event_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, owner, WINDOW_UNLOAD_EVENT_ACTIVE_SLOT)
        .is_some_and(|value| value.is_true())
        || super::window_accessors::window_host_ptr(scope, owner).is_some_and(|host_ptr| {
            let host = unsafe { &*host_ptr };
            super::window_accessors::window_document_handle(scope, owner, host)
                .is_some_and(|document| host.has_document_unload_counter(document))
        })
}

pub(crate) fn replace_navigation_unload_event_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    active: bool,
) -> bool {
    // Restore only the event flag, not the effective state that also includes
    // native ancestor guards. Those counters unwind independently.
    let previous = get_private_value(scope, owner, WINDOW_UNLOAD_EVENT_ACTIVE_SLOT)
        .is_some_and(|value| value.is_true());
    set_private_value(
        scope,
        owner,
        WINDOW_UNLOAD_EVENT_ACTIVE_SLOT,
        v8::Boolean::new(scope, active).into(),
    );
    previous
}

pub(super) fn navigation_document_base_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    fallback_href: &str,
) -> Option<url::Url> {
    let Some(host_ptr) = super::window_accessors::window_host_ptr(scope, owner) else {
        return url::Url::parse(fallback_href).ok();
    };
    let host = unsafe { &*host_ptr };
    if runtime_window_is_global(scope, owner) {
        return Some(
            host.dom_host()
                .document_base_url()
                .unwrap_or_else(|| host.document_url().clone()),
        );
    }
    if let Some(popup_id) = crate::native_bridge::lightweight_popup_id_from_window(scope, owner) {
        return host.lightweight_popup_request_base_url(scope, popup_id);
    }
    let handle = child_browsing_context_handle_for_runtime_owner(scope, owner)?;
    let base = host
        .child_browsing_context_base_url(handle)
        .or_else(|| url::Url::parse(fallback_href).ok())?;
    if base.as_str() == "about:blank" {
        return Some(
            host.dom_host()
                .document_base_url()
                .unwrap_or_else(|| host.document_url().clone()),
        );
    }
    Some(base)
}

/// Navigation work stops when close() is accepted, before Document retirement.
pub(super) fn navigation_document_is_live<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    NavigationDocument::for_owner(scope, owner).is_live(scope, owner)
}

pub(in crate::context_bootstrap) fn dom_handle_from_marker_value(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<crate::document_runtime::DomHandle> {
    if let Ok(big) = v8::Local::<v8::BigInt>::try_from(value) {
        let (index, lossless) = big.u64_value();
        return lossless.then(|| crate::document_runtime::DomHandle::new(index as usize));
    }
    let value = value.number_value(scope)?;
    (value.is_finite() && value >= 0.0 && value.fract() == 0.0)
        .then(|| crate::document_runtime::DomHandle::new(value as usize))
}

pub(crate) fn should_dispatch_hash_change(old_url: &str, new_url: &str) -> bool {
    if old_url == new_url {
        return false;
    }
    let Ok(old) = url::Url::parse(old_url) else {
        return false;
    };
    let Ok(new) = url::Url::parse(new_url) else {
        return false;
    };
    moli_url::equal_ignoring_fragment(&old, &new) && old.fragment() != new.fragment()
}
