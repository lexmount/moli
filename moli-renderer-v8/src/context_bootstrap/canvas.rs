pub(crate) use moli_webapi::canvas_context_values::CanvasContextKind;

use super::super::blob::build_blob_object;
use super::super::native_bridge::element;
use super::super::util::{throw_type_error, v8_string};
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

pub(crate) use moli_webapi::canvas_context_values::{
    CANVAS_CONTEXT_FONT_SLOT, CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT,
    CANVAS_CONTEXT_GLOBAL_COMPOSITE_OPERATION_SLOT, CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT,
    CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT, CANVAS_CONTEXT_LINE_CAP_SLOT,
    CANVAS_CONTEXT_LINE_DASH_OFFSET_SLOT, CANVAS_CONTEXT_LINE_JOIN_SLOT,
    CANVAS_CONTEXT_LINE_WIDTH_SLOT, CANVAS_CONTEXT_MITER_LIMIT_SLOT, DEFAULT_GLOBAL_ALPHA,
    DEFAULT_GLOBAL_COMPOSITE_OPERATION, DEFAULT_LINE_CAP, DEFAULT_LINE_DASH_OFFSET,
    DEFAULT_LINE_JOIN, DEFAULT_LINE_WIDTH, DEFAULT_MITER_LIMIT, OFFSCREEN_CANVAS_HEIGHT_SLOT,
    OFFSCREEN_CANVAS_WIDTH_SLOT, build_canvas_rendering_context_2d_object,
    build_offscreen_canvas_object, offscreen_canvas_constructor_callback,
};

/// Composite operations accepted by the 2D context. Unrecognized or
/// differently capitalized keywords leave the current value unchanged.
pub(crate) const VALID_GLOBAL_COMPOSITE_OPERATIONS: &[&str] = &[
    "clear",
    "source-over",
    "source-in",
    "source-out",
    "source-atop",
    "destination-over",
    "destination-in",
    "destination-out",
    "destination-atop",
    "lighter",
    "copy",
    "xor",
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "color-dodge",
    "color-burn",
    "hard-light",
    "soft-light",
    "difference",
    "exclusion",
    "hue",
    "saturation",
    "color",
    "luminosity",
    "plus-darker",
    "plus-lighter",
];

pub(crate) fn canvas_composite_operation_canonical(value: &str) -> Option<&'static str> {
    VALID_GLOBAL_COMPOSITE_OPERATIONS
        .iter()
        .copied()
        .find(|candidate| *candidate == value)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLCanvasElement)]
struct HtmlCanvasElementPrototypeAccessorsDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        getter = element::html_canvas_width_getter_callback,
        setter = element::html_canvas_width_setter_callback
    )]
    width: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = element::html_canvas_height_getter_callback,
        setter = element::html_canvas_height_setter_callback
    )]
    height: (),
}

mod backing_store;
pub(crate) use backing_store::CanvasPixels;
#[cfg(test)]
pub(crate) use backing_store::taint_canvas_for_capture_test;
pub(super) use backing_store::{canvas_like_dimensions, canvas_like_origin_clean};
mod color;
mod context2d;
mod helpers;
mod image_bitmap;
mod offscreen;
mod path;
mod path2d;
mod pattern;
mod round_rect;
mod state;
pub(super) use state::{
    font_kerning_getter, font_kerning_setter, font_stretch_getter, font_stretch_setter,
    font_variant_caps_getter, font_variant_caps_setter, text_rendering_getter,
    text_rendering_setter,
};
mod transform;
use moli_webapi::webgl;
pub(crate) use round_rect::round_rect_callback;

pub(crate) use transform::install_canvas_transform_bindings;

