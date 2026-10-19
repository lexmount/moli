use super::super::navigation_window::window_location_for_holder;
use super::*;
const DOCUMENT_LOCATION_WINDOW_SLOT: &str = "__moliDocumentLocationWindow";
use crate::util::{get_private_value, set_private_value};
use crate::webidl;
use moli_webapi_declare::WebApiObject;

#[derive(Default, WebApiObject)]
#[webapi(plain, receiver = crate::context_bootstrap::is_window_receiver)]
struct WindowLocationAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = window_location_getter,
        setter = window_location_setter,
        enumerable,
        dont_delete
    )]
    location: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain, receiver = crate::context_bootstrap::is_window_receiver)]
struct WindowHistoryAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = window_history_getter,
        enumerable, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    history: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain, receiver = crate::context_bootstrap::is_window_receiver)]
struct WindowNavigationAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = window_navigation_getter,
        setter = window_navigation_setter,
        enumerable, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    navigation: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment = crate::web_api_interfaces::Document)]
struct DocumentLocationAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = document_location_getter,
        setter = document_location_setter,
        enumerable,
        dont_delete
    )]
    location: (),
}

pub(crate) fn install_constructed_document_location_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    set_private_value(
        scope,
        document,
        DOCUMENT_LOCATION_WINDOW_SLOT,
        v8::null(scope).into(),
    );
    install_document_location_accessor(scope, document)
}

fn install_document_location_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    // Unforgeable attributes reuse their getter and setter within a realm,
    // including across the HTMLDocument and XMLDocument interfaces.
    const ACCESSORS_SLOT: &str = "__moliDocumentLocationAccessors";
    let global = scope.get_current_context().global(scope);
    let descriptor = if let Some(cached) = get_private_value(scope, global, ACCESSORS_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        cached
    } else {
        let template = v8::Object::new(scope);
        DocumentLocationAccessorDeclaration::default()
            .initialize(scope, template)
            .map_err(|error| {
                anyhow::anyhow!("failed to initialize Document.location: {error:?}")
            })?;
        let descriptor = template
            .get_own_property_descriptor(scope, v8str(scope, "location").into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .ok_or_else(|| anyhow::anyhow!("Document.location accessor descriptor is missing"))?;
        set_private_value(scope, global, ACCESSORS_SLOT, descriptor.into());
        descriptor
    };
    let getter = descriptor
        .get(scope, v8str(scope, "get").into())
        .ok_or_else(|| anyhow::anyhow!("Document.location getter is missing"))?;
    let setter = descriptor
        .get(scope, v8str(scope, "set").into())
        .ok_or_else(|| anyhow::anyhow!("Document.location setter is missing"))?;
    crate::definitions::define_get_set_property(
        scope,
        document,
        v8str(scope, "location").into(),
        getter,
        setter,
        v8::PropertyAttribute::DONT_DELETE,
        "location",
    )
}

pub(crate) fn sync_document_location_runtime_state_from_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    window: v8::Local<'s, v8::Object>,
) {
    set_private_value(
        scope,
        document,
        DOCUMENT_LOCATION_WINDOW_SLOT,
        window.into(),
    );
    install_public_location_accessor(scope, document);
}

pub(in crate::context_bootstrap) fn document_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let window = crate::util::get_private_object(scope, document, DOCUMENT_LOCATION_WINDOW_SLOT)?;
    window_location_for_holder(scope, window)
}

pub(crate) fn sync_global_location_runtime_state(scope: &mut v8::PinScope<'_, '_>, href: &str) {
    let global = scope.get_current_context().global(scope);
    sync_window_location_runtime_state(scope, global, href);
}

pub(crate) fn refresh_global_location_security_origin(scope: &mut v8::PinScope<'_, '_>) {
    let global = scope.get_current_context().global(scope);
    let Some(location) = crate::util::get_private_object(scope, global, WINDOW_LOCATION_SLOT)
    else {
        return;
    };
    super::origin::refresh_from_current_context(scope, location);
}

pub(crate) fn sync_window_location_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
) {
    if let Some(location) = crate::util::get_private_object(scope, window, WINDOW_LOCATION_SLOT) {
        sync_location_object(scope, location, href);
    } else if let Some(url) = v8_string(scope, href) {
        set_private_value(scope, window, WINDOW_LOCATION_SLOT, url.into());
    }
}

pub(crate) fn window_location_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let owner = super::super::history_runtime::state::history_window_owner(scope, window);
    let slot = get_private_value(scope, owner, WINDOW_LOCATION_SLOT)?;
    if let Ok(href) = v8::Local::<v8::String>::try_from(slot) {
        return Some(href.to_rust_string_lossy(scope));
    }
    let location = v8::Local::<v8::Object>::try_from(slot).ok()?;
    super::slots::location_href_slot(scope, location)
}

pub(crate) fn sync_window_location_history_navigation_runtime_surface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) {
    if get_private_value(scope, window, WINDOW_LOCATION_SLOT).is_some() {
        install_public_window_location_accessor(scope, window);
    }
    if super::super::history_runtime::native::window_history(scope, window).is_some() {
        install_public_window_history_accessor(scope, window);
        install_public_window_navigation_accessor(scope, window);
    }
}

fn install_public_window_location_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    // The [Global] Window template already owns the complete unforgeable
    // getter/setter pair. V8's WindowProxy can report that template property
    // as non-own here even though redefining the non-configurable property on
    // the underlying global would fail.
    if object.strict_equals(scope.get_current_context().global(scope).into()) {
        return;
    }
    let key = v8str(scope, "location");
    if object.has_own_property(scope, key.into()).unwrap_or(false) {
        return;
    }
    let _ = WindowLocationAccessorDeclaration::default().initialize(scope, object);
}

fn install_public_window_history_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    let key = v8str(scope, "history");
    if object.has_own_property(scope, key.into()).unwrap_or(false) {
        return;
    }
    let _ = WindowHistoryAccessorDeclaration::default().initialize(scope, object);
}

fn install_public_window_navigation_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    let key = v8str(scope, "navigation");
    if object.has_own_property(scope, key.into()).unwrap_or(false) {
        return;
    }
    let _ = WindowNavigationAccessorDeclaration::default().initialize(scope, object);
}

fn window_location_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    let Some(value) = window_location_for_holder(scope, receiver) else {
        webidl::throw_type_error(
            scope,
            "Window.location getter called on incompatible receiver.",
        );
        return;
    };
    rv.set(value.into());
}

pub(in crate::context_bootstrap) fn window_location_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    put_forward_location_href(scope, args.this(), args.get(0));
}

fn window_history_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    let Some(value) = super::super::navigation_window::window_history_for_holder(scope, receiver)
    else {
        webidl::throw_type_error(
            scope,
            "Window.history getter called on incompatible receiver.",
        );
        return;
    };
    rv.set(value.into());
}

fn window_navigation_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    let Some(value) =
        super::super::navigation_window::window_navigation_for_holder(scope, receiver)
    else {
        webidl::throw_type_error(
            scope,
            "Window.navigation getter called on incompatible receiver.",
        );
        return;
    };
    rv.set(value.into());
}

pub(in crate::context_bootstrap) fn window_navigation_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    let value = args.get(0);
    let _ = receiver.define_own_property(
        scope,
        v8str(scope, "navigation").into(),
        value,
        v8::PropertyAttribute::NONE,
    );
}

fn install_public_location_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    let key = v8str(scope, "location");
    if object.has_own_property(scope, key.into()).unwrap_or(false) {
        return;
    }
    let _ = install_document_location_accessor(scope, object);
}
