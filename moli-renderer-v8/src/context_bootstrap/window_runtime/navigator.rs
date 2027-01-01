use super::*;
use crate::web_api_interfaces;
use moli_storage_service::{
    CacheStorageBucket, CacheStorageOperation, CacheStorageRequest, CacheStorageResponse,
    SqlBucketOperation,
};
use moli_v8_util::reject_promise_with_type_error as reject_type_error;
use moli_webapi::navigator_options::{
    MidiPermissionDescriptorMembers, PermissionDescriptorMembers,
};
use moli_webapi::network_options::{CacheQueryOptions, MultiCacheQueryOptions};
use moli_webapi::storage_values::new_storage_estimate;
use moli_webapi::window_values::{
    PERMISSION_STATUS_NAME_SLOT, PERMISSION_STATUS_STATE_SLOT, new_permission_status,
};
use moli_webapi_declare::{ObjectLiteralDeclaration, WebApiFunctionTemplate, WebApiObject};

use crate::context_bootstrap::navigator_runtime::{
    STORAGE_BUCKET_MANAGER_CHILD_HANDLE_SLOT, STORAGE_BUCKET_MANAGER_POPUP_ID_SLOT,
    STORAGE_MANAGER_CHILD_HANDLE_SLOT, STORAGE_MANAGER_POPUP_ID_SLOT,
    navigator_has_sticky_activation, navigator_has_transient_activation,
};
use crate::context_bootstrap::storage_buckets::{
    StorageBucketCachePutOutcome, StorageBucketCacheQuery, StorageBucketCachedRequest,
    StorageBucketDurability, StorageBucketIdentity, current_storage_bucket_service,
    current_storage_bucket_storage_key, current_storage_bucket_store,
    storage_bucket_origin_allows_storage,
};
use crate::document_runtime::DomHandle;
use crate::util::{get_private_value, set_private_value};
use crate::webidl;

mod bucket_maintenance;
mod cache_runtime;
pub(in crate::context_bootstrap) use cache_runtime::settle_cache_storage_result;
use cache_runtime::{
    build_cache_storage_object, cache_handle, cache_storage_bucket, dispatch_cache_operation,
    set_cache_many_responses, write_cache_response,
};
mod legacy_storage_quota;
pub(in crate::context_bootstrap) use bucket_maintenance::settle_storage_bucket_operation;
use bucket_maintenance::{execute_storage_bucket_operation, expire_storage_bucket_handle};

pub(crate) use legacy_storage_quota::{
    LegacyStorageQuotaCallbackOutcome, LegacyStorageQuotaCallbackTask,
    LegacyStorageQuotaCallbackTaskEffect,
};
pub(in crate::context_bootstrap) use legacy_storage_quota::{
    build_legacy_storage_info_object, build_legacy_storage_quota_object,
};

const VIBRATION_PATTERN_LENGTH_MAX: usize = 99;
const VIBRATION_DURATION_MS_MAX: u32 = 10_000;
const STORAGE_BUCKET_CACHES_OBJECT_SLOT: &str = "__moliStorageBucketCachesObject";
const GLOBAL_CACHE_STORAGE_SLOT: &str = "__moliGlobalCacheStorage";
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CacheStorage)]
struct StorageBucketCacheStorageObjectDeclaration<'scope> {
    #[webapi(prototype)]
    prototype: v8::Local<'scope, v8::Object>,
}

// These Promise-returning operations share branded_promise_resolver, which
// rejects invalid receivers before conversion in a callee-realm Promise.
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CacheStorage, enumerable)]
struct CacheStoragePrototypeDeclaration {
    #[webapi(
        returns_promise,
        method,
        callback = storage_bucket_cache_storage_match_callback,
        length = 1
    )]
    r#match: (),
    #[webapi(
        returns_promise,
        method,
        callback = storage_bucket_cache_storage_has_callback,
        length = 1
    )]
    has: (),
    #[webapi(
        returns_promise,
        method,
        callback = storage_bucket_cache_storage_open_callback,
        length = 1
    )]
    open: (),
    #[webapi(
        returns_promise,
        method,
        callback = storage_bucket_cache_storage_keys_callback,
        length = 0
    )]
    keys: (),
    #[webapi(
        returns_promise,
        method,
        callback = storage_bucket_cache_storage_delete_callback,
        length = 1
    )]
    delete: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Cache)]
struct StorageBucketCacheObjectDeclaration<'scope> {
    #[webapi(prototype)]
    prototype: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Cache, enumerable)]
struct CachePrototypeDeclaration {
    #[webapi(returns_promise, method, callback = storage_bucket_cache_put_callback, length = 2)]
    put: (),
    #[webapi(returns_promise, method, callback = storage_bucket_cache_match_callback, length = 1)]
    r#match: (),
    #[webapi(returns_promise, method = "matchAll", callback = storage_bucket_cache_match_all_callback, length = 0)]
    match_all: (),
    #[webapi(returns_promise, method, callback = storage_bucket_cache_keys_callback, length = 0)]
    keys: (),
    #[webapi(returns_promise, method, callback = storage_bucket_cache_delete_callback, length = 1)]
    delete: (),
}

pub(in crate::context_bootstrap) fn install_cache_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "CacheStorage" => {
            CacheStoragePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "Cache" => {
            CachePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BatteryManager, signature)]
struct BatteryEventHandlers {
    #[webapi(accessor_property, enumerable, getter = simple_event_target_handler_getter_callback, setter = simple_event_target_handler_setter_callback, data = v8str(scope, "onchargingchange"), setter_data = v8str(scope, "onchargingchange"))]
    onchargingchange: (),

    #[webapi(accessor_property, enumerable, getter = simple_event_target_handler_getter_callback, setter = simple_event_target_handler_setter_callback, data = v8str(scope, "onchargingtimechange"), setter_data = v8str(scope, "onchargingtimechange"))]
    onchargingtimechange: (),

    #[webapi(accessor_property, enumerable, getter = simple_event_target_handler_getter_callback, setter = simple_event_target_handler_setter_callback, data = v8str(scope, "ondischargingtimechange"), setter_data = v8str(scope, "ondischargingtimechange"))]
    ondischargingtimechange: (),

    #[webapi(accessor_property, enumerable, getter = simple_event_target_handler_getter_callback, setter = simple_event_target_handler_setter_callback, data = v8str(scope, "onlevelchange"), setter_data = v8str(scope, "onlevelchange"))]
    onlevelchange: (),
}

pub(in crate::context_bootstrap) fn install_battery_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    // Define the fixed status fields before the handlers to preserve own key order.
    // Each instance gets its own writable data properties and listener state.
    let instance = template.instance_template(scope);
    instance.set(
        v8str(scope, "charging").into(),
        v8::Boolean::new(scope, true).into(),
    );
    for (name, value) in [
        ("chargingTime", 0.0),
        ("dischargingTime", f64::INFINITY),
        ("level", 1.0),
    ] {
        instance.set(
            v8str(scope, name).into(),
            v8::Number::new(scope, value).into(),
        );
    }
    BatteryEventHandlers::initialize_instance_template(scope, template);
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::BatteryManager)]
struct NavigatorBatteryStatusObjectDeclaration {
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StorageBucket)]
struct StorageBucketObjectDeclaration {}

