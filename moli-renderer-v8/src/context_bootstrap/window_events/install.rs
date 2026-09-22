use super::accessors::{
    window_event_handler_getter_function, window_event_handler_setter_function,
};
use super::{
    SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES, SECURE_WINDOW_EVENT_HANDLER_PROPERTIES,
    TOUCH_EVENT_HANDLER_PROPERTIES, WINDOW_EVENT_HANDLER_PROPERTIES,
};
use crate::definitions::set_event_handler_accessor_template;
use crate::util::{get_private_value, set_private_value, v8str};

fn secure_window_handler_names() -> impl Iterator<Item = &'static str> {
    SECURE_WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES)
        .copied()
}

fn window_handler_names() -> impl Iterator<Item = &'static str> {
    WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .copied()
        .chain(secure_window_handler_names())
}

#[derive(moli_webapi_declare::WebApiFunctionTemplate)]
#[webapi(interface = crate::web_api_interfaces::Window, receiver = crate::context_bootstrap::is_window_receiver)]
struct WindowEventHandlerDeclaration {
    #[webapi(accessor_property = "handler", data = true,
        getter = window_event_handler_getter_function,
        setter = window_event_handler_setter_function,
        access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    handler: (),
    #[webapi(accessor_property = "lenientHandler", data = true, legacy_lenient_this,
        getter = window_event_handler_getter_function,
        setter = window_event_handler_setter_function,
        access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    lenient_handler: (),
}

fn window_event_handler_callbacks(name: &str) -> (v8::FunctionCallback, v8::FunctionCallback) {
    use moli_webapi_declare::WebApiFunctionTemplateDeclaration;

    let member = if crate::native_bridge::element::legacy_lenient_this_event_handler(name) {
        "lenientHandler"
    } else {
        "handler"
    };
    (
        WindowEventHandlerDeclaration::accessor_getter_callback(member)
            .expect("declared Window handler getter"),
        WindowEventHandlerDeclaration::accessor_setter_callback(member)
            .expect("declared Window handler setter"),
    )
}

pub(crate) fn install_simple_window_event_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) {
    let touch = realm_touch_events_enabled(scope);
    let properties: Vec<_> = window_handler_names()
        .filter(|property| touch || !TOUCH_EVENT_HANDLER_PROPERTIES.contains(property))
        .filter(|property| event_handler_property_is_exposed(scope, window, property))
        .collect();
    for name in properties {
        let (getter_callback, setter_callback) = window_event_handler_callbacks(name);
        let data = v8str(scope, name).into();
        let getter = v8::Function::builder_raw(getter_callback)
            .data(data)
            .build(scope)
            .expect("Window handler getter");
        let setter = v8::Function::builder_raw(setter_callback)
            .data(data)
            .length(1)
            .build(scope)
            .expect("Window handler setter");
        getter.set_name(
            crate::util::v8_string(scope, &format!("get {name}")).expect("Window getter name"),
        );
        setter.set_name(
            crate::util::v8_string(scope, &format!("set {name}")).expect("Window setter name"),
        );
        crate::definitions::define_get_set_property(
            scope,
            window,
            v8str(scope, name).into(),
            getter.into(),
            setter.into(),
            v8::PropertyAttribute::NONE,
            name,
        )
        .expect("Window handler accessor");
    }
}

// The listener registry is discarded when the lightweight Window navigates.
// Clear its handler values too, without invoking author-defined property setters.
pub(crate) fn clear_simple_window_event_handler_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) {
    for property in window_handler_names() {
        set_private_value(scope, window, property, v8::null(scope).into());
    }
}

pub(in crate::context_bootstrap) fn install_window_event_handler_templates<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    global: v8::Local<'s, v8::ObjectTemplate>,
) {
    for name in window_handler_names() {
        let (getter, setter) = window_event_handler_callbacks(name);
        set_event_handler_accessor_template(scope, global, name, getter, setter);
    }
}

