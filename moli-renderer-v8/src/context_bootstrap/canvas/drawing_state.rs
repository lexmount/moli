//! V8-traced snapshots of native drawing attributes, excluding paths and pixels.

use super::{
    backing_store::canvas_owner_from_context, helpers::CANVAS_DRAWING_SLOTS,
    state::canvas_path_state,
};
use crate::{
    util::{get_private_object, get_private_value, new_null_prototype_object, set_private_value},
    web_api_interfaces,
};
use moli_layout::LayoutTransform2D;
use moli_webapi_declare::{WebApiFunctionTemplate, web_api_object_target};

const SAVED_LAYER_SLOT: &str = "__moliCanvasSavedLayer";
const SAVED_STATE_SLOT: &str = "__moliCanvasSavedDrawingState";
const SAVED_TRANSFORM_SLOT: &str = "__moliCanvasSavedTransform";

macro_rules! canvas_drawing_state_declaration {
    ($name:ident, $interface:path) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = $interface, enumerable)]
        struct $name {
            #[webapi(method, length = 0, callback = save_callback)]
            save: (),
            #[webapi(method = "beginLayer", length = 0, callback = super::layers::begin_layer)]
            begin_layer: (),
            #[webapi(method = "endLayer", length = 0, callback = super::layers::end_layer)]
            end_layer: (),
            #[webapi(method, length = 0, callback = restore_callback)]
            restore: (),
            #[webapi(method, length = 0, callback = reset_callback)]
            reset: (),
        }
    };
}

canvas_drawing_state_declaration!(
    CanvasDrawingStateDeclaration,
    web_api_interfaces::CanvasRenderingContext2D
);
canvas_drawing_state_declaration!(
    OffscreenCanvasDrawingStateDeclaration,
    web_api_interfaces::OffscreenCanvasRenderingContext2D
);

pub(crate) fn install_canvas_drawing_state_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface: &str,
) {
    match interface {
        "CanvasRenderingContext2D" => {
            CanvasDrawingStateDeclaration::initialize_prototype_template(scope, prototype);
        }
        "OffscreenCanvasRenderingContext2D" => {
            OffscreenCanvasDrawingStateDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => unreachable!("only 2D contexts have drawing state bindings"),
    }
}

pub(super) fn clear_canvas_drawing_stack<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    set_private_value(scope, context, SAVED_STATE_SLOT, v8::null(scope).into());
}

fn copy_drawing_slots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    destination: v8::Local<'s, v8::Object>,
) {
    // The immutable region (including its cached raster mask) is shared by
    // saved states. The current path itself is never saved or restored.
    let clipping = super::state::canvas_clipping_state(scope, source)
        .borrow()
        .clone();
    *super::state::canvas_clipping_state(scope, destination).borrow_mut() = clipping;
    let filter = super::state::canvas_filter(scope, source);
    super::state::set_canvas_filter(scope, destination, filter);
    for slot in CANVAS_DRAWING_SLOTS {
        let value = get_private_value(scope, source, slot)
            .expect("native drawing attributes are initialized together");
        // The private dash array is immutable: setLineDash replaces it and
        // getLineDash returns a copy. Retaining it cannot alias author data.
        set_private_value(scope, destination, slot, value);
    }
}

fn save_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated 2D context receiver");
    save_state(scope, context, false);
}

pub(super) fn save_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    layer: bool,
) {
    let saved = new_null_prototype_object(scope);
    if layer {
        let marker = v8::Boolean::new(scope, true);
        set_private_value(scope, saved, SAVED_LAYER_SLOT, marker.into());
    }
    copy_drawing_slots(scope, context, saved);
    let transform = canvas_path_state(scope, context).borrow().transform();
    let values = transform
        .coefficients
        .map(|value| v8::Number::new(scope, value).into());
    let transform = v8::Array::new_with_elements(scope, &values);
    set_private_value(scope, saved, SAVED_TRANSFORM_SLOT, transform.into());
    let previous = get_private_value(scope, context, SAVED_STATE_SLOT)
        .unwrap_or_else(|| v8::null(scope).into());
    set_private_value(scope, saved, SAVED_STATE_SLOT, previous);
    // Publish only after the snapshot is complete. V8 traces the linked stack;
    // no Rust Global handle can keep an otherwise unreachable context alive.
    set_private_value(scope, context, SAVED_STATE_SLOT, saved.into());
}

fn restore_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated 2D context receiver");
    restore_state(scope, context, false);
}

pub(super) fn restore_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    layer: bool,
) -> bool {
    let saved = get_private_object(scope, context, SAVED_STATE_SLOT);
    let is_layer = saved
        .and_then(|object| get_private_value(scope, object, SAVED_LAYER_SLOT))
        .is_some_and(|marker| marker.is_true());
    if layer != is_layer {
        crate::webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            "The operation must match the most recent save() or beginLayer().",
        );
        return false;
    }
    let Some(saved) = saved else {
        // restore() on an empty stack is a no-op.
        return false;
    };
    let transform = get_private_value(scope, saved, SAVED_TRANSFORM_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .expect("saved drawing state contains its transform");
    let coefficients = std::array::from_fn(|index| {
        transform
            .get_index(scope, index as u32)
            .and_then(|value| value.number_value(scope))
            .expect("saved transform contains six own numeric values")
    });
    copy_drawing_slots(scope, saved, context);
    canvas_path_state(scope, context)
        .borrow_mut()
        .restore_transform(LayoutTransform2D::new(coefficients));
    let previous = get_private_value(scope, saved, SAVED_STATE_SLOT)
        .expect("saved drawing state contains its predecessor");
    set_private_value(scope, context, SAVED_STATE_SLOT, previous);
    true
}

fn reset_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated 2D context receiver");
    if let Some(canvas) = canvas_owner_from_context(scope, context) {
        super::backing_store::clear_canvas_context_bitmap(scope, canvas);
    } else {
        // Existing native construction can precede attachment to a canvas.
        // Such a context still owns drawing state, but has no bitmap to clear.
        super::context2d::reset_canvas_context_state(scope, context);
    }
}