#[derive(Debug)]
struct CacheRequestInfo {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
}

// Convert the union during IDL conversion; read native state and resolve the
// URL after every query option has been converted.
enum CacheRequestInput<'s> {
    Native(v8::Local<'s, v8::Object>),
    Url(String),
}

impl<'s> webidl::WebIdlConverter<'s> for CacheRequestInput<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && crate::network_host::is_branded_request_object(scope, object)
        {
            return Ok(Self::Native(object));
        }
        webidl::convert::<webidl::UsvString>(scope, value, context).map(|value| Self::Url(value.0))
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Cache")]
struct CacheQueryArgs<'s> {
    #[webidl(required, converter = "raw")]
    request: CacheRequestInput<'s>,
    #[webidl(dictionary)]
    options: CacheQueryOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Cache")]
struct OptionalCacheQueryArgs<'s> {
    #[webidl(converter = "raw")]
    request: Option<CacheRequestInput<'s>>,
    #[webidl(dictionary)]
    options: CacheQueryOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CacheStorage.match")]
struct CacheStorageQueryArgs<'s> {
    #[webidl(required, converter = "raw")]
    request: CacheRequestInput<'s>,
    #[webidl(dictionary)]
    options: MultiCacheQueryOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Cache.put")]
struct CachePutArgs<'s> {
    #[webidl(required, converter = "raw")]
    request: CacheRequestInput<'s>,
    #[webidl(required, interface = web_api_interfaces::Response)]
    response: v8::Local<'s, v8::Object>,
}

struct StorageManagerOwnerContext {
    storage_key: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Navigator.vibrate")]
struct NavigatorVibrateArgs {
    #[webidl(required, with = navigator_vibration_pattern_arg)]
    pattern: Vec<u32>,
}

#[derive(Default)]
struct StorageBucketOpenOptions {
    expires: Option<f64>,
    durability: Option<StorageBucketDurability>,
    quota: Option<u64>,
    persisted: Option<bool>,
}

const MAX_STORAGE_BUCKET_QUOTA_BYTES: f64 = 9_007_199_254_740_991.0;

pub(in crate::context_bootstrap) fn navigator_send_beacon_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    crate::network_host::navigator_send_beacon_callback(scope, args, rv);
}

pub(in crate::context_bootstrap) fn navigator_java_enabled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(v8::Boolean::new(scope, false).into());
}

fn navigator_vibration_pattern_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Vec<u32>, webidl::WebIdlError> {
    if args.length() <= index {
        return Err(webidl::WebIdlError::custom_message(
            "Failed to execute 'vibrate' on 'Navigator': 1 argument required, but only 0 present.",
        ));
    }
    let value = args.get(index);
    let context = webidl::Context::argument("Navigator.vibrate", (index + 1) as usize);
    if let Some(sequence) =
        webidl::convert_optional_sequence::<webidl::UnsignedLong>(scope, value, context, &())?
    {
        return Ok(sequence.0.into_iter().map(|value| value.0).collect());
    }
    webidl::convert::<webidl::UnsignedLong>(scope, value, context).map(|value| vec![value.0])
}

fn normalize_vibration_pattern(pattern: &mut Vec<u32>) {
    pattern.truncate(VIBRATION_PATTERN_LENGTH_MAX);
    for duration in pattern.iter_mut() {
        *duration = (*duration).min(VIBRATION_DURATION_MS_MAX);
    }
    if pattern.len().is_multiple_of(2) {
        pattern.pop();
    }
}

pub(in crate::context_bootstrap) fn navigator_vibrate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(mut parsed) = webidl::parse_args::<NavigatorVibrateArgs>(scope, &args) else {
        return;
    };
    if !navigator_has_sticky_activation(scope, args.this()) {
        rv.set_bool(false);
        return;
    }
    normalize_vibration_pattern(&mut parsed.pattern);
    // Headless Moli has no vibration device. A valid, activated request
    // is therefore a successful no-op, as required for unavailable hardware.
    rv.set_bool(true);
}

pub(in crate::context_bootstrap) fn navigator_get_battery_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let battery = NavigatorBatteryStatusObjectDeclaration::new()
        .bind(scope)
        .expect("Navigator battery status declaration should bind");
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, battery.into());
    rv.set(resolver.get_promise(scope).into());
}

pub(in crate::context_bootstrap) fn navigator_permissions_query_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let permission_name = match permission_query_name(scope, args.get(0)) {
        Ok(permission_name) => permission_name,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let state = unsafe { (&*host_ptr).permission_state(&permission_name) };
    let status = build_permission_status_object(scope, &permission_name, state).into();
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, status);
    rv.set(resolver.get_promise(scope).into());
}

fn permission_query_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<String, webidl::WebIdlError> {
    let descriptor_object = webidl::convert::<v8::Local<'s, v8::Object>>(
        scope,
        value,
        webidl::Context::argument("Permissions.query", 1),
    )?;
    let descriptor =
        webidl::parse_dictionary_object::<PermissionDescriptorMembers>(scope, descriptor_object)?;

    if descriptor.name == "midi" {
        // Permissions first converts the raw object to PermissionDescriptor,
        // then converts that same object to the permission-specific derived
        // dictionary. Both conversions are observable through getters.
        let midi = webidl::parse_dictionary_object::<MidiPermissionDescriptorMembers>(
            scope,
            descriptor_object,
        )?;
        let _ = (midi.name, midi.sysex);
    }

    Ok(descriptor.name)
}

fn build_permission_status_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    state: &str,
) -> v8::Local<'s, v8::Object> {
    let status = new_permission_status(scope, name, state);
    initialize_simple_event_target(scope, status);
    status
}

pub(in crate::context_bootstrap) fn permission_status_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(value) = get_private_value(scope, args.this(), PERMISSION_STATUS_NAME_SLOT) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(value);
}

pub(in crate::context_bootstrap) fn permission_status_state_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(value) = get_private_value(scope, args.this(), PERMISSION_STATUS_STATE_SLOT) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(value);
}

pub(in crate::context_bootstrap) fn navigator_storage_estimate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_manager_promise_resolver(scope, &args, &mut rv, "estimate") else {
        return;
    };
    let Some(context) = storage_manager_context_or_reject(scope, args.this(), resolver, "estimate")
    else {
        return;
    };
    if current_storage_bucket_store(scope).is_some() {
        let locator =
            moli_storage_service::StorageBucketLocator::default_bucket(context.storage_key);
        dispatch_cache_operation(scope, resolver, CacheStorageOperation::Estimate(locator));
    } else {
        let usage = indexed_db_usage_bytes_for_storage_key(scope, &context.storage_key);
        let estimate = new_storage_estimate(
            scope,
            usage,
            usage,
            0,
            0,
            crate::context_bootstrap::DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES,
        );
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, estimate.into());
    }
}

pub(in crate::context_bootstrap) fn navigator_storage_persisted_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_manager_promise_resolver(scope, &args, &mut rv, "persisted")
    else {
        return;
    };
    let Some(_context) =
        storage_manager_context_or_reject(scope, args.this(), resolver, "persisted")
    else {
        return;
    };
    let _ =
        moli_v8_util::js::pending::resolve(scope, resolver, v8::Boolean::new(scope, false).into());
}

