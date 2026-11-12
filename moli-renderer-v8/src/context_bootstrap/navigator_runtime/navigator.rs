use super::super::window_runtime::{
    build_legacy_storage_quota_object, initialize_service_worker_container,
    navigator_can_share_callback, navigator_get_battery_callback, navigator_java_enabled_callback,
    navigator_legacy_get_user_media_callback, navigator_permissions_query_callback,
    navigator_send_beacon_callback, navigator_service_worker_controller_getter_callback,
    navigator_service_worker_controllerchange_handler_getter_callback,
    navigator_service_worker_controllerchange_handler_setter_callback,
    navigator_service_worker_get_registration_callback,
    navigator_service_worker_get_registrations_callback,
    navigator_service_worker_message_handler_getter_callback,
    navigator_service_worker_message_handler_setter_callback,
    navigator_service_worker_messageerror_handler_getter_callback,
    navigator_service_worker_messageerror_handler_setter_callback,
    navigator_service_worker_ready_getter_callback, navigator_service_worker_register_callback,
    navigator_service_worker_start_messages_callback, navigator_share_callback,
    navigator_storage_estimate_callback, navigator_storage_get_directory_callback,
    navigator_storage_persist_callback, navigator_storage_persisted_callback,
    navigator_vibrate_callback, permission_status_name_getter_callback,
    permission_status_state_getter_callback, service_worker_object_set_owner_scope,
};
use super::super::*;
use super::clipboard::{build_clipboard_object, install_clipboard_template_bindings};
use super::collections::{
    build_navigator_plugin_collections, install_navigator_collection_template_bindings,
};
use super::gamepad::navigator_get_gamepads_callback;
use super::geolocation::{build_geolocation_object, install_geolocation_template_bindings};
use super::media_capabilities::{
    build_media_capabilities_object, install_media_capabilities_template_bindings,
};
use super::media_devices::{build_media_devices_object, install_media_devices_template_bindings};
use super::navigator_subobjects::{NavigatorSubobject, ensure_navigator_subobject};
use crate::document_runtime::DomHandle;
use crate::native_bridge::OwnerDispatchScope;
use crate::util::{
    callback_data_index_value, callback_data_item, get_private_value, serialize_v8_array,
    set_private_value, throw_type_error,
};
use crate::web_api_interfaces;
use moli_browser_profile::{BrowserIdentityProfile, navigator_app_version};
use moli_webapi::navigator_ua_data::build_navigator_ua_data_object;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

const NAVIGATOR_RUNTIME_DATA_KEYS: &[&str] = &[
    "userAgent",
    "appCodeName",
    "appName",
    "appVersion",
    "platform",
    "language",
    "vendor",
    "vendorSub",
    "product",
    "productSub",
    "onLine",
    "hardwareConcurrency",
    "maxTouchPoints",
    "webdriver",
    "languages",
    "mimeTypes",
    "plugins",
    "pdfViewerEnabled",
    "deviceMemory",
    "doNotTrack",
    "connection",
    "userAgentData",
    "permissions",
    "storage",
    "webkitTemporaryStorage",
    "webkitPersistentStorage",
    "mediaDevices",
    "serviceWorker",
    "clipboard",
    "userActivation",
    "storageBuckets",
    "geolocation",
    "mediaCapabilities",
    "credentials",
    "wakeLock",
    "mediaSession",
    "locks",
];
const WORKER_NAVIGATOR_INSTALLED_SLOT: &str = "__moliWorkerNavigatorInstalled";
const WORKER_NAVIGATOR_MATERIALIZING_SLOT: &str = "__moliWorkerNavigatorMaterializing";
const WORKER_NAVIGATOR_STORAGE_APIS_AVAILABLE_SLOT: &str =
    "__moliWorkerNavigatorStorageApisAvailable";
const WORKER_NAVIGATOR_USER_AGENT_SEED_SLOT: &str = "__moliWorkerNavigatorUserAgentSeed";
const WORKER_NAVIGATOR_ACCEPT_LANGUAGE_SEED_SLOT: &str = "__moliWorkerNavigatorAcceptLanguageSeed";
const WORKER_NAVIGATOR_BACKING_SLOT: &str = "__moliWorkerNavigatorBacking";

const NAVIGATOR_STORAGE_OWNER_CHILD_HANDLE_SLOT: &str = "__moliNavigatorStorageOwnerChildHandle";
const NAVIGATOR_STORAGE_OWNER_POPUP_ID_SLOT: &str = "__moliNavigatorStorageOwnerPopupId";
const NAVIGATOR_LANGUAGES_SLOT: &str = "__moliNavigatorLanguages";

pub(in crate::context_bootstrap) const STORAGE_MANAGER_CHILD_HANDLE_SLOT: &str =
    "__moliStorageManagerChildHandle";
pub(in crate::context_bootstrap) const STORAGE_MANAGER_POPUP_ID_SLOT: &str =
    "__moliStorageManagerPopupId";
pub(in crate::context_bootstrap) const STORAGE_BUCKET_MANAGER_CHILD_HANDLE_SLOT: &str =
    "__moliStorageBucketManagerChildHandle";
pub(in crate::context_bootstrap) const STORAGE_BUCKET_MANAGER_POPUP_ID_SLOT: &str =
    "__moliStorageBucketManagerPopupId";
const SERVICE_WORKER_CONTAINER_ONMESSAGE_SLOT: &str = "__moliServiceWorkerContainerOnmessage";
const SERVICE_WORKER_CONTAINER_ONMESSAGEERROR_SLOT: &str =
    "__moliServiceWorkerContainerOnmessageerror";
const SERVICE_WORKER_CONTAINER_ONCONTROLLERCHANGE_SLOT: &str =
    "__moliServiceWorkerContainerOncontrollerchange";
const SERVICE_WORKER_CONTAINER_CONTROLLER_SLOT: &str = "__moliServiceWorkerContainerController";
pub(in crate::context_bootstrap) const SERVICE_WORKER_OWNER_TOKEN_SLOT: &str =
    "__moliServiceWorkerOwner";

#[derive(Default, WebApiObject)]
#[webapi(interface = web_api_interfaces::Permissions)]
struct PermissionsObjectDeclaration {}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Permissions, enumerable)]
struct PermissionsPrototypeMethodsDeclaration {
    #[webapi(method, length = 1, callback = navigator_permissions_query_callback, returns_promise)]
    query: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Navigator)]
struct NavigatorObjectDeclaration<'scope> {
    #[webapi(slot = NAVIGATOR_RUNTIME_DATA_SLOT)]
    runtime_data: v8::Local<'scope, v8::Object>,

    #[webapi(slot = super::protocol_handlers::DOCUMENT_SLOT)]
    document: Option<v8::Local<'scope, v8::Object>>,

    #[webapi(slot = super::protocol_handlers::ORIGIN_SLOT)]
    origin: String,
}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Navigator, enumerable, signature)]
struct NavigatorRuntimeDataPrototypeDeclaration {
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 7))]
    vendor_sub: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 9))]
    product_sub: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 6))]
    vendor: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 12))]
    max_touch_points: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 29))]
    user_activation: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 31))]
    geolocation: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 19))]
    do_not_track: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 24))]
    webkit_temporary_storage: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 25))]
    webkit_persistent_storage: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 11))]
    hardware_concurrency: (),
    #[webapi(accessor_property, getter = navigator_cookie_enabled_getter_callback)]
    cookie_enabled: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 1))]
    app_code_name: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 2))]
    app_name: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 3))]
    app_version: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 4))]
    platform: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 8))]
    product: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 0))]
    user_agent: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 5))]
    language: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 14))]
    languages: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 10))]
    on_line: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 13))]
    webdriver: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 16))]
    plugins: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 15))]
    mime_types: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 17))]
    pdf_viewer_enabled: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 20))]
    connection: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 32))]
    media_capabilities: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 35))]
    media_session: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 18))]
    device_memory: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 21))]
    user_agent_data: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 22))]
    permissions: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 23))]
    storage: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 26))]
    media_devices: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 27))]
    service_worker: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 28))]
    clipboard: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 30))]
    storage_buckets: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 34))]
    wake_lock: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 36))]
    locks: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment, prototype = "Navigator", receiver = [web_api_interfaces::Navigator], signature)]
