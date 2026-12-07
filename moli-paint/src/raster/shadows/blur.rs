//! Separable Gaussian coverage for a compact shadow mask.

#[derive(Clone, Copy, PartialEq)]
pub(super) enum MaskBlur {
    Small(f64),
    Boxes(usize),
}

impl MaskBlur {
    pub(super) fn new(sigma: f64) -> Self {
        // The large-blur windows and their summed 8-bit coverage must fit
        // in a u32. Cap each axis at Skia's CPU sigma limit regardless of
        // cache admission, tile size, or the area being repainted.
        let sigma = sigma.min(135.0);
        if sigma < 2.0 {
            Self::Small(sigma)
        } else {
            // SVG's three-box Gaussian approximation, also used by Skia.
            let window = (sigma * (0.75 * std::f64::consts::TAU.sqrt())).round() as usize;
            Self::Boxes(window)
        }
    }

    pub(super) fn radius(self) -> usize {
        match self {
            Self::Small(sigma) => (3.0 * sigma).ceil() as usize,
            Self::Boxes(window) => (window - 1) / 2 + 2 * (window / 2),
        }
    }

    pub(super) fn apply(self, vertical: Self, alpha: &mut [u8], width: usize, height: usize) {
        if self.radius() == 0 && vertical.radius() == 0 {
            return;
        }
        let mut intermediate = vec![0; alpha.len()];
        self.blur_transposed(alpha, &mut intermediate, width, height);
        vertical.blur_transposed(&intermediate, alpha, height, width);
    }

    fn blur_transposed(self, src: &[u8], dst: &mut [u8], width: usize, height: usize) {
        match self {
            Self::Small(sigma) => {
                let weights = discrete_gaussian(sigma, self.radius());
                transpose_rows(src, dst, width, height, |src, dst| {
                    gaussian_row(src, dst, &weights)
                });
            }
            Self::Boxes(window) => {
                let mut first = vec![0; width];
                let mut second = first.clone();
                let left = (window - 1) / 2;
                let right = window / 2;
                let divisor = (window * window * (2 * right + 1)) as u32;
                transpose_rows(src, dst, width, height, |src, dst| {
                    for (dst, &coverage) in first.iter_mut().zip(src) {
                        *dst = u32::from(coverage);
                    }
                    box_sums(&first, &mut second, left, right);
                    box_sums(&second, &mut first, right, left);
                    box_sums(&first, &mut second, right, right);
                    for (dst, &total) in dst.iter_mut().zip(&second) {
                        *dst = ((total + divisor / 2) / divisor) as u8;
                    }
                });
            }
        }
    }
}

fn transpose_rows(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    mut blur_row: impl FnMut(&[u8], &mut [u8]),
) {
    let mut line = vec![0; width];
    for (y, row) in src.chunks_exact(width).enumerate() {
        blur_row(row, &mut line);
        for (x, &value) in line.iter().enumerate() {
            dst[x * height + y] = value;
        }
    }
}

fn box_sums(src: &[u32], dst: &mut [u32], left: usize, right: usize) {
    let mut sum = src.iter().take(right + 1).sum::<u32>();
    for (index, dst) in dst.iter_mut().enumerate() {
        *dst = sum;
        if index >= left {
            sum -= src[index - left];
        }
        if let Some(&next) = src.get(index + right + 1) {
            sum += next;
        }
    }
}

/// Evaluate the symmetric discrete Gaussian e^-variance * I_n(variance).
/// For these small variances the positive power series converges quickly.
fn discrete_gaussian(sigma: f64, radius: usize) -> Vec<f64> {
    let variance = sigma * sigma;
    let half = variance * 0.5;
    let mut leading = (-variance).exp();
    let mut weights = Vec::with_capacity(radius + 1);
    for n in 0..=radius {
        let mut term = leading;
        let mut value = term;
        let mut k = 1;
        while term > 1e-8 {
            term *= half * half / (k * (k + n)) as f64;
            value += term;
            k += 1;
        }
        if n > 0 && value <= 0.01 {
            break;
        }
        weights.push(value);
        leading *= half / (n + 1) as f64;
    }
    let total = weights[0] + 2.0 * weights[1..].iter().sum::<f64>();
    for weight in &mut weights {
        *weight /= total;
    }
    weights
}

fn gaussian_row(src: &[u8], dst: &mut [u8], weights: &[f64]) {
    for (index, (src_value, dst)) in src.iter().zip(dst).enumerate() {
        let mut value = f64::from(*src_value) * weights[0];
        for (offset, &weight) in weights.iter().enumerate().skip(1) {
            let before = index.checked_sub(offset).map_or(0, |i| src[i]);
            let after = src.get(index + offset).copied().unwrap_or_default();
            value += f64::from(u16::from(before) + u16::from(after)) * weight;
        }
        *dst = value.round() as u8;
    }
}
