//! Source bounds and straight RGBA reference filters for CPU fallback.

use crate::geometry::{finite_nonnegative, finite_or_zero};
use moli_layout::PaintFilter;
use peniko::kurbo::{Affine, Rect, Vec2};

pub(super) fn filter_input_bounds(
    output: Rect,
    filters: &[PaintFilter],
    transform: Affine,
) -> Rect {
    filters.iter().rev().fold(output, |bounds, filter| {
        stage_input_bounds(bounds, filter, transform)
    })
}

fn stage_input_bounds(output: Rect, filter: &PaintFilter, transform: Affine) -> Rect {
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
    // The device-space blur is the projection onto each output axis.
    // A tall blur under non-uniform scale can sample far below the viewport.
    let extent = 3.0 * f64::from(finite_nonnegative(blur));
    let mut radius_x = extent * a.hypot(c);
    let mut radius_y = extent * b.hypot(d);
    // Vello's shadow alpha is blurred with one kernel on both axes.
    if matches!(filter, PaintFilter::DropShadow { .. }) {
        radius_x = (radius_x + radius_y) * 0.5;
        radius_y = radius_x;
    }
    let (x, y) = (f64::from(x), f64::from(y));
    let offset = Vec2::new(a * x + c * y, b * x + d * y);
    let input = output
        .union(output - offset)
        .inflate(radius_x, radius_y)
        .expand();
    if input.is_finite() { input } else { output }
}

/// Row-major 4 by 5 transform operating on straight RGBA. RGB-only filters
/// preserve the alpha channel. Opacity and spatial filters are separate passes.
pub fn color_filter_matrix(filter: &PaintFilter) -> Option<[f32; 20]> {
    if matches!(filter, PaintFilter::Opacity(_)) {
        return None;
    }
    crate::scene::color_matrix(filter).map(|matrix| matrix.0)
}

pub(super) fn apply_software_color_filter(rgba: &mut [u8], filter: &PaintFilter) {
    if let PaintFilter::LuminanceToAlpha { linear_rgb } = *filter {
        apply_luminance_to_alpha(rgba, linear_rgb);
    } else if let Some(matrix) = crate::scene::color_matrix(filter) {
        apply_color_matrix(rgba, &matrix.0);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_input_tracks_each_transformed_axis() {
        let output = Rect::new(0., 0., 40., 20.);
        let blur = PaintFilter::Blur(2.);
        let stretched = Affine::scale_non_uniform(1., 4.);
        assert_eq!(
            stage_input_bounds(output, &blur, stretched),
            output.inflate(6., 24.)
        );
        let rotated = Affine::new([0., 1., -4., 0., 200., 10.]);
        assert_eq!(
            stage_input_bounds(output, &blur, rotated),
            output.inflate(24., 6.)
        );
    }

    #[test]
    fn paint_rgb_matrices_match_the_software_filters_on_translucent_pixels() {
        for filter in [
            PaintFilter::Brightness(1.2),
            PaintFilter::Contrast(0.7),
            PaintFilter::Grayscale(0.4),
            PaintFilter::HueRotate(0.5),
            PaintFilter::Invert(0.2),
            PaintFilter::Saturate(0.8),
            PaintFilter::Sepia(0.5),
        ] {
            let matrix = crate::color_filter_matrix(&filter).unwrap();
            assert_eq!(matrix[15..], [0., 0., 0., 1., 0.]);
            let mut reference = [44, 80, 177, 122];
            let mut transformed = reference;
            apply_software_color_filter(&mut reference, &filter);
            apply_color_matrix(&mut transformed, &matrix);
            assert_eq!(transformed, reference);
            assert_eq!(transformed[3], 122);
        }
        for filter in [
            PaintFilter::Blur(1.),
            PaintFilter::Opacity(0.3),
            PaintFilter::LuminanceToAlpha { linear_rgb: true },
        ] {
            assert!(crate::color_filter_matrix(&filter).is_none());
        }
    }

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