struct NavigatorCredentialsPrototypeDeclaration {
    #[webapi(accessor_property, enumerable, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 33))]
    credentials: (),
}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Navigator, signature)]
struct NavigatorPrototypeMethodsDeclaration {
    #[webapi(method, enumerable, length = 0, callback = navigator_get_gamepads_callback)]
    get_gamepads: (),

    #[webapi(method, enumerable, length = 0, callback = navigator_java_enabled_callback)]
    java_enabled: (),

    #[webapi(method, enumerable, length = 1, callback = navigator_send_beacon_callback)]
    send_beacon: (),

    #[webapi(method, enumerable, length = 0, callback = navigator_get_battery_callback, returns_promise)]
    get_battery: (),

    #[webapi(method, enumerable, length = 1, callback = navigator_vibrate_callback)]
    vibrate: (),

    #[webapi(method = "getAutoplayPolicy", enumerable, length = 1, callback = navigator_get_autoplay_policy_callback)]
    get_autoplay_policy: (),

    // Legacy callback form of MediaDevices.getUserMedia, still in Chrome.
    #[webapi(method, enumerable, length = 3, callback = navigator_legacy_get_user_media_callback)]
    get_user_media: (),

    #[webapi(method = "webkitGetUserMedia", enumerable, length = 3, callback = navigator_legacy_get_user_media_callback)]
    webkit_get_user_media: (),

    // Web Share: [SecureContext], removed below for insecure realms.
    #[webapi(method, enumerable, length = 0, callback = navigator_share_callback, returns_promise)]
    share: (),

    #[webapi(method, enumerable, length = 0, callback = navigator_can_share_callback)]
    can_share: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::WorkerNavigator)]
struct WorkerNavigatorObjectDeclaration<'scope> {
    #[webapi(slot = NAVIGATOR_RUNTIME_DATA_SLOT)]
    runtime_data: v8::Local<'scope, v8::Object>,
}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WorkerNavigator, enumerable, signature)]
struct WorkerNavigatorRuntimeDataPrototypeDeclaration {
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 0))]
    user_agent: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 1))]
    app_code_name: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 2))]
    app_name: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 3))]
    app_version: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 4))]
    platform: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 5))]
    language: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 8))]
    product: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 10))]
    on_line: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 11))]
    hardware_concurrency: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 14))]
    languages: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 18))]
    device_memory: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 20))]
    connection: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 21))]
    user_agent_data: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 23))]
    storage: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 27))]
    service_worker: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 30))]
    storage_buckets: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 32))]
    media_capabilities: (),
    #[webapi(accessor_property, getter = navigator_runtime_data_getter_callback, data = callback_data_index_value(scope, 36))]
    locks: (),
}

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PermissionStatus, signature, enumerable)]
struct PermissionStatusPrototypeDeclaration {
    #[webapi(accessor_property, getter = permission_status_name_getter_callback)]
    name: (),
    #[webapi(accessor_property, getter = permission_status_state_getter_callback)]
    state: (),
}

#[derive(Default, WebApiObject)]
#[webapi(
    interface = web_api_interfaces::NetworkInformation, signature)]
struct NavigatorConnectionDeclaration {
    // `type` and `downlinkMax` are installed per platform by
    // `build_navigator_connection`.
    #[webapi(data_property, enumerable, value = DEFAULT_CONNECTION_EFFECTIVE_TYPE)]
    effective_type: (),

    #[webapi(data_property, enumerable, value = DEFAULT_CONNECTION_DOWNLINK)]
    downlink: (),

    #[webapi(data_property, enumerable, value = DEFAULT_CONNECTION_RTT)]
    rtt: (),

    #[webapi(accessor_property, getter = navigator_connection_save_data_getter_callback, enumerable)]
    save_data: (),

    #[webapi(accessor_property, enumerable, getter = simple_event_target_handler_getter_callback, setter = simple_event_target_handler_setter_callback, data = v8str(scope, "onchange"), setter_data = v8str(scope, "onchange"))]
    onchange: (),

    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StorageManager)]
struct StorageManagerObjectDeclaration {}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::StorageManager, enumerable)]
struct StorageManagerTemplateMethodsDeclaration {
    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_persisted_callback)]
    persisted: (),

    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_persist_callback)]
    persist: (),

    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_estimate_callback)]
    estimate: (),

    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_get_directory_callback)]
    get_directory: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::StorageManager, enumerable)]
struct StorageManagerWorkerTemplateMethodsDeclaration {
    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_persisted_callback)]
    persisted: (),

    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_estimate_callback)]
    estimate: (),

    #[webapi(returns_promise, method, length = 0, callback = navigator_storage_get_directory_callback)]
    get_directory: (),
}

pub(in crate::context_bootstrap) fn build_storage_manager_worker_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    StorageManagerWorkerTemplateMethodsDeclaration::build(scope)
}

pub(in crate::context_bootstrap) fn install_storage_manager_constructor_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    include_persist: bool,
) {
    let prototype = template.prototype_template(scope);
    if include_persist {
        StorageManagerTemplateMethodsDeclaration::initialize_prototype_template(scope, prototype);
    } else {
        StorageManagerWorkerTemplateMethodsDeclaration::initialize_prototype_template(
            scope, prototype,
        );
    }
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StorageBucketManager)]
struct StorageBucketManagerObjectDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ServiceWorkerContainer, signature)]
struct ServiceWorkerContainerDeclaration<'scope> {
    #[webapi(prototype)]
    prototype: v8::Local<'scope, v8::Object>,
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),

    #[webapi(slot = SERVICE_WORKER_CONTAINER_ONMESSAGE_SLOT, init = "null")]
    _onmessage: (),

    #[webapi(slot = SERVICE_WORKER_CONTAINER_ONMESSAGEERROR_SLOT, init = "null")]
    _onmessageerror: (),

    #[webapi(slot = SERVICE_WORKER_CONTAINER_ONCONTROLLERCHANGE_SLOT, init = "null")]
    _oncontrollerchange: (),

    #[webapi(slot = SERVICE_WORKER_CONTAINER_CONTROLLER_SLOT, init = "null")]
    _controller: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ServiceWorkerContainer, enumerable)]
struct ServiceWorkerContainerPrototypeDeclaration {
    #[webapi(accessor_property, getter = navigator_service_worker_ready_getter_callback, returns_promise)]
    ready: (),

    #[webapi(method, length = 0, callback = navigator_service_worker_start_messages_callback)]
    start_messages: (),

    #[webapi(accessor_property = "controller", enumerable, getter = navigator_service_worker_controller_getter_callback)]
    controller: (),

