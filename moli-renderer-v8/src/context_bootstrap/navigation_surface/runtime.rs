use super::super::history_runtime::{
    native,
    state::{history_window_owner, window_has_shared_history},
};
use super::super::navigation_window::set_runtime_window_owner;
use super::*;
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::History)]
struct HistoryRuntimeObjectDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Navigation)]
struct NavigationRuntimeObjectDeclaration {}

pub(in crate::context_bootstrap) fn build_history_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let record = native::window_history(scope, window)
        .ok_or_else(|| anyhow::anyhow!("Window has no native history"))?;
    let history = HistoryRuntimeObjectDeclaration::new()
        .bind(scope)
        .map_err(anyhow::Error::from)?;
    let owner = history_window_owner(scope, window);
    set_runtime_window_owner(scope, history, owner);
    super::super::navigation_window::bind_navigation_document(scope, history, owner);
    native::bind_history(scope, history, record);
    Ok(history)
}

pub(in crate::context_bootstrap) fn build_navigation_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let navigation = NavigationRuntimeObjectDeclaration::new()
        .bind(scope)
        .map_err(anyhow::Error::from)?;
    let owner = history_window_owner(scope, window);
    set_runtime_window_owner(scope, navigation, owner);
    super::super::navigation_window::bind_navigation_owner(scope, navigation, owner);
    super::media_queries::initialize_simple_event_target(scope, navigation);
    super::super::shared_event_targets::bind_shared_target(scope, navigation, navigation);
    if window_has_shared_history(scope, window)
        && let Some(canonical) =
            super::super::navigation_window::window_navigation_for_holder(scope, owner)
    {
        super::super::shared_event_targets::bind_shared_target(scope, navigation, canonical);
    }
    Ok(navigation)
}