pub(in crate::context_bootstrap) fn navigator_storage_persist_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_manager_promise_resolver(scope, &args, &mut rv, "persist") else {
        return;
    };
    let Some(_context) = storage_manager_context_or_reject(scope, args.this(), resolver, "persist")
    else {
        return;
    };
    let _ =
        moli_v8_util::js::pending::resolve(scope, resolver, v8::Boolean::new(scope, false).into());
}

pub(in crate::context_bootstrap) fn navigator_storage_get_directory_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_manager_promise_resolver(scope, &args, &mut rv, "getDirectory")
    else {
        return;
    };
    let Some(context) = storage_manager_owner_context(scope, args.this()) else {
        reject_storage_bucket_invalid_state(scope, resolver, "getDirectory");
        return;
    };
    if moli_storage_key::serialized_storage_key_has_opaque_origin(&context.storage_key) {
        reject_storage_bucket_security_error(scope, resolver, "StorageManager", "getDirectory");
        return;
    }
    let locator = moli_storage_service::StorageBucketLocator::default_bucket(context.storage_key);
    super::super::opfs::resolve_opfs_root(scope, resolver, locator);
}

fn storage_manager_promise_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    method: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    branded_promise_resolver(scope, args, rv, "StorageManager", method)
}

fn storage_manager_context_or_reject<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) -> Option<StorageManagerOwnerContext> {
    let Some(context) = storage_manager_owner_context(scope, manager) else {
        let message = format!("StorageManager.{method} storage context is unavailable.");
        reject_type_error(scope, resolver, &message);
        return None;
    };
    if moli_storage_key::serialized_storage_key_has_opaque_origin(&context.storage_key) {
        let message = format!("StorageManager.{method} is unavailable in opaque origins.");
        reject_type_error(scope, resolver, &message);
        return None;
    }
    Some(context)
}

fn storage_manager_owner_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<StorageManagerOwnerContext> {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let context = {
            let host = unsafe { &mut *host_ptr };
            if let Some(handle) = storage_manager_child_handle(scope, manager) {
                host.storage_context_for_child_browsing_context(handle)?
            } else if let Some(popup_id) = storage_manager_popup_id(scope, manager)
                .or_else(|| crate::native_bridge::active_lightweight_popup_id(scope))
            {
                if storage_manager_popup_id(scope, manager).is_some()
                    && !host.lightweight_popup_is_open(popup_id)
                {
                    return None;
                }
                let storage_context = host.storage_context_for_lightweight_popup(popup_id)?;
                return Some(StorageManagerOwnerContext {
                    storage_key: storage_context.storage_key().serialized_storage_key(),
                });
            } else {
                host.top_document_storage_context()
            }
        };
        return Some(StorageManagerOwnerContext {
            storage_key: context.storage_key().serialized_storage_key(),
        });
    }
    let storage_key = crate::worker::worker_storage_key(scope)?;
    let storage_key = storage_key.serialized_storage_key();
    Some(StorageManagerOwnerContext { storage_key })
}

fn storage_manager_child_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    get_private_value(scope, manager, STORAGE_MANAGER_CHILD_HANDLE_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| DomHandle::new(value as usize))
}

fn storage_manager_popup_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    private_popup_id(scope, manager, STORAGE_MANAGER_POPUP_ID_SLOT)
}

pub(in crate::context_bootstrap) fn storage_bucket_manager_open_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_manager_resolver(scope, &args, &mut rv, "open") else {
        return;
    };
    let Some(name) = required_dom_string_argument(scope, &args, 0, "open", "StorageBucketManager")
    else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open requires a bucket name.",
        );
        return;
    };
    if !valid_storage_bucket_name(&name) {
        let message = format!("The bucket name '{name}' is not a valid name.");
        reject_type_error(scope, resolver, &message);
        return;
    }
    let Some(options) = storage_bucket_open_options(scope, &args, resolver) else {
        return;
    };
    let now_ms = storage_bucket_now_ms();
    if options.expires.is_some_and(|expires| expires <= now_ms) {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open options.expires must be in the future.",
        );
        return;
    }
    let Some(storage_key) =
        storage_bucket_manager_storage_key_or_reject(scope, args.this(), resolver, "open")
    else {
        return;
    };
    execute_storage_bucket_operation(
        scope,
        resolver,
        SqlBucketOperation::Open {
            storage_key,
            name,
            expires: options.expires,
            durability: options.durability,
            quota: options.quota,
            persisted: options.persisted,
        },
        "StorageBucketManager.open",
    );
}

pub(in crate::context_bootstrap) fn storage_bucket_manager_keys_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_manager_resolver(scope, &args, &mut rv, "keys") else {
        return;
    };
    let Some(storage_key) =
        storage_bucket_manager_storage_key_or_reject(scope, args.this(), resolver, "keys")
    else {
        return;
    };
    execute_storage_bucket_operation(
        scope,
        resolver,
        SqlBucketOperation::Keys { storage_key },
        "StorageBucketManager.keys",
    );
}

pub(in crate::context_bootstrap) fn storage_bucket_manager_delete_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_manager_resolver(scope, &args, &mut rv, "delete") else {
        return;
    };
    let Some(name) =
        required_dom_string_argument(scope, &args, 0, "delete", "StorageBucketManager")
    else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.delete requires a bucket name.",
        );
        return;
    };
    if !valid_storage_bucket_name(&name) {
        let message = format!("The bucket name '{name}' is not a valid name.");
        reject_type_error(scope, resolver, &message);
        return;
    }
    let Some(storage_key) =
        storage_bucket_manager_storage_key_or_reject(scope, args.this(), resolver, "delete")
    else {
        return;
    };
    execute_storage_bucket_operation(
        scope,
        resolver,
        SqlBucketOperation::Delete { storage_key, name },
        "StorageBucketManager.delete",
    );
}

fn storage_bucket_manager_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    method: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let resolver = branded_promise_resolver(scope, args, rv, "StorageBucketManager", method)?;
    if !storage_bucket_manager_owner_is_live(scope, args.this()) {
        reject_illegal_invocation(scope, resolver, "StorageBucketManager", method);
        return None;
    }
    Some(resolver)
}

fn storage_bucket_manager_storage_key_or_reject<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) -> Option<String> {
    let storage_key = storage_bucket_manager_storage_key(scope, manager);
    let Some(storage_key) = storage_key else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager storage bucket storage key is unavailable.",
        );
        return None;
    };
    if !storage_bucket_origin_allows_storage(&storage_key) {
        reject_storage_bucket_security_error(scope, resolver, "StorageBucketManager", method);
        return None;
    }
    Some(storage_key)
}

fn storage_bucket_manager_storage_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let host = unsafe { &mut *host_ptr };
        let context = if let Some(handle) = storage_bucket_manager_child_handle(scope, manager) {
            host.storage_context_for_child_browsing_context(handle)?
        } else if let Some(popup_id) = storage_bucket_manager_popup_id(scope, manager)
            .or_else(|| crate::native_bridge::active_lightweight_popup_id(scope))
        {
            host.storage_context_for_lightweight_popup(popup_id)?
        } else {
            host.top_document_storage_context()
        };
        return Some(context.storage_key().serialized_storage_key());
    }
    current_storage_bucket_storage_key(scope)
}

