use super::super::media_queries::initialize_simple_event_target;
use super::super::*;
use crate::util::{callback_data_index_value, callback_data_item, get_private_value};
use crate::web_api_interfaces;
use moli_webapi::window_values::{
    VISUAL_VIEWPORT_HEIGHT_SLOT, VISUAL_VIEWPORT_OFFSET_LEFT_SLOT, VISUAL_VIEWPORT_OFFSET_TOP_SLOT,
    VISUAL_VIEWPORT_PAGE_LEFT_SLOT, VISUAL_VIEWPORT_PAGE_TOP_SLOT, VISUAL_VIEWPORT_SCALE_SLOT,
    VISUAL_VIEWPORT_WIDTH_SLOT, new_visual_viewport,
};
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(Default, WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::VisualViewport)]
struct VisualViewportPrototypeDeclaration {
    #[webapi(
        accessor_property = "onresize",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onresize"),
        setter_data = v8str(scope, "onresize"),
        enumerable
    )]
    onresize: (),
    #[webapi(
        accessor_property = "onscroll",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onscroll"),
        setter_data = v8str(scope, "onscroll"),
        enumerable
    )]
    onscroll: (),
    #[webapi(
        accessor_property = "onscrollend",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onscrollend"),
        setter_data = v8str(scope, "onscrollend"),
        enumerable
    )]
    onscrollend: (),

    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 0), enumerable)]
    offset_left: (),
    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 1), enumerable)]
    offset_top: (),
    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 2), enumerable)]
    page_left: (),
    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 3), enumerable)]
    page_top: (),
    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 4), enumerable)]
    width: (),
    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 5), enumerable)]
    height: (),
    #[webapi(accessor_property, getter = visual_viewport_attribute_getter_callback, data = callback_data_index_value(scope, 6), enumerable)]
    scale: (),
}

pub(in crate::context_bootstrap) fn install_visual_viewport_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "VisualViewport" {
        VisualViewportPrototypeDeclaration::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
    }
}

pub(in crate::context_bootstrap) fn build_window_visual_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let width = super::super::window_accessors::window_inner_surface_width(scope, window);
    let height = super::super::window_accessors::window_inner_surface_height(scope, window);
    let viewport = new_visual_viewport(scope, width, height)?;
    initialize_simple_event_target(scope, viewport);
    Ok(viewport)
}

pub(crate) fn dispatch_window_visual_viewport_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> bool {
    let Some(viewport) = get_private_value(scope, window, WINDOW_VISUAL_VIEWPORT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Ok(event) =
        crate::host::create_host_event(scope, name, viewport.into(), viewport.into(), false, false)
    else {
        return false;
    };
    dispatch_simple_event_target_event(scope, viewport, name, event)
}

fn visual_viewport_attribute_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        VISUAL_VIEWPORT_ATTRIBUTE_SLOTS,
        "VisualViewport attribute slots",
    ) else {
        rv.set_undefined();
        return;
    };
    use super::super::window_accessors;
    use crate::native_bridge::OwnerDispatchScope;

    // A borrowed getter belongs to its receiver's Window, even when the
    // function was obtained from another realm's VisualViewport prototype.
    let context = args
        .this()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let window = context.global(scope);
    let Some(host_ptr) = window_accessors::window_host_ptr(scope, window) else {
        rv.set_double(0.);
        return;
    };
    let host = unsafe { &*host_ptr };
    let Some(owner) = window_accessors::window_current_dispatch_scope(scope, window, host) else {
        rv.set_double(0.);
        return;
    };
    let top = owner == OwnerDispatchScope::Top;
    let mobile = host
        .viewport_surface()
        .filter(|_| top)
        .and_then(|surface| surface.mobile_viewport());
    #[cfg(feature = "molio")]
    let (scale, offset) = if top && mobile.is_none() {
        let zoom = host.pinch_zoom();
        (zoom.scale, zoom.offset)
    } else {
        (1., (0., 0.))
    };
    #[cfg(not(feature = "molio"))]
    let (scale, offset) = (1., (0., 0.));
    let scroll = |scope: &mut v8::PinScope<'s, '_>, slot| {
        get_private_value(scope, window, slot)
            .and_then(|value| value.number_value(scope))
            .unwrap_or(0.)
    };
    let value = match slot {
        VISUAL_VIEWPORT_OFFSET_LEFT_SLOT => offset.0,
        VISUAL_VIEWPORT_OFFSET_TOP_SLOT => offset.1,
        VISUAL_VIEWPORT_PAGE_LEFT_SLOT => scroll(scope, WINDOW_SCROLL_X_SLOT) + offset.0,
        VISUAL_VIEWPORT_PAGE_TOP_SLOT => scroll(scope, WINDOW_SCROLL_Y_SLOT) + offset.1,
        VISUAL_VIEWPORT_SCALE_SLOT => mobile.map_or(scale, |view| view.scale),
        _ => {
            if !window_accessors::prepare_window_viewport_read(scope, window) {
                return;
            }
            if slot == VISUAL_VIEWPORT_WIDTH_SLOT {
                mobile.map_or_else(
                    || window_accessors::window_inner_surface_width(scope, window) / scale,
                    |view| view.width,
                )
            } else {
                mobile.map_or_else(
                    || window_accessors::window_inner_surface_height(scope, window) / scale,
                    |view| view.height,
                )
            }
        }
    };
    rv.set_double(value);
}

const VISUAL_VIEWPORT_ATTRIBUTE_SLOTS: &[&str] = &[
    VISUAL_VIEWPORT_OFFSET_LEFT_SLOT,
    VISUAL_VIEWPORT_OFFSET_TOP_SLOT,
    VISUAL_VIEWPORT_PAGE_LEFT_SLOT,
    VISUAL_VIEWPORT_PAGE_TOP_SLOT,
    VISUAL_VIEWPORT_WIDTH_SLOT,
    VISUAL_VIEWPORT_HEIGHT_SLOT,
    VISUAL_VIEWPORT_SCALE_SLOT,
];
