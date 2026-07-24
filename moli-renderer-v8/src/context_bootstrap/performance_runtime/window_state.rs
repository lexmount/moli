use super::{
    WINDOW_PERFORMANCE_OBSERVER_SUPPORTED_ENTRY_TYPES,
    install::{create_performance_object, install_performance_observer_runtime_state},
};
use crate::{
    context_bootstrap::{
        WindowLazySurface, ensure_window_lazy_surface_object,
        rematerialize_window_lazy_surface_if_cached,
        window_accessors::{window_child_context_handle, window_host_ptr},
    },
    util::{get_private_value, set_private_value, v8_string},
};
use anyhow::{Result, anyhow};
use moli_time::{HighResolutionClock, monotonic_epoch_millis};
use moli_webapi::performance::clock;

mod pending;

use pending::clear_pending_window_performance_state;
pub(super) use pending::{
    increment_pending_event_count, queue_pending_resource_entry,
    store_projected_lifecycle_timestamps, take_pending_event_counts, take_pending_resource_entries,
    take_projected_lifecycle_timestamps,
};

const WINDOW_PERFORMANCE_NAVIGATION_TYPE_SEED_SLOT: &str =
    "__moliWindowPerformanceNavigationTypeSeed";

pub(crate) fn bind_document_performance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    timing: crate::document_runtime::DocumentTimingSnapshot,
) -> Result<()> {
    bind_window_document_performance(scope, window, "navigate", timing)
}

pub(crate) fn bind_window_document_performance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    navigation_type: &str,
    timing: crate::document_runtime::DocumentTimingSnapshot,
) -> Result<()> {
    bind_window_performance_seed(scope, window, navigation_type, timing.time_origin)?;
    project_window_document_lifecycle_timing(scope, window, timing, false);
    Ok(())
}

pub(crate) fn project_window_document_lifecycle_timing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    timing: crate::document_runtime::DocumentTimingSnapshot,
    notify_observers: bool,
) {
    let Some(context) = window.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let window = context.global(scope);
    if clock::get(scope, window)
        .is_some_and(|clock| clock.origin_epoch_millis() == timing.time_origin)
    {
        super::install::project_window_lifecycle_timing(
            scope,
            window,
            timing.lifecycle,
            notify_observers,
        );
    }
}

pub(crate) fn bind_window_performance_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    navigation_type: &str,
    time_origin: f64,
) -> Result<()> {
    let relevant_context = window
        .get_creation_context(scope)
        .ok_or_else(|| anyhow!("Performance seed target has no creation context"))?;
    if relevant_context != scope.get_current_context() {
        let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
        let target_window = relevant_context.global(target_scope);
        return bind_window_performance_seed_in_current_realm(
            target_scope,
            target_window,
            navigation_type,
            time_origin,
        );
    }
    let target_window = relevant_context.global(scope);
    bind_window_performance_seed_in_current_realm(
        scope,
        target_window,
        navigation_type,
        time_origin,
    )
}

fn committed_document_isolation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<bool> {
    let host_ptr = window_host_ptr(scope, window)?;
    let host = unsafe { &*host_ptr };
    match window_child_context_handle(scope, window) {
        Some(handle) => host
            .frame_owner_current_child_snapshot(handle)
            .map(|owner| {
                owner
                    .settings
                    .document_policy_container
                    .cross_origin_isolated
            }),
        None => Some(host.cross_origin_isolated()),
    }
}

fn bind_window_performance_seed_in_current_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    navigation_type: &str,
    time_origin: f64,
) -> Result<()> {
    // The native timing origin belongs to the committed Document. Policy and
    // history refreshes of that Document keep its clock and buffered entries.
    if clock::get(scope, window).is_some_and(|clock| clock.origin_epoch_millis() == time_origin) {
        return Ok(());
    }
    let cross_origin_isolated = committed_document_isolation(scope, window).unwrap_or_default();
    let navigation_type = v8_string(scope, navigation_type)
        .ok_or_else(|| anyhow!("failed to allocate Performance navigation type seed"))?;
    set_private_value(
        scope,
        window,
        WINDOW_PERFORMANCE_NAVIGATION_TYPE_SEED_SLOT,
        navigation_type.into(),
    );
    clock::bind(
        scope,
        window,
        HighResolutionClock::new(time_origin, cross_origin_isolated),
    );
    clear_pending_window_performance_state(scope, window);
    rematerialize_window_lazy_surface_if_cached(scope, window, WindowLazySurface::Performance)?;
    Ok(())
}

pub(in crate::context_bootstrap) fn install_default_window_performance_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Result<()> {
    install_performance_observer_runtime_state(
        scope,
        window,
        WINDOW_PERFORMANCE_OBSERVER_SUPPORTED_ENTRY_TYPES,
    )?;
    bind_window_performance_seed(scope, window, "navigate", monotonic_epoch_millis())
}

pub(in crate::context_bootstrap) fn build_window_performance_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let navigation_type = navigation_type_seed(scope, window);
    create_performance_object(scope, window, &navigation_type)
}

pub(in crate::context_bootstrap) fn finish_window_performance_materialization<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    performance: v8::Local<'s, v8::Object>,
) {
    super::install::apply_pending_window_performance_state(scope, window, performance);
}

pub(in crate::context_bootstrap) fn ensure_current_window_performance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    ensure_window_lazy_surface_object(scope, global, WindowLazySurface::Performance)
}

fn navigation_type_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> String {
    get_private_value(scope, window, WINDOW_PERFORMANCE_NAVIGATION_TYPE_SEED_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .map(|value| match value.as_str() {
            "reload" => "reload".to_owned(),
            "traverse" => "traverse".to_owned(),
            _ => "navigate".to_owned(),
        })
        .unwrap_or_else(|| "navigate".to_owned())
}