    #[webapi(
        method,
        enumerable,
        callback = navigator_service_worker_register_callback,
        returns_promise,
        length = 1
    )]
    register: (),

    #[webapi(
        method,
        enumerable,
        callback = navigator_service_worker_get_registration_callback,
        returns_promise,
        length = 0
    )]
    get_registration: (),

    #[webapi(
        method,
        enumerable,
        callback = navigator_service_worker_get_registrations_callback,
        returns_promise,
        length = 0
    )]
    get_registrations: (),

    #[webapi(
        method,
        enumerable,
        callback = service_worker_start_messages_callback,
        length = 0
    )]
    start_messages: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = navigator_service_worker_message_handler_getter_callback,
        setter = navigator_service_worker_message_handler_setter_callback
    )]
    onmessage: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = navigator_service_worker_messageerror_handler_getter_callback,
        setter = navigator_service_worker_messageerror_handler_setter_callback
    )]
    onmessageerror: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = navigator_service_worker_controllerchange_handler_getter_callback,
        setter = navigator_service_worker_controllerchange_handler_setter_callback
    )]
    oncontrollerchange: (),
}

fn service_worker_start_messages_callback(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    // Window clients already admit Service Worker messages to their Page task queue.
}

#[derive(WebApiObject)]
#[webapi(plain, scope_lifetime = 'scope)]
struct WindowNavigatorBackingDeclaration<'scope, 'profile> {
    #[webapi(data_property, enumerable)]
    user_agent: &'profile str,

    #[webapi(data_property, enumerable)]
    app_code_name: &'static str,

    #[webapi(data_property, enumerable)]
    app_name: &'static str,

    #[webapi(data_property, enumerable)]
    app_version: &'profile str,

    #[webapi(data_property, enumerable)]
    platform: &'profile str,

    #[webapi(data_property, enumerable)]
    language: &'profile str,

    #[webapi(data_property, enumerable)]
    vendor: &'static str,

    #[webapi(data_property, enumerable)]
    vendor_sub: &'static str,

    #[webapi(data_property, enumerable)]
    product: &'static str,

    #[webapi(data_property, enumerable)]
    product_sub: &'static str,

    #[webapi(data_property, enumerable)]
    on_line: bool,

    #[webapi(data_property, enumerable)]
    hardware_concurrency: f64,

    #[webapi(data_property, enumerable)]
    max_touch_points: f64,

    #[webapi(data_property, enumerable)]
    webdriver: bool,

    #[webapi(data_property, enumerable)]
    languages: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    mime_types: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    plugins: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    pdf_viewer_enabled: bool,

    #[webapi(data_property, enumerable)]
    device_memory: f64,

    #[webapi(data_property, enumerable)]
    do_not_track: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    connection: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    user_agent_data: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    permissions: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    storage: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    webkit_temporary_storage: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    webkit_persistent_storage: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    media_devices: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    service_worker: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    clipboard: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    user_activation: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    storage_buckets: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    geolocation: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    media_capabilities: v8::Local<'scope, v8::Value>,
    #[webapi(data_property, enumerable)]
    credentials: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    wake_lock: v8::Local<'scope, v8::Value>,
    #[webapi(data_property, enumerable)]
    media_session: v8::Local<'scope, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(plain, scope_lifetime = 'scope)]
struct WorkerNavigatorBackingDeclaration<'scope, 'profile> {
    #[webapi(data_property, enumerable)]
    user_agent: &'profile str,

    #[webapi(data_property, enumerable)]
    app_code_name: &'static str,

    #[webapi(data_property, enumerable)]
    app_name: &'static str,

    #[webapi(data_property, enumerable)]
    app_version: &'profile str,

    #[webapi(data_property, enumerable)]
    platform: &'profile str,

    #[webapi(data_property, enumerable)]
    language: &'profile str,

    #[webapi(data_property, enumerable)]
    vendor: &'static str,

    #[webapi(data_property, enumerable)]
    vendor_sub: &'static str,

    #[webapi(data_property, enumerable)]
    product: &'static str,

    #[webapi(data_property, enumerable)]
    product_sub: &'static str,

    #[webapi(data_property, enumerable)]
    on_line: bool,

    #[webapi(data_property, enumerable)]
    hardware_concurrency: f64,

    #[webapi(data_property, enumerable)]
    device_memory: f64,

    #[webapi(data_property, enumerable)]
    languages: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    user_agent_data: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    storage: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    storage_buckets: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    service_worker: v8::Local<'scope, v8::Value>,

    #[webapi(data_property, enumerable)]
    media_capabilities: v8::Local<'scope, v8::Value>,
}

fn navigator_runtime_data_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(backing) = navigator_receiver_data(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let Some(key) = callback_data_item(
        scope,
        &args,
        NAVIGATOR_RUNTIME_DATA_KEYS,
        "Navigator runtime data keys",
    ) else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    if key == "serviceWorker" {
        // Window Navigators retain their Document's native origin, including
        // sandboxed HTTP documents and inherited about:blank/srcdoc origins.
        // Check before returning a cached container. WorkerNavigator has its
        // own exposure policy and does not carry this Window-only slot.
        let origin = moli_webapi_declare::web_api_object_target(scope, args.this())
            .and_then(|navigator| {
                get_private_value(scope, navigator, super::protocol_handlers::ORIGIN_SLOT)
            })
            .and_then(|value| v8::Local::<v8::String>::try_from(value).ok());
        if origin.is_some_and(|origin| origin.to_rust_string_lossy(scope) == "null") {
            crate::webidl::throw_dom_exception(
                scope,
                "SecurityError",
                "Access to service workers is denied in this document origin.",
            );
            return;
        }
    }
    if matches!(key, "language" | "languages" | "userAgentData")
        && let Some(identity) = worker_navigator_identity(scope, backing)
    {
        match key {
            "language" => {
                if let Some(value) = v8_string(scope, identity.language()) {
                    rv.set(value.into());
                }
                return;
            }
            "userAgentData" => {
                // Like Chromium, each access takes a metadata snapshot. An
                // already held NavigatorUAData keeps its original values.
                rv.set(build_navigator_ua_data_object(scope, &identity).into());
                return;
            }
            "languages" => {
                let previous = get_private_value(scope, backing, NAVIGATOR_LANGUAGES_SLOT)
                    .and_then(|value| value.to_string(scope))
                    .map(|value| value.to_rust_string_lossy(scope));
                // Distinct Navigator lists can produce the same HTTP header.
                if previous.as_deref().is_none_or(|previous| {
                    previous
                        .split(',')
                        .ne(identity.languages().iter().map(String::as_str))
                }) {
                    if let Some(value) = v8_string(scope, &identity.languages().join(",")) {
                        set_private_value(scope, backing, NAVIGATOR_LANGUAGES_SLOT, value.into());
                    }
                    let _ = backing.set(
                        scope,
                        v8str(scope, "languages").into(),
                        v8::undefined(scope).into(),
                    );
                }
            }
            _ => unreachable!(),
        }
    }
    if let Some(subobject) = NavigatorSubobject::from_key(key) {
        match ensure_navigator_subobject(scope, backing, subobject) {
            Ok(value) => rv.set(value),
            Err(error) => throw_type_error(scope, &error.to_string()),
        }
        return;
    }
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let host = unsafe { &*host_ptr };
        match key {
            "onLine" => {
                rv.set_bool(host.navigator_online());
                return;
            }
            "maxTouchPoints" => {
                rv.set_uint32(host.navigator_overrides().max_touch_points);
                return;
            }
            _ => {}
        }
    }
    if key == "webdriver" && navigator_query_overrides(scope).automation {
        rv.set_bool(true);
        return;
    }
    if key == "hardwareConcurrency"
        && let Some(value) = navigator_query_overrides(scope).hardware_concurrency
    {
        rv.set_uint32(value.get());
        return;
    }
    match backing.get(scope, v8str(scope, key).into()) {
        Some(value) => rv.set(value),
        None => rv.set(v8::undefined(scope).into()),
    }
}