fn storage_bucket_manager_owner_is_live<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> bool {
    if let Some(popup_id) = storage_bucket_manager_popup_id(scope, manager) {
        return context_host_ptr_from_global_bridge(scope).is_some_and(|host_ptr| {
            // SAFETY: the current V8 context owns a bridge ref for this host pointer.
            // Lightweight popups still share the opener's concrete realm, so
            // their explicit popup owner remains authoritative until P2 gives
            // them an independent execution context.
            unsafe { (&*host_ptr).lightweight_popup_is_open(popup_id) }
        });
    }
    if !storage_bucket_receiver_execution_context_is_live(scope, manager) {
        return false;
    }
    if let Some(handle) = storage_bucket_manager_child_handle(scope, manager) {
        return context_host_ptr_from_global_bridge(scope).is_some_and(|host_ptr| {
            // SAFETY: context_host_ptr_from_global_bridge returns the live
            // PageScriptHost pointer owned by the current V8 context.
            unsafe { (&*host_ptr).child_browsing_context_is_live(handle) }
        });
    }
    true
}

fn storage_bucket_manager_child_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    get_private_value(scope, manager, STORAGE_BUCKET_MANAGER_CHILD_HANDLE_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| DomHandle::new(value as usize))
}

fn storage_bucket_manager_popup_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    manager: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    private_popup_id(scope, manager, STORAGE_BUCKET_MANAGER_POPUP_ID_SLOT)
}

fn private_popup_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<u64> {
    get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .and_then(|value| {
            let (popup_id, lossless) = value.u64_value();
            (lossless && popup_id != 0).then_some(popup_id)
        })
}

pub(in crate::context_bootstrap) fn storage_bucket_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(handle) = storage_bucket_handle(scope, args.this())
        && let Some(name) = v8_string(scope, handle.name())
    {
        rv.set(name.into());
    }
}

pub(in crate::context_bootstrap) fn storage_bucket_indexed_db_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(handle) = storage_bucket_handle(scope, args.this()) else {
        rv.set_undefined();
        return;
    };
    let value = scoped_storage_bucket_indexed_db_factory(scope, &handle)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    rv.set(value);
}

pub(in crate::context_bootstrap) fn storage_bucket_caches_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = get_private_value(scope, args.this(), STORAGE_BUCKET_CACHES_OBJECT_SLOT) {
        rv.set(value);
        return;
    }
    let Some(handle) = storage_bucket_handle(scope, args.this()) else {
        rv.set_undefined();
        return;
    };
    let cache_storage = build_cache_storage_object(scope, CacheStorageBucket::named(handle));
    set_private_value(
        scope,
        args.this(),
        STORAGE_BUCKET_CACHES_OBJECT_SLOT,
        cache_storage.into(),
    );
    rv.set(cache_storage.into());
}

pub(in crate::context_bootstrap) fn global_caches_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = get_private_value(scope, args.this(), GLOBAL_CACHE_STORAGE_SLOT) {
        rv.set(value);
        return;
    }
    let Some(storage_key) = current_storage_bucket_storage_key(scope) else {
        rv.set_undefined();
        return;
    };
    if !storage_bucket_origin_allows_storage(&storage_key) {
        rv.set_undefined();
        return;
    }
    if current_storage_bucket_store(scope).is_none() {
        rv.set_undefined();
        return;
    }
    let cache_storage =
        build_cache_storage_object(scope, CacheStorageBucket::default_for(storage_key));
    set_private_value(
        scope,
        args.this(),
        GLOBAL_CACHE_STORAGE_SLOT,
        cache_storage.into(),
    );
    rv.set(cache_storage.into());
}

pub(in crate::context_bootstrap) fn storage_bucket_persist_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "persist") else {
        return;
    };
    let Some(handle) = storage_bucket_live_handle(
        scope,
        args.this(),
        resolver,
        "persist",
        StorageBucketStaleError::Unknown,
    ) else {
        return;
    };
    let Some(persisted) = storage_bucket_persisted_value(scope, &handle, resolver, "persist")
    else {
        return;
    };
    let _ = moli_v8_util::js::pending::resolve(
        scope,
        resolver,
        v8::Boolean::new(scope, persisted).into(),
    );
}

pub(in crate::context_bootstrap) fn storage_bucket_persisted_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "persisted") else {
        return;
    };
    let Some(handle) = storage_bucket_live_handle(
        scope,
        args.this(),
        resolver,
        "persisted",
        StorageBucketStaleError::Unknown,
    ) else {
        return;
    };
    let Some(persisted) = storage_bucket_persisted_value(scope, &handle, resolver, "persisted")
    else {
        return;
    };
    let _ = moli_v8_util::js::pending::resolve(
        scope,
        resolver,
        v8::Boolean::new(scope, persisted).into(),
    );
}

fn storage_bucket_persisted_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: &StorageBucketIdentity,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) -> Option<bool> {
    let persisted = current_storage_bucket_service(scope)
        .map(|service| service.bucket_persisted_for_identity(handle));
    match persisted {
        Some(Some(persisted)) => Some(persisted),
        Some(None) => {
            reject_storage_bucket_unknown_error(scope, resolver, method);
            None
        }
        None => {
            let message = format!("StorageBucket.{method} storage bucket store is unavailable.");
            reject_type_error(scope, resolver, &message);
            None
        }
    }
}

pub(in crate::context_bootstrap) fn storage_bucket_estimate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "estimate") else {
        return;
    };
    let Some(handle) = storage_bucket_handle(scope, args.this()) else {
        reject_storage_bucket_unknown_error(scope, resolver, "estimate");
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::Estimate(handle.locator()),
    );
}

fn storage_bucket_cache_storage_open_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_storage_resolver(scope, &args, &mut rv, "open")
    else {
        return;
    };
    let Some(cache_name) = required_dom_string_argument(scope, &args, 0, "open", "CacheStorage")
    else {
        reject_type_error(scope, resolver, "CacheStorage.open requires a cache name.");
        return;
    };
    let Some(bucket) = cache_storage_bucket(scope, args.this(), resolver, "open") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::Open(bucket, cache_name),
    );
}

fn storage_bucket_cache_storage_match_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_storage_resolver(scope, &args, &mut rv, "match")
    else {
        return;
    };
    let Some(parsed) = cache_arguments::<CacheStorageQueryArgs>(scope, &args, resolver) else {
        return;
    };
    let Some(request) = cache_request_info(scope, parsed.request, resolver) else {
        return;
    };
    let options = parsed.options;
    let query = storage_bucket_cache_query(request, &options.base);
    let Some(bucket) = cache_storage_bucket(scope, args.this(), resolver, "match") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::StorageMatch(bucket, options.cache_name, query),
    );
}

fn storage_bucket_cache_storage_has_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_storage_resolver(scope, &args, &mut rv, "has") else {
        return;
    };
    let Some(cache_name) = required_dom_string_argument(scope, &args, 0, "has", "CacheStorage")
    else {
        reject_type_error(scope, resolver, "CacheStorage.has requires a cache name.");
        return;
    };
    let Some(bucket) = cache_storage_bucket(scope, args.this(), resolver, "has") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::Has(bucket, cache_name),
    );
}

