use super::{CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT, canvas_context_relevant_context, context_bool_slot};
use crate::context_bootstrap::canvas::{
    backing_store::{canvas_like_dimensions, canvas_owner_from_context},
    image_paint::CanvasImagePaint,
    image_source::{CanvasImageSource, image_source_image_with_presentation_size as source_pixels},
};
use crate::context_bootstrap::image_data::ImageDataPixelFormat;
use crate::native_bridge::CanvasImageSize;
use crate::{context_bootstrap::throw_dom_exception_value, web_api_interfaces, webidl};
use moli_canvas::ScaleFilter;
use moli_webapi_declare::{WebApiFunctionTemplate, web_api_object_target};

macro_rules! draw_image_declaration {
    ($name:ident, $interface:path) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = $interface, enumerable)]
        struct $name {
            #[webapi(method = "drawImage", length = 3, callback = canvas_context_draw_image_callback)]
            draw_image: (),
        }
    };
}

draw_image_declaration!(
    CanvasDrawImageDeclaration,
    web_api_interfaces::CanvasRenderingContext2D
);
draw_image_declaration!(
    OffscreenDrawImageDeclaration,
    web_api_interfaces::OffscreenCanvasRenderingContext2D
);

pub(crate) fn install_canvas_draw_image_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface: &str,
) {
    match interface {
        "CanvasRenderingContext2D" => {
            CanvasDrawImageDeclaration::initialize_prototype_template(scope, prototype)
        }
        "OffscreenCanvasRenderingContext2D" => {
            OffscreenDrawImageDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => unreachable!("only Canvas 2D contexts have drawImage bindings"),
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.drawImage")]
struct NaturalArgs<'s> {
    #[webidl(required, interface = CanvasImageSource)]
    image: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "unrestricted_double")]
    dx: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dy: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.drawImage")]
struct ScaledArgs<'s> {
    #[webidl(required, interface = CanvasImageSource)]
    image: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "unrestricted_double")]
    dx: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dy: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dw: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dh: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.drawImage")]
struct CroppedArgs<'s> {
    #[webidl(required, interface = CanvasImageSource)]
    image: v8::Local<'s, v8::Object>,
    #[webidl(required, converter = "unrestricted_double")]
    sx: f64,
    #[webidl(required, converter = "unrestricted_double")]
    sy: f64,
    #[webidl(required, converter = "unrestricted_double")]
    sw: f64,
    #[webidl(required, converter = "unrestricted_double")]
    sh: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dx: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dy: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dw: f64,
    #[webidl(required, converter = "unrestricted_double")]
    dh: f64,
}

enum Coordinates {
    Natural([f64; 2]),
    Scaled([f64; 4]),
    Cropped([f64; 8]),
}

impl Coordinates {
    fn has_zero_source_size(&self) -> bool {
        matches!(self, Self::Cropped([_, _, width, height, ..]) if *width == 0.0 || *height == 0.0)
    }

    fn is_finite(&self) -> bool {
        let coordinates: &[f64] = match self {
            Self::Natural(coordinates) => coordinates,
            Self::Scaled(coordinates) => coordinates,
            Self::Cropped(coordinates) => coordinates,
        };
        coordinates.iter().all(|coordinate| coordinate.is_finite())
    }

    fn rectangles(self, width: f64, height: f64) -> ([f64; 4], [f64; 4]) {
        match self {
            Self::Natural([dx, dy]) => ([0.0, 0.0, width, height], [dx, dy, width, height]),
            Self::Scaled([dx, dy, dw, dh]) => ([0.0, 0.0, width, height], [dx, dy, dw, dh]),
            Self::Cropped([sx, sy, sw, sh, dx, dy, dw, dh]) => ([sx, sy, sw, sh], [dx, dy, dw, dh]),
        }
    }
}

