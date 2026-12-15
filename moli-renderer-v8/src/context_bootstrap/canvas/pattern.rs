//! CanvasPattern keeps a snapshot of its source and a live pattern transform.
//! The context references the wrapper through V8, so author references back
//! to the context cannot form a cycle rooted in a native handle.
use std::{cell::Cell, rc::Rc};

use moli_webapi::video_frame::CanvasImageSource;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

use super::{
    backing_store::{
        canvas_like_dimensions, canvas_owner_from_context, set_canvas_like_origin_clean,
    },
    color::CanvasColorStyle,
    image_source::image_source_snapshot,
    state::{canvas_path_state, pattern_tile, set_pattern_tile},
};
use crate::{
    native_bridge::CanvasImageSize,
    util::{get_private_object, set_private_value},
    web_api_interfaces, webidl,
};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CanvasPattern)]
struct CanvasPattern {}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CanvasPattern, enumerable)]
struct PatternMethods {
    #[webapi(method = "setTransform", length = 0, callback = set_transform)]
    set_transform: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    PatternMethods::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub(super) struct Tile {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    repeat_x: bool,
    repeat_y: bool,
    origin_clean: bool,
    transform: Cell<kurbo::Affine>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createPattern")]
struct PatternArgs<'s> {
    #[webidl(required, interface = CanvasImageSource)]
    source: v8::Local<'s, v8::Object>,
    #[webidl(required, nullable)]
    repetition: Option<String>,
}

pub(crate) fn canvas_context_create_pattern_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(PatternArgs { source, repetition }) = webidl::parse_args(scope, &args) else {
        return;
    };
    if (web_api_interfaces::HTMLCanvasElement::is_instance(scope, source)
        || web_api_interfaces::OffscreenCanvas::is_instance(scope, source))
        && matches!(canvas_like_dimensions(scope, source), Some((0, _) | (_, 0)))
    {
        webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            "The source canvas has zero size.",
        );
        return;
    }
    let Some((pixels, width, height, origin_clean)) =
        image_source_snapshot(scope, source, CanvasImageSize::NaturalPixels)
    else {
        rv.set_null();
        return;
    };
    let (repeat_x, repeat_y) = match repetition.as_deref().unwrap_or_default() {
        "" | "repeat" => (true, true),
        "repeat-x" => (true, false),
        "repeat-y" => (false, true),
        "no-repeat" => (false, false),
        _ => {
            webidl::throw_dom_exception(scope, "SyntaxError", "Invalid pattern repetition.");
            return;
        }
    };
    let pattern = CanvasPattern::new()
        .bind(scope)
        .expect("CanvasPattern should bind");
    set_pattern_tile(
        scope,
        pattern,
        Tile {
            pixels,
            width,
            height,
            repeat_x,
            repeat_y,
            origin_clean,
            transform: Cell::new(kurbo::Affine::IDENTITY),
        },
    );
    rv.set(pattern.into());
}

fn set_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(matrix) =
        moli_webapi::geometry::dom_matrix_2d_init_arg(scope, &args, 0, "CanvasPattern.setTransform")
        && matrix.iter().all(|n| n.is_finite())
        && let Some(tile) = pattern_tile(scope, args.this())
    {
        tile.transform.set(kurbo::Affine::new(matrix));
    }
}

fn slot(style: CanvasColorStyle) -> &'static str {
    match style {
        CanvasColorStyle::Fill => "__moliFillPattern",
        CanvasColorStyle::Stroke => "__moliStrokePattern",
    }
}

pub(super) fn object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    style: CanvasColorStyle,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_object(scope, context, slot(style))
}

pub(super) fn assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    style: CanvasColorStyle,
    pattern: Option<v8::Local<'s, v8::Object>>,
) {
    let value = if let Some(pattern) = pattern {
        if let Some(tile) = pattern_tile(scope, pattern)
            && !tile.origin_clean
            && let Some(canvas) = canvas_owner_from_context(scope, context)
        {
            set_canvas_like_origin_clean(scope, canvas, false);
        }
        pattern.into()
    } else {
        v8::null(scope).into()
    };
    set_private_value(scope, context, slot(style), value);
}

pub(super) struct PatternPaint {
    tile: Rc<Tile>,
    inverse: kurbo::Affine,
}

impl PatternPaint {
    pub(super) fn resolve<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        style: CanvasColorStyle,
    ) -> Option<Self> {
        let pattern = object(scope, context, style)?;
        let tile = pattern_tile(scope, pattern)?;
        let ctm = canvas_path_state(scope, context).borrow().transform();
        let inverse = (kurbo::Affine::new(ctm.coefficients) * tile.transform.get()).inverse();
        Some(Self { tile, inverse })
    }

    /// The rasterizer supplies shape coverage and global alpha. Sample in
    /// canvas coordinates so separate dirty rectangles share the same phase.
    pub(super) fn apply(&self, rgba: &mut [u8], width: u32, x: f64, y: f64) {
        if width == 0 || rgba.is_empty() {
            return;
        }
        let tile = &self.tile;
        let coordinate = |v: f64, size: u32, repeat: bool| {
            let size = f64::from(size);
            let v = if repeat {
                v.floor().rem_euclid(size)
            } else {
                v.floor()
            };
            (0.0..size).contains(&v).then_some(v as usize)
        };
        for (row, pixels) in rgba.chunks_exact_mut(width as usize * 4).enumerate() {
            for (col, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if pixel[3] == 0 {
                    continue;
                }
                let p =
                    self.inverse * kurbo::Point::new(x + col as f64 + 0.5, y + row as f64 + 0.5);
                let (Some(u), Some(v)) = (
                    coordinate(p.x, tile.width, tile.repeat_x),
                    coordinate(p.y, tile.height, tile.repeat_y),
                ) else {
                    pixel.fill(0);
                    continue;
                };
                let offset = 4 * (v * tile.width as usize + u);
                let source = &tile.pixels[offset..offset + 4];
                pixel[..3].copy_from_slice(&source[..3]);
                pixel[3] = ((u16::from(pixel[3]) * u16::from(source[3]) + 127) / 255) as u8;
            }
        }
    }
}