fn storage_bucket_cache_storage_keys_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_storage_resolver(scope, &args, &mut rv, "keys")
    else {
        return;
    };
    let Some(bucket) = cache_storage_bucket(scope, args.this(), resolver, "keys") else {
        return;
    };
    dispatch_cache_operation(scope, resolver, CacheStorageOperation::CacheNames(bucket));
}

fn storage_bucket_cache_storage_delete_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_storage_resolver(scope, &args, &mut rv, "delete")
    else {
        return;
    };
    let Some(cache_name) = required_dom_string_argument(scope, &args, 0, "delete", "CacheStorage")
    else {
        reject_type_error(
            scope,
            resolver,
            "CacheStorage.delete requires a cache name.",
        );
        return;
    };
    let Some(bucket) = cache_storage_bucket(scope, args.this(), resolver, "delete") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::DeleteCache(bucket, cache_name),
    );
}

fn storage_bucket_cache_put_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_resolver(scope, &args, &mut rv, "put") else {
        return;
    };
    let Some(parsed) = cache_arguments::<CachePutArgs>(scope, &args, resolver) else {
        return;
    };
    let Some(request) = cache_request_info(scope, parsed.request, resolver) else {
        return;
    };
    if !request.method.eq_ignore_ascii_case("GET") {
        reject_type_error(scope, resolver, "Cache.put only accepts GET requests.");
        return;
    }
    let Some((head, response)) =
        storage_bucket_cached_response_head(scope, parsed.response.into(), resolver)
    else {
        return;
    };
    let Some(cache) = cache_handle(scope, args.this(), resolver, "put") else {
        return;
    };
    write_cache_response(scope, resolver, cache, request, head, response);
}

fn storage_bucket_cache_match_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_resolver(scope, &args, &mut rv, "match") else {
        return;
    };
    let Some(parsed) = cache_arguments::<CacheQueryArgs>(scope, &args, resolver) else {
        return;
    };
    let Some(request) = cache_request_info(scope, parsed.request, resolver) else {
        return;
    };
    let options = parsed.options;
    let query = storage_bucket_cache_query(request, &options);
    let Some(cache) = cache_handle(scope, args.this(), resolver, "match") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::Match(cache, Some(query), false),
    );
}

fn storage_bucket_cache_match_all_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_resolver(scope, &args, &mut rv, "matchAll") else {
        return;
    };
    let Some(parsed) = cache_arguments::<OptionalCacheQueryArgs>(scope, &args, resolver) else {
        return;
    };
    let request = match parsed.request {
        Some(input) => {
            let Some(request) = cache_request_info(scope, input, resolver) else {
                return;
            };
            Some(request)
        }
        None => None,
    };
    let options = parsed.options;
    let query = request.map(|request| storage_bucket_cache_query(request, &options));
    let Some(cache) = cache_handle(scope, args.this(), resolver, "matchAll") else {
        return;
    };
    set_cache_many_responses(scope, resolver);
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::Match(cache, query, true),
    );
}

fn storage_bucket_cache_keys_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_resolver(scope, &args, &mut rv, "keys") else {
        return;
    };
    let Some(parsed) = cache_arguments::<OptionalCacheQueryArgs>(scope, &args, resolver) else {
        return;
    };
    let request = match parsed.request {
        Some(input) => {
            let Some(request) = cache_request_info(scope, input, resolver) else {
                return;
            };
            Some(request)
        }
        None => None,
    };
    let options = parsed.options;
    let query = request.map(|request| storage_bucket_cache_query(request, &options));
    let Some(cache) = cache_handle(scope, args.this(), resolver, "keys") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::RequestKeys(cache, query),
    );
}

fn storage_bucket_cache_delete_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_cache_resolver(scope, &args, &mut rv, "delete") else {
        return;
    };
    let Some(parsed) = cache_arguments::<CacheQueryArgs>(scope, &args, resolver) else {
        return;
    };
    let Some(request) = cache_request_info(scope, parsed.request, resolver) else {
        return;
    };
    let options = parsed.options;
    let query = storage_bucket_cache_query(request, &options);
    let Some(cache) = cache_handle(scope, args.this(), resolver, "delete") else {
        return;
    };
    dispatch_cache_operation(
        scope,
        resolver,
        CacheStorageOperation::DeleteEntries(cache, query),
    );
}

pub(in crate::context_bootstrap) fn storage_bucket_durability_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "durability") else {
        return;
    };
    let Some(handle) = storage_bucket_live_handle(
        scope,
        args.this(),
        resolver,
        "durability",
        StorageBucketStaleError::Unknown,
    ) else {
        return;
    };
    let durability = current_storage_bucket_service(scope)
        .map(|service| service.bucket_durability_for_identity(&handle));
    let value = match durability {
        Some(Some(durability)) => v8str(scope, durability.as_str()).into(),
        Some(None) => {
            reject_storage_bucket_unknown_error(scope, resolver, "durability");
            return;
        }
        None => {
            reject_type_error(
                scope,
                resolver,
                "StorageBucket.durability storage bucket store is unavailable.",
            );
            return;
        }
    };
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
}

pub(in crate::context_bootstrap) fn storage_bucket_set_expires_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "setExpires") else {
        return;
    };
    let expires_arg = args.get(0);
    let expires = if expires_arg.is_null() {
        None
    } else {
        let expires = expires_arg.number_value(scope).unwrap_or(f64::NAN);
        if !expires.is_finite() {
            reject_type_error(
                scope,
                resolver,
                "StorageBucket.setExpires requires a finite timestamp.",
            );
            return;
        }
        Some(expires)
    };
    let Some(handle) = storage_bucket_live_handle(
        scope,
        args.this(),
        resolver,
        "setExpires",
        StorageBucketStaleError::Unknown,
    ) else {
        return;
    };
    execute_storage_bucket_operation(
        scope,
        resolver,
        SqlBucketOperation::SetExpires {
            identity: handle,
            expires,
        },
        "StorageBucket.setExpires",
    );
}

pub(in crate::context_bootstrap) fn storage_bucket_expires_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "expires") else {
        return;
    };
    let Some(handle) = storage_bucket_live_handle(
        scope,
        args.this(),
        resolver,
        "expires",
        StorageBucketStaleError::Unknown,
    ) else {
        return;
    };
    let expires = current_storage_bucket_service(scope)
        .map(|service| service.bucket_expires_for_identity(&handle));
    let value = match expires {
        Some(Some(expires)) => expires
            .map(|expires| v8::Number::new(scope, expires).into())
            .unwrap_or_else(|| v8::null(scope).into()),
        Some(None) => {
            reject_storage_bucket_unknown_error(scope, resolver, "expires");
            return;
        }
        None => {
            reject_type_error(
                scope,
                resolver,
                "StorageBucket.expires storage bucket store is unavailable.",
            );
            return;
        }
    };
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
}

pub(in crate::context_bootstrap) fn storage_bucket_get_directory_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = storage_bucket_resolver(scope, &args, &mut rv, "getDirectory") else {
        return;
    };
    let Some(handle) = storage_bucket_live_handle(
        scope,
        args.this(),
        resolver,
        "getDirectory",
        StorageBucketStaleError::InvalidState,
    ) else {
        return;
    };
    let locator = current_storage_bucket_service(scope)
        .and_then(|service| service.bucket_locator_for_identity(&handle));
    let Some(locator) = locator else {
        reject_storage_bucket_unknown_error(scope, resolver, "getDirectory");
        return;
    };
    super::super::opfs::resolve_opfs_root(scope, resolver, locator);
}

