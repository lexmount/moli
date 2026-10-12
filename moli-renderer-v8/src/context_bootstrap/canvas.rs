pub(crate) use moli_webapi::canvas_context_values::CanvasContextKind;

use super::super::native_bridge::element;
use super::super::util::{throw_type_error, v8_string};
use crate::web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance};

pub(crate) use moli_webapi::canvas_context_values::{
    CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT, CANVAS_CONTEXT_GLOBAL_COMPOSITE_OPERATION_SLOT,
    CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT, CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT,
    CANVAS_CONTEXT_LINE_CAP_SLOT, CANVAS_CONTEXT_LINE_DASH_OFFSET_SLOT,
    CANVAS_CONTEXT_LINE_DASH_SLOT, CANVAS_CONTEXT_LINE_JOIN_SLOT, CANVAS_CONTEXT_LINE_WIDTH_SLOT,
    CANVAS_CONTEXT_MITER_LIMIT_SLOT, CANVAS_CONTEXT_SHADOW_BLUR_SLOT,
    CANVAS_CONTEXT_SHADOW_COLOR_SLOT, CANVAS_CONTEXT_SHADOW_OFFSET_X_SLOT,
    CANVAS_CONTEXT_SHADOW_OFFSET_Y_SLOT, CANVAS_CONTEXT_TEXT_ALIGN_SLOT,
    CANVAS_CONTEXT_TEXT_BASELINE_SLOT, DEFAULT_GLOBAL_ALPHA, DEFAULT_GLOBAL_COMPOSITE_OPERATION,
    DEFAULT_LINE_CAP, DEFAULT_LINE_DASH_OFFSET, DEFAULT_LINE_JOIN, DEFAULT_LINE_WIDTH,
    DEFAULT_MITER_LIMIT, OFFSCREEN_CANVAS_HEIGHT_SLOT, OFFSCREEN_CANVAS_WIDTH_SLOT,
    build_canvas_rendering_context_2d_object, build_offscreen_canvas_object,
    offscreen_canvas_constructor_callback,
};

/// Composite operations accepted by the 2D context. Unrecognized or
/// differently capitalized keywords leave the current value unchanged.
pub(crate) fn canvas_composite_operation_canonical(value: &str) -> Option<&'static str> {
    moli_canvas::CompositeOperation::parse(value).map(moli_canvas::CompositeOperation::as_str)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLCanvasElement, signature)]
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
#[cfg(feature = "webgpu")]
pub(crate) use backing_store::canvas_like_has_context;
#[cfg(test)]
pub(crate) use backing_store::taint_canvas_for_capture_test;
pub(super) use backing_store::{canvas_like_dimensions, canvas_like_origin_clean};
#[cfg(feature = "webgpu")]
pub(crate) use backing_store::{canvas_like_pixels_copy, html_canvas_identity};
mod color;
mod style_state;
pub(crate) use style_state::install_canvas_style_state_bindings;
mod bitmap_renderer;
pub(crate) use bitmap_renderer::build_bitmap_renderer_context;
mod blob_serialization;
pub(crate) use blob_serialization::{
    CanvasBlobCompletion, CanvasBlobEncodeJob, CanvasBlobFile, CanvasBlobPromise, CanvasBlobTask,
    CanvasBlobTaskEffect, canvas_to_blob_callback,
};
mod context2d;
mod drawing_state;
mod helpers;
mod image_bitmap;
mod offscreen;
mod path;
mod path2d;
mod pattern;
mod state;
pub(super) use state::{
    font_stretch_getter, font_stretch_setter, font_variant_caps_getter, font_variant_caps_setter,
};
mod transform;
#[cfg(feature = "webgl")]
pub(crate) mod webgl;
#[cfg(not(feature = "webgl"))]
use moli_webapi::webgl;

pub(crate) use path2d::{install_canvas_path_bindings, path2d_constructor_callback};
pub(crate) use transform::canvas_context_get_transform_callback;

