//! Owned Canvas pixels. Precision is retained through copies, resampling and
//! compositing; conversion to display or encoded bytes happens at the consumer.

use crate::{
    CanvasRect, CompositeOperation, DrawImageBlit, ImageDataRect, MAX_RGBA8_BYTE_LENGTH, Rgba8Rect,
    ScaleFilter,
};
use half::f16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PixelFormat {
    #[default]
    Unorm8,
    Float16,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Unorm8 => 4,
            Self::Float16 => 8,
        }
    }

    pub fn byte_len(self, width: u32, height: u32) -> Option<usize> {
        (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(self.bytes_per_pixel())
            .filter(|length| *length <= MAX_RGBA8_BYTE_LENGTH)
    }

    fn read(self, bytes: &[u8]) -> [f32; 4] {
        std::array::from_fn(|index| match self {
            Self::Unorm8 => f32::from(bytes[index]) / 255.0,
            Self::Float16 => f16::from_ne_bytes([bytes[index * 2], bytes[index * 2 + 1]]).to_f32(),
        })
    }

    fn write(self, bytes: &mut [u8], channels: [f32; 4]) {
        match self {
            Self::Unorm8 => {
                for (byte, value) in bytes.iter_mut().zip(channels) {
                    *byte = (value * 255.0).round_ties_even().clamp(0.0, 255.0) as u8;
                }
            }
            Self::Float16 => {
                for (pair, value) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(channels) {
                    pair.copy_from_slice(&f16::from_f32(value).to_ne_bytes());
                }
            }
        }
    }

    fn quantize(self, channels: [f32; 4]) -> [f32; 4] {
        let mut bytes = [0; 8];
        self.write(&mut bytes[..self.bytes_per_pixel()], channels);
        self.read(&bytes)
    }

    fn composite(
        self,
        alpha_mode: AlphaMode,
        destination: &mut [u8],
        mut source: [f32; 4],
        clipping: f32,
        operation: CompositeOperation,
    ) {
        if clipping == 0.0 {
            return;
        }
        if self == Self::Unorm8 {
            source = self.quantize(source);
            // A wide-gamut conversion can produce RGB outside [0, 1]. In
            // premultiplied UNORM the upper bound for each channel is alpha.
            let alpha = source[3];
            for channel in &mut source[..3] {
                *channel = channel.min(alpha);
            }
        }
        if source == [0.0; 4] && !operation.affects_transparent_source() {
            return;
        }
        let target = alpha_mode.convert_pixel(self.read(destination), AlphaMode::Premultiplied);
        let mut output = operation.apply(target, source);
        if clipping != 1.0 {
            for i in 0..4 {
                output[i] = target[i] + (output[i] - target[i]) * clipping;
            }
        }
        self.write(
            destination,
            AlphaMode::Premultiplied.convert_pixel(output, alpha_mode),
        );
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AlphaMode {
    #[default]
    Straight,
    Premultiplied,
}

impl AlphaMode {
    pub fn convert_pixel(self, mut channels: [f32; 4], destination: Self) -> [f32; 4] {
        if self != destination {
            let alpha = channels[3];
            for channel in &mut channels[..3] {
                *channel = match destination {
                    Self::Premultiplied => *channel * alpha,
                    Self::Straight if alpha == 0.0 => 0.0,
                    Self::Straight => *channel / alpha,
                };
            }
        }
        channels
    }
}

/// A validated row-major image with an explicit alpha representation. Color
/// coordinates belong to the producer; no color-space conversion is implicit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PixelBuffer {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    format: PixelFormat,
    alpha_mode: AlphaMode,
}

/// A crop on the source's transparent-black grid, without an intermediate
/// allocation. Its own edges bound the filter, including padded crop pixels.
struct PixelRegion<'a> {
    source: &'a PixelBuffer,
    rect: ImageDataRect,
}

impl PixelRegion<'_> {
    fn source_pixel(&self, x: u32, y: u32) -> Option<(u32, u32)> {
        let x = u32::try_from(self.rect.x + i64::from(x)).ok()?;
        let y = u32::try_from(self.rect.y + i64::from(y)).ok()?;
        (x < self.source.width && y < self.source.height).then_some((x, y))
    }

    fn nearest_pixel(&self, x: f64, y: f64) -> Option<(u32, u32)> {
        self.source_pixel(
            nearest_texel(x, self.rect.width),
            nearest_texel(y, self.rect.height),
        )
    }

    fn sample_bilinear(&self, x: f64, y: f64) -> [f32; 4] {
        bilinear_pixel(
            (x - 0.5).clamp(0.0, f64::from(self.rect.width - 1)),
            (y - 0.5).clamp(0.0, f64::from(self.rect.height - 1)),
            self.rect.width,
            self.rect.height,
            |x, y| {
                self.source_pixel(x, y).map_or([0.0; 4], |(x, y)| {
                    self.source
                        .alpha_mode
                        .convert_pixel(self.source.pixel(x, y).unwrap(), AlphaMode::Premultiplied)
                })
            },
        )
    }
}

/// A native paint source evaluated at a bitmap pixel, including negative or
/// fractional coordinates used when generating an offset shadow. Its returned
/// color uses the declared alpha representation and the destination's color space.
pub trait PixelSource {
    fn sample(&self, x: f64, y: f64) -> [f32; 4];

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Straight
    }
}

impl PixelSource for [f32; 4] {
    fn sample(&self, _x: f64, _y: f64) -> [f32; 4] {
        *self
    }
}

impl PixelBuffer {
    pub fn new(width: u32, height: u32, format: PixelFormat, bytes: Vec<u8>) -> Option<Self> {
        Self::new_with_alpha_mode(width, height, format, AlphaMode::Straight, bytes)
    }

    pub fn new_with_alpha_mode(
        width: u32,
        height: u32,
        format: PixelFormat,
        alpha_mode: AlphaMode,
        bytes: Vec<u8>,
    ) -> Option<Self> {
        (format.byte_len(width, height)? == bytes.len()).then_some(Self {
            bytes,
            width,
            height,
            format,
            alpha_mode,
        })
    }

    pub fn blank(width: u32, height: u32, format: PixelFormat) -> Option<Self> {
        Self::blank_with_alpha_mode(width, height, format, AlphaMode::Straight)
    }

    pub fn blank_with_alpha_mode(
        width: u32,
        height: u32,
        format: PixelFormat,
        alpha_mode: AlphaMode,
    ) -> Option<Self> {
        let length = format.byte_len(width, height)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length).ok()?;
        bytes.resize(length, 0);
        Self::new_with_alpha_mode(width, height, format, alpha_mode, bytes)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn format(&self) -> PixelFormat {
        self.format
    }

