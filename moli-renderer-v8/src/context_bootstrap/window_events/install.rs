use super::accessors::{
    window_event_handler_getter_function, window_event_handler_setter_function,
};
use super::{
    SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES, SECURE_WINDOW_EVENT_HANDLER_PROPERTIES,
    TOUCH_EVENT_HANDLER_PROPERTIES, WINDOW_EVENT_HANDLER_PROPERTIES,
};
use crate::definitions::define_function_accessor_property;
use crate::util::{get_private_value, set_private_value, v8str};

#[derive(moli_webapi_declare::WebApiFunctionTemplate)]
#[webapi(interface = crate::web_api_interfaces::Window)]
struct SimpleWindowEventHandlerDeclaration {
    #[webapi(accessor_property = "handler", data = true,
        getter = crate::context_bootstrap::simple_event_target_handler_getter_callback,
        setter = crate::context_bootstrap::simple_event_target_handler_setter_callback,
        access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    handler: (),
}

pub(crate) fn install_simple_window_event_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) {
    let touch = realm_touch_events_enabled(scope);
    let properties: Vec<_> = WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(SECURE_WINDOW_EVENT_HANDLER_PROPERTIES)
        .chain(SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES)
        .copied()
        .filter(|property| touch || !TOUCH_EVENT_HANDLER_PROPERTIES.contains(property))
        .filter(|property| event_handler_property_is_exposed(scope, window, property))
        .collect();
    use moli_webapi_declare::WebApiFunctionTemplateDeclaration;
    let getter_callback = SimpleWindowEventHandlerDeclaration::accessor_getter_callback("handler")
        .expect("declared Window handler getter");
    let setter_callback = SimpleWindowEventHandlerDeclaration::accessor_setter_callback("handler")
        .expect("declared Window handler setter");
    for name in properties {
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
    for property in WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(SECURE_WINDOW_EVENT_HANDLER_PROPERTIES)
        .chain(SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES)
    {
        set_private_value(scope, window, property, v8::null(scope).into());
    }
}

#[derive(Default, WebApiObject)]
#[webapi(fragment, prototype = "Window", receiver = crate::context_bootstrap::is_window_receiver)]
struct WindowGlobalEventHandlerAccessorsDeclaration {
    #[webapi(
        accessor_property,
        getter = window_onmessageerror_getter_function,
        setter = window_onmessageerror_setter_function,
        enumerable
    )]
    onmessageerror: (),

    #[webapi(
        accessor_property,
        getter = window_onerror_getter_function,
        setter = window_onerror_setter_function,
        enumerable
    )]
    onerror: (),

    #[webapi(
        accessor_property,
        getter = window_onunhandledrejection_getter_function,
        setter = window_onunhandledrejection_setter_function,
        enumerable
    )]
    onunhandledrejection: (),

    #[webapi(
        accessor_property,
        getter = window_onrejectionhandled_getter_function,
        setter = window_onrejectionhandled_setter_function,
        enumerable
    )]
    onrejectionhandled: (),
}

pub(in crate::context_bootstrap) fn install_window_global_accessors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) {
    let touch = realm_touch_events_enabled(scope);
    for name in WINDOW_EVENT_HANDLER_PROPERTIES {
        if !touch && TOUCH_EVENT_HANDLER_PROPERTIES.contains(name) {
            continue;
        }
        let data = v8str(scope, name).into();
        define_function_accessor_property(
            scope,
            global,
            name,
            window_event_handler_getter_function,
            Some(data),
            window_event_handler_setter_function,
            Some(data),
            v8::PropertyAttribute::NONE,
        )
        .expect("Window event handler accessor should initialize");
    }
}

pub(crate) fn install_secure_window_event_handler_accessors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    secure_context_available: bool,
) {
    for name in SECURE_WINDOW_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(SECURE_GLOBAL_EVENT_HANDLER_PROPERTIES)
    {
        if secure_context_available {
            let data = v8str(scope, name).into();
            define_function_accessor_property(
                scope,
                window,
                name,
                window_event_handler_getter_function,
                Some(data),
                window_event_handler_setter_function,
                Some(data),
                v8::PropertyAttribute::NONE,
            )
            .expect("secure Window event handler accessor should initialize");
        } else {
            let _ = window.delete(scope, v8str(scope, name).into());
        }
    }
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
