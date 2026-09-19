use super::{
    model::{
        ChildWindowRealmInit, ChildWindowRealmProjection, ChildWindowRealmRebind, WindowWorldKind,
    },
    snapshot::{capture_child_window_realm_snapshot, validate_child_window_realm_snapshot},
};
use crate::{
    context_bootstrap::{
        WINDOW_NAME_SLOT, bind_current_child_window_document, bind_window_document_performance,
        bind_window_navigator_identity_seed, install_navigation_bootstrap_entry_for_holder,
        reset_window_location_history_navigation_runtime_state, set_window_origin_runtime_state,
        sync_window_location_history_navigation_runtime_surface,
    },
    native_bridge::{
        OwnerDispatchScope, PageScriptHost, WindowExecutionContextOwner,
        child_window_surface::{
            bind_materialized_child_window_indexed_db_factory,
            initialize_child_window_realm_environment, rebind_child_window_document_environment,
        },
        helpers::set_object_slot,
    },
    util::{set_private_value, v8_string},
};
use anyhow::{Result, ensure};

use super::super::{
    document_slots::sync_child_document_window_slots, window::install_child_window_identity_slots,
};

pub(in crate::native_bridge::context_host::child_frame_runtime) fn initialize_child_window_realm_state<
    's,
>(
    host: &mut PageScriptHost,
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    init: ChildWindowRealmInit,
) -> Result<ChildWindowRealmProjection<'s>> {
    validate_registered_realm(host, scope, init)?;
    let snapshot = capture_child_window_realm_snapshot(host, init)?;
    let (parent, top) =
        host.child_browsing_context_parent_top_for_realm_global(scope, init.handle, global);

    validate_child_window_realm_snapshot(host, &snapshot)?;
    install_child_window_identity_slots(scope, global, init.handle, parent, top);
    initialize_child_window_realm_environment(scope, global, init.handle)?;
    if let Some(identity) = host
        .document_resource_loader_for_owner(init.expected_owner)
        .map(|loader| loader.request_client().browser_identity().clone())
    {
        bind_window_navigator_identity_seed(scope, global, &identity)?;
    }
    bind_window_name(scope, global, &snapshot.window_name);
    bind_frame_element(host, scope, global, init.handle);
    bind_navigation(scope, global, &snapshot)?;
    set_window_origin_runtime_state(scope, global, &snapshot.origin)?;
    bind_window_document_performance(
        scope,
        global,
        &snapshot.navigation_type,
        snapshot.performance_timing,
    )?;
    let document = host
        .child_browsing_context_document_wrapper(scope, init.handle)
        .ok_or_else(|| anyhow::anyhow!("missing child Document wrapper"))?;
    sync_child_document_window_slots(scope, document, global, true);
    set_object_slot(scope, global, "document", document.into());
    validate_child_window_realm_snapshot(host, &snapshot)?;
    bind_document(host, scope, &snapshot, document)?;
    if init.world.is_default() {
        host.publish_pending_child_stylesheet_resource_timing(scope, init.handle);
    }

    Ok(ChildWindowRealmProjection { top, document })
}

pub(in crate::native_bridge::context_host::child_frame_runtime) fn rebind_child_window_realm_document_state<
    's,