fn parse_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(v8::Local<'s, v8::Object>, Coordinates)> {
    if args.length() >= 9 {
        let p = webidl::parse_args::<CroppedArgs>(scope, args)?;
        Some((
            p.image,
            Coordinates::Cropped([p.sx, p.sy, p.sw, p.sh, p.dx, p.dy, p.dw, p.dh]),
        ))
    } else if args.length() == 5 {
        let p = webidl::parse_args::<ScaledArgs>(scope, args)?;
        Some((p.image, Coordinates::Scaled([p.dx, p.dy, p.dw, p.dh])))
    } else if args.length() <= 3 {
        let p = webidl::parse_args::<NaturalArgs>(scope, args)?;
        Some((p.image, Coordinates::Natural([p.dx, p.dy])))
    } else {
        crate::util::throw_type_error(scope, "No matching drawImage overload.");
        None
    }
}

fn canvas_context_draw_image_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(context) = web_api_object_target(scope, args.this()) else {
        return;
    };
    let Some(canvas) = canvas_owner_from_context(scope, context) else {
        return;
    };
    let Some((source, coordinates)) = parse_arguments(scope, &args) else {
        return;
    };
    // Convert all arguments before checking usability or taking the snapshot.
    // Numeric getters may replace image requests, resize a canvas or close a bitmap.
    if !coordinates.is_finite() {
        return;
    }
    let Some(source) = web_api_object_target(scope, source) else {
        return;
    };
    let realm = canvas_context_relevant_context(scope, context);
    let Some(default_size) = canvas_like_dimensions(scope, canvas) else {
        return;
    };
    let Some((image, presentation_size)) =
        source_pixels(scope, source, realm, CanvasImageSize::Draw { default_size })
    else {
        return;
    };
    let width = image.pixels.width();
    let height = image.pixels.height();
    if width == 0 || height == 0 {
        throw_dom_exception_value(
            scope,
            "The source canvas has no pixels.",
            "InvalidStateError",
        );
        return;
    }
    if coordinates.has_zero_source_size() {
        return;
    }
    if !image.origin_clean {
        super::super::backing_store::set_canvas_origin_clean(scope, canvas, false);
    }
    let (presentation_width, presentation_height) = presentation_size;
    let (source_rectangle, destination_rectangle) =
        coordinates.rectangles(presentation_width, presentation_height);
    let scale_x = f64::from(width) / presentation_width;
    let scale_y = f64::from(height) / presentation_height;
    let [x, y, w, h] = source_rectangle;
    let source_rectangle = [x * scale_x, y * scale_y, w * scale_x, h * scale_y];
    let filter = if context_bool_slot(scope, context, CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT)
        .unwrap_or(true)
    {
        ScaleFilter::Bilinear
    } else {
        ScaleFilter::Nearest
    };
    let alpha = super::context_global_alpha(scope, context) as f32;
    let space =
        crate::context_bootstrap::canvas::settings::Canvas2dSettings::for_context(scope, context)
            .color_space;
    let format = if image.color_space != space {
        ImageDataPixelFormat::RgbaFloat16
    } else {
        ImageDataPixelFormat::from_native(image.pixels.format())
    };
    let source_alpha_mode = image.pixels.alpha_mode();
    let Some(image) = image.convert(space, format, source_alpha_mode) else {
        crate::util::throw_range_error(scope, "Unable to allocate drawImage color conversion.");
        return;
    };
    let transform = crate::context_bootstrap::canvas::state::canvas_path_state(scope, context)
        .borrow()
        .transform();
    let Some(paint) = CanvasImagePaint::new(
        &image.pixels,
        source_rectangle,
        destination_rectangle,
        transform,
        filter,
        alpha,
    ) else {
        return;
    };
    let drawing =
        crate::context_bootstrap::canvas::drawing::CanvasDrawingState::for_context(scope, context);
    crate::context_bootstrap::canvas::clipping::draw_with_clip(
        scope,
        context,
        canvas,
        |target, clip| {
            let width = target.pixels.width();
            let height = target.pixels.height();
            if width == 0 || height == 0 {
                return Ok(());
            }
            let coverage = paint.coverage(width, height)?;
            drawing.composite_shadow(
                &mut target.pixels,
                clip,
                crate::context_bootstrap::canvas::drawing::ShadowSource::Path {
                    path: paint.path(),
                    paint: &paint,
                },
            )?;
            target
                .pixels
                .composite_source(&coverage.rgba, clip, drawing.operation, &paint)
                .expect("validated image and clipping dimensions");
            Ok(())
        },
    );
}