pub(crate) use backing_store::{
    attach_canvas_like_context_object, canvas_context_owner_getter, canvas_like_to_blob,
    canvas_like_to_data_url, reset_html_canvas_backing_store_for_dimension_assignment,
};
pub(crate) use context2d::canvas_context_clip_callback;
pub(crate) use context2d::{
    canvas_context_begin_path_callback, canvas_context_create_conic_gradient_callback,
    canvas_context_create_image_data_callback, canvas_context_create_linear_gradient_callback,
    canvas_context_create_radial_gradient_callback, canvas_context_draw_image_callback,
    canvas_context_fill_callback, canvas_context_fill_style_getter_callback,
    canvas_context_fill_style_setter_callback, canvas_context_fill_text_callback,
    canvas_context_font_getter_callback, canvas_context_font_setter_callback,
    canvas_context_get_image_data_callback, canvas_context_get_line_dash_callback,
    canvas_context_global_alpha_getter_callback, canvas_context_global_alpha_setter_callback,
    canvas_context_global_composite_operation_getter_callback,
    canvas_context_global_composite_operation_setter_callback,
    canvas_context_image_smoothing_enabled_getter_callback,
    canvas_context_image_smoothing_enabled_setter_callback,
    canvas_context_image_smoothing_quality_getter_callback,
    canvas_context_image_smoothing_quality_setter_callback,
    canvas_context_is_point_in_path_callback, canvas_context_line_cap_getter_callback,
    canvas_context_line_cap_setter_callback, canvas_context_line_dash_offset_getter_callback,
    canvas_context_line_dash_offset_setter_callback, canvas_context_line_join_getter_callback,
    canvas_context_line_join_setter_callback, canvas_context_line_width_getter_callback,
    canvas_context_line_width_setter_callback, canvas_context_measure_text_callback,
    canvas_context_miter_limit_getter_callback, canvas_context_miter_limit_setter_callback,
    canvas_context_put_image_data_callback, canvas_context_reset_callback,
    canvas_context_reset_transform_callback, canvas_context_restore_callback,
    canvas_context_rotate_callback, canvas_context_save_callback, canvas_context_scale_callback,
    canvas_context_set_line_dash_callback, canvas_context_set_transform_callback,
    canvas_context_stroke_callback, canvas_context_stroke_rect_callback,
    canvas_context_stroke_style_getter_callback, canvas_context_stroke_style_setter_callback,
    canvas_context_stroke_text_callback, canvas_context_text_baseline_getter_callback,
    canvas_context_text_baseline_setter_callback, canvas_context_transform_callback,
    canvas_context_translate_callback, canvas_path_arc_callback, canvas_path_arc_to_callback,
    canvas_path_bezier_curve_to_callback, canvas_path_close_path_callback,
    canvas_path_ellipse_callback, canvas_path_line_to_callback, canvas_path_move_to_callback,
    canvas_path_quadratic_curve_to_callback, canvas_path_rect_callback,
    install_canvas_rect_bindings, is_canvas_context_receiver,
};
pub(crate) use image_bitmap::window_create_image_bitmap_callback;
pub(crate) use offscreen::{
    offscreen_canvas_convert_to_blob_callback, offscreen_canvas_get_context_callback,
    offscreen_canvas_transfer_to_image_bitmap_callback,
};
pub(crate) use path2d::path_2d_constructor_callback;
pub(crate) use pattern::canvas_context_create_pattern_callback;
pub(crate) use webgl::{build_webgl_context_object, build_webgl2_context_object};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WebGLRenderingContext, enumerable)]
struct WebGlCanvasDeclaration {
    #[webapi(accessor_property, getter = canvas_context_owner_getter)]
    canvas: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::WebGL2RenderingContext, enumerable)]
struct WebGl2CanvasDeclaration {
    #[webapi(accessor_property, getter = canvas_context_owner_getter)]
    canvas: (),
}

pub(super) fn install_canvas_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    webgl::install_template_bindings(scope, template, interface_name);
    match interface_name {
        "CanvasPattern" => pattern::install(scope, template),
        "WebGLRenderingContext" => {
            let prototype = template.prototype_template(scope);
            WebGlCanvasDeclaration::initialize_prototype_template(scope, prototype);
        }
        "WebGL2RenderingContext" => {
            let prototype = template.prototype_template(scope);
            WebGl2CanvasDeclaration::initialize_prototype_template(scope, prototype);
        }
        "CanvasGradient" => moli_webapi::canvas_gradient::install(scope, template),
        "HTMLCanvasElement" => {
            let prototype = template.prototype_template(scope);
            HtmlCanvasElementPrototypeAccessorsDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "OffscreenCanvas" => {
            offscreen::install_offscreen_canvas_template_bindings(scope, template);
        }
        "Path2D" => {
            path2d::install_path_2d_template_bindings(scope, template);
        }
        "ImageBitmap" => {
            image_bitmap::install_image_bitmap_template_bindings(scope, template);
        }
        "TextMetrics" => {
            moli_webapi::text_metrics::install_text_metrics_template_bindings(scope, template);
        }
        _ => {}
    }
}

mod image_source;
pub(in crate::context_bootstrap) use image_source::image_source_pixels;

pub(super) fn lang_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    use moli_webapi::canvas_context_values::CANVAS_CONTEXT_LANG_SLOT;
    if let Some(value) =
        crate::util::get_private_value(scope, args.this(), CANVAS_CONTEXT_LANG_SLOT)
    {
        rv.set(value);
    }
}

pub(super) fn lang_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    use moli_webapi::canvas_context_values::CANVAS_CONTEXT_LANG_SLOT;
    // Keep the DOMString in V8. A conversion through Rust str would replace unpaired surrogates.
    if let Some(value) = args.get(0).to_string(scope) {
        crate::util::set_private_value(scope, args.this(), CANVAS_CONTEXT_LANG_SLOT, value.into());
    }
}