// The shared template only captures names. Strip secure-only handlers
// from this realm before any author code can see an insecure Window.
pub(in crate::context_bootstrap) fn remove_secure_window_event_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    for name in secure_window_handler_names() {
        if !window
            .delete(scope, v8str(scope, name).into())
            .unwrap_or(false)
        {
            return Err(anyhow::anyhow!(
                "failed to remove secure Window event handler `{name}`"
            ));
        }
    }
    Ok(())
}

pub(in crate::context_bootstrap) fn finalize_secure_global_event_handler_realm_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    filter_touch_event_handlers(scope, prototype)?;
    let global = scope.get_current_context().global(scope);
    if window_realm_has_secure_context(scope, global) {
        return Ok(());
    }

    // The isolate template is shared by secure and insecure realms. Filter
    // the realm-local prototype before exposing it to author script.
    for name in SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES {
        if !prototype
            .delete(scope, v8str(scope, name).into())
            .unwrap_or(false)
        {
            return Err(anyhow::anyhow!(
                "failed to remove secure GlobalEventHandlers member `{name}`"
            ));
        }
    }
    Ok(())
}

const WINDOW_TOUCH_EVENTS_ENABLED_SLOT: &str = "__moliWindowTouchEventsEnabled";

/// The one rule for the touch surface (handler attributes and
/// `createEvent('TouchEvent')`): exposed iff the realm's navigator reports
/// touch points (`Emulation.setTouchEmulationEnabled` or a touch device
/// profile). Like Chromium it is decided once, when the realm is created;
/// a later override applies to the next document.
pub(in crate::context_bootstrap) fn seed_realm_touch_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    enabled: bool,
) {
    set_private_value(
        scope,
        global,
        WINDOW_TOUCH_EVENTS_ENABLED_SLOT,
        v8::Boolean::new(scope, enabled).into(),
    );
}

pub(crate) fn realm_touch_events_enabled(scope: &mut v8::PinScope<'_, '_>) -> bool {
    let global = scope.get_current_context().global(scope);
    if let Some(value) = get_private_value(scope, global, WINDOW_TOUCH_EVENTS_ENABLED_SLOT) {
        return value.is_true();
    }
    let enabled = crate::util::context_host_ptr_from_global_bridge(scope)
        // SAFETY: the live realm owns its bridge for the duration of this call.
        .is_some_and(|host| unsafe { &*host }.navigator_overrides().max_touch_points > 0);
    set_private_value(
        scope,
        global,
        WINDOW_TOUCH_EVENTS_ENABLED_SLOT,
        v8::Boolean::new(scope, enabled).into(),
    );
    enabled
}

/// Removes the touch handler accessors from a realm-local object (the Window
/// or a GlobalEventHandlers prototype) when the realm has no touch input.
/// Content attributes such as `ontouchstart="..."` keep working, as in Chromium.
pub(in crate::context_bootstrap) fn filter_touch_event_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    if realm_touch_events_enabled(scope) {
        return Ok(());
    }
    for name in TOUCH_EVENT_HANDLER_PROPERTIES {
        if !target
            .delete(scope, v8str(scope, name).into())
            .unwrap_or(false)
        {
            return Err(anyhow::anyhow!(
                "failed to remove touch GlobalEventHandlers member `{name}`"
            ));
        }
    }
    Ok(())
}

pub(crate) fn event_handler_property_is_exposed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    property_name: &str,
) -> bool {
    if !SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES.contains(&property_name)
        && !SECURE_WINDOW_EVENT_HANDLER_PROPERTIES.contains(&property_name)
    {
        return true;
    }
    let Some(context) = target.get_creation_context(scope) else {
        return false;
    };
    let global = context.global(scope);
    window_realm_has_secure_context(scope, global)
}

fn window_realm_has_secure_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(
        scope,
        global,
        super::super::runtime_state::WINDOW_SECURE_CONTEXT_AVAILABLE_SLOT,
    )
    .is_some_and(|value| value.boolean_value(scope))
}
