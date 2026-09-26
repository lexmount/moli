use super::history_runtime::native;
use super::history_runtime::state::{history_window_owner, window_has_shared_history};
use super::location_history_storage::WINDOW_RUNTIME_OWNER_SLOT;
use super::location_runtime::{
    install_location_runtime_state, sync_window_location_history_navigation_runtime_surface,
};
use super::navigation_activation::set_history_activation;
use super::navigation_seed::{build_history_entries_from_seed, initial_navigation_history_seed};
use super::*;
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use anyhow::Result;
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Location, require_prototype)]
struct LocationRuntimeObjectDeclaration<'scope> {
    #[webapi(slot = WINDOW_RUNTIME_OWNER_SLOT)]
    owner: v8::Local<'scope, v8::Object>,
    #[webapi(slot = WINDOW_LOCATION_HREF_SLOT)]
    href: String,
}

/// The private Window slot starts as a URL and becomes the realm's stable
/// Location on first use. Never return the raw slot to JavaScript.
pub(crate) fn window_location_for_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let slot = get_private_value(scope, window, WINDOW_LOCATION_SLOT)?;
    if let Ok(location) = v8::Local::<v8::Object>::try_from(slot) {
        return Some(location);
    }
    let href = v8::Local::<v8::String>::try_from(slot)
        .ok()?
        .to_rust_string_lossy(scope);
    let context = window.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let owner = history_window_owner(scope, window);
    let location = LocationRuntimeObjectDeclaration::new(owner, href.clone())
        .bind(scope)
        .ok()?;
    let location = super::location_runtime::wrap_location_object(scope, location).ok()?;
    install_location_runtime_state(scope, location, &href).ok()?;
    set_private_value(scope, window, WINDOW_LOCATION_SLOT, location.into());
    Some(location)
}

pub(crate) fn install_window_location_history_navigation_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
) -> Result<()> {
    super::location_runtime::sync_window_location_runtime_state(scope, window, href);

    let initial_seed = initial_navigation_history_seed(scope, window, href);
    let record = if window_has_shared_history(scope, window) {
        let owner = history_window_owner(scope, window);
        native::window_history(scope, owner).ok_or_else(|| {
            anyhow::anyhow!("isolated History is missing its native Window history")
        })?
    } else {
        let (entries, current_index) =
            build_history_entries_from_seed(scope, window, &initial_seed);
        let mut history = moli_history::WindowHistory::new(entries, current_index);
        set_history_activation(&mut history, initial_seed.activation.as_ref());
        std::rc::Rc::new(std::cell::RefCell::new(history))
    };
    native::install_window_history(scope, window, record);
    if crate::native_bridge::lightweight_popup_id_from_window(scope, window).is_some() {
        super::session_history::initialize(scope, window, &initial_seed);
    }
    if !window.strict_equals(scope.get_current_context().global(scope).into()) {
        sync_window_location_history_navigation_runtime_surface(scope, window);
    }
    super::navigation_serialize::publish_top_level_navigation_history(scope, window);
    Ok(())
}

pub(crate) fn reset_window_location_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
) -> Result<()> {
    // Creating/rebinding an isolated realm must never reset the Window's
    // shared history or its structured-clone state.
    if window_has_shared_history(scope, window) {
        return Ok(());
    }
    if let Some(location) = crate::util::get_private_object(scope, window, WINDOW_LOCATION_SLOT) {
        if super::location_runtime::location_belongs_to_current_local_window(scope, location) {
            return install_location_runtime_state(scope, location, href);
        }
        if !super::location_runtime::location_owner_has_current_realm(scope, window) {
            return Ok(());
        }
    }
    // A replacement Document must not rebind the outgoing Location. Materialize
    // the new wrapper on demand, just as on the initial Window.
    let url =
        v8_string(scope, href).ok_or_else(|| anyhow::anyhow!("failed to store Location URL"))?;
    set_private_value(scope, window, WINDOW_LOCATION_SLOT, url.into());
    Ok(())
}

pub(crate) fn reset_window_location_history_navigation_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
) -> Result<()> {
    // Creating/rebinding an isolated realm must never reset the Window's
    // shared history or its structured-clone state.
    if window_has_shared_history(scope, window) {
        return Ok(());
    }
    reset_window_location_runtime_state(scope, window, href)?;

    if native::window_history(scope, window).is_none() {
        return install_window_location_history_navigation_runtime_state(scope, window, href);
    }
    let seed = initial_navigation_history_seed(scope, window, href);
    super::navigation_restore::install_navigation_entry_view_for_holder(scope, window, &seed);
    sync_window_location_history_navigation_runtime_surface(scope, window);
    super::navigation_serialize::publish_top_level_navigation_history(scope, window);
    Ok(())
}