fn storage_bucket_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    method: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let resolver = branded_promise_resolver(scope, args, rv, "StorageBucket", method)?;
    if !storage_bucket_receiver_execution_context_is_live(scope, args.this()) {
        reject_storage_bucket_invalid_state(scope, resolver, method);
        return None;
    }
    Some(resolver)
}

fn build_storage_bucket_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    identity: StorageBucketIdentity,
) -> v8::Local<'s, v8::Object> {
    let bucket = StorageBucketObjectDeclaration::new()
        .bind(scope)
        .expect("StorageBucket declaration should bind");
    cache_runtime::bind_storage_bucket(scope, bucket, identity);
    bucket
}

fn storage_bucket_live_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bucket: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
    stale_error: StorageBucketStaleError,
) -> Option<StorageBucketIdentity> {
    let Some(handle) = storage_bucket_handle(scope, bucket) else {
        let message = format!("StorageBucket.{method} bucket handle is unavailable.");
        reject_type_error(scope, resolver, &message);
        return None;
    };
    if !storage_bucket_handle_is_current(scope, &handle, resolver, method, stale_error) {
        return None;
    }
    Some(handle)
}

fn storage_bucket_cache_storage_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    method: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let resolver = branded_promise_resolver(scope, args, rv, "CacheStorage", method)?;
    if !storage_bucket_receiver_execution_context_is_live(scope, args.this()) {
        reject_storage_bucket_invalid_state(scope, resolver, method);
        return None;
    }
    Some(resolver)
}

fn storage_bucket_cache_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    method: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let resolver = branded_promise_resolver(scope, args, rv, "Cache", method)?;
    if !storage_bucket_receiver_execution_context_is_live(scope, args.this()) {
        reject_storage_bucket_invalid_state(scope, resolver, method);
        return None;
    }
    Some(resolver)
}

fn storage_bucket_receiver_execution_context_is_live<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        // Worker StorageBucket objects have no Window execution-context registry.
        return true;
    };
    let Some(relevant_context) = receiver.get_creation_context(scope) else {
        return false;
    };
    // SAFETY: the current V8 context owns a bridge ref for this host pointer.
    let host = unsafe { &*host_ptr };
    host.window_execution_context_identity_for_v8_context(scope, relevant_context)
        .is_some_and(|identity| host.window_execution_context_identity_is_current(identity))
}

fn branded_promise_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    interface: &'static str,
    method: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    rv.set(resolver.get_promise(scope).into());
    if !web_api_interfaces::descriptor(interface)
        .is_some_and(|interface| interface.is_instance(scope, args.this()))
    {
        reject_illegal_invocation(scope, resolver, interface, method);
        return None;
    }
    Some(resolver)
}

#[derive(Clone, Copy)]
enum StorageBucketStaleError {
    Unknown,
    InvalidState,
}

fn storage_bucket_handle_is_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: &StorageBucketIdentity,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
    stale_error: StorageBucketStaleError,
) -> bool {
    let now_ms = storage_bucket_now_ms();
    let Some(expiration) = current_storage_bucket_service(scope)
        .map(|service| service.bucket_expires_for_identity(handle))
    else {
        let message = format!("StorageBucket.{method} storage bucket store is unavailable.");
        reject_type_error(scope, resolver, &message);
        return false;
    };
    let Some(expiration) = expiration else {
        reject_storage_bucket_stale_error(scope, resolver, method, stale_error);
        return false;
    };
    if expiration.is_none_or(|expires| expires > now_ms) {
        return true;
    }
    match expire_storage_bucket_handle(scope, handle) {
        Ok(true) => true,
        Ok(false) => {
            reject_storage_bucket_stale_error(scope, resolver, method, stale_error);
            false
        }
        Err(error) => {
            reject_type_error(scope, resolver, &error);
            false
        }
    }
}

fn storage_bucket_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bucket: v8::Local<'s, v8::Object>,
) -> Option<StorageBucketIdentity> {
    cache_runtime::storage_bucket_handle(scope, bucket)
}

fn storage_bucket_now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64() * 1_000.0)
        .unwrap_or(0.0)
}

fn storage_bucket_cached_response_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<(
    crate::network_host::MaterializedResponseHead,
    v8::Local<'s, v8::Object>,
)> {
    let (head, response) =
        match crate::network_host::materialize_response_object_head(scope, value, "Cache.put") {
            Ok(result) => result,
            Err(error) => {
                reject_type_error(scope, resolver, &error);
                return None;
            }
        };
    if head.status == 206 {
        reject_type_error(
            scope,
            resolver,
            "Cache.put rejected a Response with status 206.",
        );
        return None;
    }
    if head.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("vary")
            && value
                .split(|byte| *byte == b',')
                .any(|field| field.trim_ascii() == b"*")
    }) {
        reject_type_error(
            scope,
            resolver,
            "Cache.put rejected a Response with Vary: *.",
        );
        return None;
    }
    Some((head, response))
}

fn cache_request_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: CacheRequestInput<'s>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<CacheRequestInfo> {
    match input {
        CacheRequestInput::Native(object) => {
            let Some(url) = crate::network_host::request_slot_string(
                scope,
                object,
                crate::network_host::REQUEST_URL_SLOT,
            ) else {
                reject_type_error(scope, resolver, "Cache request URL is unavailable.");
                return None;
            };
            Some(CacheRequestInfo {
                url,
                method: crate::network_host::request_method(scope, object),
                headers: crate::network_host::request_headers_entries(scope, object),
            })
        }
        CacheRequestInput::Url(input) => {
            match crate::network_host::try_resolve_request_constructor_url(scope, &input) {
                Ok(url) => Some(CacheRequestInfo {
                    url,
                    method: "GET".to_owned(),
                    headers: Vec::new(),
                }),
                Err(error) => {
                    reject_type_error(scope, resolver, &error.to_string());
                    None
                }
            }
        }
    }
}

fn cache_arguments<'s, T: webidl::WebIdlArguments<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<T> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    match webidl::try_parse_args::<T>(&mut scope, args) {
        Ok(parsed) => Some(parsed),
        Err(error) => {
            webidl::throw_error(&mut scope, &error);
            let exception = scope
                .exception()
                .unwrap_or_else(|| v8::undefined(&scope).into());
            scope.reset();
            let _ = moli_v8_util::js::pending::reject(&scope, resolver, exception);
            None
        }
    }
}

fn storage_bucket_cache_query(
    request: CacheRequestInfo,
    options: &CacheQueryOptions,
) -> StorageBucketCacheQuery {
    StorageBucketCacheQuery {
        request_url: request.url,
        method: request.method,
        headers: request.headers,
        ignore_search: options.ignore_search,
        ignore_method: options.ignore_method,
        ignore_vary: options.ignore_vary,
    }
}