fn navigator_query_overrides(
    scope: &mut v8::PinScope<'_, '_>,
) -> moli_page_types::NavigatorQueryOverrides {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        return unsafe { &*host_ptr }.navigator_overrides().queries;
    }
    scope
        .get_slot::<std::rc::Rc<std::cell::RefCell<moli_page_types::NavigatorEmulationSessions>>>()
        .map(|sessions| sessions.borrow().effective())
        .unwrap_or_default()
}

fn navigator_cookie_enabled_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let enabled = context_host_ptr_from_global_bridge(scope)
        .is_some_and(|host_ptr| unsafe { (&*host_ptr).browser_cookie_enabled() });
    rv.set(v8::Boolean::new(scope, enabled).into());
}

pub(in crate::context_bootstrap) fn navigator_has_sticky_activation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigator: v8::Local<'s, v8::Object>,
) -> bool {
    navigator_runtime_data_object(scope, navigator)
        .and_then(|backing| super::user_activation::activation_state(scope, backing))
        .is_some_and(|(_, sticky)| sticky)
}

/// Transient activation of the Window that owns `navigator` (Web Share and
/// other activation-gated Navigator methods).
pub(in crate::context_bootstrap) fn navigator_has_transient_activation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigator: v8::Local<'s, v8::Object>,
) -> bool {
    navigator_runtime_data_object(scope, navigator)
        .and_then(|backing| super::user_activation::activation_state(scope, backing))
        .is_some_and(|(active, _)| active)
}

fn navigator_connection_save_data_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_bool(
        navigator_query_overrides(scope)
            .data_saver
            .unwrap_or(DEFAULT_CONNECTION_SAVE_DATA),
    );
}

fn navigator_get_autoplay_policy_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'getAutoplayPolicy': 1 argument required",
        );
        return;
    }

    let argument = args.get(0);
    let supported = if let Ok(object) = v8::Local::<v8::Object>::try_from(argument) {
        let is_media_element =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, object)
                .ok()
                .is_some_and(|(runtime_ptr, handle)| {
                    unsafe { &*runtime_ptr }
                        .dom_host()
                        .node(handle)
                        .and_then(crate::dom::native::Node::as_element)
                        .is_some_and(|element| {
                            element.is_html_element("audio") || element.is_html_element("video")
                        })
                });
        is_media_element || super::super::web_audio_runtime::is_audio_context_object(scope, object)
    } else {
        argument.to_string(scope).is_some_and(|value| {
            matches!(
                value.to_rust_string_lossy(scope).as_str(),
                "mediaelement" | "audiocontext"
            )
        })
    };

    if !supported {
        throw_type_error(
            scope,
            "Failed to execute 'getAutoplayPolicy': unsupported argument",
        );
        return;
    }
    if let Some(policy) = v8_string(scope, "allowed") {
        rv.set(policy.into());
    }
}

pub(in crate::context_bootstrap) fn install_navigator_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    install_clipboard_template_bindings(scope, template, interface_name);
    install_geolocation_template_bindings(scope, template, interface_name);
    install_navigator_collection_template_bindings(scope, template, interface_name);
    super::gamepad::install(scope, template, interface_name);
    install_media_capabilities_template_bindings(scope, template, interface_name);
    super::credentials::install(scope, template, interface_name);
    super::media_session::install(scope, template, interface_name);
    super::wake_lock::install(scope, template, interface_name);
    crate::context_bootstrap::web_locks::install(scope, template, interface_name);
    super::user_activation::install_user_activation_template_bindings(
        scope,
        template,
        interface_name,
    );
    let prototype = template.prototype_template(scope);
    match interface_name {
        "MediaDevices" | "MediaDeviceInfo" | "InputDeviceInfo" => {
            install_media_devices_template_bindings(scope, template, interface_name)
        }
        "Navigator" => {
            NavigatorRuntimeDataPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
            NavigatorPrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype);
            super::protocol_handlers::install(scope, prototype);
        }
        "WorkerNavigator" => {
            WorkerNavigatorRuntimeDataPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "ServiceWorkerContainer" => {
            ServiceWorkerContainerPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "Permissions" => {
            PermissionsPrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype);
        }
        "PermissionStatus" => {
            PermissionStatusPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "NavigatorUAData" => {
            moli_webapi::navigator_ua_data::install(scope, template);
        }
        _ => {}
    }
    super::encrypted_media::install(scope, template, interface_name);
    super::midi::install(scope, template, interface_name);
}

pub(in crate::context_bootstrap) fn finalize_navigator_credentials_realm_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let global = scope.get_current_context().global(scope);
    if super::super::runtime_state::window_realm_secure_context_available(scope, global) {
        NavigatorCredentialsPrototypeDeclaration::default()
            .initialize(scope, prototype)
            .map_err(|error| anyhow!("failed to initialize Navigator credentials: {error}"))?;
    }
    Ok(())
}

pub(in crate::context_bootstrap) fn finalize_navigator_realm_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let window = scope.get_current_context().global(scope);
    let secure_context =
        super::super::runtime_state::window_realm_secure_context_available(scope, window);
    if !secure_context {
        delete_object_property(scope, prototype, "gpu")?;
        delete_object_property(scope, prototype, "registerProtocolHandler")?;
        delete_object_property(scope, prototype, "unregisterProtocolHandler")?;
        delete_object_property(scope, prototype, "clipboard")?;
        delete_object_property(scope, prototype, "credentials")?;
        delete_object_property(scope, prototype, "mediaDevices")?;
        delete_object_property(scope, prototype, "share")?;
        delete_object_property(scope, prototype, "canShare")?;
        delete_object_property(scope, prototype, "wakeLock")?;
        delete_object_property(scope, prototype, "requestMIDIAccess")?;
        delete_object_property(scope, prototype, "requestMediaKeySystemAccess")?;
        delete_object_property(scope, prototype, "storage")?;
        delete_object_property(scope, prototype, "storageBuckets")?;
        delete_object_property(scope, prototype, "locks")?;
        delete_object_property(scope, prototype, "serviceWorker")?;
        delete_object_property(scope, prototype, "userAgentData")?;
    }
    Ok(())
}

fn filter_worker_navigator_secure_context_exposure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
    secure_context: bool,
) -> Result<()> {
    if !secure_context {
        delete_object_property(scope, prototype, "gpu")?;
        delete_object_property(scope, prototype, "storage")?;
        delete_object_property(scope, prototype, "storageBuckets")?;
        delete_object_property(scope, prototype, "locks")?;
        delete_object_property(scope, prototype, "serviceWorker")?;
        delete_object_property(scope, prototype, "userAgentData")?;
    }
    Ok(())
}

fn delete_object_property(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    name: &'static str,
) -> Result<()> {
    object
        .delete(scope, v8str(scope, name).into())
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(|| anyhow!("failed to remove unavailable Navigator.{name} property"))
}

fn build_languages_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    languages: &[String],
) -> Result<v8::Local<'s, v8::Array>> {
    let array = serialize_v8_array(scope, languages)
        .or_else(|| serialize_v8_array(scope, [""]))
        .unwrap_or_else(|| v8::Array::new(scope, 0));
    // NavigatorLanguage returns a FrozenArray in both Window and Worker realms.
    // Freeze the native snapshot before it can enter the lazy subobject cache.
    if array.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
        return Err(anyhow!("failed to freeze Navigator.languages"));
    }
    Ok(array)
}

