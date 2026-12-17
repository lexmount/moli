use crate::document_runtime::DomHandle;
use crate::webidl;

use super::super::super::{PageScriptHost, node::node_runtime_and_handle_from_object_or_detached};
use super::super::{
    geometry::read_element_metrics, parse_non_negative_dimension, set_reflected_attribute,
};

pub(in crate::native_bridge) fn image_width_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_uint32(image_dimension(scope, args.this(), "width"));
}

pub(in crate::native_bridge) fn image_width_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_image_unsigned_long_attribute_on_object(scope, args.this(), "width", args.get(0), "width");
    rv.set_undefined();
}

pub(in crate::native_bridge) fn image_height_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_uint32(image_dimension(scope, args.this(), "height"));
}

pub(in crate::native_bridge) fn image_height_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_image_unsigned_long_attribute_on_object(
        scope,
        args.this(),
        "height",
        args.get(0),
        "height",
    );
    rv.set_undefined();
}

fn image_dimension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> u32 {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return 0;
    };
    let runtime = unsafe { &*runtime_ptr };
    let width = attribute == "width";
    if runtime.layout_policy().uses_real_layout()
        && let Ok(Some(metrics)) = read_element_metrics(runtime, handle)
    {
        let size = metrics.content_size;
        return (if width { size.width } else { size.height }).round() as u32;
    }
    runtime
        .dom_host()
        .get_attribute(handle, attribute)
        .map(|value| parse_non_negative_dimension(Some(value)))
        .filter(|value| *value > 0)
        .or_else(|| {
            image_intrinsic_dimensions(runtime, handle).map(|(natural_width, natural_height)| {
                if width { natural_width } else { natural_height }
            })
        })
        .or_else(|| mock_broken_image_icon_size(runtime, handle))
        .unwrap_or(0)
}

/// Mock layout can report the icon's side length without measuring fallback
/// text. Like real layout, an unsized srcset-only image has no icon box.
fn mock_broken_image_icon_size(runtime: &PageScriptHost, handle: DomHandle) -> Option<u32> {
    let dom = runtime.dom_host();
    let image = dom.element(handle)?;
    (!runtime.layout_policy().uses_real_layout()
        && image.image_load_dispatched()
        && image.attribute("src").is_some_and(|src| !src.is_empty())
        && image.attribute("alt").is_none()
        && dom.is_connected(handle)
        && runtime.image_resource_failed(handle))
    .then_some(16)
}

fn set_image_unsigned_long_attribute_on_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    attribute: &str,
    value: v8::Local<'s, v8::Value>,
    member: &'static str,
) {
    let value = match webidl::convert::<webidl::UnsignedLong>(
        scope,
        value,
        webidl::Context::member("HTMLImageElement", member),
    ) {
        Ok(value) if value.0 <= i32::MAX as u32 => value.0,
        Ok(_) => 0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, attribute, &value.to_string());
}

pub(crate) fn image_intrinsic_dimensions(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<(u32, u32)> {
    runtime.image_resource_intrinsic_dimensions(handle)
}

pub(in crate::native_bridge) fn image_natural_width_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_uint32(image_natural_width_value(scope, args.this()));
}

pub(in crate::native_bridge) fn image_natural_height_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_uint32(image_natural_height_value(scope, args.this()));
}

fn image_natural_width_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> u32 {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return 0;
    };
    image_intrinsic_dimensions(unsafe { &*runtime_ptr }, handle)
        .map(|(width, _)| width)
        .unwrap_or(0)
}

fn image_natural_height_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> u32 {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return 0;
    };
    image_intrinsic_dimensions(unsafe { &*runtime_ptr }, handle)
        .map(|(_, height)| height)
        .unwrap_or(0)
}
