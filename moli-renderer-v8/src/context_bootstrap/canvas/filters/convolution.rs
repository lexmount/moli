//! Canvas convolveMatrix uses the feConvolveMatrix coordinate convention:
//! the kernel is rotated 180 degrees before sampling the source image.

use super::FilteredPixels;
use crate::webidl::{self, Context, WebIdlError};
use moli_canvas::AlphaMode;

enum Edge {
    Duplicate,
    Wrap,
    None,
}

impl Edge {
    fn index(&self, value: i64, size: usize) -> Option<usize> {
        let size = size as i64;
        match self {
            Self::Duplicate => Some(value.clamp(0, size - 1) as usize),
            Self::Wrap => Some(value.rem_euclid(size) as usize),
            Self::None => (0..size).contains(&value).then_some(value as usize),
        }
    }
}

pub(super) struct Convolution {
    weights: Vec<f32>,
    columns: usize,
    target: [i64; 2],
    edge: Edge,
    divisor: f64,
    bias: f64,
    preserve_alpha: bool,
}

impl Convolution {
    pub(super) fn parse<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        context: Context,
    ) -> Result<Option<Self>, WebIdlError> {
        type Matrix = webidl::Sequence<webidl::Sequence<webidl::Float>>;
        let kernel = webidl::optional_member::<Matrix>(scope, object, "kernelMatrix", context)?
            .ok_or_else(|| WebIdlError::missing_required(context))?
            .0;
        let rows = kernel.len();
        let columns = kernel.first().map_or(0, |row| row.0.len());
        // A single empty row represents the empty filter. Multiple empty
        // rows or inconsistent row lengths do not define a rectangle.
        if rows == 1 && columns == 0 {
            return Ok(None);
        }
        if columns == 0 || kernel.iter().any(|row| row.0.len() != columns) {
            return Err(WebIdlError::custom_message(
                "kernelMatrix must contain equally sized rows.",
            ));
        }
        let divisor = webidl::optional_member::<webidl::Double>(scope, object, "divisor", context)?
            .map_or(1.0, |v| v.0);
        if divisor == 0.0 {
            return Err(WebIdlError::custom_message(
                "A convolution divisor must be nonzero.",
            ));
        }
        let bias = webidl::optional_member::<webidl::Double>(scope, object, "bias", context)?
            .map_or(0.0, |v| v.0);
        let mut target = [0; 2];
        for (coordinate, (key, size)) in target
            .iter_mut()
            .zip([("targetX", columns), ("targetY", rows)])
        {
            *coordinate = webidl::optional_member::<webidl::Short>(scope, object, key, context)?
                .map_or((size / 2) as i64, |v| i64::from(v.0));
            if !(0..size as i64).contains(coordinate) {
                return Err(WebIdlError::custom_message(
                    "The convolution target must be inside the kernel.",
                ));
            }
        }
        let edge =
            webidl::optional_member::<webidl::DomString>(scope, object, "edgeMode", context)?;
        let edge = match edge.as_ref().map(|value| value.0.as_str()) {
            None | Some("duplicate") => Edge::Duplicate,
            Some("wrap") => Edge::Wrap,
            Some("none") => Edge::None,
            _ => {
                return Err(WebIdlError::cannot_convert(
                    context,
                    "convolution edge mode",
                ));
            }
        };
        let preserve_alpha =
            webidl::optional_member::<webidl::Boolean>(scope, object, "preserveAlpha", context)?
                .is_some_and(|v| v.0);
        let weights = kernel
            .into_iter()
            .rev()
            .flat_map(|row| row.0.into_iter().rev().map(|value| value.0))
            .collect();
        Ok(Some(Self {
            weights,
            columns,
            target,
            edge,
            divisor,
            bias,
            preserve_alpha,
        }))
    }

    pub(super) fn apply(&self, image: &mut FilteredPixels) {
        let width = image.width as usize;
        let height = image.height as usize;
        // Never feed a modified pixel back to a later sample of this kernel.
        let mut source = image.pixels.clone();
        if self.preserve_alpha {
            for pixel in &mut source {
                *pixel = AlphaMode::Premultiplied.convert_pixel(*pixel, AlphaMode::Straight);
            }
        }
        for (i, dst) in image.pixels.iter_mut().enumerate() {
            let x = (i % width) as i64 - self.target[0];
            let y = (i / width) as i64 - self.target[1];
            let mut sum = [0.0f64; 4];
            for (row, weights) in self.weights.chunks_exact(self.columns).enumerate() {
                let Some(sy) = self.edge.index(y + row as i64, height) else {
                    continue;
                };
                for (column, &weight) in weights.iter().enumerate() {
                    if weight == 0.0 {
                        continue;
                    }
                    let Some(sx) = self.edge.index(x + column as i64, width) else {
                        continue;
                    };
                    for (acc, value) in sum.iter_mut().zip(source[sy * width + sx]) {
                        *acc += f64::from(value) * f64::from(weight);
                    }
                }
            }
            let alpha = if self.preserve_alpha {
                f64::from(source[i][3])
            } else {
                (sum[3] / self.divisor + self.bias).clamp(0.0, 1.0)
            };
            if !alpha.is_finite() || alpha <= 0.0 {
                *dst = [0.0; 4];
                continue;
            }
            for (channel, value) in dst[..3].iter_mut().zip(sum) {
                let value = value / self.divisor;
                let premultiplied = if self.preserve_alpha {
                    (value + self.bias) * alpha
                } else {
                    value + self.bias * alpha
                };
                *channel = premultiplied.clamp(0.0, alpha) as f32;
            }
            dst[3] = alpha as f32;
        }
    }
}
