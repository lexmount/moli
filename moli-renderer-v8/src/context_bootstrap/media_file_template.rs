use super::canvas::{
    canvas_context_begin_path_callback, canvas_context_clear_rect_callback,
    canvas_context_clip_callback, canvas_context_create_conic_gradient_callback,
    canvas_context_create_image_data_callback, canvas_context_create_linear_gradient_callback,
    canvas_context_create_pattern_callback, canvas_context_create_radial_gradient_callback,
    canvas_context_draw_image_callback, canvas_context_fill_callback,
    canvas_context_fill_rect_callback, canvas_context_fill_style_getter_callback,
    canvas_context_fill_style_setter_callback, canvas_context_fill_text_callback,
    canvas_context_font_getter_callback, canvas_context_font_setter_callback,
    canvas_context_get_image_data_callback, canvas_context_get_line_dash_callback,
    canvas_context_get_transform_callback, canvas_context_global_alpha_getter_callback,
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
    install_canvas_template_bindings, offscreen_canvas_convert_to_blob_callback,
    offscreen_canvas_get_context_callback, offscreen_canvas_transfer_to_image_bitmap_callback,
    round_rect_callback,
};
use super::file_api::{
    file_reader_abort_callback, file_reader_read_as_array_buffer_callback,
    file_reader_read_as_binary_string_callback, file_reader_read_as_data_url_callback,
    file_reader_read_as_text_callback,
};
use crate::web_api_interfaces;
use crate::xml_serializer;
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::OffscreenCanvas, enumerable, signature)]
struct OffscreenCanvasTemplateMethodsDeclaration {
    #[webapi(method, length = 1, callback = offscreen_canvas_get_context_callback)]
    get_context: (),

    #[webapi(method, length = 0, callback = offscreen_canvas_transfer_to_image_bitmap_callback)]
    transfer_to_image_bitmap: (),

    #[webapi(method, length = 0, returns_promise, resolved_callback = offscreen_canvas_convert_to_blob_callback)]
    convert_to_blob: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::FileReader, enumerable, signature)]
struct FileReaderTemplateMethodsDeclaration {
    #[webapi(method, length = 1, resolved_callback = file_reader_read_as_text_callback)]
    read_as_text: (),

    #[webapi(method = "readAsDataURL", length = 1, resolved_callback = file_reader_read_as_data_url_callback)]
    read_as_data_url: (),

    #[webapi(
        method,
        length = 1,
        resolved_callback = file_reader_read_as_array_buffer_callback
    )]
    read_as_array_buffer: (),

    #[webapi(
        method,
        length = 1,
        resolved_callback = file_reader_read_as_binary_string_callback
    )]
    read_as_binary_string: (),

    #[webapi(method, length = 0, resolved_callback = file_reader_abort_callback)]
    abort: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::XMLSerializer, signature, enumerable)]
struct XmlSerializerTemplateMethodsDeclaration {
    #[webapi(
        method,
        length = 1,
        callback = xml_serializer::xml_serializer_serialize_to_string_callback
    )]
    serialize_to_string: (),
}

// Each interface gets its own WebIDL receiver check for the same mixin members.
macro_rules! canvas_2d_templates {
    ($($members:tt)*) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::CanvasRenderingContext2D, enumerable, signature)]
        struct CanvasRenderingContext2dTemplateDeclaration {
            $($members)*
        }

        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::OffscreenCanvasRenderingContext2D, enumerable, signature)]
        struct OffscreenCanvasRenderingContext2dTemplateDeclaration {
            $($members)*
        }
    };
}