    pub fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Read native channels without changing their alpha representation.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[f32; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = self.offset(x, y);
        Some(self.format.read(&self.bytes[offset..]))
    }

    fn offset(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * self.format.bytes_per_pixel()
    }

    fn set_pixel(&mut self, x: u32, y: u32, channels: [f32; 4]) {
        let offset = self.offset(x, y);
        self.format.write(
            &mut self.bytes[offset..offset + self.format.bytes_per_pixel()],
            channels,
        );
    }

    fn copy_rect(&mut self, source: &Self, rect: Rgba8Rect, x: u32, y: u32) {
        debug_assert!(rect.fits_within(source.width, source.height));
        debug_assert!((Rgba8Rect { x, y, ..rect }).fits_within(self.width, self.height));
        if source.format == self.format && source.alpha_mode == self.alpha_mode {
            let length = rect.width as usize * self.format.bytes_per_pixel();
            for row in 0..rect.height {
                let src = source.offset(rect.x, rect.y + row);
                let dst = self.offset(x, y + row);
                self.bytes[dst..dst + length].copy_from_slice(&source.bytes[src..src + length]);
            }
        } else {
            for row in 0..rect.height {
                for column in 0..rect.width {
                    self.set_pixel(
                        x + column,
                        y + row,
                        source.alpha_mode.convert_pixel(
                            source.pixel(rect.x + column, rect.y + row).unwrap(),
                            self.alpha_mode,
                        ),
                    );
                }
            }
        }
    }

    pub fn extract(&self, rect: ImageDataRect) -> Option<Self> {
        let mut output =
            Self::blank_with_alpha_mode(rect.width(), rect.height(), self.format, self.alpha_mode)?;
        if let Some((source_rect, x, y)) =
            crate::blit::clipped_source_rect_for_extract(rect, self.width, self.height)
        {
            output.copy_rect(self, source_rect, x, y);
        }
        Some(output)
    }

