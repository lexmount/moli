//! Canvas 2D layers share the saved drawing state stack, but keep a separate
//! transparent bitmap for each open group. Only endLayer touches the parent.

use std::{cell::RefCell, rc::Rc};

use super::{
    backing_store::{canvas_2d_context, canvas_like_dimensions, canvas_owner_from_context},
    clipping::draw_with_clip,
    context2d,
    drawing::{CanvasDrawingState, DrawingSource},
    drawing_state,
    filters::CanvasFilter,
    pixels::CanvasImage,
    settings::Canvas2dSettings,
    state,
};
use crate::{
    util::{set_private_value, throw_range_error, v8str},
    webidl,
};
use moli_canvas::{AlphaMode, PixelBuffer, PixelSource};
use moli_webapi::canvas_context_values::CanvasStyleColor;
use moli_webapi_declare::{WebApiValue, web_api_object_target};

pub(super) struct Layer {
    pub(super) image: Rc<RefCell<CanvasImage>>,
    filter: Option<Rc<CanvasFilter>>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "CanvasLayerOptions")]
struct LayerOptions {
    #[webidl(converter = "raw")]
    filter: Option<super::filters::layer::LayerFilter>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.beginLayer")]
struct BeginLayerArgs {
    #[webidl(dictionary)]
    options: LayerOptions,
}

pub(super) fn begin_layer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated 2D context receiver");
    let Some(BeginLayerArgs { options }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let filter = options
        .filter
        .and_then(|filter| filter.resolve(scope, context));
    // Option conversion can draw, resize the canvas or throw. Allocate the
    // bitmap using the resulting state before publishing any stack entry.
    let Some((width, height)) = canvas_owner_from_context(scope, context)
        .and_then(|canvas| canvas_like_dimensions(scope, canvas))
    else {
        return;
    };
    let settings = Canvas2dSettings::for_context(scope, context);
    let format = settings.pixel_format().native();
    let depth = state::with_layers(scope, context, |layers| layers.len() + 1);
    let Some(pixels) = format
        .byte_len(width, height)
        .and_then(|size| size.checked_mul(depth))
        .filter(|&bytes| bytes <= moli_paint::MAX_TRANSIENT_RASTER_BYTES)
        .and_then(|_| {
            PixelBuffer::blank_with_alpha_mode(width, height, format, AlphaMode::Premultiplied)
        })
    else {
        throw_range_error(scope, "Could not allocate the Canvas layer bitmap.");
        return;
    };
    let image = CanvasImage {
        pixels,
        color_space: settings.color_space,
        origin_clean: true,
    };
    drawing_state::save_state(scope, context, true);
    state::with_layers(scope, context, |layers| {
        layers.push(Layer {
            image: Rc::new(RefCell::new(image)),
            filter,
        });
    });

    // Apply the parent clip and group attributes exactly once, at endLayer.
    // The path, transform, paint styles and line attributes stay in effect.
    *state::canvas_clipping_state(scope, context).borrow_mut() = Default::default();
    state::set_canvas_filter(scope, context, None);
    for (slot, value) in [
        (
            super::CANVAS_CONTEXT_GLOBAL_ALPHA_SLOT,
            super::DEFAULT_GLOBAL_ALPHA,
        ),
        (super::CANVAS_CONTEXT_SHADOW_BLUR_SLOT, 0.0),
        (super::CANVAS_CONTEXT_SHADOW_OFFSET_X_SLOT, 0.0),
        (super::CANVAS_CONTEXT_SHADOW_OFFSET_Y_SLOT, 0.0),
    ] {
        context2d::set_context_number_slot(scope, context, slot, value);
    }
    let op = v8str(scope, super::DEFAULT_GLOBAL_COMPOSITE_OPERATION);
    set_private_value(
        scope,
        context,
        super::CANVAS_CONTEXT_GLOBAL_COMPOSITE_OPERATION_SLOT,
        op.into(),
    );
    let transparent = CanvasStyleColor::transparent()
        .to_v8_value(scope)
        .expect("native shadow color");
    set_private_value(
        scope,
        context,
        super::CANVAS_CONTEXT_SHADOW_COLOR_SLOT,
        transparent,
    );
}

pub(super) fn end_layer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated 2D context receiver");
    if !drawing_state::restore_state(scope, context, true) {
        return;
    }
    let layer = state::with_layers(scope, context, |layers| layers.pop()).expect("matching layer");
    let Some(canvas) = canvas_owner_from_context(scope, context) else {
        return;
    };
    let mut drawing = CanvasDrawingState::for_context(scope, context);
    drawing.prepend_layer_filter(layer.filter);
    let paint = LayerPaint {
        pixels: &layer.image.borrow().pixels,
        alpha: context2d::context_global_alpha(scope, context) as f32,
    };
    draw_with_clip(scope, context, canvas, |image, clip| {
        drawing.draw(
            &mut image.pixels,
            clip,
            DrawingSource::Layer { paint: &paint },
        )
    });
}

struct LayerPaint<'a> {
    pixels: &'a PixelBuffer,
    alpha: f32,
}

impl PixelSource for LayerPaint<'_> {
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
    }

    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        if x < 0.0 || y < 0.0 {
            return [0.0; 4];
        }
        self.pixels
            .pixel(x as u32, y as u32)
            .unwrap_or_default()
            .map(|channel| channel * self.alpha)
    }
}

pub(super) fn active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    state::with_layers(scope, context, |layers| !layers.is_empty())
}

pub(super) fn canvas_has_layers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    let canvas = web_api_object_target(scope, canvas).unwrap_or(canvas);
    canvas_2d_context(scope, canvas).is_some_and(|context| active(scope, context))
}

pub(super) const OPEN_LAYER_ERROR: &str = "The canvas has open layers.";

pub(super) fn require_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> bool {
    if canvas_has_layers(scope, canvas) {
        webidl::throw_dom_exception(scope, "InvalidStateError", OPEN_LAYER_ERROR);
        return false;
    }
    true
}