canvas_2d_templates! {
    #[webapi(accessor_property, resolved_getter = super::canvas::canvas_context_owner_getter)]
    canvas: (),
    #[webapi(
        method = "getContextAttributes",
        length = 0,
        resolved_callback = moli_webapi::canvas_context_values::settings::get_context_attributes
    )]
    get_context_attributes: (),

    #[webapi(
        accessor_property = "fillStyle",
        resolved_getter = canvas_context_fill_style_getter_callback,
        resolved_setter = canvas_context_fill_style_setter_callback
    )]
    fill_style: (),

    #[webapi(accessor_property = "fontKerning", resolved_getter = super::canvas::font_kerning_getter, resolved_setter = super::canvas::font_kerning_setter)]
    font_kerning: (),
    #[webapi(accessor_property = "fontStretch", resolved_getter = super::canvas::font_stretch_getter, resolved_setter = super::canvas::font_stretch_setter)]
    font_stretch: (),
    #[webapi(accessor_property = "fontVariantCaps", resolved_getter = super::canvas::font_variant_caps_getter, resolved_setter = super::canvas::font_variant_caps_setter)]
    font_variant_caps: (),
    #[webapi(accessor_property = "textRendering", resolved_getter = super::canvas::text_rendering_getter, resolved_setter = super::canvas::text_rendering_setter)]
    text_rendering: (),
    #[webapi(
        accessor_property = "font",
        resolved_getter = canvas_context_font_getter_callback,
        resolved_setter = canvas_context_font_setter_callback
    )]
    font: (),

    #[webapi(
        accessor_property = "textBaseline",
        resolved_getter = canvas_context_text_baseline_getter_callback,
        resolved_setter = canvas_context_text_baseline_setter_callback
    )]
    text_baseline: (),

    #[webapi(
        accessor_property = "imageSmoothingEnabled",
        resolved_getter = canvas_context_image_smoothing_enabled_getter_callback,
        resolved_setter = canvas_context_image_smoothing_enabled_setter_callback
    )]
    image_smoothing_enabled: (),

    #[webapi(
        accessor_property = "imageSmoothingQuality",
        resolved_getter = canvas_context_image_smoothing_quality_getter_callback,
        resolved_setter = canvas_context_image_smoothing_quality_setter_callback
    )]
    image_smoothing_quality: (),

    #[webapi(
        accessor_property = "globalAlpha",
        resolved_getter = canvas_context_global_alpha_getter_callback,
        resolved_setter = canvas_context_global_alpha_setter_callback
    )]
    global_alpha: (),

    #[webapi(
        accessor_property = "globalCompositeOperation",
        resolved_getter = canvas_context_global_composite_operation_getter_callback,
        resolved_setter = canvas_context_global_composite_operation_setter_callback
    )]
    global_composite_operation: (),

    #[webapi(
        accessor_property = "lineWidth",
        resolved_getter = canvas_context_line_width_getter_callback,
        resolved_setter = canvas_context_line_width_setter_callback
    )]
    line_width: (),

    #[webapi(
        accessor_property = "lineCap",
        resolved_getter = canvas_context_line_cap_getter_callback,
        resolved_setter = canvas_context_line_cap_setter_callback
    )]
    line_cap: (),

    #[webapi(
        accessor_property = "lineJoin",
        resolved_getter = canvas_context_line_join_getter_callback,
        resolved_setter = canvas_context_line_join_setter_callback
    )]
    line_join: (),

    #[webapi(
        accessor_property = "miterLimit",
        resolved_getter = canvas_context_miter_limit_getter_callback,
        resolved_setter = canvas_context_miter_limit_setter_callback
    )]
    miter_limit: (),

    #[webapi(
        accessor_property = "lineDashOffset",
        resolved_getter = canvas_context_line_dash_offset_getter_callback,
        resolved_setter = canvas_context_line_dash_offset_setter_callback
    )]
    line_dash_offset: (),

    #[webapi(
        accessor_property = "strokeStyle",
        resolved_getter = canvas_context_stroke_style_getter_callback,
        resolved_setter = canvas_context_stroke_style_setter_callback
    )]
    stroke_style: (),

    #[webapi(
        method = "setLineDash",
        length = 1,
        resolved_callback = canvas_context_set_line_dash_callback
    )]
    set_line_dash: (),

    #[webapi(
        method = "getLineDash",
        length = 0,
        resolved_callback = canvas_context_get_line_dash_callback
    )]
    get_line_dash: (),

    #[webapi(
        method = "strokeRect",
        length = 4,
        resolved_callback = canvas_context_stroke_rect_callback
    )]
    stroke_rect: (),

    #[webapi(method = "fillText", length = 3, resolved_callback = canvas_context_fill_text_callback)]
    fill_text: (),

    #[webapi(
        method = "strokeText",
        length = 3,
        resolved_callback = canvas_context_stroke_text_callback
    )]
    stroke_text: (),

    #[webapi(method = "save", length = 0, resolved_callback = canvas_context_save_callback)]
    save: (),

    #[webapi(method = "restore", length = 0, resolved_callback = canvas_context_restore_callback)]
    restore: (),

    #[webapi(method = "scale", length = 2, resolved_callback = canvas_context_scale_callback)]
    scale: (),

    #[webapi(method = "translate", length = 2, resolved_callback = canvas_context_translate_callback)]
    translate: (),

    #[webapi(method = "rotate", length = 1, resolved_callback = canvas_context_rotate_callback)]
    rotate: (),

    #[webapi(method = "transform", length = 6, resolved_callback = canvas_context_transform_callback)]
    transform: (),

    #[webapi(
        method = "setTransform",
        length = 0,
        resolved_callback = canvas_context_set_transform_callback
    )]
    set_transform: (),

    #[webapi(method = "reset", length = 0, resolved_callback = canvas_context_reset_callback)]
    reset: (),

    #[webapi(
        method = "resetTransform",
        length = 0,
        resolved_callback = canvas_context_reset_transform_callback
    )]
    reset_transform: (),

    #[webapi(method = "beginPath", length = 0, resolved_callback = canvas_context_begin_path_callback)]
    begin_path: (),

    #[webapi(method = "closePath", length = 0, resolved_callback = canvas_path_close_path_callback)]
    close_path: (),

    #[webapi(method = "moveTo", length = 2, resolved_callback = canvas_path_move_to_callback)]
    move_to: (),

    #[webapi(method = "lineTo", length = 2, resolved_callback = canvas_path_line_to_callback)]
    line_to: (),

    #[webapi(
        method = "quadraticCurveTo",
        length = 4,
        resolved_callback = canvas_path_quadratic_curve_to_callback
    )]
    quadratic_curve_to: (),

    #[webapi(
        method = "bezierCurveTo",
        length = 6,
        resolved_callback = canvas_path_bezier_curve_to_callback
    )]
    bezier_curve_to: (),

    #[webapi(method = "arcTo", length = 5, resolved_callback = canvas_path_arc_to_callback)]
    arc_to: (),

    #[webapi(method = "arc", length = 5, resolved_callback = canvas_path_arc_callback)]
    arc: (),

    #[webapi(method = "ellipse", length = 7, resolved_callback = canvas_path_ellipse_callback)]
    ellipse: (),

    #[webapi(method = "fill", length = 0, resolved_callback = canvas_context_fill_callback)]
    fill: (),

    #[webapi(method = "stroke", length = 0, resolved_callback = canvas_context_stroke_callback)]
    stroke: (),

    #[webapi(method = "clip", length = 0, callback = canvas_context_clip_callback)]
    clip: (),

    #[webapi(method = "rect", length = 4, resolved_callback = canvas_path_rect_callback)]
    rect: (),
    #[webapi(method = "roundRect", length = 4, resolved_callback = round_rect_callback)]
    round_rect: (),

    #[webapi(
        method = "isPointInPath",
        length = 2,
        resolved_callback = canvas_context_is_point_in_path_callback
    )]
    is_point_in_path: (),

    #[webapi(
        method = "isPointInStroke",
        length = 2,
        callback = canvas_context_is_point_in_stroke_callback
    )]
    is_point_in_stroke: (),

    #[webapi(method = "createPattern", length = 2, resolved_callback = canvas_context_create_pattern_callback)]
    create_pattern: (),

    #[webapi(method = "drawImage", length = 3, resolved_callback = canvas_context_draw_image_callback)]
    draw_image: (),

    #[webapi(method = "measureText", length = 1, resolved_callback = canvas_context_measure_text_callback)]
    measure_text: (),

    #[webapi(
        method = "createConicGradient",
        length = 3,
        resolved_callback = canvas_context_create_conic_gradient_callback
    )]
    create_conic_gradient: (),

    #[webapi(
        method = "createLinearGradient",
        length = 4,
        resolved_callback = canvas_context_create_linear_gradient_callback
    )]
    create_linear_gradient: (),

    #[webapi(
        method = "createRadialGradient",
        length = 6,
        resolved_callback = canvas_context_create_radial_gradient_callback
    )]
    create_radial_gradient: (),

    #[webapi(
        method = "createImageData",
        length = 1,
        resolved_callback = canvas_context_create_image_data_callback
    )]
    create_image_data: (),

    #[webapi(
        method = "putImageData",
        length = 3,
        resolved_callback = canvas_context_put_image_data_callback
    )]
    put_image_data: (),

    #[webapi(
        method = "getImageData",
        length = 4,
        resolved_callback = canvas_context_get_image_data_callback
    )]
    get_image_data: (),

    #[webapi(method = "getTransform", length = 0, resolved_callback = canvas_context_get_transform_callback)]
    get_transform: (),

    #[webapi(method = "fillRect", length = 4, resolved_callback = canvas_context_fill_rect_callback)]
    fill_rect: (),

    #[webapi(method = "clearRect", length = 4, resolved_callback = canvas_context_clear_rect_callback)]
    clear_rect: (),
}

