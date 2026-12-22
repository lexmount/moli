//! A filter operates on the covered, alpha-scaled source in bitmap coordinates.
//! Keep the input outside the final clip: a blur or shadow can bring it back in.

use super::{
    drawing::{DrawingSource, MAX_SHADOW_SIGMA, ShadowRegion},
    helpers, state,
};
use crate::context_bootstrap::image_data::ImageDataColorSpace;
use crate::{
    util::{get_private_value, set_private_value, throw_type_error, v8str},
    web_api_interfaces, webidl,
};
use moli_canvas::{AlphaMode, CompositeOperation, PixelSource};
use moli_layout::PaintFilter;
use moli_paint::PaintError;
use moli_webapi::canvas_context_values::CANVAS_CONTEXT_FILTER_SLOT;
use moli_webapi_declare::WebApiValue;
use moli_webapi_declare::web_api_object_target;
use std::rc::Rc;
use style::values::computed::Filter;

mod component_transfer;
mod convolution;
pub(super) mod layer;
mod turbulence;

pub(super) struct CanvasFilter {
    effects: Vec<Effect>,
}

#[derive(Clone)]
enum Effect {
    Color([f32; 20]),
    ComponentTransfer(Rc<component_transfer::ComponentTransfer>),
    Convolution(Rc<convolution::Convolution>),
    Turbulence(Rc<turbulence::Turbulence>),
    ColorMatrix([f32; 20]),
    Opacity(f32),
    Blur([f64; 2]),
    DropShadow {
        offset: [f64; 2],
        sigma: [f64; 2],
        color: style::color::AbsoluteColor,
    },
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasFilter")]
struct ConstructorArgs {
    #[webidl(required, converter = "raw")]
    init: layer::LayerFilter,
}

pub(crate) fn canvas_filter_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "CanvasFilter requires the new operator");
        return;
    }
    let Some(ConstructorArgs { init }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let object = args.this();
    let filter = init.resolve(scope, object);
    state::set_canvas_filter(scope, object, filter);
    rv.set(object.into());
}

pub(super) fn filter_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    if let Some(value) = get_private_value(scope, context, CANVAS_CONTEXT_FILTER_SLOT) {
        rv.set(value);
    }
}

enum FilterValue<'s> {
    Object(v8::Local<'s, v8::Object>),
    Css(webidl::DomString16),
}

impl<'s> webidl::WebIdlConverter<'s> for FilterValue<'s> {
    type Options = ();
    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && web_api_interfaces::CanvasFilter::is_instance(scope, object)
        {
            return Ok(Self::Object(object));
        }
        webidl::convert(scope, value, context).map(Self::Css)
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasFilters.filter")]
struct FilterArgs<'s> {
    #[webidl(converter = "raw")]
    value: Option<FilterValue<'s>>,
}

pub(super) fn filter_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = web_api_object_target(scope, args.this()).expect("validated Canvas receiver");
    let Some(FilterArgs { value: Some(value) }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let (value, filter) = match value {
        FilterValue::Object(object) => (object.into(), state::canvas_filter(scope, object)),
        FilterValue::Css(spelling) => {
            let Ok(filter) = CanvasFilter::parse(scope, context, &spelling) else {
                return;
            };
            let Some(value) = spelling.to_v8_value(scope) else {
                return;
            };
            (value, filter)
        }
    };
    // V8 traces the original object or string in the saved drawing slots.
    // The native state retains only the immutable effects used for painting.
    set_private_value(scope, context, CANVAS_CONTEXT_FILTER_SLOT, value);
    state::set_canvas_filter(scope, context, filter);
}

pub(super) fn clear_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let none = v8str(scope, "none");
    set_private_value(scope, context, CANVAS_CONTEXT_FILTER_SLOT, none.into());
    state::set_canvas_filter(scope, context, None);
}