    pub fn resize(&self, width: u32, height: u32, filter: ScaleFilter) -> Option<Self> {
        self.crop_and_resize(
            ImageDataRect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            },
            width,
            height,
            filter,
        )
    }

    /// Crop on a transparent-black grid, then resize using destination pixel
    /// centers. Only the output is allocated, even for a large padded crop.
    pub fn crop_and_resize(
        &self,
        rect: ImageDataRect,
        width: u32,
        height: u32,
        filter: ScaleFilter,
    ) -> Option<Self> {
        if rect.width == 0 || rect.height == 0 || width == 0 || height == 0 {
            return None;
        }
        if width == rect.width && height == rect.height {
            return self.extract(rect);
        }
        let mut output = Self::blank_with_alpha_mode(width, height, self.format, self.alpha_mode)?;
        let region = PixelRegion { source: self, rect };
        for y in 0..height {
            let sy = (f64::from(y) + 0.5) * f64::from(rect.height) / f64::from(height);
            for x in 0..width {
                let sx = (f64::from(x) + 0.5) * f64::from(rect.width) / f64::from(width);
                match filter {
                    ScaleFilter::Nearest => {
                        if let Some((sx, sy)) = region.nearest_pixel(sx, sy) {
                            output.copy_rect(self, Rgba8Rect::new(sx, sy, 1, 1)?, x, y);
                        }
                    }
                    ScaleFilter::Bilinear => output.set_pixel(
                        x,
                        y,
                        AlphaMode::Premultiplied
                            .convert_pixel(region.sample_bilinear(sx, sy), self.alpha_mode),
                    ),
                }
            }
        }
        Some(output)
    }

    pub fn put_image_data(&mut self, source: &Self, x: i32, y: i32, dirty: ImageDataRect) {
        if let Some((rect, x, y)) = crate::blit::clipped_blit_rect(
            source.width,
            source.height,
            self.width,
            self.height,
            x,
            y,
            dirty,
        ) {
            self.copy_rect(source, rect, x, y);
        }
    }

    /// Copy/resample pixels at destination pixel centers, interpolating in
    /// premultiplied coordinates and clamping to the full source image's edges.
    pub fn blit(&mut self, source: &Self, blit: DrawImageBlit, filter: ScaleFilter) {
        self.sample_into(source, blit, filter, None, 1.0, None);
    }

    pub fn draw_image(
        &mut self,
        source: &Self,
        blit: DrawImageBlit,
        filter: ScaleFilter,
        alpha: f32,
    ) {
        if alpha == 0.0 {
            return;
        }
        self.sample_into(
            source,
            blit,
            filter,
            Some(CompositeOperation::SourceOver),
            alpha,
            None,
        );
    }

    /// Source-over drawing inside a validated bitmap-coordinate clip mask.
    pub fn draw_image_with_clip(
        &mut self,
        source: &Self,
        blit: DrawImageBlit,
        filter: ScaleFilter,
        alpha: f32,
        clip: Option<&[u8]>,
    ) -> Option<()> {
        self.draw_image_with_operation(
            source,
            blit,
            filter,
            alpha,
            clip,
            CompositeOperation::SourceOver,
        )
    }

    pub fn draw_image_with_operation(
        &mut self,
        source: &Self,
        blit: DrawImageBlit,
        filter: ScaleFilter,
        alpha: f32,
        clip: Option<&[u8]>,
        operation: CompositeOperation,
    ) -> Option<()> {
        if clip.is_some_and(|mask| Some(mask.len()) != crate::byte_len(self.width, self.height)) {
            return None;
        }
        if alpha != 0.0 || operation.affects_transparent_source() {
            self.sample_into(source, blit, filter, Some(operation), alpha, clip);
        }
        Some(())
    }

    /// Sample premultiplied pixels at image coordinates, where texel centers
    /// are at half-integers. Filtering clamps to the full image's edges, not
    /// to a drawImage source crop, without quantizing an intermediate surface.
    pub fn sample_texel(&self, x: f64, y: f64, filter: ScaleFilter) -> [f32; 4] {
        if self.width == 0 || self.height == 0 || x.is_nan() || y.is_nan() {
            return [0.0; 4];
        }
        match filter {
            ScaleFilter::Nearest => self.alpha_mode.convert_pixel(
                self.pixel(nearest_texel(x, self.width), nearest_texel(y, self.height))
                    .unwrap(),
                AlphaMode::Premultiplied,
            ),
            ScaleFilter::Bilinear => self.sample_bilinear(
                (x - 0.5).clamp(0.0, f64::from(self.width - 1)),
                (y - 0.5).clamp(0.0, f64::from(self.height - 1)),
            ),
        }
    }

    fn sample_into(
        &mut self,
        source: &Self,
        blit: DrawImageBlit,
        filter: ScaleFilter,
        composite: Option<CompositeOperation>,
        alpha: f32,
        clip: Option<&[u8]>,
    ) {
        let left = blit.dest_x.floor().max(0.0).min(f64::from(self.width)) as u32;
        let top = blit.dest_y.floor().max(0.0).min(f64::from(self.height)) as u32;
        let right = (blit.dest_x + blit.dest_width)
            .ceil()
            .max(0.0)
            .min(f64::from(self.width)) as u32;
        let bottom = (blit.dest_y + blit.dest_height)
            .ceil()
            .max(0.0)
            .min(f64::from(self.height)) as u32;
        let unbounded = composite.is_some_and(CompositeOperation::affects_transparent_source);
        let ys = if unbounded {
            0..self.height
        } else {
            top..bottom
        };
        let xs = if unbounded {
            0..self.width
        } else {
            left..right
        };
        for y in ys {
            let sy = blit.source_y
                + (f64::from(y) + 0.5 - blit.dest_y) * blit.source_height / blit.dest_height;
            for x in xs.clone() {
                let coverage = clip.map_or(1.0, |mask| {
                    f32::from(mask[(y as usize * self.width as usize + x as usize) * 4 + 3]) / 255.0
                });
                if coverage == 0.0 {
                    continue;
                }
                let sx = blit.source_x
                    + (f64::from(x) + 0.5 - blit.dest_x) * blit.source_width / blit.dest_width;
                let has_source = (top..bottom).contains(&y)
                    && (left..right).contains(&x)
                    && sy >= 0.0
                    && sy < f64::from(source.height)
                    && sx >= 0.0
                    && sx < f64::from(source.width);
                if !has_source && !unbounded {
                    continue;
                }
                if has_source && composite.is_none() && filter == ScaleFilter::Nearest {
                    self.copy_rect(
                        source,
                        Rgba8Rect::new(
                            nearest_texel(sx, source.width),
                            nearest_texel(sy, source.height),
                            1,
                            1,
                        )
                        .unwrap(),
                        x,
                        y,
                    );
                    continue;
                }
                let mut pixel = if !has_source {
                    [0.0; 4]
                } else {
                    source.sample_texel(sx, sy, filter)
                };
                if let Some(operation) = composite {
                    for channel in &mut pixel {
                        *channel *= alpha;
                    }
                    let offset = self.offset(x, y);
                    let length = self.format.bytes_per_pixel();
                    self.format.composite(
                        self.alpha_mode,
                        &mut self.bytes[offset..offset + length],
                        pixel,
                        coverage,
                        operation,
                    );
                    continue;
                }
                self.set_pixel(
                    x,
                    y,
                    AlphaMode::Premultiplied.convert_pixel(pixel, self.alpha_mode),
                );
            }
        }
    }

    fn sample_bilinear(&self, x: f64, y: f64) -> [f32; 4] {
        bilinear_pixel(x, y, self.width, self.height, |x, y| {
            self.alpha_mode
                .convert_pixel(self.pixel(x, y).unwrap(), AlphaMode::Premultiplied)
        })
    }

    pub fn flip_y(&mut self) {
        let row_len = self.width as usize * self.format.bytes_per_pixel();
        for row in 0..self.height as usize / 2 {
            let bottom = (self.height as usize - row - 1) * row_len;
            let (top_rows, bottom_rows) = self.bytes.split_at_mut(bottom);
            top_rows[row * row_len..(row + 1) * row_len]
                .swap_with_slice(&mut bottom_rows[..row_len]);
        }
    }

    pub fn premultiply(&mut self) {
        if self.alpha_mode == AlphaMode::Premultiplied {
            return;
        }
        self.alpha_mode = AlphaMode::Premultiplied;
        if self.format == PixelFormat::Unorm8 {
            let _ = crate::premultiply_rgba8_in_place(&mut self.bytes);
            return;
        }
        self.map_alpha(|channel, alpha| channel * alpha);
    }

    pub fn unpremultiply(&mut self) {
        if self.alpha_mode == AlphaMode::Straight {
            return;
        }
        self.alpha_mode = AlphaMode::Straight;
        if self.format == PixelFormat::Unorm8 {
            for pixel in self.bytes.as_chunks_mut::<4>().0 {
                let alpha = u32::from(pixel[3]);
                for channel in &mut pixel[..3] {
                    *channel = (u32::from(*channel) * 255 + alpha / 2)
                        .checked_div(alpha)
                        .unwrap_or(0)
                        .min(255) as u8;
                }
            }
            return;
        }
        self.map_alpha(|channel, alpha| if alpha == 0.0 { 0.0 } else { channel / alpha });
    }

    fn map_alpha(&mut self, map: impl Fn(f32, f32) -> f32) {
        for pixel in self.bytes.chunks_exact_mut(self.format.bytes_per_pixel()) {
            let mut channels = self.format.read(pixel);
            for index in 0..3 {
                channels[index] = map(channels[index], channels[3]);
            }
            self.format.write(pixel, channels);
        }
    }

    /// Clear pixel centers inside the rectangle through the current clip.
    /// Uncovered HDR samples keep their exact bits. Opaque contexts clear to black.
    pub fn clear_transformed_rect(
        &mut self,
        corners: [(f64, f64); 4],
        clip: Option<&[u8]>,
        opaque: bool,
    ) -> Option<()> {
        if let Some(mask) = clip
            && mask.len() != crate::byte_len(self.width, self.height)?
        {
            return None;
        }
        let stride = self.format.bytes_per_pixel();
        crate::rect::transformed_rect_spans(self.width, self.height, corners, |span| {
            let row = &mut self.bytes[span.start * stride..span.end * stride];
            if clip.is_none() && !opaque {
                row.fill(0);
                return;
            }
            for (index, destination) in span.zip(row.chunks_exact_mut(stride)) {
                let coverage = clip.map_or(255, |mask| mask[index * 4 + 3]);
                if coverage == 0 {
                    continue;
                }
                if coverage == 255 {
                    self.format
                        .write(destination, [0.0, 0.0, 0.0, if opaque { 1.0 } else { 0.0 }]);
                    continue;
                }
                let mut target = self
                    .alpha_mode
                    .convert_pixel(self.format.read(destination), AlphaMode::Premultiplied);
                let remaining = f32::from(255 - coverage) / 255.0;
                for channel in &mut target {
                    *channel *= remaining;
                }
                if opaque {
                    target[3] = 1.0;
                }
                self.format.write(
                    destination,
                    AlphaMode::Premultiplied.convert_pixel(target, self.alpha_mode),
                );
            }
        });
        Some(())
    }

    pub fn force_opaque(&mut self) {
        for pixel in self.bytes.chunks_exact_mut(self.format.bytes_per_pixel()) {
            match self.format {
                PixelFormat::Unorm8 => pixel[3] = 255,
                PixelFormat::Float16 => pixel[6..8].copy_from_slice(&f16::ONE.to_ne_bytes()),
            }
        }
    }

    pub fn paint_rect(&mut self, (left, top, right, bottom): CanvasRect, color: [f32; 4]) {
        let color = AlphaMode::Straight.convert_pixel(color, self.alpha_mode);
        let left = i64::from(left).max(0).min(i64::from(self.width)) as u32;
        let top = i64::from(top).max(0).min(i64::from(self.height)) as u32;
        let right = i64::from(right).max(0).min(i64::from(self.width)) as u32;
        let bottom = i64::from(bottom).max(0).min(i64::from(self.height)) as u32;
        for y in top..bottom {
            for x in left..right {
                self.set_pixel(x, y, color);
            }
        }
    }

    /// Apply an RGBA8 coverage mask without quantizing the source color or
    /// unrelated destination pixels. Used with the path rasterizer's geometry.
    pub fn composite_solid(&mut self, coverage: &[u8], color: [f32; 4]) -> Option<()> {
        self.composite_solid_with_clip(coverage, color, None)
    }

    pub fn composite_solid_with_clip(
        &mut self,
        coverage: &[u8],
        color: [f32; 4],
        clip: Option<&[u8]>,
    ) -> Option<()> {
        self.composite_solid_with_operation(coverage, color, clip, CompositeOperation::SourceOver)
    }

    pub fn composite_solid_with_operation(
        &mut self,
        coverage: &[u8],
        color: [f32; 4],
        clip: Option<&[u8]>,
        operation: CompositeOperation,
    ) -> Option<()> {
        self.composite_source(coverage, clip, operation, &color)
    }

    pub fn composite_source(
        &mut self,
        coverage: &[u8],
        clip: Option<&[u8]>,
        operation: CompositeOperation,
        source: &(impl PixelSource + ?Sized),
    ) -> Option<()> {
        let rect = Rgba8Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        self.composite_source_region(rect, coverage, clip, operation, source)
    }

    /// Coverage is local to the raster, while the clip and paint use canvas
    /// coordinates. Operators that affect transparent pixels need a full mask.
    pub fn composite_source_region(
        &mut self,
        rect: Rgba8Rect,
        coverage: &[u8],
        clip: Option<&[u8]>,
        operation: CompositeOperation,
        source: &(impl PixelSource + ?Sized),
    ) -> Option<()> {
        if !rect.fits_within(self.width, self.height)
            || crate::byte_len(rect.width, rect.height)? != coverage.len()
            || clip.is_some_and(|mask| Some(mask.len()) != crate::byte_len(self.width, self.height))
            || (operation.affects_transparent_source()
                && (rect.width, rect.height) != (self.width, self.height))
        {
            return None;
        }
        if coverage.is_empty() {
            return Some(());
        }
        let source_alpha = source.alpha_mode();
        let stride = self.format.bytes_per_pixel();
        let row_width = rect.width as usize;
        for (dy, row) in coverage
            .as_chunks::<4>()
            .0
            .chunks_exact(row_width)
            .enumerate()
        {
            let y = rect.y as usize + dy;
            let start = y * self.width as usize + rect.x as usize;
            let pixels = &mut self.bytes[start * stride..(start + row_width) * stride];
            for (dx, (destination, mask)) in pixels.chunks_exact_mut(stride).zip(row).enumerate() {
                let index = start + dx;
                let clipping = clip.map_or(1.0, |mask| f32::from(mask[index * 4 + 3]) / 255.0);
                if (mask[3] == 0 && !operation.affects_transparent_source()) || clipping == 0.0 {
                    continue;
                }
                let source = if mask[3] == 0 {
                    [0.0; 4]
                } else {
                    let mut color = source.sample(rect.x as f64 + dx as f64, y as f64);
                    let coverage = f32::from(mask[3]) / 255.0;
                    match source_alpha {
                        AlphaMode::Straight => {
                            color[3] *= coverage;
                            if color[3] == 0.0 {
                                [0.0; 4]
                            } else {
                                AlphaMode::Straight.convert_pixel(color, AlphaMode::Premultiplied)
                            }
                        }
                        AlphaMode::Premultiplied => color.map(|channel| channel * coverage),
                    }
                };
                self.format
                    .composite(self.alpha_mode, destination, source, clipping, operation);
            }
        }
        Some(())
    }

    /// Composite an already covered source image without quantizing its alpha
    /// through a second RGBA8 geometry mask.
    pub fn composite_pixels(
        &mut self,
        clip: Option<&[u8]>,
        operation: CompositeOperation,
        source: &(impl PixelSource + ?Sized),
    ) -> Option<()> {
        if clip.is_some_and(|mask| Some(mask.len()) != crate::byte_len(self.width, self.height)) {
            return None;
        }
        let alpha_mode = source.alpha_mode();
        for (index, destination) in self
            .bytes
            .chunks_exact_mut(self.format.bytes_per_pixel())
            .enumerate()
        {
            let clipping = clip.map_or(1.0, |mask| f32::from(mask[index * 4 + 3]) / 255.0);
            if clipping == 0.0 {
                continue;
            }
            let color = source.sample(
                (index % self.width as usize) as f64,
                (index / self.width as usize) as f64,
            );
            let color = if alpha_mode == AlphaMode::Straight && color[3] == 0.0 {
                [0.0; 4]
            } else {
                alpha_mode.convert_pixel(color, AlphaMode::Premultiplied)
            };
            self.format
                .composite(self.alpha_mode, destination, color, clipping, operation);
        }
        Some(())
    }
}

