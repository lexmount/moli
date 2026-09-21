use super::callbacks::{
    storage_clear_callback, storage_get_item_callback, storage_key_callback,
    storage_length_getter_callback, storage_remove_item_callback, storage_set_item_callback,
};
use super::helpers::{
    STORAGE_KIND_INTERNAL_FIELD_INDEX, STORAGE_OWNER_INTERNAL_FIELD_INDEX, WebStorageOwner,
    set_storage_owner_child_handle, web_storage_owner_for_window,
};
use super::interceptors::{
    storage_indexed_definer, storage_indexed_deleter, storage_indexed_descriptor,
    storage_indexed_getter, storage_indexed_query, storage_indexed_setter, storage_named_definer,
    storage_named_deleter, storage_named_descriptor, storage_named_enumerator,
    storage_named_getter, storage_named_query, storage_named_setter,
    storage_prototype_indexed_definer, storage_prototype_indexed_deleter,
    storage_prototype_indexed_descriptor, storage_prototype_indexed_getter,
    storage_prototype_indexed_query, storage_prototype_indexed_setter,
};
use super::*;
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Storage, enumerable)]
struct StoragePrototypeMethodsDeclaration {
    #[webapi(method, length = 1, callback = storage_get_item_callback)]
    get_item: (),
    #[webapi(method, length = 2, callback = storage_set_item_callback)]
    set_item: (),
    #[webapi(method, length = 1, callback = storage_remove_item_callback)]
    remove_item: (),
    #[webapi(method, length = 0, callback = storage_clear_callback)]
    clear: (),
    #[webapi(method, length = 1, callback = storage_key_callback)]
    key: (),
    #[webapi(accessor_property, getter = storage_length_getter_callback, enumerable)]
    length: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain, enumerable, receiver_access_check, receiver = crate::context_bootstrap::is_window_receiver)]
struct StorageAliasesDeclaration {
    #[webapi(accessor_property = "localStorage", getter = window_local_storage_getter, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    local_storage: (),
    #[webapi(accessor_property = "sessionStorage", getter = window_session_storage_getter, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    session_storage: (),
}

pub(in crate::context_bootstrap) fn ensure_storage_runtime_state_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    slot_name: &'static str,
    storage_kind: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(value) = get_private_value(scope, window, slot_name)
        && let Ok(storage) = v8::Local::<v8::Object>::try_from(value)
    {
        return Some(storage);
    }

    // A public Storage binding may have been replaced before first access.
    // Always use the receiving Window's intrinsic prototype.
    let context = window.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let prototype = super::super::ensure_intrinsic_interface_prototype(scope, "Storage").ok()?;
    install_named_storage_runtime_state(scope, window, slot_name, storage_kind, prototype).ok()
}

pub(crate) fn install_storage_aliases_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Result<()> {
    ensure_storage_runtime_state_for_window(scope, window, WINDOW_LOCAL_STORAGE_SLOT, "local")
        .ok_or_else(|| anyhow!("failed to install localStorage object"))?;
    ensure_storage_runtime_state_for_window(scope, window, WINDOW_SESSION_STORAGE_SLOT, "session")
        .ok_or_else(|| anyhow!("failed to install sessionStorage object"))?;
    // Popup aliases must use the same receiver and origin checks as other
    // Windows, even though their Storage objects are already initialized.
    StorageAliasesDeclaration::default()
        .initialize(scope, window)
        .map_err(|error| anyhow!("failed to initialize storage aliases: {error}"))
}

fn install_named_storage_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    slot_name: &'static str,
    storage_kind: &str,
    prototype: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let storage = storage_object_template(scope)
        .new_instance(scope)
        .ok_or_else(|| anyhow!("failed to instantiate storage object"))?;
    let storage_kind_value = v8_string(scope, storage_kind)
        .ok_or_else(|| anyhow!("failed to allocate storage kind `{storage_kind}`"))?;
    let _ =
        storage.set_internal_field(STORAGE_KIND_INTERNAL_FIELD_INDEX, storage_kind_value.into());
    let owner = match web_storage_owner_for_window(scope, global) {
        WebStorageOwner::ActiveDocument => 0,
        WebStorageOwner::Child(handle) => {
            set_storage_owner_child_handle(scope, storage, handle);
            0
        }
        WebStorageOwner::LightweightPopup(popup_id) => popup_id,
    };
    let owner_value = v8::BigInt::new_from_u64(scope, owner);
    let _ = storage.set_internal_field(STORAGE_OWNER_INTERNAL_FIELD_INDEX, owner_value.into());
    if storage.set_prototype(scope, prototype.into()) != Some(true) {
        return Err(anyhow!("failed to set Storage prototype"));
    }
    web_api_interfaces::Storage::DESCRIPTOR.initialize(scope, storage)?;
    set_private_value(scope, global, slot_name, storage.into());
    Ok(storage)
}

// Interceptors contain no origin or area state. Only the two instance
// fields distinguish local/session storage and their owning Windows.
struct StorageObjectTemplate(v8::Global<v8::ObjectTemplate>);

fn storage_object_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    if let Some(cached) = scope.get_slot::<StorageObjectTemplate>() {
        return v8::Local::new(scope, &cached.0);
    }
    let template = v8::ObjectTemplate::new(scope);
    let _ = template.set_internal_field_count(2);
    template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(storage_indexed_getter)
            .setter(storage_indexed_setter)
            .query(storage_indexed_query)
            .deleter(storage_indexed_deleter)
            .definer(storage_indexed_definer)
            .descriptor(storage_indexed_descriptor),
    );
    template.set_named_property_handler(
        v8::NamedPropertyHandlerConfiguration::new()
            .getter(storage_named_getter)
            .setter(storage_named_setter)
            .query(storage_named_query)
            .deleter(storage_named_deleter)
            .enumerator(storage_named_enumerator)
            .definer(storage_named_definer)
            .descriptor(storage_named_descriptor),
    );
    let cached = StorageObjectTemplate(v8::Global::new(scope, template));
    scope.set_slot(cached);
    template
}

pub(in crate::context_bootstrap) fn install_storage_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    let prototype_template = template.prototype_template(scope);
    // V8 indexed interceptors do not mask numeric properties that already
    // exist on the prototype chain. Keep Storage.prototype numeric descriptors
    // virtual so storage[9] assignment still reaches the Storage setter while
    // reads and getOwnPropertyDescriptor preserve Web Storage's
    // no-LegacyOverrideBuiltIns visibility rules.
    prototype_template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(storage_prototype_indexed_getter)
            .setter(storage_prototype_indexed_setter)
            .query(storage_prototype_indexed_query)
            .deleter(storage_prototype_indexed_deleter)
            .definer(storage_prototype_indexed_definer)
            .descriptor(storage_prototype_indexed_descriptor),
    );
    StoragePrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype_template);
}
