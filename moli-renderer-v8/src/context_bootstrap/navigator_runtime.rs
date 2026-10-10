mod clipboard;
use moli_webapi::navigator_collections as collections;
mod credentials;
mod encrypted_media;
mod gamepad;
mod geolocation;
use moli_webapi::media_capabilities;
mod media_devices;
pub(super) mod media_session;
mod midi;
#[cfg(test)]
pub(crate) use midi::map_for_test as midi_map_for_test;
mod navigator;
mod navigator_subobjects;
use moli_webapi::media_capabilities::promises;
mod protocol_handlers;
mod screen;
mod user_activation;
mod viewport;
mod visual_viewport;
mod wake_lock;
mod window_state;

pub(crate) use encrypted_media::EncryptedMediaRequestTask;
pub(in crate::context_bootstrap) use encrypted_media::finalize_media_realm_bindings;
pub(crate) use geolocation::notify_geolocation_override_changed;

pub(in crate::context_bootstrap) use self::clipboard::clipboard_item_constructor_callback;
pub(crate) use self::navigator::build_lightweight_popup_window_navigator_object;
pub(super) use self::navigator::finalize_navigator_realm_bindings;
pub(super) use self::navigator::install_navigator_template_bindings;
pub(crate) use self::navigator::install_worker_navigator_runtime_state;
pub(crate) use self::navigator::navigator_owner_dispatch_scope;
pub(in crate::context_bootstrap) use self::navigator::{
    SERVICE_WORKER_OWNER_TOKEN_SLOT, STORAGE_BUCKET_MANAGER_CHILD_HANDLE_SLOT,
    STORAGE_BUCKET_MANAGER_POPUP_ID_SLOT, STORAGE_MANAGER_CHILD_HANDLE_SLOT,
    STORAGE_MANAGER_POPUP_ID_SLOT, build_storage_manager_worker_template,
    finalize_navigator_credentials_realm_bindings,
    install_storage_manager_constructor_template_bindings, navigator_has_sticky_activation,
    navigator_has_transient_activation, service_worker_container_for_client,
    service_worker_owner_token_value,
};
#[cfg(test)]
pub(crate) use self::navigator::{
    materialized_navigator_subobject_keys, navigator_storage_wrapper_diagnostics,
};
pub(in crate::context_bootstrap) use self::screen::{
    build_window_screen, install_screen_template_bindings,
};
pub(in crate::context_bootstrap) use self::viewport::{
    build_window_viewport, install_viewport_template_bindings,
};
pub(in crate::context_bootstrap) use self::visual_viewport::{
    build_window_visual_viewport, install_visual_viewport_template_bindings,
};
pub(crate) use self::window_state::{
    bind_window_navigator_identity_seed, set_window_navigator_identity,
};
pub(super) use self::window_state::{
    build_window_navigator_for_receiver, install_navigator_runtime_state,
};

pub(crate) use self::screen::dispatch_screen_orientation_change;
pub(crate) use self::visual_viewport::dispatch_window_visual_viewport_event;
