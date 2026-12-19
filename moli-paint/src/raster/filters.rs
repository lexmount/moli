//! CSS filter backend adaptation.
//!
//! Conversion starts from Blitz d788124a's AnyRender filter mapping. Blur and
//! drop-shadow execute directly in the pinned Vello CPU 0.2 backend. The other
//! CSS color-only functions are applied to an isolated one-shot RGBA layer so
//! they share one complete matrix implementation instead of depending on the
//! backend's currently partial single-node filter coverage.

use crate::{
    geometry::{finite_nonnegative, finite_or_zero},
    scene::backend_filter,
};
use moli_layout::PaintFilter;
use peniko::kurbo::{Affine, Rect, Vec2};

pub(super) fn is_software_color_filter(filter: &PaintFilter) -> bool {
    backend_filter(filter).is_none()
}

pub(super) fn filter_input_bounds(output: Rect, filter: &PaintFilter, transform: Affine) -> Rect {
    let (blur, x, y) = match *filter {
        PaintFilter::Blur(blur) => (blur, 0.0, 0.0),
        PaintFilter::Offset(offset) => (0.0, finite_or_zero(offset.x), finite_or_zero(offset.y)),
        PaintFilter::DropShadow {
            offset,
            blur_radius,
            ..
        } => (
            blur_radius,
            finite_or_zero(offset.x),
            finite_or_zero(offset.y),
        ),
        _ => return output,
    };
    let [a, b, c, d, _, _] = transform.as_coeffs();
    // Vello scales sigma by the mean of the two singular values. The mean
    // column length bounds that scale, including for sheared layers.
    let blur_scale = (a.hypot(b) + c.hypot(d)) * 0.5;
    let radius = (3.0 * f64::from(finite_nonnegative(blur)) * blur_scale).ceil();
    let (x, y) = (f64::from(x), f64::from(y));
    let offset = Vec2::new(a * x + c * y, b * x + d * y);
    let input = output.union((output - offset).inflate(radius, radius));
    if input.is_finite() { input } else { output }
}

/// RGB filter matrix for use with straight-alpha channels. Opacity, spatial
/// filters and luminance-to-alpha use separate operations.
pub fn color_filter_matrix(filter: &PaintFilter) -> Option<[f32; 20]> {
    use anyrender::filters::color_transformation::ColorMatrix;

    let matrix = match *filter {
        PaintFilter::Brightness(amount) => rgb_linear_matrix(amount, 0.0),
        PaintFilter::Contrast(amount) => rgb_linear_matrix(amount, -(0.5 * amount) + 0.5),
        PaintFilter::Grayscale(amount) => ColorMatrix::grayscale(amount),
        PaintFilter::HueRotate(angle) => ColorMatrix::hue_rotate(angle),
        PaintFilter::Invert(amount) => rgb_linear_matrix(1.0 - 2.0 * amount, amount),
        PaintFilter::Saturate(amount) => ColorMatrix::saturate(amount),
        PaintFilter::Sepia(amount) => ColorMatrix::sepia(amount),
        _ => return None,
    };
    Some(matrix.0)
}

pub(super) fn apply_software_color_filter(rgba: &mut [u8], filter: &PaintFilter) {
    match *filter {
        PaintFilter::Opacity(amount) => {
            for [_, _, _, alpha] in rgba.as_chunks_mut::<4>().0 {
                let value = amount * (f32::from(*alpha) / 255.0);
                *alpha = (finite_or_zero(value).clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        PaintFilter::LuminanceToAlpha { linear_rgb } => apply_luminance_to_alpha(rgba, linear_rgb),
        _ => {
            if let Some(matrix) = color_filter_matrix(filter) {
                apply_color_matrix(rgba, &matrix);
            }
        }
    }
}

fn apply_luminance_to_alpha(rgba: &mut [u8], linear_rgb: bool) {
    let light: [f32; 256] = std::array::from_fn(|channel| {
        let value = channel as f32 / 255.0;
        if !linear_rgb {
            value
        } else if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let [red, green, blue, alpha] = *pixel;
        let luminance = 0.2126 * light[usize::from(red)]
            + 0.7152 * light[usize::from(green)]
            + 0.0722 * light[usize::from(blue)];
        *pixel = [0, 0, 0, (luminance * f32::from(alpha)).round() as u8];
    }
}

fn apply_color_matrix(rgba: &mut [u8], matrix: &[f32; 20]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let input = [
            f32::from(pixel[0]) / 255.0,
            f32::from(pixel[1]) / 255.0,
            f32::from(pixel[2]) / 255.0,
            f32::from(pixel[3]) / 255.0,
        ];
        for (channel, output_channel) in pixel.iter_mut().enumerate() {
            let row = channel * 5;
            let output = matrix[row] * input[0]
                + matrix[row + 1] * input[1]
                + matrix[row + 2] * input[2]
                + matrix[row + 3] * input[3]
                + matrix[row + 4];
            *output_channel = (finite_or_zero(output).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

fn rgb_linear_matrix(
    slope: f32,
    intercept: f32,
) -> anyrender::filters::color_transformation::ColorMatrix {
    anyrender::filters::color_transformation::ColorMatrix([
        slope, 0.0, 0.0, 0.0, intercept, 0.0, slope, 0.0, 0.0, intercept, 0.0, 0.0, slope, 0.0,
        intercept, 0.0, 0.0, 0.0, 1.0, 0.0,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_filter_matches_the_color_matrix_for_every_byte() {
        let mut reference = Vec::new();
        for byte in u8::MIN..=u8::MAX {
            reference.extend_from_slice(&[byte, u8::MAX - byte, byte.rotate_left(3), byte]);
        }
        for amount in [0.0, 0.01, 0.4, 0.5, 0.99, 1.0, 1.5, f32::NAN, f32::INFINITY] {
            let mut actual = reference.clone();
            let mut expected = reference.clone();
            apply_color_matrix(
                &mut expected,
                &[
                    1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
                    0.0, 0.0, amount, 0.0,
                ],
            );
            apply_software_color_filter(&mut actual, &PaintFilter::Opacity(amount));
            assert_eq!(actual, expected);
        }
    }
}