pub(crate) use backing_store::{
    attach_canvas_like_context_object, canvas_context_owner_getter, canvas_like_to_data_url,
    reset_html_canvas_backing_store_for_dimension_assignment,
};
pub(crate) use context2d::{
    canvas_context_arc_callback, canvas_context_arc_to_callback,
    canvas_context_begin_path_callback, canvas_context_bezier_curve_to_callback,
    canvas_context_close_path_callback, canvas_context_create_conic_gradient_callback,
    canvas_context_create_image_data_callback, canvas_context_create_linear_gradient_callback,
    canvas_context_create_radial_gradient_callback,
    canvas_context_ellipse_callback, canvas_context_fill_callback,
    canvas_context_clear_rect_callback, canvas_context_clip_callback, canvas_context_fill_rect_callback,
    canvas_context_fill_style_getter_callback, canvas_context_fill_style_setter_callback,
    canvas_context_fill_text_callback, canvas_context_font_getter_callback,
    canvas_context_font_setter_callback, canvas_context_get_image_data_callback,
    canvas_context_get_line_dash_callback, canvas_context_global_alpha_getter_callback,
    canvas_context_global_alpha_setter_callback,
    canvas_context_global_composite_operation_getter_callback,
    canvas_context_global_composite_operation_setter_callback,
    canvas_context_image_smoothing_enabled_getter_callback,
    canvas_context_image_smoothing_enabled_setter_callback,
    canvas_context_image_smoothing_quality_getter_callback,
    canvas_context_image_smoothing_quality_setter_callback,
    canvas_context_is_point_in_path_callback, canvas_context_is_point_in_stroke_callback,
    canvas_context_line_cap_getter_callback, canvas_context_line_cap_setter_callback,
    canvas_context_line_dash_offset_getter_callback,
    canvas_context_line_dash_offset_setter_callback, canvas_context_line_join_getter_callback,
    canvas_context_line_join_setter_callback, canvas_context_line_to_callback,
    canvas_context_line_width_getter_callback, canvas_context_line_width_setter_callback,
    canvas_context_measure_text_callback, canvas_context_miter_limit_getter_callback,
    canvas_context_miter_limit_setter_callback, canvas_context_move_to_callback,
    canvas_context_noop_callback, canvas_context_put_image_data_callback,
    canvas_context_quadratic_curve_to_callback, canvas_context_rect_callback,
    canvas_context_reset_transform_callback, canvas_context_rotate_callback,
    canvas_context_scale_callback, canvas_context_set_line_dash_callback,
    canvas_context_set_transform_callback, canvas_context_stroke_callback,
    canvas_context_stroke_rect_callback, canvas_context_stroke_style_getter_callback,
    canvas_context_stroke_style_setter_callback, canvas_context_stroke_text_callback,
    canvas_context_transform_callback, canvas_context_translate_callback,
    install_canvas_draw_image_bindings,
};
pub(crate) use drawing_state::install_canvas_drawing_state_bindings;
pub(crate) use image_bitmap::{
    BitmapRejection, BitmapTaskResult, create_image_bitmap_callback, settle_bitmap_task_result,
    window_create_image_bitmap_callback,
};
pub(crate) use moli_webapi::webgl::{build_webgl_context_object, build_webgl2_context_object};
pub(crate) use offscreen::{
    offscreen_canvas_convert_to_blob_callback, offscreen_canvas_get_context_callback,
};
pub(crate) use pattern::canvas_context_create_pattern_callback;

macro_rules! webgl_canvas_attributes {
    ($declaration:ident, $interface:ident) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$interface, enumerable, signature)]
        struct $declaration {
            #[webapi(accessor_property, resolved_getter = canvas_context_owner_getter)]
            canvas: (),
            #[webapi(accessor_property, resolved_getter = drawing_buffer_size::<true>)]
            drawing_buffer_width: (),
            #[webapi(accessor_property, resolved_getter = drawing_buffer_size::<false>)]
            drawing_buffer_height: (),
        }
    };
}

webgl_canvas_attributes!(WebGlCanvasDeclaration, WebGLRenderingContext);
webgl_canvas_attributes!(WebGl2CanvasDeclaration, WebGL2RenderingContext);

fn drawing_buffer_dimensions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<(u32, u32)> {
    #[cfg(feature = "webgl")]
    if native_webgl_enabled() {
        return webgl::drawing_buffer_dimensions(scope, context);
    }
    let canvas = backing_store::canvas_owner_from_context(scope, context)?;
    canvas_like_dimensions(scope, canvas)
}

fn drawing_buffer_size<'s, const WIDTH: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    // A live buffer has at least one pixel on each axis, even for an empty
    // canvas. A lost context reports zero on both axes.
    let size = drawing_buffer_dimensions(scope, instance.target()).map_or(0, |(width, height)| {
        if WIDTH { width } else { height }.max(1)
    });
    rv.set_uint32(size);
}

#[cfg(feature = "webgpu")]
pub(super) fn present_offscreen_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<Vec<u8>> {
    // Presenting to the placeholder completes the WebGL frame and honors
    // preserveDrawingBuffer. Ordinary canvas reads must only take a snapshot.
    #[cfg(feature = "webgl")]
    if let Some(gl) = webgl::for_canvas(scope, canvas) {
        return gl.display();
    }
    canvas_like_pixels_copy(scope, canvas).map(|(pixels, _, _)| pixels)
}

pub(crate) fn native_webgl_enabled() -> bool {
    #[cfg(feature = "webgl")]
    {
        moli_webgl::enabled() || (cfg!(test) && std::env::var_os("MOLI_WEBGL_BACKEND").is_some())
    }
    #[cfg(not(feature = "webgl"))]
    {
        false
    }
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
        "ImageBitmap" => {
            image_bitmap::install_image_bitmap_template_bindings(scope, template);
        }
        "ImageBitmapRenderingContext" => bitmap_renderer::install(scope, template),
        "TextMetrics" => {
            moli_webapi::text_metrics::install_text_metrics_template_bindings(scope, template);
        }
        _ => {}
    }
}

mod image_source;
pub(in crate::context_bootstrap) use image_source::image_source_pixels;
