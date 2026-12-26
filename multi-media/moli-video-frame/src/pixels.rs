use std::ops::Range;

use super::{ColorSpace, FrameInfo, Matrix, PixelFormat, Primaries, Rect, RgbColorSpace, Transfer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelError {
    UnsupportedHdr,
    InvalidLayout,
    TooLarge,
    Allocation,
}

impl FrameInfo {
    /// Borrow the visible pixels directly when drawing requires no transformation.
    pub fn packed_rgba_range(&self, byte_length: usize, max_bytes: usize) -> Option<Range<usize>> {
        let visible = self.visible;
        if self.format != PixelFormat::Rgba
            || !self.color_space.has_srgb_encoding()
            || self.needs_orientation()
            || (visible.width, visible.height) != (self.display_width, self.display_height)
        {
            return None;
        }
        let plane = self.layout.first()?;
        let row_bytes = (visible.width as usize).checked_mul(4)?;
        let stride = plane.stride as usize;
        if stride != row_bytes {
            return None;
        }
        let start = (plane.offset as usize)
            .checked_add((visible.y as usize).checked_mul(stride)?)?
            .checked_add((visible.x as usize).checked_mul(4)?)?;
        let size = row_bytes.checked_mul(visible.height as usize)?;
        if size > max_bytes {
            return None;
        }
        let end = start.checked_add(size)?;
        (end <= byte_length).then_some(start..end)
    }

    /// Export a coded rectangle, ignoring display orientation and scaling.
    pub fn copy_rgb(
        &self,
        data: &[u8],
        rect: Rect,
        format: PixelFormat,
        destination: RgbColorSpace,
        max_bytes: usize,
    ) -> Result<Vec<u8>, PixelError> {
        self.convert(data, rect, format, destination, max_bytes, (0, false), None)
    }

    /// Convert and orient in a single pass. Display scaling is left to the canvas.
    pub fn oriented_rgba(
        &self,
        data: &[u8],
        max_bytes: usize,
    ) -> Result<(Vec<u8>, u32, u32), PixelError> {
        let pixels = self.convert(
            data,
            self.visible,
            PixelFormat::Rgba,
            RgbColorSpace::Srgb,
            max_bytes,
            (self.rotation, self.flip),
            None,
        )?;
        let (width, height) = if self.rotation.is_multiple_of(180) {
            (self.visible.width, self.visible.height)
        } else {
            (self.visible.height, self.visible.width)
        };
        Ok((pixels, width, height))
    }

    /// Convert a decoded frame to unscaled sRGB using the source profile when
    /// its primaries are outside the WebCodecs enumeration.
    pub fn visible_rgba(
        &self,
        data: &[u8],
        max_bytes: usize,
        rgb_to_xyz: Option<[[f64; 3]; 3]>,
    ) -> Result<Vec<u8>, PixelError> {
        self.convert(
            data,
            self.visible,
            PixelFormat::Rgba,
            RgbColorSpace::Srgb,
            max_bytes,
            (0, false),
            rgb_to_xyz,
        )
    }

    fn convert(
        &self,
        data: &[u8],
        rect: Rect,
        format: PixelFormat,
        destination: RgbColorSpace,
        max_bytes: usize,
        (rotation, flip): (u32, bool),
        rgb_to_xyz: Option<[[f64; 3]; 3]>,
    ) -> Result<Vec<u8>, PixelError> {
        if matches!(
            self.color_space.transfer,
            Some(Transfer::Pq | Transfer::Hlg)
        ) {
            return Err(PixelError::UnsupportedHdr);
        }
        if !format.rgb()
            || self.validate(data.len()).is_err()
            || rect.validate(self.coded_rect(), self.format).is_err()
        {
            return Err(PixelError::InvalidLayout);
        }
        let size = (rect.width as usize)
            .checked_mul(rect.height as usize)
            .and_then(|len| len.checked_mul(4))
            .filter(|&len| len <= max_bytes)
            .ok_or(PixelError::TooLarge)?;
        let mut output = Vec::new();
        output
            .try_reserve_exact(size)
            .map_err(|_| PixelError::Allocation)?;
        output.resize(size, 0);
        let output_width = if rotation.is_multiple_of(180) {
            rect.width
        } else {
            rect.height
        };
        let specs = self.format.planes();
        let depth = self.format.depth();
        let max = ((1u32 << depth) - 1) as f64;
        let planar_rgb = matches!(self.color_space.matrix, Some(Matrix::Rgb))
            && specs.len() >= 3
            && specs[1].width == 1
            && specs[1].height == 1;
        let identity_color = rgb_to_xyz.is_none()
            && (self.format.rgb() || planar_rgb)
            && matches!(destination, RgbColorSpace::Srgb)
            && self.color_space.has_srgb_encoding();
        for y in 0..rect.height {
            for x in 0..rect.width {
                let sx = x + rect.x;
                let sy = y + rect.y;
                let sample = |plane: usize, component: usize| {
                    let spec = specs[plane];
                    let layout = self.layout[plane];
                    let pos = layout.offset as usize
                        + (sy / spec.height) as usize * layout.stride as usize
                        + (sx / spec.width) as usize * spec.bytes as usize
                        + component;
                    if depth == 8 {
                        data[pos] as f64
                    } else {
                        u16::from_le_bytes([data[pos], data[pos + 1]]) as f64
                    }
                };
                let (mut rgb, alpha) = if self.format.rgb() {
                    let offset = self.layout[0].offset as usize
                        + sy as usize * self.layout[0].stride as usize
                        + sx as usize * 4;
                    let p = &data[offset..offset + 4];
                    let rgb = if matches!(self.format, PixelFormat::Bgra | PixelFormat::Bgrx) {
                        [p[2], p[1], p[0]]
                    } else {
                        [p[0], p[1], p[2]]
                    };
                    (
                        rgb.map(|v| v as f64 / 255.0),
                        if self.format.has_alpha() { p[3] } else { 255 },
                    )
                } else {
                    let factor = (1u32 << (depth - 8)) as f64;
                    let full = self.color_space.full_range.unwrap_or(false);
                    let component = |plane| {
                        let value = sample(plane, 0);
                        if full {
                            value / max
                        } else {
                            (value - 16.0 * factor) / (219.0 * factor)
                        }
                    };
                    let rgb = if planar_rgb {
                        // H.273 identity matrix stores G, B and R in the three planes.
                        [component(2), component(0), component(1)]
                    } else {
                        let (kr, kb) = match self.color_space.matrix {
                            Some(Matrix::Bt470Bg | Matrix::Smpte170M) => (0.299, 0.114),
                            Some(Matrix::Bt2020Ncl) => (0.2627, 0.0593),
                            _ => (0.2126, 0.0722),
                        };
                        let luma = component(0);
                        let chroma = if self.format == PixelFormat::NV12 {
                            [sample(1, 0), sample(1, 1)]
                        } else {
                            [sample(1, 0), sample(2, 0)]
                        };
                        let [u, v] = chroma.map(|v| {
                            (v - 128.0 * factor) / if full { max } else { 224.0 * factor }
                        });
                        let r = luma + 2.0 * (1.0 - kr) * v;
                        let b = luma + 2.0 * (1.0 - kb) * u;
                        let g = (luma - kr * r - kb * b) / (1.0 - kr - kb);
                        [r, g, b]
                    };
                    (
                        rgb,
                        if self.format.has_alpha() {
                            (sample(3, 0) / max * 255.0).round().clamp(0.0, 255.0) as u8
                        } else {
                            255
                        },
                    )
                };

                if !identity_color {
                    rgb = convert_color(
                        rgb,
                        self.color_space,
                        self.format.rgb(),
                        destination,
                        rgb_to_xyz,
                    );
                }
                let mut p = rgb.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
                if matches!(format, PixelFormat::Bgra | PixelFormat::Bgrx) {
                    p.swap(0, 2);
                }
                let (mut dx, dy) = match rotation {
                    90 => (rect.height - 1 - y, x),
                    180 => (rect.width - 1 - x, rect.height - 1 - y),
                    270 => (y, rect.width - 1 - x),
                    _ => (x, y),
                };
                if flip {
                    dx = output_width - 1 - dx;
                }
                let offset = (dy as usize * output_width as usize + dx as usize) * 4;
                output[offset..offset + 3].copy_from_slice(&p);
                output[offset + 3] = if format.has_alpha() { alpha } else { 255 };
            }
        }

        Ok(output)
    }
}

fn convert_color(
    rgb: [f64; 3],
    color_space: ColorSpace,
    packed_rgb: bool,
    destination: RgbColorSpace,
    rgb_to_xyz: Option<[[f64; 3]; 3]>,
) -> [f64; 3] {
    let transfer = color_space.transfer.unwrap_or(if packed_rgb {
        Transfer::Iec61966_2_1
    } else {
        Transfer::Bt709
    });
    let linear = rgb.map(|v| match transfer {
        Transfer::Linear => v,
        Transfer::Iec61966_2_1 => {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        _ => {
            if v < 0.081 {
                v / 4.5
            } else {
                ((v + 0.099) / 1.099).powf(1.0 / 0.45)
            }
        }
    });
    // D65 matrices from CSS Color's linear-light RGB conversion.
    let to_xyz = rgb_to_xyz.unwrap_or(match color_space.primaries.unwrap_or(Primaries::Bt709) {
        Primaries::Bt2020 => [
            [0.636958, 0.144617, 0.168881],
            [0.262700, 0.677998, 0.059302],
            [0.0, 0.028073, 1.060985],
        ],
        Primaries::Smpte432 => [
            [0.486571, 0.265668, 0.198217],
            [0.228975, 0.691739, 0.079287],
            [0.0, 0.045113, 1.043944],
        ],
        Primaries::Smpte170M => [
            [0.393521, 0.365258, 0.191677],
            [0.212376, 0.701060, 0.086564],
            [0.018739, 0.111934, 0.958385],
        ],
        Primaries::Bt470Bg => [
            [0.430619, 0.341541, 0.178309],
            [0.222037, 0.706638, 0.071325],
            [0.020185, 0.129551, 0.939094],
        ],
        Primaries::Bt709 => [
            [0.412391, 0.357584, 0.180481],
            [0.212639, 0.715169, 0.072192],
            [0.019331, 0.119195, 0.950532],
        ],
    });
    let xyz = multiply(to_xyz, linear);
    let from_xyz = match destination {
        RgbColorSpace::Srgb => [
            [3.240970, -1.537383, -0.498611],
            [-0.969244, 1.875968, 0.041555],
            [0.055630, -0.203977, 1.056972],
        ],
        RgbColorSpace::DisplayP3 => [
            [2.493497, -0.931384, -0.402711],
            [-0.829489, 1.762664, 0.023625],
            [0.035846, -0.076172, 0.956885],
        ],
    };
    multiply(from_xyz, xyz).map(|v| {
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    })
}

fn multiply(matrix: [[f64; 3]; 3], values: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row.iter().zip(values).map(|(a, b)| a * b).sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PlaneLayout;

    fn crop() -> FrameInfo {
        FrameInfo {
            format: PixelFormat::Rgba,
            coded_width: 2,
            coded_height: 1,
            visible: Rect {
                x: 1,
                y: 0,
                width: 1,
                height: 1,
            },
            display_width: 1,
            display_height: 1,
            rotation: 0,
            flip: false,
            timestamp: 0,
            duration: None,
            color_space: ColorSpace::for_format(PixelFormat::Rgba),
            layout: vec![PlaneLayout {
                offset: 0,
                stride: 8,
            }],
        }
    }

    #[test]
    fn visible_rgba_uses_explicit_primaries_even_for_a_packed_crop() {
        // Swap the red and green columns of the sRGB to XYZ matrix.
        let primaries = [
            [0.357584, 0.412391, 0.180481],
            [0.715169, 0.212639, 0.072192],
            [0.119195, 0.019331, 0.950532],
        ];
        let pixels = [0, 0, 255, 255, 255, 0, 0, 120];
        let frame = crop();
        assert_eq!(
            frame.visible_rgba(&pixels, 4, None).unwrap(),
            [255, 0, 0, 120]
        );
        assert_eq!(
            frame.visible_rgba(&pixels, 4, Some(primaries)).unwrap(),
            [0, 255, 0, 120]
        );
        assert_eq!(
            frame.visible_rgba(&pixels, 3, Some(primaries)),
            Err(PixelError::TooLarge)
        );
    }
}