/// Chrome exposes `NetworkInformation.type` and `.downlinkMax` only where its
/// `NetInfoDownlinkMax` feature is on: Android and ChromeOS. Desktop Chrome on
/// Windows, macOS and Linux has neither member.
fn network_information_exposes_type_and_downlink_max(ua_platform: &str) -> bool {
    matches!(ua_platform, "Android" | "Chrome OS")
}

fn build_navigator_connection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let connection = NavigatorConnectionDeclaration::default()
        .bind(scope)
        .map_err(|error| anyhow!("failed to bind navigator.connection object: {error}"))?;
    let identity = navigator_identity_from_backing(scope, backing);
    if network_information_exposes_type_and_downlink_max(identity.platform()) {
        moli_webapi_declare::define_declared_enumerable_data_property(
            scope,
            connection,
            "type",
            DEFAULT_CONNECTION_TYPE,
        )
        .and_then(|()| {
            moli_webapi_declare::define_declared_enumerable_data_property(
                scope,
                connection,
                "downlinkMax",
                &DEFAULT_CONNECTION_DOWNLINK_MAX,
            )
        })
        .map_err(|error| anyhow!("failed to define navigator.connection members: {error}"))?;
    }
    Ok(connection)
}

fn build_service_worker_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_child: Option<DomHandle>,
    owner_popup: Option<u64>,
) -> Result<v8::Local<'s, v8::Object>> {
    let prototype = ensure_intrinsic_interface_prototype(scope, "ServiceWorkerContainer")?;
    let service_worker = ServiceWorkerContainerDeclaration::new(prototype)
        .bind(scope)
        .map_err(|error| anyhow!("failed to bind navigator.serviceWorker object: {error}"))?;
    let owner = owner_child
        .map(OwnerDispatchScope::Child)
        .or_else(|| owner_popup.map(OwnerDispatchScope::LightweightPopup))
        .unwrap_or(OwnerDispatchScope::Top);
    service_worker_object_set_owner_scope(scope, service_worker, owner);
    initialize_service_worker_container(scope, service_worker);
    crate::worker::retain_worker_service_worker_container(scope, service_worker);
    Ok(service_worker)
}

pub(in crate::context_bootstrap) fn service_worker_owner_token_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: OwnerDispatchScope,
) -> v8::Local<'s, v8::Value> {
    let token = match owner {
        OwnerDispatchScope::Top => None,
        OwnerDispatchScope::Child(handle) => Some(format!("child:{}", handle.index())),
        OwnerDispatchScope::LightweightPopup(popup_id) => Some(format!("popup:{popup_id}")),
    };
    token
        .and_then(|token| v8_string(scope, &token))
        .map(v8::Local::into)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

fn build_navigator_plugin_collection_subobject<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
    requested: NavigatorSubobject,
) -> Result<v8::Local<'s, v8::Value>> {
    let collections = build_navigator_plugin_collections(scope)
        .ok_or_else(|| anyhow!("failed to build navigator plugin collections"))?;
    let mime_types: v8::Local<'s, v8::Value> = collections.mime_types.into();
    let plugins: v8::Local<'s, v8::Value> = collections.plugins.into();
    collections
        .initialize(scope, backing)
        .map_err(|error| anyhow!("failed to cache navigator plugin collections: {error}"))?;
    match requested {
        NavigatorSubobject::MimeTypes => Ok(mime_types),
        NavigatorSubobject::Plugins => Ok(plugins),
        _ => Err(anyhow!(
            "navigator plugin collection builder received an unrelated subobject"
        )),
    }
}

pub(super) fn build_lazy_navigator_subobject_in_current_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
    subobject: NavigatorSubobject,
) -> Result<v8::Local<'s, v8::Value>> {
    let (owner_child, owner_popup) = navigator_backing_owner(scope, backing);
    let value: v8::Local<'s, v8::Value> = match subobject {
        NavigatorSubobject::Languages => {
            let languages = effective_navigator_languages(scope, backing);
            build_languages_array(scope, &languages)?.into()
        }
        NavigatorSubobject::MimeTypes | NavigatorSubobject::Plugins => {
            build_navigator_plugin_collection_subobject(scope, backing, subobject)?
        }
        NavigatorSubobject::Connection => build_navigator_connection(scope, backing)?.into(),
        NavigatorSubobject::UserAgentData => {
            let identity = navigator_identity_from_backing(scope, backing);
            build_navigator_ua_data_object(scope, &identity).into()
        }
        NavigatorSubobject::Permissions => PermissionsObjectDeclaration::default()
            .bind(scope)
            .map_err(|error| anyhow!("failed to bind Permissions object: {error}"))?
            .into(),
        NavigatorSubobject::Storage => {
            build_storage_manager(scope, owner_child, owner_popup)?.into()
        }
        NavigatorSubobject::WebkitTemporaryStorage
        | NavigatorSubobject::WebkitPersistentStorage => {
            build_legacy_storage_quota_object(scope)?.into()
        }
        NavigatorSubobject::MediaDevices => build_media_devices_object(scope)
            .ok_or_else(|| anyhow!("failed to bind MediaDevices object"))?
            .into(),
        NavigatorSubobject::ServiceWorker => {
            build_service_worker_container(scope, owner_child, owner_popup)?.into()
        }
        NavigatorSubobject::Clipboard => {
            let clipboard = build_clipboard_object(scope)?;
            set_navigator_storage_owner(scope, clipboard, None, owner_popup);
            clipboard.into()
        }
        NavigatorSubobject::Credentials => super::credentials::build_container(scope)?.into(),
        NavigatorSubobject::MediaSession => {
            super::media_session::build(scope, backing, owner_child, owner_popup)?.into()
        }
        NavigatorSubobject::UserActivation => {
            super::user_activation::build_user_activation(scope, backing)?.into()
        }
        NavigatorSubobject::StorageBuckets => {
            build_storage_bucket_manager(scope, owner_child, owner_popup)?.into()
        }
        NavigatorSubobject::Geolocation => {
            let secure_context =
                navigator_geolocation_secure_context_available(scope, owner_child, owner_popup);
            build_geolocation_object(scope, secure_context, owner_child)?.into()
        }
        NavigatorSubobject::MediaCapabilities => {
            let worker = get_private_value(scope, backing, WORKER_NAVIGATOR_BACKING_SLOT)
                .is_some_and(|value| value.boolean_value(scope));
            let secure_context = worker
                || navigator_geolocation_secure_context_available(scope, owner_child, owner_popup);
            build_media_capabilities_object(scope, secure_context, worker)?.into()
        }
        NavigatorSubobject::WakeLock => super::wake_lock::build(scope)?.into(),
        NavigatorSubobject::Locks => crate::context_bootstrap::web_locks::build(scope)?.into(),
    };
    Ok(value)
}

pub(super) fn navigator_backing_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> (Option<DomHandle>, Option<u64>) {
    let owner_child = get_private_value(scope, backing, NAVIGATOR_STORAGE_OWNER_CHILD_HANDLE_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| DomHandle::new(value as usize));
    let owner_popup = get_private_value(scope, backing, NAVIGATOR_STORAGE_OWNER_POPUP_ID_SLOT)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .and_then(|value| {
            let (popup_id, lossless) = value.u64_value();
            (lossless && popup_id != 0).then_some(popup_id)
        });
    (owner_child, owner_popup)
}

