use super::super::pixels::CanvasImage;
use super::{BitmapRejection, BitmapTaskResult};
use crate::webidl;
use moli_canvas::{ImageDataRect, ScaleFilter};
use std::str::FromStr;

#[derive(Clone, Copy, Default, strum::EnumString, webidl::WebIdlEnum)]
#[webidl(name = "ImageOrientation", parse_with = Self::parse)]
enum ImageOrientation {
    #[default]
    #[strum(serialize = "from-image")]
    FromImage,
    #[strum(serialize = "flipY")]
    FlipY,
}

impl ImageOrientation {
    fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }
}

#[derive(Clone, Copy, Default, strum::EnumString, webidl::WebIdlEnum)]
#[webidl(name = "PremultiplyAlpha", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
enum PremultiplyAlpha {
    None,
    Premultiply,
    #[default]
    Default,
}

impl PremultiplyAlpha {
    fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }
}

#[derive(Clone, Copy, Default, strum::EnumString, webidl::WebIdlEnum)]
#[webidl(name = "ColorSpaceConversion", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
enum ColorSpaceConversion {
    None,
    #[default]
    Default,
}

impl ColorSpaceConversion {
    fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }
}

#[derive(Clone, Copy, Default, strum::EnumString, webidl::WebIdlEnum)]
#[webidl(name = "ResizeQuality", parse_with = Self::parse)]
#[strum(serialize_all = "lowercase")]
enum ResizeQuality {
    Pixelated,
    #[default]
    Low,
    Medium,
    High,
}

impl ResizeQuality {
    fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "ImageBitmapOptions")]
pub(super) struct BitmapOptions {
    // Members are declared in Web IDL's observable lexicographic read order.
    #[webidl(name = "colorSpaceConversion", converter = "enum", default = ColorSpaceConversion::Default)]
    color_space_conversion: ColorSpaceConversion,
    #[webidl(converter = "enum", default = ImageOrientation::FromImage)]
    image_orientation: ImageOrientation,
    #[webidl(converter = "enum", default = PremultiplyAlpha::Default)]
    premultiply_alpha: PremultiplyAlpha,
    #[webidl(converter = "enforce_range_unsigned_long")]
    pub(super) resize_height: Option<u32>,
    #[webidl(converter = "enum", default = ResizeQuality::Low)]
    resize_quality: ResizeQuality,
    #[webidl(converter = "enforce_range_unsigned_long")]
    pub(super) resize_width: Option<u32>,
}

impl BitmapOptions {
    pub(super) fn color_conversion(&self) -> moli_image::ColorProfileConversion {
        match self.color_space_conversion {
            ColorSpaceConversion::Default => moli_image::ColorProfileConversion::Apply,
            ColorSpaceConversion::None => moli_image::ColorProfileConversion::Ignore,
        }
    }
}

pub(super) struct BitmapParameters {
    pub(super) crop: Option<[i32; 4]>,
    pub(super) options: BitmapOptions,
}

impl BitmapParameters {
    fn rectangle(&self, image_width: f64, image_height: f64) -> [f64; 4] {
        let [mut x, mut y, mut width, mut height] = self
            .crop
            .map(|crop| crop.map(f64::from))
            .unwrap_or([0.0, 0.0, image_width, image_height]);
        if width < 0.0 {
            x += width;
            width = -width;
        }
        if height < 0.0 {
            y += height;
            height = -height;
        }
        [x, y, width, height]
    }

