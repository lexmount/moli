//! Channel functions shared by CanvasFilter and beginLayer.
//! https://www.w3.org/TR/filter-effects-1/#feComponentTransferElement

use super::FilteredPixels;
use crate::webidl::{self, Context, WebIdlError};
use moli_canvas::AlphaMode;

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "CanvasFilter")]
struct FunctionOptions {
    #[webidl(default = 1.0)]
    slope: f32,
    #[webidl(default = 0.0)]
    intercept: f32,
    #[webidl(default = 1.0)]
    amplitude: f32,
    #[webidl(default = 1.0)]
    exponent: f32,
    #[webidl(default = 0.0)]
    offset: f32,
    #[webidl(name = "type")]
    kind: Option<String>,
    #[webidl(sequence, converter = "float", default = Vec::new())]
    table_values: Vec<f32>,
}

enum Function {
    Identity,
    Table(Vec<f32>),
    Discrete(Vec<f32>),
    Linear {
        slope: f32,
        intercept: f32,
    },
    Gamma {
        amplitude: f32,
        exponent: f32,
        offset: f32,
    },
}

impl Function {
    fn from_options(options: FunctionOptions) -> Self {
        match options.kind.as_deref() {
            Some("table") if !options.table_values.is_empty() => Self::Table(options.table_values),
            Some("discrete") if !options.table_values.is_empty() => {
                Self::Discrete(options.table_values)
            }
            Some("linear") => Self::Linear {
                slope: options.slope,
                intercept: options.intercept,
            },
            Some("gamma") => Self::Gamma {
                amplitude: options.amplitude,
                exponent: options.exponent,
                offset: options.offset,
            },
            _ => Self::Identity,
        }
    }

    fn map(&self, value: f32) -> f32 {
        let c = value.clamp(0.0, 1.0);
        match self {
            Self::Identity => return value,
            Self::Table(values) => {
                let last = values.len() - 1;
                let position = f64::from(c) * last as f64;
                let i = position as usize;
                if i == last {
                    values[last]
                } else {
                    let t = position.fract() as f32;
                    values[i] * (1.0 - t) + values[i + 1] * t
                }
            }
            Self::Discrete(values) => {
                let i = (f64::from(c) * values.len() as f64) as usize;
                values[i.min(values.len() - 1)]
            }
            Self::Linear { slope, intercept } => slope * c + intercept,
            Self::Gamma {
                amplitude,
                exponent,
                offset,
            } => amplitude * c.powf(*exponent) + offset,
        }
        .clamp(0.0, 1.0)
    }
}

pub(super) struct ComponentTransfer([Function; 4]);

impl ComponentTransfer {
    pub(super) fn parse<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        context: Context,
    ) -> Result<Self, WebIdlError> {
        let mut channels = [const { Function::Identity }; 4];
        for (channel, key) in channels
            .iter_mut()
            .zip(["funcR", "funcG", "funcB", "funcA"])
        {
            if let Some(value) = webidl::property_result(scope, object, key, context)?
                && let Ok(function) = v8::Local::<v8::Object>::try_from(value)
            {
                *channel =
                    Function::from_options(webidl::parse_dictionary_object(scope, function)?);
            }
        }
        Ok(Self(channels))
    }

    pub(super) fn apply(&self, image: &mut FilteredPixels) {
        for pixel in &mut image.pixels {
            // Compute each component from the original straight color, then
            // premultiply RGB by the newly mapped alpha.
            let mut color = AlphaMode::Premultiplied.convert_pixel(*pixel, AlphaMode::Straight);
            for (value, function) in color.iter_mut().zip(&self.0) {
                *value = function.map(*value);
            }
            *pixel = AlphaMode::Straight.convert_pixel(color, AlphaMode::Premultiplied);
        }
    }
}