pub(crate) fn navigator_owner_dispatch_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigator: v8::Local<'s, v8::Object>,
) -> Option<OwnerDispatchScope> {
    let backing = navigator_runtime_data_object(scope, navigator)?;
    let (owner_child, owner_popup) = navigator_backing_owner(scope, backing);
    Some(
        owner_child
            .map(OwnerDispatchScope::Child)
            .or_else(|| owner_popup.map(OwnerDispatchScope::LightweightPopup))
            .unwrap_or(OwnerDispatchScope::Top),
    )
}

fn navigator_geolocation_secure_context_available(
    scope: &mut v8::PinScope<'_, '_>,
    owner_child: Option<DomHandle>,
    owner_popup: Option<u64>,
) -> bool {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return false;
    };
    let host = unsafe { &*host_ptr };
    let owner = if let Some(child) = owner_child {
        crate::native_bridge::OwnerDispatchScope::Child(child)
    } else if let Some(popup) = owner_popup {
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup)
    } else {
        crate::native_bridge::OwnerDispatchScope::Top
    };
    host.secure_context_available_for_dispatch_scope(owner)
}

fn effective_navigator_languages<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> Vec<String> {
    navigator_identity_from_backing(scope, backing)
        .languages()
        .to_vec()
}

fn navigator_identity_from_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> BrowserIdentityProfile {
    if let Some(identity) = worker_navigator_identity(scope, backing) {
        return identity;
    }
    if let Some(identity) = navigator_identity_profile(scope, backing) {
        return identity;
    }
    let user_agent = backing
        .get(scope, v8str(scope, "userAgent").into())
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_else(|| moli_browser_profile::DEFAULT_USER_AGENT.to_owned());
    let languages = get_private_value(scope, backing, NAVIGATOR_LANGUAGES_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_else(|| moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE.to_owned());
    BrowserIdentityProfile::new(user_agent, languages)
}

fn worker_navigator_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> Option<BrowserIdentityProfile> {
    if !get_private_value(scope, backing, WORKER_NAVIGATOR_BACKING_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
    {
        return None;
    }
    let base = navigator_identity_profile(scope, backing)?;
    let value = scope
        .get_slot::<std::rc::Rc<std::cell::RefCell<moli_page_types::NavigatorEmulationSessions>>>()
        .and_then(|sessions| sessions.borrow().effective_user_agent_override());
    Some(match value {
        Some(value) => BrowserIdentityProfile::from_devtools_override(
            &base,
            // WorkerGlobalScope falls back to its creation metadata when the
            // active UA override has no metadata. Its UA/appVersion/platform
            // getters themselves continue to use the creation-time backing.
            if value.user_agent_metadata.is_some() {
                value.user_agent
            } else {
                String::new()
            },
            value.accept_language,
            None,
            value.user_agent_metadata,
        ),
        None => base,
    })
}

use moli_webapi::navigator_ua_data::{navigator_identity_profile, set_navigator_identity_profile};

fn build_window_navigator_backing_for_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_child: Option<DomHandle>,
    owner_popup: Option<u64>,
    identity_override: Option<&BrowserIdentityProfile>,
) -> Result<v8::Local<'s, v8::Object>> {
    let profile = &DEFAULT_WINDOW_SURFACE_PROFILE;
    let identity = identity_override.cloned().unwrap_or_default();
    let user_agent = identity.user_agent();
    let do_not_track = v8::null(scope).into();

    WindowNavigatorBackingDeclaration {
        user_agent,
        app_code_name: DEFAULT_NAVIGATOR_APP_CODE_NAME,
        app_name: DEFAULT_NAVIGATOR_APP_NAME,
        app_version: navigator_app_version(user_agent),
        platform: identity.navigator_platform(),
        language: identity.language(),
        vendor: DEFAULT_NAVIGATOR_VENDOR,
        vendor_sub: DEFAULT_NAVIGATOR_VENDOR_SUB,
        product: DEFAULT_NAVIGATOR_PRODUCT,
        product_sub: DEFAULT_NAVIGATOR_PRODUCT_SUB,
        on_line: DEFAULT_NAVIGATOR_ONLINE,
        hardware_concurrency: profile.hardware_concurrency,
        max_touch_points: profile.max_touch_points,
        webdriver: DEFAULT_NAVIGATOR_WEBDRIVER,
        languages: v8::undefined(scope).into(),
        mime_types: v8::undefined(scope).into(),
        plugins: v8::undefined(scope).into(),
        pdf_viewer_enabled: DEFAULT_NAVIGATOR_PDF_VIEWER_ENABLED,
        device_memory: DEFAULT_NAVIGATOR_DEVICE_MEMORY,
        do_not_track,
        connection: v8::undefined(scope).into(),
        user_agent_data: v8::undefined(scope).into(),
        permissions: v8::undefined(scope).into(),
        storage: v8::undefined(scope).into(),
        webkit_temporary_storage: v8::undefined(scope).into(),
        webkit_persistent_storage: v8::undefined(scope).into(),
        media_devices: v8::undefined(scope).into(),
        service_worker: v8::undefined(scope).into(),
        clipboard: v8::undefined(scope).into(),
        user_activation: v8::undefined(scope).into(),
        storage_buckets: v8::undefined(scope).into(),
        geolocation: v8::undefined(scope).into(),
        media_capabilities: v8::undefined(scope).into(),
        credentials: v8::undefined(scope).into(),
        wake_lock: v8::undefined(scope).into(),
        media_session: v8::undefined(scope).into(),
    }
    .bind(scope)
    .map_err(|error| anyhow!("failed to bind Navigator backing object: {error}"))
    .inspect(|&backing| {
        super::user_activation::bind_navigator_user_activation(
            scope,
            backing,
            owner_child,
            owner_popup,
        );
        set_navigator_identity_profile(scope, backing, &identity);
        set_navigator_storage_owner(scope, backing, owner_child, owner_popup);
        if let Some(languages) = v8_string(scope, &identity.languages().join(",")) {
            set_private_value(scope, backing, NAVIGATOR_LANGUAGES_SLOT, languages.into());
        }
    })
}

pub(super) fn build_window_navigator_object_for_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_child: Option<DomHandle>,
    identity: Option<&BrowserIdentityProfile>,
) -> Result<v8::Local<'s, v8::Object>> {
    let backing = build_window_navigator_backing_for_owner(scope, owner_child, None, identity)?;
    bind_window_navigator(scope, backing)
}

fn bind_window_navigator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let _ = ensure_intrinsic_interface_prototype(scope, "Navigator")?;
    let (child, popup) = navigator_backing_owner(scope, backing);
    let owner = child
        .map(OwnerDispatchScope::Child)
        .or_else(|| popup.map(OwnerDispatchScope::LightweightPopup))
        .unwrap_or(OwnerDispatchScope::Top);
    let (document, origin) = context_host_ptr_from_global_bridge(scope)
        .map(|host_ptr| {
            let host = unsafe { &mut *host_ptr };
            let handle = match owner {
                OwnerDispatchScope::Top => Some(host.document_handle()),
                OwnerDispatchScope::Child(handle) => {
                    host.child_browsing_context_document_handle(handle)
                }
                OwnerDispatchScope::LightweightPopup(id) => {
                    host.lightweight_popup_document_handle(id)
                }
            };
            let origin = host
                .window_document_origin(owner)
                .unwrap_or_else(|| "null".to_owned());
            let document = handle.and_then(|handle| {
                host.native_bridge_mut()
                    .wrap_handle(scope, host_ptr, handle)
            });
            (document, origin)
        })
        .unwrap_or_else(|| (None, "null".to_owned()));
    let navigator = NavigatorObjectDeclaration::new(backing, document, origin)
        .bind(scope)
        .map_err(|error| anyhow!("failed to bind Navigator object: {error}"))?;
    Ok(navigator)
}