fn nearest_texel(coordinate: f64, length: u32) -> u32 {
    // At an exact tie between centers, select the lower texel, as Canvas does.
    (coordinate.ceil() - 1.0).clamp(0.0, f64::from(length - 1)) as u32
}

fn bilinear_pixel(
    x: f64,
    y: f64,
    width: u32,
    height: u32,
    pixel: impl Fn(u32, u32) -> [f32; 4],
) -> [f32; 4] {
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = x0.saturating_add(1).min(width - 1);
    let y1 = y0.saturating_add(1).min(height - 1);
    let fx = (x - f64::from(x0)) as f32;
    let fy = (y - f64::from(y0)) as f32;
    // Callers supply premultiplied color so transparent hidden RGB cannot
    // bleed into an interpolated pixel. Zero weights must not propagate NaNs.
    let mut output = [0.0; 4];
    for (sx, sy, weight) in [
        (x0, y0, (1.0 - fx) * (1.0 - fy)),
        (x1, y0, fx * (1.0 - fy)),
        (x0, y1, (1.0 - fx) * fy),
        (x1, y1, fx * fy),
    ] {
        if weight == 0.0 {
            continue;
        }
        let pixel = pixel(sx, sy);
        for channel in 0..4 {
            output[channel] += pixel[channel] * weight;
        }
    }
    output
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_paint_sources_preserve_premultiplied_additive_color_and_coverage() {
        struct Additive;
        impl PixelSource for Additive {
            fn sample(&self, _x: f64, _y: f64) -> [f32; 4] {
                [2.0, -1.0, 0.5, 0.0]
            }

            fn alpha_mode(&self) -> AlphaMode {
                AlphaMode::Premultiplied
            }
        }
        let mut image = PixelBuffer::blank_with_alpha_mode(
            1,
            1,
            PixelFormat::Float16,
            AlphaMode::Premultiplied,
        )
        .unwrap();
        image
            .composite_source(&[128; 4], None, CompositeOperation::SourceOver, &Additive)
            .unwrap();
        let actual = image.pixel(0, 0).unwrap();
        for (actual, expected) in actual.into_iter().zip([2.0, -1.0, 0.5, 0.0]) {
            assert!((actual - expected * (128.0 / 255.0)).abs() < 0.001);
        }
    }

    #[test]
    fn paint_sources_do_not_sample_uncovered_geometry_or_leak_hidden_nan_colors() {
        struct Unsampled;
        impl PixelSource for Unsampled {
            fn sample(&self, _x: f64, _y: f64) -> [f32; 4] {
                panic!("uncovered geometry must have a zero source");
            }
        }
        let mut image = PixelBuffer::new(1, 1, PixelFormat::Unorm8, vec![17, 33, 65, 1]).unwrap();
        let original = image.bytes().to_vec();
        image
            .composite_solid(&[255; 4], [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0])
            .unwrap();
        assert_eq!(image.bytes(), original);
        image
            .composite_source(&[0; 4], None, CompositeOperation::Copy, &Unsampled)
            .unwrap();
        assert_eq!(image.bytes(), &[0; 4]);
    }

    #[test]
    fn native_compositing_matches_independent_chromium_pixel_vectors() {
        for row in include_str!("composite_chromium_145.tsv")
            .lines()
            .filter(|row| !row.starts_with('#'))
        {
            let mut columns = row.split_ascii_whitespace();
            let name = columns.next().unwrap();
            let operation = CompositeOperation::parse(name).unwrap();
            assert_eq!(operation.as_str(), name);
            let channels: Vec<u8> = columns.map(|c| c.parse().unwrap()).collect();
            assert_eq!(channels.len(), 12);
            let source =
                PixelBuffer::new(1, 1, PixelFormat::Unorm8, channels[..4].to_vec()).unwrap();
            let mut destination =
                PixelBuffer::new(1, 1, PixelFormat::Unorm8, channels[4..8].to_vec()).unwrap();
            destination
                .draw_image_with_operation(
                    &source,
                    DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0).unwrap(),
                    ScaleFilter::Nearest,
                    1.0,
                    None,
                    operation,
                )
                .unwrap();
            for (actual, expected) in destination.bytes().iter().zip(&channels[8..]) {
                assert!(
                    actual.abs_diff(*expected) <= 3,
                    "{name}: source {:?}, destination {:?}: {:?} != {:?}",
                    &channels[..4],
                    &channels[4..8],
                    destination.bytes(),
                    &channels[8..]
                );
            }
        }
    }

    #[test]
    fn a_source_quantized_to_transparent_does_not_roundtrip_destination_channels() {
        let original = vec![17, 33, 65, 1];
        let mut target = PixelBuffer::new(1, 1, PixelFormat::Unorm8, original.clone()).unwrap();
        target
            .composite_solid(&[255; 4], [0.25, 0.5, 0.75, 0.00001])
            .unwrap();
        assert_eq!(target.bytes(), original);
    }

    #[test]
    fn transparent_compositing_clears_uncovered_pixels_only_within_clip() {
        for operation in [
            CompositeOperation::Clear,
            CompositeOperation::Copy,
            CompositeOperation::SourceIn,
            CompositeOperation::SourceOut,
            CompositeOperation::DestinationIn,
            CompositeOperation::DestinationAtop,
            CompositeOperation::PlusDarker,
        ] {
            let mut target = half_image(
                3,
                &[
                    0.5, 0.25, 0.75, 1.0, 0.5, 0.25, 0.75, 1.0, 4.0, -2.0, 0.5, 1.0,
                ],
            );
            let original = target.bytes().to_vec();
            target
                .composite_solid_with_operation(
                    &[0; 12],
                    [1.0; 4],
                    Some(&[0, 0, 0, 255, 0, 0, 0, 128, 0, 0, 0, 0]),
                    operation,
                )
                .unwrap();
            assert_eq!(target.pixel(0, 0), Some([0.0; 4]), "{operation:?}");
            let p = target.pixel(1, 0).unwrap();
            assert_eq!(&p[..3], &[0.5, 0.25, 0.75], "{operation:?}");
            assert!((p[3] - 127.0 / 255.0).abs() < 0.001, "{operation:?}");
            assert_eq!(&target.bytes()[16..], &original[16..], "{operation:?}");
        }
    }

    #[test]
    fn cropped_mask_samples_paint_and_clip_in_canvas_coordinates() {
        struct Pattern;
        impl PixelSource for Pattern {
            fn sample(&self, x: f64, y: f64) -> [f32; 4] {
                assert_eq!((x, y), (2.0, 1.0));
                [1.0, 0.0, 0.0, 1.0]
            }
        }
        let mut target = PixelBuffer::new(4, 3, PixelFormat::Unorm8, vec![0; 48]).unwrap();
        let mut clip = [0; 48];
        clip[27] = 255;
        let rect = Rgba8Rect::new(1, 1, 2, 2).unwrap();
        target
            .composite_source_region(
                rect,
                &[255; 16],
                Some(&clip),
                CompositeOperation::SourceOver,
                &Pattern,
            )
            .unwrap();
        let mut expected = [0; 48];
        expected[24..28].copy_from_slice(&[255, 0, 0, 255]);
        assert_eq!(target.bytes(), &expected);
        assert!(
            target
                .composite_source_region(rect, &[255; 16], None, CompositeOperation::Copy, &Pattern)
                .is_none()
        );
    }

    #[test]
    fn fractional_clip_interpolates_the_composited_result() {
        let mut target = PixelBuffer::new(1, 1, PixelFormat::Unorm8, vec![255, 0, 0, 255]).unwrap();
        target
            .composite_solid_with_operation(
                &[255; 4],
                [0.0, 0.0, 1.0, 1.0],
                Some(&[0, 0, 0, 128]),
                CompositeOperation::Copy,
            )
            .unwrap();
        assert_eq!(target.bytes(), &[127, 0, 128, 255]);
    }

    #[test]
    fn destructive_image_compositing_covers_transparent_space_outside_the_blit() {
        let source = PixelBuffer::new(1, 1, PixelFormat::Unorm8, vec![0, 0, 255, 128]).unwrap();
        let mut target =
            PixelBuffer::new(3, 1, PixelFormat::Unorm8, [255, 0, 0, 255].repeat(3)).unwrap();
        target
            .draw_image_with_operation(
                &source,
                DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0).unwrap(),
                ScaleFilter::Nearest,
                1.0,
                Some(&[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 0]),
                CompositeOperation::Copy,
            )
            .unwrap();
        assert_eq!(
            target.bytes(),
            &[0, 0, 0, 0, 0, 0, 255, 128, 255, 0, 0, 255]
        );
    }

    #[test]
    fn clipping_preserves_uncovered_hdr_bits_for_solid_and_image_drawing() {
        let mut target = half_image(2, &[2.0, -3.0, 0.25, 1.0, 4.0, -2.0, 0.5, 1.0]);
        let original = target.bytes().to_vec();
        let clip = [0, 0, 0, 255, 0, 0, 0, 0];
        target
            .composite_solid_with_clip(&[255; 8], [4.0, -4.0, 0.5, 0.5], Some(&clip))
            .unwrap();
        assert_eq!(target.pixel(0, 0), Some([3.0, -3.5, 0.375, 1.0]));
        assert_eq!(&target.bytes()[8..], &original[8..]);
        let source = half_image(2, &[4.0, 2.0, -1.0, 1.0, 2.0, 2.0, 2.0, 1.0]);
        target
            .draw_image_with_clip(
                &source,
                DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 2.0, 1.0).unwrap(),
                ScaleFilter::Nearest,
                1.0,
                Some(&clip),
            )
            .unwrap();
        assert_eq!(target.pixel(0, 0), Some([4.0, 2.0, -1.0, 1.0]));
        assert_eq!(&target.bytes()[8..], &original[8..]);
    }

    #[test]
    fn native_clear_uses_the_same_rounded_spans_with_and_without_a_clip() {
        let corners = [(2.5, 2.0), (0.5, 2.0), (0.5, 0.0), (2.5, 0.0)];
        let clip = [255; 4 * 4 * 2];
        for format in [PixelFormat::Unorm8, PixelFormat::Float16] {
            for mask in [None, Some(clip.as_slice())] {
                let mut pixels = PixelBuffer::blank(4, 2, format).unwrap();
                pixels.bytes_mut().fill(0x55);
                pixels.clear_transformed_rect(corners, mask, false).unwrap();
                for row in pixels.bytes().chunks_exact(4 * format.bytes_per_pixel()) {
                    for (x, pixel) in row.chunks_exact(format.bytes_per_pixel()).enumerate() {
                        let expected = if x == 1 || x == 2 { 0 } else { 0x55 };
                        assert!(pixel.iter().all(|&byte| byte == expected));
                    }
                }
            }
        }
    }

    #[test]
    fn clipped_clear_keeps_hdr_samples_and_handles_opaque_edges() {
        for opaque in [false, true] {
            let mut target = half_image(2, &[2.0, -1.0, 0.5, 1.0, 4.0, -2.0, 0.5, 1.0]);
            let original = target.bytes().to_vec();
            target
                .clear_transformed_rect(
                    [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (0.0, 1.0)],
                    Some(&[0, 0, 0, 128, 0, 0, 0, 0]),
                    opaque,
                )
                .unwrap();
            let p = target.pixel(0, 0).unwrap();
            if opaque {
                assert!((p[0] - 2.0 * 127.0 / 255.0).abs() < 0.002);
                assert_eq!(p[3], 1.0);
            } else {
                assert_eq!(p[0], 2.0);
                assert!((p[3] - 127.0 / 255.0).abs() < 0.001);
            }
            assert_eq!(&target.bytes()[8..], &original[8..]);
        }
    }

    use super::*;

    fn half_image(width: u32, channels: &[f32]) -> PixelBuffer {
        PixelBuffer::new(
            width,
            channels.len() as u32 / (width * 4),
            PixelFormat::Float16,
            channels
                .iter()
                .flat_map(|value| f16::from_f32(*value).to_ne_bytes())
                .collect(),
        )
        .unwrap()
    }

    #[test]
    fn format_limits_validate_actual_storage_before_allocation() {
        assert_eq!(
            PixelFormat::Unorm8.byte_len(23_170, 23_170),
            Some(2_147_395_600)
        );
        assert_eq!(PixelFormat::Unorm8.byte_len(23_171, 23_171), None);
        assert_eq!(
            PixelFormat::Float16.byte_len(16_383, 16_383),
            Some(2_147_221_512)
        );
        assert_eq!(PixelFormat::Float16.byte_len(16_384, 16_384), None);
        assert!(PixelBuffer::new(1, 1, PixelFormat::Float16, vec![0; 4]).is_none());
        assert!(PixelBuffer::blank(u32::MAX, u32::MAX, PixelFormat::Float16).is_none());
    }

    #[test]
    fn clipped_copies_keep_hdr_and_every_half_bit_pattern() {
        let bytes = [
            0x8000u16, 0x0001, 0x7e21, 0x3c00, 0x4000, 0xbc00, 0x7bff, 0x3800,
        ]
        .into_iter()
        .flat_map(u16::to_ne_bytes)
        .collect::<Vec<_>>();
        let source = PixelBuffer::new(2, 1, PixelFormat::Float16, bytes.clone()).unwrap();
        let extracted = source.extract(ImageDataRect::new(-1, 0, 3, 1)).unwrap();
        assert_eq!(&extracted.bytes()[..8], &[0; 8]);
        assert_eq!(&extracted.bytes()[8..], bytes);
        let mut output = PixelBuffer::blank(3, 2, PixelFormat::Float16).unwrap();
        output.put_image_data(&source, 1, 1, ImageDataRect::new(0, 0, 2, 1));
        assert_eq!(&output.bytes()[32..], bytes);
        output.put_image_data(
            &source,
            -1,
            0,
            ImageDataRect::new(i32::MIN, i32::MIN, i32::MIN, i32::MIN),
        );
        assert_eq!(&output.bytes()[..8], &[0; 8]);
        output.flip_y();
        assert_eq!(&output.bytes()[8..24], bytes);
    }

    #[test]
    fn bilinear_blits_map_destination_pixel_centers_in_both_axes() {
        let source = PixelBuffer::new(
            2,
            2,
            PixelFormat::Unorm8,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap();
        let mut output = PixelBuffer::blank(1, 1, PixelFormat::Unorm8).unwrap();
        let blit = DrawImageBlit::new(0.0, 0.0, 2.0, 2.0, 0.0, 0.0, 1.0, 1.0).unwrap();
        output.blit(&source, blit, ScaleFilter::Bilinear);
        assert_eq!(output.bytes(), &[128, 128, 128, 255]);
        output.blit(&source, blit, ScaleFilter::Nearest);
        assert_eq!(output.bytes(), &[255, 0, 0, 255]);

        let row = PixelBuffer::new(
            2,
            1,
            PixelFormat::Unorm8,
            vec![255, 0, 0, 255, 0, 0, 255, 255],
        )
        .unwrap();
        let mut output = PixelBuffer::blank(4, 1, PixelFormat::Unorm8).unwrap();
        output.blit(
            &row,
            DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 4.0, 1.0).unwrap(),
            ScaleFilter::Bilinear,
        );
        assert_eq!(
            output.bytes(),
            &[
                255, 0, 0, 255, 191, 0, 64, 255, 64, 0, 191, 255, 0, 0, 255, 255
            ]
        );
    }

    #[test]
    fn centered_bilinear_downscaling_retains_hdr_and_alpha_weighted_color() {
        let source = half_image(2, &[2.0, -1.0, 0.5, 1.0, -2.0, 3.0, 0.25, 0.0]);
        for alpha_mode in [AlphaMode::Straight, AlphaMode::Premultiplied] {
            let mut output =
                PixelBuffer::blank_with_alpha_mode(1, 1, PixelFormat::Float16, alpha_mode).unwrap();
            output.blit(
                &source,
                DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 1.0, 1.0).unwrap(),
                ScaleFilter::Bilinear,
            );
            output.unpremultiply();
            assert_eq!(output.pixel(0, 0), Some([2.0, -1.0, 0.5, 0.5]));
        }
    }

    #[test]
    fn virtual_crops_keep_wide_coordinates_without_allocating_crop_sized_storage() {
        let source = half_image(1, &[2.0, -1.0, 0.5, 1.0]);
        for rect in [
            ImageDataRect::new(i32::MIN, 0, i32::MIN, 1),
            ImageDataRect::new(i32::MAX, 0, i32::MAX, 1),
        ] {
            for filter in [ScaleFilter::Nearest, ScaleFilter::Bilinear] {
                let output = source.crop_and_resize(rect, 2, 1, filter).unwrap();
                assert_eq!(output.bytes(), &[0; 16]);
            }
        }
        let output = source
            .crop_and_resize(ImageDataRect::new(-1, 0, 2, 1), 1, 1, ScaleFilter::Bilinear)
            .unwrap();
        assert_eq!(output.pixel(0, 0), Some([2.0, -1.0, 0.5, 0.5]));
    }

    #[test]
    fn resampling_and_premultiplication_preserve_hdr_coordinates() {
        let source = half_image(2, &[2.0, -1.0, 0.5, 1.0, -2.0, 3.0, 0.25, 1.0]);
        let blit = DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 4.0, 1.0).unwrap();
        let mut output = PixelBuffer::blank(4, 1, PixelFormat::Float16).unwrap();
        output.blit(&source, blit, ScaleFilter::Nearest);
        assert_eq!(output.pixel(0, 0), Some([2.0, -1.0, 0.5, 1.0]));
        assert_eq!(output.pixel(3, 0), Some([-2.0, 3.0, 0.25, 1.0]));
        let mut output = PixelBuffer::blank(3, 1, PixelFormat::Float16).unwrap();
        output.blit(
            &source,
            DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 3.0, 1.0).unwrap(),
            ScaleFilter::Bilinear,
        );
        assert_eq!(output.pixel(1, 0), Some([0.0, 1.0, 0.375, 1.0]));
        let mut alpha = half_image(2, &[2.0, -1.0, 0.5, 0.5, 2.0, -1.0, 0.5, 0.0]);
        alpha.premultiply();
        assert_eq!(alpha.pixel(0, 0), Some([1.0, -0.5, 0.25, 0.5]));
        alpha.unpremultiply();
        assert_eq!(alpha.pixel(0, 0), Some([2.0, -1.0, 0.5, 0.5]));
        assert_eq!(alpha.pixel(1, 0), Some([0.0; 4]));
    }

    #[test]
    fn alpha_weighted_filtering_does_not_leak_transparent_rgb() {
        let source = half_image(2, &[2.0, -1.0, 0.5, 1.0, -2.0, 3.0, 0.25, 0.0]);
        let mut output = PixelBuffer::blank(3, 1, PixelFormat::Float16).unwrap();
        output.blit(
            &source,
            DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 3.0, 1.0).unwrap(),
            ScaleFilter::Bilinear,
        );
        assert_eq!(output.pixel(1, 0), Some([2.0, -1.0, 0.5, 0.5]));
    }

    #[test]
    fn drawing_and_clearing_do_not_requantize_uncovered_hdr_pixels() {
        let mut image = half_image(2, &[2.0, -1.0, 0.5, 1.0, 3.0, -2.0, 0.25, 1.0]);
        let untouched = image.bytes()[8..].to_vec();
        image
            .composite_solid(&[0, 0, 0, 255, 0, 0, 0, 0], [4.0, -3.0, 0.25, 0.5])
            .unwrap();
        assert_eq!(image.pixel(0, 0), Some([3.0, -2.0, 0.375, 1.0]));
        assert_eq!(&image.bytes()[8..], untouched);
        image.paint_rect((0, 0, 1, 1), [0.0; 4]);
        assert_eq!(image.pixel(0, 0), Some([0.0; 4]));
        assert_eq!(&image.bytes()[8..], untouched);
    }

    #[test]
    fn native_premultiplied_copies_preserve_half_bits_without_reconversion() {
        let bytes = [0x0672u16, 0xbc00, 0x7e21, 0x2e66]
            .into_iter()
            .flat_map(u16::to_ne_bytes)
            .collect::<Vec<_>>();
        let mut source = PixelBuffer::new_with_alpha_mode(
            1,
            1,
            PixelFormat::Float16,
            AlphaMode::Premultiplied,
            bytes.clone(),
        )
        .unwrap();
        source.premultiply();
        assert_eq!(source.bytes(), bytes);
        let mut copy = source.extract(ImageDataRect::new(0, 0, 1, 1)).unwrap();
        copy.premultiply();
        assert_eq!(copy.bytes(), bytes);
        let mut output = PixelBuffer::blank_with_alpha_mode(
            2,
            1,
            PixelFormat::Float16,
            AlphaMode::Premultiplied,
        )
        .unwrap();
        output.blit(
            &copy,
            DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 2.0, 1.0).unwrap(),
            ScaleFilter::Nearest,
        );
        assert_eq!(output.bytes(), bytes.repeat(2));
        output.unpremultiply();
        let straight = output.bytes().to_vec();
        output.unpremultiply();
        assert_eq!(output.bytes(), straight);
    }

    #[test]
    fn partial_writes_do_not_roundtrip_uncovered_premultiplied_channels() {
        let mut image = half_image(2, &[2.0, -1.0, 0.5, 0.5, 0.000984, -1.25, 2.5, 0.1]);
        image.premultiply();
        let original = image.bytes()[8..].to_vec();
        let source = half_image(1, &[4.0, -2.0, 0.25, 0.25]);
        image.put_image_data(&source, 0, 0, ImageDataRect::new(0, 0, 1, 1));
        assert_eq!(image.pixel(0, 0), Some([1.0, -0.5, 0.0625, 0.25]));
        assert_eq!(&image.bytes()[8..], original);
        image
            .composite_solid(&[0, 0, 0, 255, 0, 0, 0, 0], [2.0, -1.0, 0.5, 0.5])
            .unwrap();
        assert_eq!(&image.bytes()[8..], original);
        image.paint_rect((0, 0, 1, 1), [0.0; 4]);
        assert_eq!(image.pixel(0, 0), Some([0.0; 4]));
        assert_eq!(&image.bytes()[8..], original);
    }

    #[test]
    fn draw_image_clips_wide_gamut_channels_only_on_unorm8_targets() {
        let source = half_image(1, &[1.5, -0.5, 0.5, 0.5]);
        let blit = DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0).unwrap();
        let draw = |format| {
            let mut target =
                PixelBuffer::blank_with_alpha_mode(1, 1, format, AlphaMode::Premultiplied).unwrap();
            target.draw_image(&source, blit, ScaleFilter::Nearest, 1.0);
            target
        };
        assert_eq!(draw(PixelFormat::Unorm8).bytes(), &[128, 0, 64, 128]);
        assert_eq!(
            draw(PixelFormat::Float16).pixel(0, 0),
            Some([0.75, -0.25, 0.25, 0.5])
        );
    }

    #[test]
    fn source_over_preserves_additive_premultiplied_color_at_zero_alpha() {
        let mut source = half_image(1, &[1.0, -1.0, 0.25, 0.0]);
        source.alpha_mode = AlphaMode::Premultiplied;
        let mut target = half_image(1, &[0.5, -0.25, 0.125, 0.5]);
        target.alpha_mode = AlphaMode::Premultiplied;
        target.draw_image(
            &source,
            DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0).unwrap(),
            ScaleFilter::Nearest,
            0.5,
        );
        assert_eq!(target.pixel(0, 0), Some([1.0, -0.75, 0.25, 0.5]));
    }

    #[test]
    fn rgba8_bilinear_filtering_excludes_hidden_transparent_rgb() {
        let source = PixelBuffer::new(
            2,
            1,
            PixelFormat::Unorm8,
            vec![255, 0, 0, 255, 0, 0, 255, 0],
        )
        .unwrap();
        for alpha_mode in [AlphaMode::Straight, AlphaMode::Premultiplied] {
            let mut target =
                PixelBuffer::blank_with_alpha_mode(3, 1, PixelFormat::Unorm8, alpha_mode).unwrap();
            target.blit(
                &source,
                DrawImageBlit::new(0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 3.0, 1.0).unwrap(),
                ScaleFilter::Bilinear,
            );
            target.unpremultiply();
            assert_eq!(&target.bytes()[4..8], &[255, 0, 0, 128]);
        }
    }

    #[test]
    fn painting_uses_normalized_bounds_without_clearing_adjacent_pixels() {
        for format in [PixelFormat::Unorm8, PixelFormat::Float16] {
            let mut target =
                PixelBuffer::blank_with_alpha_mode(3, 2, format, AlphaMode::Premultiplied).unwrap();
            target.paint_rect((0, 0, 3, 2), [1.0, 0.0, 0.0, 0.5]);
            let untouched = target.bytes()[..format.bytes_per_pixel()].to_vec();
            target.paint_rect((1, 0, 2, 2), [0.0; 4]);
            for row in 0..2 {
                assert_eq!(target.pixel(1, row), Some([0.0; 4]));
                for column in [0, 2] {
                    let start = target.offset(column, row);
                    assert_eq!(
                        &target.bytes()[start..start + format.bytes_per_pixel()],
                        untouched
                    );
                }
            }
        }
    }

    #[test]
    fn raster_source_alpha_uses_the_destination_channel_precision() {
        let mut byte =
            PixelBuffer::blank_with_alpha_mode(1, 1, PixelFormat::Unorm8, AlphaMode::Premultiplied)
                .unwrap();
        byte.paint_rect((0, 0, 1, 1), [0.0, 0.0, 1.0, 1.0]);
        byte.composite_solid(&[255; 4], [1.0, 0.0, 0.0, 0.5])
            .unwrap();
        assert_eq!(byte.bytes(), &[128, 0, 127, 255]);
        let mut half = half_image(1, &[0.0, 0.0, 1.0, 1.0]);
        half.premultiply();
        half.composite_solid(&[255; 4], [1.0, 0.0, 0.0, 0.5])
            .unwrap();
        assert_eq!(half.pixel(0, 0), Some([0.5, 0.0, 0.5, 1.0]));
    }
}
