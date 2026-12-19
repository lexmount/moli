use super::style_state::CanvasStyleColor;
use crate::native_bridge::{
    element::{StyleMode, style_property_value},
    node_runtime_and_handle_from_object_or_detached,
};
pub(super) use moli_webapi::canvas_context_values::CANVAS_DRAWING_SLOTS;

pub(super) fn canvas_font_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<moli_css_parse::CanvasFontSource> {
    use crate::native_bridge::element::StyleObservation;

    let canvas = super::backing_store::canvas_owner_from_context(scope, context)?;
    let (runtime, handle) = node_runtime_and_handle_from_object_or_detached(scope, canvas).ok()?;
    let runtime = unsafe { &*runtime };
    let dom = runtime.dom_host();
    let document = dom.owner_document_handle(handle)?;
    let device = crate::style_engine::new_style_device_with_viewport(
        runtime.style_viewport(),
        runtime.style_environment_for_document(document),
        style::context::QuirksMode::NoQuirks,
        None,
    );
    let mut styles = StyleObservation::new(runtime);
    if let Some(root) = dom.document_element_handle_for_document(document)
        && let Some(root_style) = styles.read(root).computed_values()
    {
        device.update_root_font_relative_state(&root_style);
    }
    let inherited = runtime
        .node_is_connected_for_web_api(handle)
        .then(|| styles.read(handle).computed_values())
        .flatten();
    Some(moli_css_parse::CanvasFontSource { device, inherited })
}

pub(super) fn canonical_canvas_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    raw: &str,
) -> Option<CanvasStyleColor> {
    // Resolve currentcolor after DOMString conversion. Author code can change
    // the canvas's document, connection or inherited color during conversion.
    let current = super::backing_store::canvas_owner_from_context(scope, context)
        .and_then(|canvas| node_runtime_and_handle_from_object_or_detached(scope, canvas).ok())
        .and_then(|(runtime, handle)| {
            let runtime = unsafe { &*runtime };
            if !runtime.node_is_connected_for_web_api(handle) {
                return None;
            }
            Some(style_property_value(
                runtime,
                handle,
                StyleMode::Computed,
                "color",
            ))
        });
    let color = moli_css_parse::parse_css_color_for_canvas(raw, current.as_deref())?;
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