pub(super) fn update_window_navigator_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigator: v8::Local<'s, v8::Object>,
    identity: &BrowserIdentityProfile,
) -> Result<()> {
    let Some(backing) = navigator_runtime_data_object(scope, navigator) else {
        return Ok(());
    };
    let user_agent_value = v8_string(scope, identity.user_agent())
        .ok_or_else(|| anyhow!("failed to allocate navigator.userAgent string"))?;
    let _ = backing.set(
        scope,
        v8str(scope, "userAgent").into(),
        user_agent_value.into(),
    );
    let Some(app_version) = v8_string(scope, navigator_app_version(identity.user_agent())) else {
        return Err(anyhow!("failed to allocate navigator.appVersion string"));
    };
    let _ = backing.set(scope, v8str(scope, "appVersion").into(), app_version.into());
    let platform = v8_string(scope, identity.navigator_platform())
        .ok_or_else(|| anyhow!("failed to allocate navigator.platform string"))?;
    let _ = backing.set(scope, v8str(scope, "platform").into(), platform.into());
    let language = v8_string(scope, identity.language())
        .ok_or_else(|| anyhow!("failed to allocate navigator.language string"))?;
    let _ = backing.set(scope, v8str(scope, "language").into(), language.into());
    let languages = v8_string(scope, &identity.languages().join(","))
        .ok_or_else(|| anyhow!("failed to allocate Navigator language list"))?;
    set_private_value(scope, backing, NAVIGATOR_LANGUAGES_SLOT, languages.into());
    let _ = backing.set(
        scope,
        v8str(scope, "languages").into(),
        v8::undefined(scope).into(),
    );
    let _ = backing.set(
        scope,
        v8str(scope, "userAgentData").into(),
        v8::undefined(scope).into(),
    );
    set_navigator_identity_profile(scope, backing, identity);
    Ok(())
}

pub(crate) fn build_lightweight_popup_window_navigator_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_popup: u64,
) -> Result<v8::Local<'s, v8::Object>> {
    let backing = build_window_navigator_backing_for_owner(scope, None, Some(owner_popup), None)?;
    bind_window_navigator(scope, backing)
}

fn build_worker_navigator_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    identity: &BrowserIdentityProfile,
) -> Result<v8::Local<'s, v8::Object>> {
    let profile = &DEFAULT_WINDOW_SURFACE_PROFILE;
    let user_agent = identity.user_agent();
    let backing = WorkerNavigatorBackingDeclaration {
        user_agent,
        app_code_name: DEFAULT_NAVIGATOR_APP_CODE_NAME,
        app_name: DEFAULT_NAVIGATOR_APP_NAME,
        app_version: navigator_app_version(user_agent),
        platform: identity.navigator_platform(),
        language: identity.language(),
        vendor: DEFAULT_NAVIGATOR_VENDOR,
        vendor_sub: DEFAULT_NAVIGATOR_VENDOR_SUB,
        product: DEFAULT_NAVIGATOR_PRODUCT,
        product_sub: DEFAULT_NAVIGATOR_PRODUCT_SUB,
        on_line: DEFAULT_NAVIGATOR_ONLINE,
        hardware_concurrency: profile.hardware_concurrency,
        device_memory: DEFAULT_NAVIGATOR_DEVICE_MEMORY,
        languages: v8::undefined(scope).into(),
        user_agent_data: v8::undefined(scope).into(),
        storage: v8::undefined(scope).into(),
        storage_buckets: v8::undefined(scope).into(),
        service_worker: v8::undefined(scope).into(),
        media_capabilities: v8::undefined(scope).into(),
    }
    .bind(scope)
    .map_err(|error| anyhow!("failed to bind WorkerNavigator backing object: {error}"))?;
    set_private_value(
        scope,
        backing,
        WORKER_NAVIGATOR_BACKING_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    let languages = v8_string(scope, &identity.languages().join(","))
        .ok_or_else(|| anyhow!("failed to allocate WorkerNavigator language list"))?;
    set_private_value(scope, backing, NAVIGATOR_LANGUAGES_SLOT, languages.into());
    set_navigator_identity_profile(scope, backing, identity);
    Ok(backing)
}

fn set_navigator_storage_owner(
    scope: &mut v8::PinScope<'_, '_>,
    backing: v8::Local<'_, v8::Object>,
    owner_child: Option<DomHandle>,
    owner_popup: Option<u64>,
) {
    if let Some(owner_child) = owner_child {
        let value = v8::Number::new(scope, owner_child.index() as f64);
        set_private_value(
            scope,
            backing,
            NAVIGATOR_STORAGE_OWNER_CHILD_HANDLE_SLOT,
            value.into(),
        );
    }
    if let Some(owner_popup) = owner_popup {
        let value = v8::BigInt::new_from_u64(scope, owner_popup);
        set_private_value(
            scope,
            backing,
            NAVIGATOR_STORAGE_OWNER_POPUP_ID_SLOT,
            value.into(),
        );
    }
}

fn build_storage_bucket_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_child: Option<DomHandle>,
    owner_popup: Option<u64>,
) -> Result<v8::Local<'s, v8::Object>> {
    let manager = StorageBucketManagerObjectDeclaration::new()
        .bind(scope)
        .map_err(|error| anyhow!("failed to bind StorageBucketManager object: {error}"))?;
    let child_value: v8::Local<'s, v8::Value> = owner_child
        .map(|handle| v8::Number::new(scope, handle.index() as f64).into())
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(
        scope,
        manager,
        STORAGE_BUCKET_MANAGER_CHILD_HANDLE_SLOT,
        child_value,
    );
    let popup_value: v8::Local<'s, v8::Value> = owner_popup
        .map(|popup_id| v8::BigInt::new_from_u64(scope, popup_id).into())
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(
        scope,
        manager,
        STORAGE_BUCKET_MANAGER_POPUP_ID_SLOT,
        popup_value,
    );
    Ok(manager)
}

fn build_storage_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_child: Option<DomHandle>,
    owner_popup: Option<u64>,
) -> Result<v8::Local<'s, v8::Object>> {
    let manager = StorageManagerObjectDeclaration::new()
        .bind(scope)
        .map_err(|error| anyhow!("failed to bind StorageManager object: {error}"))?;
    let child_value: v8::Local<'s, v8::Value> = owner_child
        .map(|handle| v8::Number::new(scope, handle.index() as f64).into())
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(
        scope,
        manager,
        STORAGE_MANAGER_CHILD_HANDLE_SLOT,
        child_value,
    );
    let popup_value: v8::Local<'s, v8::Value> = owner_popup
        .map(|popup_id| v8::BigInt::new_from_u64(scope, popup_id).into())
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(scope, manager, STORAGE_MANAGER_POPUP_ID_SLOT, popup_value);
    Ok(manager)
}

/// `readonly attribute WorkerNavigator navigator` of WorkerGlobalScope: an
/// accessor on `WorkerGlobalScope.prototype` (WebIDL [Global]) that still
/// materializes the WorkerNavigator on first read.
#[derive(Default, WebApiObject)]
#[webapi(
    fragment,
    enumerable,
    receiver = crate::context_bootstrap::is_current_realm_global_receiver
)]
struct WorkerNavigatorAccessorDeclaration {
    #[webapi(accessor_property, getter = worker_navigator_getter)]
    navigator: (),
}

