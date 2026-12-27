use super::*;

use moli_webapi::base64;
mod dialogs;
mod find;
pub(super) mod geometry;
mod navigator;
mod obsolete;
mod performance;
mod service_worker;
pub(in crate::context_bootstrap) use self::service_worker::refresh_lightweight_popup_service_worker_container;
mod structured_clone;

pub(super) use base64::{window_atob_callback, window_btoa_callback};
pub(super) use base64::{
    window_atob_callback as global_atob_callback, window_btoa_callback as global_btoa_callback,
};
pub(crate) use dialogs::{
    WindowOpenArgs, open_window, window_close_callback, window_focus_callback,
    window_noop_callback, window_open_callback, window_stop_callback,
};
pub(super) use dialogs::{entered_window_api_base_url, parse_entered_window_api_url};
pub(super) use dialogs::{window_alert_callback, window_confirm_callback, window_prompt_callback};
pub(super) use find::window_find_callback;
pub(crate) use navigator::{
    LegacyStorageQuotaCallbackOutcome, LegacyStorageQuotaCallbackTask,
    LegacyStorageQuotaCallbackTaskEffect,
};
pub(super) use navigator::{
    build_legacy_storage_info_object, build_legacy_storage_quota_object,
    global_caches_getter_callback, install_battery_template_bindings,
    install_cache_template_bindings, navigator_can_share_callback, navigator_get_battery_callback,
    navigator_java_enabled_callback, navigator_legacy_get_user_media_callback,
    navigator_media_devices_get_user_media_callback, navigator_permissions_query_callback,
    navigator_send_beacon_callback, navigator_share_callback, navigator_storage_estimate_callback,
    navigator_storage_get_directory_callback, navigator_storage_persist_callback,
    navigator_storage_persisted_callback, navigator_vibrate_callback,
    permission_status_name_getter_callback, permission_status_state_getter_callback,
    settle_cache_storage_result, settle_storage_bucket_operation,
    storage_bucket_caches_getter_callback, storage_bucket_durability_callback,
    storage_bucket_estimate_callback, storage_bucket_expires_callback,
    storage_bucket_get_directory_callback, storage_bucket_indexed_db_getter_callback,
    storage_bucket_locks_getter_callback, storage_bucket_manager_delete_callback,
    storage_bucket_manager_keys_callback, storage_bucket_manager_open_callback,
    storage_bucket_name_getter_callback, storage_bucket_persist_callback,
    storage_bucket_persisted_callback, storage_bucket_set_expires_callback,
};
pub(super) use obsolete::window_obsolete_noop_callback;
pub(super) use performance::performance_now_callback;
pub(crate) use service_worker::{
    PublishedServiceWorker, ServiceWorkerClientMessageCallbackDispatchEffect,
    ServiceWorkerClientMessageDispatchEffect, ServiceWorkerInternalEventCallbackDispatchEffect,
    ServiceWorkerWindowObjects, dispatch_service_worker_client_message_body,
    dispatch_service_worker_controller_change, dispatch_service_worker_lifecycle_notification,
    dispatch_worker_service_worker_client_message_body,
    dispatch_worker_service_worker_controller_change, initialize_service_worker_container,
    publish_service_worker_client_message_source, rebind_service_worker_container,
    retire_service_worker_container, settle_service_worker_ready_completion,
    settle_service_worker_registration_completion, settle_service_worker_unregister_completion,
};
pub(super) use service_worker::{
    bound_service_worker_attribute, install_service_worker_template_bindings,
    navigator_service_worker_controller_getter_callback,
    navigator_service_worker_controllerchange_handler_getter_callback,
    navigator_service_worker_controllerchange_handler_setter_callback,
    navigator_service_worker_get_registration_callback,
    navigator_service_worker_get_registrations_callback,
    navigator_service_worker_message_handler_getter_callback,
    navigator_service_worker_message_handler_setter_callback,
    navigator_service_worker_messageerror_handler_getter_callback,
    navigator_service_worker_messageerror_handler_setter_callback,
    navigator_service_worker_ready_getter_callback, navigator_service_worker_register_callback,
    navigator_service_worker_start_messages_callback, service_worker_object_set_owner_scope,
};
pub(super) use structured_clone::window_structured_clone_callback;
