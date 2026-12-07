//! Separable Gaussian coverage for a compact shadow mask.

#[derive(Clone, Copy, PartialEq)]
pub(super) enum MaskBlur {
    Small(f64),
    Boxes(usize),
}

impl MaskBlur {
    pub(super) fn new(sigma: f64) -> Option<Self> {
        // The large-blur windows and their summed 8-bit coverage must fit
        // in a u32. Use the same supported sigma range as Skia's CPU blur.
        if !(0.0..=135.0).contains(&sigma) || sigma == 0.0 {
            return None;
        }
        if sigma < 2.0 {
            Some(Self::Small(sigma))
        } else {
            // SVG's three-box Gaussian approximation, also used by Skia.
            let window = (sigma * (0.75 * std::f64::consts::TAU.sqrt())).round() as usize;
            Some(Self::Boxes(window))
        }
    }

    pub(super) fn radius(self) -> usize {
        match self {
            Self::Small(sigma) => (3.0 * sigma).ceil() as usize,
            Self::Boxes(window) => (window - 1) / 2 + 2 * (window / 2),
        }
    }

    pub(super) fn apply(self, alpha: &mut [u8], width: usize, height: usize) {
        match self {
            Self::Small(sigma) => {
                let weights = discrete_gaussian(sigma, self.radius());
                if weights.len() > 1 {
                    blur_axes(alpha, width, height, |src, dst| {
                        gaussian_row(src, dst, &weights)
                    });
                }
            }
            Self::Boxes(window) => {
                let mut first = vec![0; width.max(height)];
                let mut second = first.clone();
                let left = (window - 1) / 2;
                let right = window / 2;
                let divisor = (window * window * (2 * right + 1)) as u32;
                blur_axes(alpha, width, height, |src, dst| {
                    let a = &mut first[..src.len()];
                    let b = &mut second[..src.len()];
                    for (dst, &coverage) in a.iter_mut().zip(src) {
                        *dst = u32::from(coverage);
                    }
                    box_sums(a, b, left, right);
                    box_sums(b, a, right, left);
                    box_sums(a, b, right, right);
                    for (dst, &total) in dst.iter_mut().zip(b.iter()) {
                        *dst = ((total + divisor / 2) / divisor) as u8;
                    }
                });
            }
        }
    }
}

fn blur_axes(
    alpha: &mut [u8],
    width: usize,
    height: usize,
    mut blur_row: impl FnMut(&[u8], &mut [u8]),
) {
    let mut intermediate = vec![0; alpha.len()];
    let mut line = vec![0; width.max(height)];
    for (y, row) in alpha.chunks_exact(width).enumerate() {
        blur_row(row, &mut line[..width]);
        for (x, &value) in line[..width].iter().enumerate() {
            intermediate[x * height + y] = value;
        }
    }
    for (x, column) in intermediate.chunks_exact(height).enumerate() {
        blur_row(column, &mut line[..height]);
        for (y, &value) in line[..height].iter().enumerate() {
            alpha[y * width + x] = value;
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