pub(crate) fn install_worker_navigator_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    worker_prototype: v8::Local<'s, v8::Object>,
    storage_apis_available: bool,
    identity: &BrowserIdentityProfile,
) -> Result<()> {
    let user_agent = v8_string(scope, identity.user_agent())
        .ok_or_else(|| anyhow!("failed to allocate WorkerNavigator user-agent seed"))?;
    set_private_value(
        scope,
        global,
        WORKER_NAVIGATOR_USER_AGENT_SEED_SLOT,
        user_agent.into(),
    );
    let accept_language = v8_string(scope, identity.accept_language())
        .ok_or_else(|| anyhow!("failed to allocate WorkerNavigator Accept-Language seed"))?;
    set_private_value(
        scope,
        global,
        WORKER_NAVIGATOR_ACCEPT_LANGUAGE_SEED_SLOT,
        accept_language.into(),
    );
    set_navigator_identity_profile(scope, global, identity);
    set_private_value(
        scope,
        global,
        WORKER_NAVIGATOR_STORAGE_APIS_AVAILABLE_SLOT,
        v8::Boolean::new(scope, storage_apis_available).into(),
    );
    if get_private_value(scope, global, WORKER_NAVIGATOR_INSTALLED_SLOT).is_some() {
        return Ok(());
    }
    WorkerNavigatorAccessorDeclaration::default()
        .initialize(scope, worker_prototype)
        .map_err(|error| anyhow!("failed to install the worker navigator accessor: {error}"))?;
    set_private_value(
        scope,
        global,
        WORKER_NAVIGATOR_INSTALLED_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    Ok(())
}

fn worker_navigator_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    // The receiver check already placed us in the receiver's realm.
    match ensure_worker_navigator_in_current_realm(scope) {
        Ok(navigator) => rv.set(navigator.into()),
        Err(error) => throw_error(
            scope,
            &format!("Failed to materialize WorkerNavigator: {error}"),
        ),
    }
}

fn ensure_worker_navigator_in_current_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(navigator) = get_private_value(scope, global, WINDOW_NAVIGATOR_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        return Ok(navigator);
    }
    if get_private_value(scope, global, WORKER_NAVIGATOR_MATERIALIZING_SLOT).is_some() {
        return Err(anyhow!("reentrant WorkerNavigator materialization"));
    }
    set_private_value(
        scope,
        global,
        WORKER_NAVIGATOR_MATERIALIZING_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    let result = build_worker_navigator_in_current_realm(scope, global);
    set_private_value(
        scope,
        global,
        WORKER_NAVIGATOR_MATERIALIZING_SLOT,
        v8::undefined(scope).into(),
    );
    result
}

fn build_worker_navigator_in_current_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let user_agent = get_private_value(scope, global, WORKER_NAVIGATOR_USER_AGENT_SEED_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .ok_or_else(|| anyhow!("WorkerNavigator user-agent seed is missing"))?;
    let accept_language =
        get_private_value(scope, global, WORKER_NAVIGATOR_ACCEPT_LANGUAGE_SEED_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .ok_or_else(|| anyhow!("WorkerNavigator Accept-Language seed is missing"))?;
    let storage_apis_available =
        get_private_value(scope, global, WORKER_NAVIGATOR_STORAGE_APIS_AVAILABLE_SLOT)
            .is_some_and(|value| value.boolean_value(scope));
    let identity = navigator_identity_profile(scope, global)
        .unwrap_or_else(|| BrowserIdentityProfile::new(user_agent, accept_language));
    let backing = build_worker_navigator_backing(scope, &identity)?;
    if let Some(prototype) = global_constructor_prototype(scope, "WorkerNavigator") {
        filter_worker_navigator_secure_context_exposure(scope, prototype, storage_apis_available)?;
    }
    let navigator = WorkerNavigatorObjectDeclaration::new(backing)
        .bind(scope)
        .map_err(|error| anyhow!("failed to bind WorkerNavigator object: {error}"))?;
    set_private_value(scope, global, WINDOW_NAVIGATOR_SLOT, navigator.into());
    Ok(navigator)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NavigatorStorageWrapperDiagnostics {
    pub(crate) navigator_materialized: bool,
    pub(crate) storage_manager_materialized: bool,
    pub(crate) storage_bucket_manager_materialized: bool,
}

#[cfg(test)]
pub(crate) fn navigator_storage_wrapper_diagnostics(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<NavigatorStorageWrapperDiagnostics> {
    let Some(navigator) = navigator_for_diagnostics(scope) else {
        return Some(NavigatorStorageWrapperDiagnostics {
            navigator_materialized: false,
            storage_manager_materialized: false,
            storage_bucket_manager_materialized: false,
        });
    };
    let backing = navigator_runtime_data_object(scope, navigator)?;
    let materialized = |scope: &mut v8::PinScope<'_, '_>, key: &'static str| {
        backing
            .get(scope, v8str(scope, key).into())
            .is_some_and(|value| !value.is_undefined())
    };
    Some(NavigatorStorageWrapperDiagnostics {
        navigator_materialized: true,
        storage_manager_materialized: materialized(scope, "storage"),
        storage_bucket_manager_materialized: materialized(scope, "storageBuckets"),
    })
}

#[cfg(test)]
pub(crate) fn materialized_navigator_subobject_keys(
    scope: &mut v8::PinScope<'_, '_>,
) -> Vec<&'static str> {
    let Some(navigator) = navigator_for_diagnostics(scope) else {
        return Vec::new();
    };
    let Some(backing) = navigator_runtime_data_object(scope, navigator) else {
        return Vec::new();
    };
    NavigatorSubobject::ALL
        .into_iter()
        .filter_map(|subobject| {
            backing
                .get(scope, v8str(scope, subobject.key()).into())
                .is_some_and(|value| !value.is_undefined())
                .then_some(subobject.key())
        })
        .collect()
}

#[cfg(test)]
fn navigator_for_diagnostics<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    get_private_value(scope, global, WINDOW_NAVIGATOR_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn navigator_runtime_data_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigator: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let navigator = moli_webapi_declare::web_api_object_target(scope, navigator)?;
    navigator_receiver_data(scope, navigator)
}

// The declared Navigator and WorkerNavigator getters have already checked the receiver.
fn navigator_receiver_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigator: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, navigator, NAVIGATOR_RUNTIME_DATA_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(in crate::context_bootstrap) fn service_worker_container_for_client<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    client: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    // Native notifications resolve the client container through its realm's
    // navigator backing without invoking author-defined getters.
    let navigator = if get_private_value(scope, client, WORKER_NAVIGATOR_INSTALLED_SLOT).is_some() {
        ensure_worker_navigator_in_current_realm(scope).ok()?
    } else {
        get_private_value(scope, client, WINDOW_NAVIGATOR_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .or_else(|| {
                super::super::window_lazy_surface::ensure_window_lazy_surface_object(
                    scope,
                    client,
                    super::super::window_lazy_surface::WindowLazySurface::Navigator,
                )
                .ok()
            })?
    };
    let backing = navigator_runtime_data_object(scope, navigator)?;
    ensure_navigator_subobject(scope, backing, NavigatorSubobject::ServiceWorker)
        .ok()
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

#[cfg(test)]
mod network_information_platform_tests {
    use super::network_information_exposes_type_and_downlink_max;

    #[test]
    fn type_and_downlink_max_are_exposed_only_on_android_and_chrome_os() {
        for platform in ["Windows", "macOS", "Linux", ""] {
            assert!(
                !network_information_exposes_type_and_downlink_max(platform),
                "{platform:?}"
            );
        }
        for platform in ["Android", "Chrome OS"] {
            assert!(
                network_information_exposes_type_and_downlink_max(platform),
                "{platform:?}"
            );
        }
    }
}
