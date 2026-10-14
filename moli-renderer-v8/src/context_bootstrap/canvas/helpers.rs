use super::style_state::CanvasStyleColor;
use crate::native_bridge::{
    element::StyleObservation,
    node_runtime_and_handle_from_object_or_detached,
};
pub(super) use moli_webapi::canvas_context_values::CANVAS_DRAWING_SLOTS;

pub(super) fn canonical_canvas_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    raw: &str,
) -> Option<CanvasStyleColor> {
    // Resolve currentcolor after DOMString conversion. Author code can change
    // the canvas's document, connection or inherited color during conversion.
    let color = moli_css_parse::parse_canvas_color(raw, || {
        let canvas = super::backing_store::canvas_owner_from_context(scope, context)?;
        let (runtime, handle) = node_runtime_and_handle_from_object_or_detached(scope, canvas).ok()?;
        let runtime = unsafe { &*runtime };
        if !runtime.node_is_connected_for_web_api(handle) {
            return None;
        }
        let style = StyleObservation::new(runtime).read(handle).computed_values()?;
        Some(style.clone_color())
    })?;
    let color_space = super::settings::Canvas2dSettings::for_context(scope, context).color_space;
    let converted = color.absolute.to_color_space(color_space.stylo());
    Some(CanvasStyleColor::new(
        color.serialize(),
        [
            converted.components.0,
            converted.components.1,
            converted.components.2,
            converted.alpha,
        ],
    ))
}

pub(super) use moli_webapi::canvas_context_values::init_canvas_like_context_object;