fn build_storage_bucket_cached_response_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: CacheStorageResponse,
) -> Option<v8::Local<'s, v8::Object>> {
    let CacheStorageResponse { head, body } = response;
    if !head.metadata.response_type.is_readable() {
        return crate::network_host::build_filtered_cached_response_object(scope, head, body);
    }
    let body: v8::Local<'s, v8::Value> = if matches!(head.status, 204 | 205 | 304) {
        v8::null(scope).into()
    } else {
        crate::blob::build_blob_object_from_data(scope, body, String::new())?.into()
    };
    let init = ObjectLiteralDeclaration::bind(scope);
    init.set_string_property(
        scope,
        "status",
        v8::Integer::new(scope, head.status as i32).into(),
    );
    let status_text = v8_string(scope, &head.status_text)?;
    init.set_string_property(scope, "statusText", status_text.into());
    let headers =
        headers_entries_to_init_array(scope, &moli_fetch::headers_to_byte_strings(&head.headers));
    init.set_string_property(scope, "headers", headers.into());
    let global = scope.get_current_context().global(scope);
    let constructor = global
        .get(scope, v8str(scope, "Response").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())?;
    let response_obj =
        moli_v8_util::js::pending::construct(scope, constructor, &[body, init.into_value()])
            .ok()?;
    crate::network_host::set_response_metadata(scope, response_obj, &head.metadata);
    Some(response_obj)
}

fn cache_entries_to_request_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[CacheStorageRequest],
) -> Option<v8::Local<'s, v8::Array>> {
    let requests = v8::Array::new(scope, entries.len() as i32);
    for (index, entry) in entries.iter().enumerate() {
        let request = crate::network_host::build_cached_request_object(
            scope,
            &entry.url,
            &entry.request.method,
            &entry.request.headers,
        )?;
        if requests.set_index(scope, index as u32, request.into()) != Some(true) {
            return None;
        }
    }
    Some(requests)
}

fn headers_entries_to_init_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(String, String)],
) -> v8::Local<'s, v8::Array> {
    let array = v8::Array::new(scope, entries.len() as i32);
    for (index, (name, value)) in entries.iter().enumerate() {
        let pair = v8::Array::new(scope, 2);
        if let Some(name) = v8_string(scope, name) {
            let _ = pair.set_index(scope, 0, name.into());
        }
        if let Some(value) = v8_string(scope, value) {
            let _ = pair.set_index(scope, 1, value.into());
        }
        let _ = array.set_index(scope, index as u32, pair.into());
    }
    array
}

fn required_dom_string_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
    _method: &'static str,
    _interface: &'static str,
) -> Option<String> {
    if args.length() <= index {
        return None;
    }
    args.get(index)
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
}

fn valid_storage_bucket_name(name: &str) -> bool {
    if name.is_empty() || name.len() >= 64 || !name.is_ascii() {
        return false;
    }
    name.bytes().enumerate().all(|(index, byte)| {
        byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || (index != 0 && matches!(byte, b'-' | b'_'))
    })
}

fn storage_bucket_open_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<StorageBucketOpenOptions> {
    if args.length() <= 1 || args.get(1).is_null_or_undefined() {
        return Some(StorageBucketOpenOptions::default());
    }
    let Some(options) = args.get(1).to_object(scope) else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open options must be an object.",
        );
        return None;
    };
    Some(StorageBucketOpenOptions {
        expires: storage_bucket_open_expires_option(scope, options, resolver)?,
        durability: storage_bucket_open_durability_option(scope, options, resolver)?,
        quota: storage_bucket_open_quota_option(scope, options, resolver)?,
        persisted: storage_bucket_open_persisted_option(scope, options, resolver)?,
    })
}

fn storage_bucket_open_expires_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<Option<f64>> {
    let Some(expires) = options.get(scope, v8str(scope, "expires").into()) else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open could not read options.expires.",
        );
        return None;
    };
    if expires.is_undefined() || expires.is_null() {
        return Some(None);
    }
    let expires = expires.number_value(scope).unwrap_or(f64::NAN);
    if !expires.is_finite() {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open options.expires must be a finite timestamp.",
        );
        return None;
    }
    Some(Some(expires))
}

fn storage_bucket_open_durability_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<Option<StorageBucketDurability>> {
    let Some(durability) = options.get(scope, v8str(scope, "durability").into()) else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open could not read options.durability.",
        );
        return None;
    };
    if durability.is_undefined() {
        return Some(None);
    }
    let Some(durability) = durability.to_string(scope) else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open options.durability must be a string.",
        );
        return None;
    };
    match durability.to_rust_string_lossy(scope).as_str() {
        "relaxed" => Some(Some(StorageBucketDurability::Relaxed)),
        "strict" => Some(Some(StorageBucketDurability::Strict)),
        _ => {
            reject_type_error(
                scope,
                resolver,
                "StorageBucketManager.open options.durability must be 'strict' or 'relaxed'.",
            );
            None
        }
    }
}

fn storage_bucket_open_quota_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<Option<u64>> {
    let Some(quota) = options.get(scope, v8str(scope, "quota").into()) else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open could not read options.quota.",
        );
        return None;
    };
    if quota.is_undefined() {
        return Some(None);
    }
    let quota = quota.number_value(scope).unwrap_or(f64::NAN);
    if !quota.is_finite() || !(1.0..=MAX_STORAGE_BUCKET_QUOTA_BYTES).contains(&quota) {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open options.quota must be between 1 and Number.MAX_SAFE_INTEGER.",
        );
        return None;
    }
    Some(Some(quota.floor() as u64))
}

fn storage_bucket_open_persisted_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<Option<bool>> {
    let Some(persisted) = options.get(scope, v8str(scope, "persisted").into()) else {
        reject_type_error(
            scope,
            resolver,
            "StorageBucketManager.open could not read options.persisted.",
        );
        return None;
    };
    if persisted.is_undefined() {
        return Some(None);
    }
    Some(Some(persisted.boolean_value(scope)))
}

fn reject_illegal_invocation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    interface: &'static str,
    method: &'static str,
) {
    let message = format!("Failed to execute '{method}' on '{interface}': Illegal invocation.");
    reject_type_error(scope, resolver, &message);
}

fn reject_storage_bucket_unknown_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) {
    let message = format!("StorageBucket.{method} failed because the bucket no longer exists.");
    let error = crate::context_bootstrap::new_dom_exception_value(scope, &message, "UnknownError");
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

fn reject_storage_bucket_stale_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
    stale_error: StorageBucketStaleError,
) {
    match stale_error {
        StorageBucketStaleError::Unknown => {
            reject_storage_bucket_unknown_error(scope, resolver, method)
        }
        StorageBucketStaleError::InvalidState => {
            let message =
                format!("StorageBucket.{method} failed because the bucket no longer exists.");
            let error = crate::context_bootstrap::new_dom_exception_value(
                scope,
                &message,
                "InvalidStateError",
            );
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

fn reject_storage_bucket_invalid_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) {
    let message =
        format!("StorageBucket.{method} failed because its execution context has been destroyed.");
    let error =
        crate::context_bootstrap::new_dom_exception_value(scope, &message, "InvalidStateError");
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

fn reject_storage_bucket_security_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    interface: &'static str,
    method: &'static str,
) {
    let message = format!(
        "Failed to execute '{method}' on '{interface}': access to the Storage Buckets API is denied in this context."
    );
    let error = crate::context_bootstrap::new_dom_exception_value(scope, &message, "SecurityError");
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

fn reject_storage_bucket_quota_exceeded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    quota: u64,
    requested: u64,
) {
    let error = crate::context_bootstrap::new_quota_exceeded_error_value(
        scope,
        "StorageBucket quota exceeded.",
        Some(quota as f64),
        Some(requested as f64),
    );
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

fn strings_to_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[String],
) -> v8::Local<'s, v8::Array> {
    let mut elements = Vec::with_capacity(values.len());
    for value in values {
        elements.push(
            v8_string(scope, value)
                .expect("storage name should allocate")
                .into(),
        );
    }
    v8::Array::new_with_elements(scope, &elements)
}

pub(in crate::context_bootstrap) fn navigator_media_devices_get_user_media_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let error = get_user_media_rejection(scope, args.get(0), "MediaDevices");
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    rv.set(resolver.get_promise(scope).into());
}

