//! Canvas convolveMatrix uses the feConvolveMatrix coordinate convention:
//! the kernel is rotated 180 degrees before sampling the source image.

/// Behavior for samples outside the input rectangle.
#[derive(Clone, Copy, Debug)]
pub enum Edge {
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

/// A validated, pre-rotated Filter Effects convolution kernel.
#[derive(Clone, Debug)]
pub struct Convolution {
    weights: Vec<f32>,
    columns: usize,
    target: [i64; 2],
    edge: Edge,
    divisor: f64,
    bias: f64,
    preserve_alpha: bool,
}

impl Convolution {
    /// Supply row-major weights in their authored order and a zero-based target.
    pub fn new(
        rows: &[&[f32]],
        target: [usize; 2],
        edge: Edge,
        divisor: f64,
        bias: f64,
        preserve_alpha: bool,
    ) -> Option<Self> {
        let columns = rows.first()?.len();
        if target[0] >= columns
            || target[1] >= rows.len()
            || divisor == 0.0
            || !divisor.is_finite()
            || !bias.is_finite()
            || rows
                .iter()
                .any(|row| row.len() != columns || row.iter().any(|v| !v.is_finite()))
        {
            return None;
        }
        let mut weights = Vec::new();
        weights
            .try_reserve_exact(columns.checked_mul(rows.len())?)
            .ok()?;
        weights.extend(rows.iter().rev().flat_map(|row| row.iter().rev().copied()));
        Some(Self {
            weights,
            columns,
            target: target.map(|n| n as i64),
            edge,
            divisor,
            bias,
            preserve_alpha,
        })
    }

    /// Filter a premultiplied RGBA surface in place. The source is frozen for the whole pass.
    pub fn apply(&self, pixels: &mut [[f32; 4]], size: [u32; 2]) -> Option<()> {
        let [width, height] = size.map(|n| n as usize);
        if width == 0 || height == 0 || width.checked_mul(height)? != pixels.len() {
            return None;
        }
        let mut source = Vec::new();
        source.try_reserve_exact(pixels.len()).ok()?;
        source.extend_from_slice(pixels);
        if self.preserve_alpha {
            for [r, g, b, a] in &mut source {
                if *a > 0.0 {
                    *r /= *a;
                    *g /= *a;
                    *b /= *a;
                }
            }
        }
        for (i, dst) in pixels.iter_mut().enumerate() {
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
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const R: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
    const G: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
    const B: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

    #[test]
    fn convolution_rotates_rectangular_kernels_and_uses_a_frozen_source() {
        for (edge, first) in [
            (Edge::Duplicate, R),
            (Edge::Wrap, B),
            (Edge::None, [0.0; 4]),
        ] {
            for (kernel, size, target) in [
                (vec![&[0.0, 1.0][..]], [3, 1], [1, 0]),
                (vec![&[0.0][..], &[1.0][..]], [1, 3], [0, 1]),
            ] {
                let filter = Convolution::new(&kernel, target, edge, 1.0, 0.0, false).unwrap();
                let mut pixels = [R, G, B];
                filter.apply(&mut pixels, size).unwrap();
                assert_eq!(pixels, [first, R, G]);
            }
        }
    }

    #[test]
    fn convolution_validates_geometry_and_preserves_partial_alpha() {
        let kernel = |rows: &[&[f32]], divisor| {
            Convolution::new(rows, [0, 0], Edge::Duplicate, divisor, 0.25, true)
        };
        assert!(kernel(&[&[]], 1.0).is_none());
        assert!(kernel(&[&[1.0, 0.0], &[0.0]], 1.0).is_none());
        assert!(kernel(&[&[1.0]], 0.0).is_none());
        let filter = kernel(&[&[1.0]], 2.0).unwrap();
        let mut pixels = [[0.5, 0.25, 0.0, 0.5], [0.0; 4]];
        assert_eq!(filter.apply(&mut pixels, [2, 2]), None);
        filter.apply(&mut pixels, [2, 1]).unwrap();
        assert_eq!(pixels, [[0.375, 0.25, 0.125, 0.5], [0.0; 4]]);
    }
}
