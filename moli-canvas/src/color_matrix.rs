//! Color matrix filtering of premultiplied RGBA surfaces.

/// Apply a row-major 4 by 5 matrix to straight RGBA, then premultiply the result.
/// Each row uses the same input pixel, including its original alpha.
pub fn apply_color_matrix(pixels: &mut [[f32; 4]], matrix: &[f32; 20]) {
    let (rows, _) = matrix.as_chunks::<5>();
    for pixel in pixels {
        let [r, g, b, a] = *pixel;
        let [r, g, b] = if a > 0.0 {
            [r / a, g / a, b / a]
        } else {
            [0.0; 3]
        };
        let mut out = [0.0; 4];
        for (dst, row) in out.iter_mut().zip(rows) {
            *dst = (row[0] * r + row[1] * g + row[2] * b + row[3] * a + row[4]).clamp(0.0, 1.0);
        }
        let [r, g, b, a] = out;
        *pixel = [r * a, g * a, b * a, a];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_matrix_reorders_straight_channels_before_premultiplying_the_new_alpha() {
        let mut pixels = [[0.5, 0.25, 0.125, 0.5], [0.0; 4]];
        let mut matrix = [0.0; 20];
        matrix[2] = 1.0;
        matrix[5] = 1.0;
        matrix[11] = 1.0;
        matrix[18] = 0.5;
        apply_color_matrix(&mut pixels, &matrix);
        assert_eq!(pixels, [[0.0625, 0.25, 0.125, 0.25], [0.0; 4]]);
    }

    #[test]
    fn color_matrix_clamps_bias_and_does_not_restore_hidden_rgb() {
        let mut pixels = [[0.9, 0.0, 0.0, 0.0]];
        let mut matrix = [0.0; 20];
        matrix[0] = 1.0;
        matrix[9] = 2.0;
        matrix[14] = -1.0;
        matrix[19] = 0.5;
        apply_color_matrix(&mut pixels, &matrix);
        assert_eq!(pixels, [[0.0, 0.5, 0.0, 0.5]]);
    }
}