>(
    host: &mut PageScriptHost,
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    rebind: ChildWindowRealmRebind,
) -> Result<()> {
    ensure!(
        rebind.expected_retired_owner.local_window_id == rebind.current_owner.local_window_id,
        "cannot rebind a child Window realm across LocalWindow replacement"
    );
    let init = ChildWindowRealmInit {
        handle: rebind.handle,
        expected_owner: rebind.current_owner,
        realm_token: rebind.realm_token,
        world: WindowWorldKind::Isolated {
            access_policy: host
                .current_runtime_window_execution_context_identity_for_dispatch_scope(
                    scope,
                    OwnerDispatchScope::Child(rebind.handle),
                )
                .map(|identity| {
                    if identity.grants_universal_access() {
                        crate::native_bridge::WindowExecutionContextAccessPolicy::Universal
                    } else {
                        crate::native_bridge::WindowExecutionContextAccessPolicy::EnforceWebOrigin
                    }
                })
                .unwrap_or_default(),
        },
    };
    validate_registered_realm(host, scope, init)?;
    let snapshot = capture_child_window_realm_snapshot(host, init)?;
    let context = scope.get_current_context();
    host.install_window_context_security_origin(
        scope,
        context,
        OwnerDispatchScope::Child(init.handle),
        init.world.access_policy(),
    );

    rebind_child_window_document_environment(scope, global, rebind.handle)?;
    bind_window_name(scope, global, &snapshot.window_name);
    bind_frame_element(host, scope, global, rebind.handle);
    bind_navigation(scope, global, &snapshot)?;
    set_window_origin_runtime_state(scope, global, &snapshot.origin)?;
    bind_window_document_performance(
        scope,
        global,
        &snapshot.navigation_type,
        snapshot.performance_timing,
    )?;
    bind_materialized_child_window_indexed_db_factory(scope, global, rebind.handle);
    let document = host
        .child_browsing_context_document_wrapper(scope, rebind.handle)
        .ok_or_else(|| anyhow::anyhow!("missing rebound child Document wrapper"))?;
    sync_child_document_window_slots(scope, document, global, true);
    set_object_slot(scope, global, "document", document.into());
    validate_child_window_realm_snapshot(host, &snapshot)?;
    bind_document(host, scope, &snapshot, document)
}

fn bind_document<'s>(
    host: &PageScriptHost,
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: &super::model::ChildWindowRealmSnapshot,
    document: v8::Local<'s, v8::Object>,
) -> Result<()> {
    bind_current_child_window_document(scope, host, snapshot.handle, document)
        .ok_or_else(|| anyhow::anyhow!("missing current child Window Document binding"))
}

fn validate_registered_realm(
    host: &PageScriptHost,
    scope: &mut v8::PinScope<'_, '_>,
    init: ChildWindowRealmInit,
) -> Result<()> {
    let identity = host
        .current_runtime_window_execution_context_identity_for_dispatch_scope(
            scope,
            OwnerDispatchScope::Child(init.handle),
        )
        .ok_or_else(|| anyhow::anyhow!("child Window realm is not registered"))?;
    ensure!(
        identity.owner() == WindowExecutionContextOwner::Frame(init.expected_owner.local_window_id)
            && identity.realm_token() == init.realm_token,
        "child Window realm registration does not match its typed initializer"
    );
    ensure!(
        identity.grants_universal_access()
            == matches!(
                host.effective_window_access_policy(
                    OwnerDispatchScope::Child(init.handle),
                    init.world.access_policy()
                ),
                crate::native_bridge::WindowExecutionContextAccessPolicy::Universal
            ),
        "child Window realm access policy changed during initialization"
    );
    Ok(())
}

fn bind_window_name(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    name: &str,
) {
    if let Some(name) = v8_string(scope, name) {
        set_private_value(scope, global, WINDOW_NAME_SLOT, name.into());
    }
}

fn bind_frame_element<'s>(
    host: &mut PageScriptHost,
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    handle: crate::document_runtime::DomHandle,
) {
    let host_ptr = host as *mut PageScriptHost;
    let Some(owner_context) =
        crate::native_bridge::node::node_owner_document_relevant_context(scope, host_ptr, handle)
    else {
        return;
    };
    let frame_element = {
        let owner_scope = &mut v8::ContextScope::new(scope, owner_context);
        let Some(frame_element) =
            host.native_bridge_mut()
                .wrap_handle(owner_scope, host_ptr, handle)
        else {
            return;
        };
        v8::Global::new(owner_scope, frame_element)
    };
    let frame_element = v8::Local::new(scope, &frame_element);
    set_private_value(
        scope,
        global,
        "__moliWindowFrameElement",
        frame_element.into(),
    );
}

fn bind_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    snapshot: &super::model::ChildWindowRealmSnapshot,
) -> Result<()> {
    reset_window_location_history_navigation_runtime_state(
        scope,
        global,
        snapshot.current_url.as_str(),
    )?;
    install_navigation_bootstrap_entry_for_holder(scope, global, &snapshot.navigation_seed);
    sync_window_location_history_navigation_runtime_surface(scope, global);
    Ok(())
}