impl CanvasFilter {
    pub(super) fn parse<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        spelling: &webidl::DomString16,
    ) -> Result<Option<Rc<Self>>, ()> {
        let raw = String::from_utf16_lossy(&spelling.0);
        if raw == "none" {
            return Ok(None);
        }
        let list = moli_css_parse::parse_css_filter_for_canvas(&raw, || {
            helpers::canvas_font_source(scope, context)
        })
        .ok_or(())?;
        let mut effects = Vec::new();
        for filter in list.filters {
            let paint = match filter {
                Filter::Brightness(f) => PaintFilter::Brightness(f.0),
                Filter::Contrast(f) => PaintFilter::Contrast(f.0),
                Filter::Grayscale(f) => PaintFilter::Grayscale(f.0),
                Filter::HueRotate(a) => PaintFilter::HueRotate(a.radians()),
                Filter::Invert(f) => PaintFilter::Invert(f.0),
                Filter::Saturate(f) => PaintFilter::Saturate(f.0),
                Filter::Sepia(f) => PaintFilter::Sepia(f.0),
                Filter::Opacity(f) => {
                    effects.push(Effect::Opacity(f.0.clamp(0.0, 1.0)));
                    continue;
                }
                Filter::Blur(radius) => {
                    effects.push(Effect::Blur(
                        [f64::from(radius.px()).clamp(0.0, MAX_SHADOW_SIGMA); 2],
                    ));
                    continue;
                }
                Filter::DropShadow(shadow) => {
                    effects.push(Effect::DropShadow {
                        offset: [
                            f64::from(shadow.horizontal.px()),
                            f64::from(shadow.vertical.px()),
                        ],
                        sigma: [f64::from(shadow.blur.px()).clamp(0.0, MAX_SHADOW_SIGMA); 2],
                        color: shadow.color.resolve_to_absolute(&list.current_color),
                    });
                    continue;
                }
                // An unresolved SVG resource disables the entire filter chain.
                Filter::Url(_) => {
                    effects.clear();
                    break;
                }
            };
            effects.push(Effect::Color(
                moli_paint::color_filter_matrix(&paint).expect("RGB filter"),
            ));
        }
        Ok(Some(Rc::new(Self { effects })))
    }

    // A layer's own filter runs before the parent context's filter.
    // The combined effect list is transient and never changes either state.
    pub(super) fn followed_by(self: Rc<Self>, outer: Option<Rc<Self>>) -> Rc<Self> {
        let Some(outer) = outer else {
            return self;
        };
        Rc::new(Self {
            effects: self.effects.iter().chain(&outer.effects).cloned().collect(),
        })
    }

    pub(super) fn active(&self) -> bool {
        !self.effects.is_empty()
    }

    pub(super) fn render(
        &self,
        source: &DrawingSource<'_>,
        width: u32,
        height: u32,
        origin: [f64; 2],
        color_space: ImageDataColorSpace,
    ) -> Result<FilteredPixels, PaintError> {
        let mut pad = [0u32; 2];
        for effect in &self.effects {
            let (sigma, offset) = match effect {
                Effect::Blur(sigma) => (*sigma, [0.0; 2]),
                Effect::DropShadow { sigma, offset, .. } => (*sigma, *offset),
                _ => continue,
            };
            for ((p, delta), sigma) in pad.iter_mut().zip(offset).zip(sigma) {
                *p = p
                    .saturating_add((sigma * 4.0).ceil() as u32)
                    .saturating_add(delta.abs().ceil() as u32);
            }
        }
        let overflow = || PaintError::BufferLengthOverflow { width, height };
        let expanded = |n: u32, p: u32| {
            p.checked_mul(2)
                .and_then(|v| n.checked_add(v))
                .ok_or_else(overflow)
        };
        let width = expanded(width, pad[0])?;
        let height = expanded(height, pad[1])?;
        // Premultiplied float pixels, a coverage raster and blur scratch planes.
        let required_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(40))
            .ok_or_else(overflow)?;
        if required_bytes > moli_paint::MAX_TRANSIENT_RASTER_BYTES {
            return Err(PaintError::TransientRasterBudgetExceeded {
                required_bytes,
                max_bytes: moli_paint::MAX_TRANSIENT_RASTER_BYTES,
            });
        }
        let origin = [origin[0] - f64::from(pad[0]), origin[1] - f64::from(pad[1])];
        let (coverage, paint) = source.raster(width, height, origin)?;
        let mode = paint.alpha_mode();
        let stride = width as usize;
        let pixels = coverage
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, mask)| {
                if mask[3] == 0 {
                    return [0.0; 4];
                }
                let color = paint.sample(
                    (i % stride) as f64 + origin[0],
                    (i / stride) as f64 + origin[1],
                );
                mode.convert_pixel(color, AlphaMode::Premultiplied)
                    .map(|v| v * (f32::from(mask[3]) / 255.0))
            })
            .collect();
        drop(coverage);
        let mut image = FilteredPixels {
            pixels,
            width,
            height,
            pad,
        };
        for effect in &self.effects {
            image.apply(effect, color_space, origin);
        }
        Ok(image)
    }
}

pub(super) struct FilteredPixels {
    pixels: Vec<[f32; 4]>,
    width: u32,
    height: u32,
    pad: [u32; 2],
}

impl PixelSource for FilteredPixels {
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
    }
    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        self.pixels[(y as usize + self.pad[1] as usize) * self.width as usize
            + x as usize
            + self.pad[0] as usize]
    }
}

