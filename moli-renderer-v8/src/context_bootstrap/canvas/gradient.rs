use super::state::gradient_state;
use crate::web_api_interfaces;
use moli_canvas::{CompositeOperation, PatternSampler};
use moli_webapi_declare::{WebApiFunctionTemplate, web_api_object_target};
use std::cell::RefCell;

mod geometry;
pub(super) use geometry::Geometry;

pub(super) struct Gradient {
    geometry: Geometry,
    stops: RefCell<Vec<(f64, [f32; 4])>>,
}

impl Gradient {
    pub(super) fn new(geometry: Geometry) -> Self {
        Self {
            geometry,
            stops: RefCell::default(),
        }
    }
    pub(super) fn snapshot(&self, ctm: moli_layout::PaintTransform2D) -> PaintSource {
        let mut stops = self.stops.borrow().clone();
        stops.sort_by(|a, b| a.0.partial_cmp(&b.0).expect("finite gradient offsets"));
        PaintSource::Gradient(GradientSnapshot {
            geometry: self.geometry,
            inverse: kurbo::Affine::new(ctm.coefficients).inverse(),
            stops,
        })
    }
}

pub(super) enum PaintSource {
    Pattern(PatternSampler),
    Gradient(GradientSnapshot),
}

impl PaintSource {
    pub(super) fn composite_row(
        &self,
        dst: &mut [[u8; 4]],
        x: u32,
        y: u32,
        op: CompositeOperation,
        coverage: impl Fn(usize) -> u8,
    ) {
        match self {
            Self::Pattern(pattern) => pattern.composite_row(dst, x, y, op, coverage),
            Self::Gradient(gradient) => {
                for (i, pixel) in dst.iter_mut().enumerate() {
                    let center =
                        kurbo::Point::new(f64::from(x) + i as f64 + 0.5, f64::from(y) + 0.5);
                    let mut color = gradient
                        .geometry
                        .parameter(gradient.inverse * center)
                        .map_or([0.0; 4], |t| gradient.color(t));
                    color[3] *= f32::from(coverage(i)) / 255.0;
                    *pixel = op.apply_rgba8(*pixel, color.map(cssparser::color::clamp_unit_f32));
                }
            }
        }
    }
}

pub(super) struct GradientSnapshot {
    geometry: Geometry,
    inverse: kurbo::Affine,
    stops: Vec<(f64, [f32; 4])>,
}

impl GradientSnapshot {
    fn color(&self, t: f64) -> [f32; 4] {
        if self.stops.is_empty() {
            return [0.0; 4];
        }
        let index = self.stops.partition_point(|(offset, _)| *offset <= t);
        if index == 0 {
            return self.stops[0].1;
        }
        if index == self.stops.len() {
            return self.stops[index - 1].1;
        }
        let (left, a) = self.stops[index - 1];
        let (right, b) = self.stops[index];
        let progress = ((t - left) / (right - left)) as f32;
        // HTML specifies independent color and alpha interpolation, without
        // premultiplication, in the receiving context's color space.
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * progress)
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CanvasGradient, enumerable)]
struct GradientPrototypeDeclaration {
    #[webapi(method = "addColorStop", length = 2, callback = add_color_stop)]
    add_color_stop: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    GradientPrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

fn add_color_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((offset, color)) = moli_webapi::canvas_gradient::parse_color_stop(scope, &args) else {
        return;
    };
    let Some(object) = web_api_object_target(scope, args.this()) else {
        return;
    };
    let Some(data) = gradient_state(scope, object) else {
        return;
    };
    let parsed = moli_css_parse::parse_absolute_css_color(&color)
        .unwrap_or(style::color::AbsoluteColor::BLACK);
    data.stops
        .borrow_mut()
        .push((offset, super::color::canvas_srgb_components(parsed)));
}