pub(super) fn install_media_file_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    spec_name: &str,
) {
    install_canvas_template_bindings(scope, template, spec_name);
    match spec_name {
        "Blob" => {
            let proto = template.prototype_template(scope);
            moli_webapi::blob::install_blob_methods(scope, proto);
        }
        "ImageData" => {}
        "OffscreenCanvas" => {
            let proto = template.prototype_template(scope);
            OffscreenCanvasTemplateMethodsDeclaration::initialize_prototype_template(scope, proto);
        }
        "CanvasRenderingContext2D" => {
            let proto = template.prototype_template(scope);
            CanvasRenderingContext2dTemplateDeclaration::initialize_prototype_template(
                scope, proto,
            );
        }
        "OffscreenCanvasRenderingContext2D" => {
            let proto = template.prototype_template(scope);
            OffscreenCanvasRenderingContext2dTemplateDeclaration::initialize_prototype_template(
                scope, proto,
            );
        }
        "FileReader" => {
            let proto = template.prototype_template(scope);
            FileReaderTemplateMethodsDeclaration::initialize_prototype_template(scope, proto);
        }
        "XMLSerializer" => {
            let proto = template.prototype_template(scope);
            XmlSerializerTemplateMethodsDeclaration::initialize_prototype_template(scope, proto);
        }
        _ => {}
    }
}
