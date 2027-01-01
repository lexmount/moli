//! Picture-in-Picture interface members. Opening a native window still requires
//! a presentation backend; these bindings do not manufacture a successful request.

use crate::event_target;
use crate::interfaces as web_api_interfaces;
use moli_v8_util::{get_private_value, v8str};
use moli_webapi_declare::WebApiFunctionTemplate;

const WIDTH: &str = "__moliPictureInPictureWindowWidth";
const HEIGHT: &str = "__moliPictureInPictureWindowHeight";
const ON_RESIZE: &str = "__moliPictureInPictureWindowOnresize";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PictureInPictureWindow, enumerable, signature)]
struct PictureInPictureWindowPrototype {
    #[webapi(accessor_property, resolved_getter = dimension_getter, data = v8str(scope, WIDTH))]
    width: (),
    #[webapi(accessor_property, resolved_getter = dimension_getter, data = v8str(scope, HEIGHT))]
    height: (),
    #[webapi(accessor_property, resolved_getter = resize_handler_getter, resolved_setter = resize_handler_setter)]
    onresize: (),
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    if name == "PictureInPictureWindow" {
        PictureInPictureWindowPrototype::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
    }
}

fn dimension_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = instance.target();
    let slot = args.data().to_rust_string_lossy(scope);
    // Closed windows have zero dimensions. No presentation backend currently
    // produces an opened PictureInPictureWindow.
    rv.set(
        get_private_value(scope, window, &slot)
            .unwrap_or_else(|| v8::Integer::new(scope, 0).into()),
    );
}

fn resize_handler_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = instance.target();
    rv.set(get_private_value(scope, window, ON_RESIZE).unwrap_or_else(|| v8::null(scope).into()));
}

fn resize_handler_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = instance.target();
    event_target::simple_object_event_set_handler(scope, window, "resize", ON_RESIZE, args.get(0));
}