/// A V8 string for a formatted message (`v8str` only takes static text).
fn dynamic_message<'s>(scope: &mut v8::PinScope<'s, '_>, text: &str) -> v8::Local<'s, v8::String> {
    v8_string(scope, text).unwrap_or_else(|| v8::String::empty(scope))
}

/// Why `getUserMedia` fails in Moli. Media Capture and Streams,
/// getUserMedia() steps: constraints requesting neither audio nor video are a
/// TypeError; otherwise device selection finds nothing, because Moli models no
/// capture devices, which Chrome on a host without camera and microphone
/// reports as a "NotFoundError" DOMException.
fn get_user_media_rejection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constraints: v8::Local<'s, v8::Value>,
    interface: &str,
) -> v8::Local<'s, v8::Value> {
    let requested = |scope: &mut v8::PinScope<'s, '_>, name: &'static str| {
        let Ok(constraints) = v8::Local::<v8::Object>::try_from(constraints) else {
            return false;
        };
        let key = v8str(scope, name);
        constraints
            .get(scope, key.into())
            .is_some_and(|value| value.is_true() || (value.is_object() && !value.is_null()))
    };
    if !constraints.is_null_or_undefined() && !constraints.is_object() {
        let message = dynamic_message(
            scope,
            &format!(
                "Failed to execute 'getUserMedia' on '{interface}': The provided value is not of type 'MediaStreamConstraints'."
            ),
        );
        return v8::Exception::type_error(scope, message);
    }
    if !requested(scope, "audio") && !requested(scope, "video") {
        let message = dynamic_message(
            scope,
            &format!(
                "Failed to execute 'getUserMedia' on '{interface}': At least one of audio and video must be requested"
            ),
        );
        return v8::Exception::type_error(scope, message);
    }
    crate::native_bridge::abort::dom_exception_value(
        scope,
        "Requested device not found",
        "NotFoundError",
    )
}

/// Legacy `navigator.getUserMedia` / `webkitGetUserMedia(constraints,
/// successCallback, errorCallback)` (Media Capture and Streams, legacy
/// interface): both callbacks are required; the outcome of the promise-based
/// method is delivered to the error callback asynchronously.
pub(in crate::context_bootstrap) fn navigator_legacy_get_user_media_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let length = args.length();
    if length < 3 {
        let message = dynamic_message(
            scope,
            &format!(
                "Failed to execute 'getUserMedia' on 'Navigator': 3 arguments required, but only {length} present."
            ),
        );
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
        return;
    }
    for index in [1, 2] {
        if !args.get(index).is_function() {
            let message = dynamic_message(
                scope,
                &format!(
                    "Failed to execute 'getUserMedia' on 'Navigator': parameter {} is not of type 'Function'.",
                    index + 1
                ),
            );
            let error = v8::Exception::type_error(scope, message);
            scope.throw_exception(error);
            return;
        }
    }
    let Ok(error_callback) = v8::Local::<v8::Function>::try_from(args.get(2)) else {
        return;
    };
    let error = get_user_media_rejection(scope, args.get(0), "Navigator");
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    let _ = resolver.get_promise(scope).catch(scope, error_callback);
}

/// Web Share, "validate share data": at least one of title, text, url or
/// files; a non-empty `files` unless title/text/url is present; and a `url`
/// that parses against the document base and uses a sharable (HTTP(S))
/// scheme. File sharing itself is treated as supported, as on desktop Chrome.
fn validate_share_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> bool {
    let Ok(data) = v8::Local::<v8::Object>::try_from(data) else {
        return false;
    };
    let member = |scope: &mut v8::PinScope<'s, '_>, name: &'static str| {
        let key = v8str(scope, name);
        data.get(scope, key.into())
            .filter(|value| !value.is_undefined())
    };
    let title = member(scope, "title");
    let text = member(scope, "text");
    let url = member(scope, "url");
    let files = member(scope, "files");
    let title_text_or_url = title.is_some() || text.is_some() || url.is_some();
    if !title_text_or_url && files.is_none() {
        return false;
    }
    if let Some(files) = files {
        let empty = v8::Local::<v8::Object>::try_from(files)
            .ok()
            .and_then(|files| {
                let key = v8str(scope, "length");
                files.get(scope, key.into())
            })
            .and_then(|length| length.number_value(scope))
            .is_none_or(|length| length == 0.0);
        if !title_text_or_url && empty {
            return false;
        }
    }
    if let Some(url) = url {
        let Some(url) = url
            .to_string(scope)
            .map(|url| url.to_rust_string_lossy(scope))
        else {
            return false;
        };
        let global = scope.get_current_context().global(scope);
        let base = {
            let document_key = v8str(scope, "document");
            let base_key = v8str(scope, "baseURI");
            global
                .get(scope, document_key.into())
                .and_then(|document| v8::Local::<v8::Object>::try_from(document).ok())
                .and_then(|document| document.get(scope, base_key.into()))
                .map(|base| base.to_rust_string_lossy(scope))
                .and_then(|base| url::Url::parse(&base).ok())
        };
        let parsed = match base {
            Some(base) => base.join(&url),
            None => url::Url::parse(&url),
        };
        if !parsed.is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
            return false;
        }
    }
    true
}

/// `navigator.canShare(data)`.
pub(in crate::context_bootstrap) fn navigator_can_share_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let valid = validate_share_data(scope, args.get(0));
    rv.set_bool(valid);
}

/// `navigator.share(data)` (Web Share, share() steps 6-13): without transient
/// activation a "NotAllowedError"; invalid data a TypeError; otherwise there
/// is no share target in a headless browser, which the spec answers with an
/// "AbortError" as if the user dismissed the picker.
pub(in crate::context_bootstrap) fn navigator_share_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    let error = if !navigator_has_transient_activation(scope, args.this()) {
        crate::native_bridge::abort::dom_exception_value(
            scope,
            "Failed to execute 'share' on 'Navigator': Must be handling a user gesture to perform a share request.",
            "NotAllowedError",
        )
    } else if !validate_share_data(scope, args.get(0)) {
        let message = v8str(
            scope,
            "Failed to execute 'share' on 'Navigator': No known share data fields supplied. If using only new fields (other than title, text and url), you must feature-detect them first.",
        );
        v8::Exception::type_error(scope, message)
    } else {
        crate::native_bridge::abort::dom_exception_value(scope, "Share canceled", "AbortError")
    };
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}