impl FilteredPixels {
    fn apply(&mut self, effect: &Effect, color_space: ImageDataColorSpace, origin: [f64; 2]) {
        match *effect {
            Effect::Opacity(amount) => {
                for pixel in &mut self.pixels {
                    *pixel = pixel.map(|c| c * amount);
                }
            }
            Effect::ComponentTransfer(ref transfer) => transfer.apply(self),
            Effect::Convolution(ref kernel) => kernel.apply(self),
            Effect::Turbulence(ref noise) => noise.render(self, origin),
            Effect::ColorMatrix(matrix) => {
                // feColorMatrix operates on straight RGBA and can change alpha.
                // Convert back only after all four outputs have been computed.
                for pixel in &mut self.pixels {
                    let [r, g, b, a] =
                        AlphaMode::Premultiplied.convert_pixel(*pixel, AlphaMode::Straight);
                    let mut out = [0.0; 4];
                    for (dst, row) in out.iter_mut().zip(matrix.as_chunks::<5>().0) {
                        *dst = (row[0] * r + row[1] * g + row[2] * b + row[3] * a + row[4])
                            .clamp(0.0, 1.0);
                    }
                    *pixel = AlphaMode::Straight.convert_pixel(out, AlphaMode::Premultiplied);
                }
            }
            Effect::Color(matrix) => {
                for pixel in &mut self.pixels {
                    let [r, g, b, a] = *pixel;
                    if !a.is_finite() || a <= 0.0 {
                        *pixel = [0.0; 4];
                        continue;
                    }
                    // The RGB matrix works in straight color. Multiplying its
                    // bias by alpha gives the same result without dividing by a.
                    for (dst, row) in pixel[..3].iter_mut().zip(matrix.as_chunks::<5>().0) {
                        *dst = (row[0] * r + row[1] * g + row[2] * b + row[4] * a).clamp(0.0, a);
                    }
                }
            }
            Effect::Blur(sigma) => {
                if sigma != [0.0; 2] {
                    for channel in 0..4 {
                        let values = self.blurred_channel(channel, sigma);
                        for (pixel, value) in self.pixels.iter_mut().zip(values) {
                            pixel[channel] = value;
                        }
                    }
                }
            }
            Effect::DropShadow {
                offset,
                sigma,
                color,
            } => {
                // A CanvasFilter can be reused on canvases with different primaries.
                let color = color.to_color_space(color_space.stylo());
                let color = [
                    color.components.0,
                    color.components.1,
                    color.components.2,
                    color.alpha,
                ];
                let alpha = self.blurred_channel(3, sigma);
                let width = self.width as usize;
                let height = self.height as usize;
                let sample = |x: isize, y: isize| {
                    if x < 0 || y < 0 || x as usize >= width || y as usize >= height {
                        return 0.0;
                    }
                    alpha[y as usize * width + x as usize]
                };
                for (i, pixel) in self.pixels.iter_mut().enumerate() {
                    let x = (i % width) as f64 - offset[0];
                    let y = (i / width) as f64 - offset[1];
                    let (ix, iy) = (x.floor() as isize, y.floor() as isize);
                    let (tx, ty) = ((x - x.floor()) as f32, (y - y.floor()) as f32);
                    let row = |j| sample(ix, j) * (1.0 - tx) + sample(ix + 1, j) * tx;
                    let mut shadow = color;
                    shadow[3] *= row(iy) * (1.0 - ty) + row(iy + 1) * ty;
                    let shadow =
                        AlphaMode::Straight.convert_pixel(shadow, AlphaMode::Premultiplied);
                    *pixel = CompositeOperation::SourceOver.apply(shadow, *pixel);
                }
            }
        }
    }

    fn blurred_channel(&self, channel: usize, sigma: [f64; 2]) -> Vec<f32> {
        let mut plane: Vec<_> = self.pixels.iter().map(|p| p[channel]).collect();
        if sigma == [0.0; 2] {
            return plane;
        }
        let radius = sigma.map(|s| (s * 4.0).ceil() as u32);
        // The entire chain's halo was rasterized up front. Only the interior
        // of each convolution can reach the requested output rectangle.
        let region = ShadowRegion::inset(self.width, self.height, radius);
        let values = region.blur(plane, sigma);
        let width = self.width as usize;
        let [x, y] = radius.map(|r| r as usize);
        plane = vec![0.0; self.pixels.len()];
        for (src, dst) in values
            .chunks_exact(width - 2 * x)
            .zip(plane.chunks_exact_mut(width).skip(y))
        {
            dst[x..width - x].copy_from_slice(src);
        }
        plane
    }
}