    fn output_dimensions(&self, width: f64, height: f64) -> Result<(u32, u32), BitmapRejection> {
        let output = match (self.options.resize_width, self.options.resize_height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, (height * f64::from(w) / width).ceil() as u32),
            (None, Some(h)) => ((width * f64::from(h) / height).ceil() as u32, h),
            (None, None) => (width as u32, height as u32),
        };
        if output.0 == 0 || output.1 == 0 {
            return Err(BitmapRejection::InvalidState);
        }
        Ok(output)
    }

    pub(super) fn apply_svg(
        self,
        image: super::super::svg_source::SvgSource,
    ) -> Result<BitmapTaskResult, BitmapRejection> {
        let (source_width, source_height) = image.dimensions();
        if source_width == 0.0 || source_height == 0.0 {
            return Err(BitmapRejection::InvalidState);
        }
        let image = if image.has_natural_dimensions() {
            image.with_default_size(300.0, 150.0)
        } else {
            let (Some(width), Some(height)) =
                (self.options.resize_width, self.options.resize_height)
            else {
                return Err(BitmapRejection::InvalidState);
            };
            image.with_viewport(width as f32, height as f32)
        }
        .map_err(|_| BitmapRejection::InvalidState)?;
        let (width, height) = image.dimensions();
        let image_size = [width.round(), height.round()];
        let rectangle = self.rectangle(image_size[0], image_size[1]);
        let (width, height) = self.output_dimensions(rectangle[2], rectangle[3])?;
        let image = image
            .render_region(image_size, rectangle, width, height)
            .map_err(|_| BitmapRejection::InvalidState)?;
        Ok(self.finish(image))
    }

    pub(super) fn apply(self, image: CanvasImage) -> Result<BitmapTaskResult, BitmapRejection> {
        let image_width = image.pixels.width();
        let image_height = image.pixels.height();
        if image_width == 0 || image_height == 0 {
            return Err(BitmapRejection::InvalidState);
        }
        let [x, y, width, height] = self.rectangle(f64::from(image_width), f64::from(image_height));
        // Negative extents select the rectangle on the other side of the
        // origin; they do not mirror its pixels.
        let (output_width, output_height) = self.output_dimensions(width, height)?;
        let pixels = if x == 0.0
            && y == 0.0
            && width == f64::from(image_width)
            && height == f64::from(image_height)
            && output_width == image_width
            && output_height == image_height
        {
            image.pixels
        } else {
            let filter = if (f64::from(output_width) == width && f64::from(output_height) == height)
                || matches!(self.options.resize_quality, ResizeQuality::Pixelated)
            {
                ScaleFilter::Nearest
            } else {
                ScaleFilter::Bilinear
            };
            match self.crop {
                Some([x, y, width, height]) => image.pixels.crop_and_resize(
                    ImageDataRect::new(x, y, width, height),
                    output_width,
                    output_height,
                    filter,
                ),
                None => image.pixels.resize(output_width, output_height, filter),
            }
            .ok_or(BitmapRejection::InvalidState)?
        };
        Ok(self.finish(CanvasImage {
            pixels,
            color_space: image.color_space,
            origin_clean: image.origin_clean,
        }))
    }

    fn finish(self, image: CanvasImage) -> BitmapTaskResult {
        let mut pixels = image.pixels;
        if matches!(self.options.image_orientation, ImageOrientation::FlipY) {
            pixels.flip_y();
        }
        match self.options.premultiply_alpha {
            PremultiplyAlpha::None => pixels.unpremultiply(),
            PremultiplyAlpha::Premultiply | PremultiplyAlpha::Default => pixels.premultiply(),
        }
        BitmapTaskResult {
            image: CanvasImage {
                pixels,
                color_space: image.color_space,
                origin_clean: image.origin_clean,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_bootstrap::image_data::ImageDataColorSpace;
    use moli_canvas::{AlphaMode, PixelBuffer, PixelFormat};

    #[test]
    fn resized_crops_isolate_edges_and_filter_transparent_padding() {
        for (crop, width, expected) in [
            ([0, 0, 1, 1], 4, [255, 0, 0, 255].repeat(4)),
            ([1, 0, -1, 1], 4, [255, 0, 0, 255].repeat(4)),
            ([-1, 0, 2, 1], 1, vec![255, 0, 0, 128]),
            (
                [-1, 0, 2, 1],
                4,
                vec![0, 0, 0, 0, 255, 0, 0, 64, 255, 0, 0, 191, 255, 0, 0, 255],
            ),
        ] {
            let image = CanvasImage {
                pixels: PixelBuffer::new(
                    2,
                    1,
                    PixelFormat::Unorm8,
                    vec![255, 0, 0, 255, 0, 0, 255, 255],
                )
                .unwrap(),
                color_space: ImageDataColorSpace::Srgb,
                origin_clean: true,
            };
            let result = BitmapParameters {
                crop: Some(crop),
                options: BitmapOptions {
                    resize_width: Some(width),
                    resize_height: Some(1),
                    premultiply_alpha: PremultiplyAlpha::None,
                    ..Default::default()
                },
            }
            .apply(image)
            .unwrap();
            assert_eq!(result.image.pixels.bytes(), expected, "{crop:?} -> {width}");
        }
    }

    #[test]
    fn unscaled_crops_preserve_native_half_bits_and_unpremultiplied_transparent_rgb() {
        let bytes = [0x0672u16, 0xbc00, 0x7e21, 0x2e66, 0x4000, 0xbc00, 0x3800, 0]
            .into_iter()
            .flat_map(u16::to_ne_bytes)
            .collect::<Vec<_>>();
        for alpha_mode in [AlphaMode::Straight, AlphaMode::Premultiplied] {
            for row in 0..2 {
                let image = CanvasImage {
                    pixels: PixelBuffer::new_with_alpha_mode(
                        1,
                        2,
                        PixelFormat::Float16,
                        alpha_mode,
                        bytes.clone(),
                    )
                    .unwrap(),
                    color_space: ImageDataColorSpace::Srgb,
                    origin_clean: true,
                };
                let result = BitmapParameters {
                    crop: Some([0, row, 1, 1]),
                    options: BitmapOptions {
                        premultiply_alpha: if alpha_mode == AlphaMode::Straight {
                            PremultiplyAlpha::None
                        } else {
                            PremultiplyAlpha::Default
                        },
                        ..Default::default()
                    },
                }
                .apply(image)
                .unwrap();
                assert_eq!(result.image.pixels.alpha_mode(), alpha_mode);
                let start = row as usize * 8;
                assert_eq!(result.image.pixels.bytes(), &bytes[start..start + 8]);
            }
        }
    }
}
