use std::f64::consts::TAU;

#[derive(Clone, Copy, Default)]
pub(super) struct Complex {
    pub(super) re: f64,
    pub(super) im: f64,
}

// In-place radix-2 FFT. All callers use power-of-two window or table sizes.
pub(super) fn transform(values: &mut [Complex], inverse: bool) {
    let length = values.len();
    let shift = usize::BITS - length.trailing_zeros();
    for index in 1..length {
        let reversed = index.reverse_bits() >> shift;
        if index < reversed {
            values.swap(index, reversed);
        }
    }
    let direction = if inverse { 1.0 } else { -1.0 };
    let mut width = 2;
    while width <= length {
        let (step_sin, step_cos) = (direction * TAU / width as f64).sin_cos();
        for block in values.chunks_exact_mut(width) {
            let (left, right) = block.split_at_mut(width / 2);
            let (mut cos, mut sin) = (1.0, 0.0);
            for (even, odd) in left.iter_mut().zip(right) {
                let re = odd.re * cos - odd.im * sin;
                let im = odd.re * sin + odd.im * cos;
                *odd = Complex {
                    re: even.re - re,
                    im: even.im - im,
                };
                even.re += re;
                even.im += im;
                (cos, sin) = (
                    cos * step_cos - sin * step_sin,
                    sin * step_cos + cos * step_sin,
                );
            }
        }
        width *= 2;
    }
}

pub(in crate::web_audio) fn spectrum(samples: &[f32], size: usize, smoothing: f64) -> Vec<f32> {
    let mut values = vec![Complex::default(); size];
    let offset = size - samples.len();
    for (index, (&sample, value)) in samples.iter().zip(&mut values[offset..]).enumerate() {
        let theta = TAU * (offset + index) as f64 / size as f64;
        let window = 0.42 - 0.5 * theta.cos() + 0.08 * (2.0 * theta).cos();
        value.re = f64::from(sample) * window;
    }
    transform(&mut values, false);
    // The completed render can only supply one new analysis frame. The first
    // analysis starts with zero previous magnitudes, and the host caches it.
    let scale = (1.0 - smoothing) / size as f64;
    values[..size / 2]
        .iter()
        .map(|value| (20.0 * (value.re.hypot(value.im) * scale).log10()) as f32)
        .collect()
}
