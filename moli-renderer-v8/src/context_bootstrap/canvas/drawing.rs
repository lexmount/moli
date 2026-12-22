//! Canvas drawing-model state and shadows, before the final bitmap clip.

use super::pixels::CanvasImage;
use super::{context2d, path::Canvas2dPathState};
use moli_canvas::{CompositeOperation, PixelSource};
use moli_layout::{
    LayoutTransform2D, PaintColor, PaintFillRule, PaintFragment, PaintSnapshot, PaintViewport,
};
use moli_paint::PaintError;

// HTML explicitly permits an implementation limit on the Gaussian sigma.
// Four standard deviations retain more than 99.99% of the kernel's mass.
pub(super) const MAX_SHADOW_SIGMA: f64 = 64.0;

struct ShadowStyle {
    color: [f32; 4],
    offset: [f64; 2],
    sigma: f64,
}

#[derive(Default)]
pub(super) struct CanvasDrawingState {
    operation: CompositeOperation,
    filter: Option<std::rc::Rc<super::filters::CanvasFilter>>,
    shadow: Option<ShadowStyle>,
    opaque: bool,
}

pub(super) enum DrawingSource<'a> {
    Layer {
        paint: &'a dyn PixelSource,
    },
    Geometry {
        fragment: &'a PaintFragment,
        paint: &'a dyn PixelSource,
    },
    Path {
        path: &'a Canvas2dPathState,
        paint: &'a dyn PixelSource,
    },
    Text {
        text: &'a str,
        font: moli_canvas::BitmapFont,
        baseline: moli_canvas::TextBaseline,
        x: f64,
        y: f64,
        paint: &'a dyn PixelSource,
    },
}

impl CanvasDrawingState {
    pub(super) fn for_context<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
    ) -> Self {
        let context = moli_webapi_declare::web_api_object_target(scope, context)
            .expect("validated Canvas drawing receiver");
        let operation = context2d::context_composite_operation(scope, context);
        let offset = [
            context2d::context_number_slot(
                scope,
                context,
                super::CANVAS_CONTEXT_SHADOW_OFFSET_X_SLOT,
            )
            .unwrap_or(0.0),
            context2d::context_number_slot(
                scope,
                context,
                super::CANVAS_CONTEXT_SHADOW_OFFSET_Y_SLOT,
            )
            .unwrap_or(0.0),
        ];
        let blur =
            context2d::context_number_slot(scope, context, super::CANVAS_CONTEXT_SHADOW_BLUR_SLOT)
                .unwrap_or(0.0);
        let shadow = if blur == 0.0 && offset == [0.0; 2] {
            None
        } else {
            let color = super::style_state::context_style_channels(
                scope,
                context,
                super::CANVAS_CONTEXT_SHADOW_COLOR_SLOT,
            );
            (color[3] != 0.0).then_some(ShadowStyle {
                color,
                offset,
                sigma: (blur / 2.0).min(MAX_SHADOW_SIGMA),
            })
        };
        let opaque = shadow.is_some()
            && !super::settings::Canvas2dSettings::for_context(scope, context).alpha
            && !super::layers::active(scope, context);
        Self {
            operation,
            filter: super::state::canvas_filter(scope, context).filter(|f| f.active()),
            shadow,
            opaque,
        }
    }

    pub(super) fn prepend_layer_filter(
        &mut self,
        filter: Option<std::rc::Rc<super::filters::CanvasFilter>>,
    ) {
        if let Some(filter) = filter.filter(|filter| filter.active()) {
            self.filter = Some(filter.followed_by(self.filter.take()));
        }
    }

    pub(super) fn draw(
        &self,
        target: &mut CanvasImage,
        clip: Option<&[u8]>,
        source: DrawingSource<'_>,
    ) -> Result<(), PaintError> {
        let width = target.pixels.width();
        let height = target.pixels.height();
        if width == 0 || height == 0 {
            return Ok(());
        }
        if let Some(filter) = &self.filter {
            let pixels = filter.render(&source, width, height, [0.0; 2], target.color_space)?;
            self.composite_shadow(target, clip, &source)?;
            target
                .pixels
                .composite_pixels(clip, self.operation, &pixels)
                .expect("validated filter and clipping dimensions");
        } else if let DrawingSource::Layer { paint } = source {
            self.composite_shadow(target, clip, &source)?;
            target
                .pixels
                .composite_pixels(clip, self.operation, paint)
                .expect("validated layer and clipping dimensions");
        } else {
            let surface = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
            // Filters, shadows and unbounded compositing can affect pixels
            // outside the geometry. Crop only the final bounded source mask.
            let region = if self.operation.affects_transparent_source() {
                surface
            } else {
                source.raster_region(surface)
            };
            if region.is_zero_area() {
                return self.composite_shadow(target, clip, &source);
            }
            let rect = moli_canvas::Rgba8Rect {
                x: region.x0 as u32,
                y: region.y0 as u32,
                width: region.width() as u32,
                height: region.height() as u32,
            };
            let (coverage, paint) =
                source.raster(rect.width, rect.height, [region.x0, region.y0])?;
            self.composite_shadow(target, clip, &source)?;
            target
                .pixels
                .composite_source_region(rect, &coverage, clip, self.operation, paint)
                .expect("validated raster and clipping dimensions");
        }
        Ok(())
    }

    fn composite_shadow(
        &self,
        target: &mut CanvasImage,
        clip: Option<&[u8]>,
        source: &DrawingSource<'_>,
    ) -> Result<(), PaintError> {
        let Some(shadow) = &self.shadow else {
            return Ok(());
        };
        let width = target.pixels.width();
        let region = ShadowRegion::new(width, target.pixels.height(), shadow)?;
        let alpha = if let Some(filter) = &self.filter {
            let pixels = filter.render(
                source,
                region.width,
                region.height,
                region.origin,
                target.color_space,
            )?;
            (0..region.height)
                .flat_map(|y| (0..region.width).map(move |x| (x, y)))
                .map(|(x, y)| pixels.sample(f64::from(x), f64::from(y))[3])
                .collect()
        } else {
            source.alpha(&region)?
        };
        let alpha = region.blur(alpha, [shadow.sigma; 2]);
        let shadow = ShadowPixels {
            width,
            alpha,
            color: shadow.color,
        };
        target
            .pixels
            .composite_pixels(clip, self.operation, &shadow)
            .expect("shadow and clip use the destination dimensions");
        // An alpha:false output becomes opaque after each compositing step,
        // including the intermediate shadow, before the source is composited.
        if self.opaque {
            target.pixels.force_opaque();
        }
        Ok(())
    }
}

pub(super) struct ShadowRegion {
    width: u32,
    height: u32,
    output_width: u32,
    output_height: u32,
    origin: [f64; 2],
    radius: [usize; 2],
}

impl ShadowRegion {
    fn new(width: u32, height: u32, shadow: &ShadowStyle) -> Result<Self, PaintError> {
        let radius = (shadow.sigma * 4.0).ceil() as u32;
        let overflow = PaintError::BufferLengthOverflow { width, height };
        let expanded_width = width
            .checked_add(radius * 2)
            .ok_or_else(|| overflow.clone())?;
        let expanded_height = height
            .checked_add(radius * 2)
            .ok_or_else(|| overflow.clone())?;
        // Coverage, raster work, float32 alpha, both convolution passes and the
        // final mask fit this conservative transient budget.
        let required_bytes = (expanded_width as usize)
            .checked_mul(expanded_height as usize)
            .and_then(|pixels| pixels.checked_mul(24))
            .ok_or(overflow)?;
        if required_bytes > moli_paint::MAX_TRANSIENT_RASTER_BYTES {
            return Err(PaintError::TransientRasterBudgetExceeded {
                required_bytes,
                max_bytes: moli_paint::MAX_TRANSIENT_RASTER_BYTES,
            });
        }
        Ok(Self {
            width: expanded_width,
            height: expanded_height,
            output_width: width,
            output_height: height,
            origin: [
                -shadow.offset[0] - f64::from(radius),
                -shadow.offset[1] - f64::from(radius),
            ],
            radius: [radius as usize; 2],
        })
    }

    pub(super) fn inset(width: u32, height: u32, radius: [u32; 2]) -> Self {
        Self {
            width,
            height,
            output_width: width - 2 * radius[0],
            output_height: height - 2 * radius[1],
            origin: [0.0; 2],
            radius: radius.map(|r| r as usize),
        }
    }

    pub(super) fn blur(&self, alpha: Vec<f32>, sigma: [f64; 2]) -> Vec<f32> {
        if self.radius == [0; 2] {
            return alpha;
        }
        let width = self.output_width as usize;
        let height = self.output_height as usize;
        let first = alpha[0];
        if alpha.iter().all(|value| *value == first) {
            return vec![first; width * height];
        }
        let mut output = vec![0.0; width * height];
        let kernel = |axis: usize| {
            let radius = self.radius[axis];
            if radius == 0 {
                return vec![1.0];
            }
            let mut weights: Vec<f64> = (0..radius * 2 + 1)
                .map(|index| {
                    let distance = (index as f64 - radius as f64) / sigma[axis];
                    (-0.5 * distance * distance).exp()
                })
                .collect();
            let sum: f64 = weights.iter().sum();
            for weight in &mut weights {
                *weight /= sum;
            }
            weights
        };
        let row_kernel = kernel(0);
        let column_kernel = kernel(1);
        let mut horizontal = vec![0.0; width * self.height as usize];
        // Only retain the columns that can contribute to the output bitmap.
        // Padding supplies the source on both sides, before applying any clip.
        for (source, destination) in alpha
            .chunks_exact(self.width as usize)
            .zip(horizontal.chunks_exact_mut(width))
        {
            if source.iter().all(|value| *value == 0.0) {
                continue;
            }
            for (x, value) in destination.iter_mut().enumerate() {
                *value = source[x..x + row_kernel.len()]
                    .iter()
                    .zip(&row_kernel)
                    .map(|(alpha, weight)| f64::from(*alpha) * weight)
                    .sum::<f64>() as f32;
            }
        }
        for y in 0..height {
            for x in 0..width {
                output[y * width + x] = column_kernel
                    .iter()
                    .enumerate()
                    .map(|(offset, weight)| {
                        f64::from(horizontal[(y + offset) * width + x]) * weight
                    })
                    .sum::<f64>() as f32;
            }
        }
        output
    }
}

impl DrawingSource<'_> {
    fn raster_region(&self, surface: kurbo::Rect) -> kurbo::Rect {
        let Self::Geometry { fragment, .. } = self else {
            return surface;
        };
        match fragment {
            PaintFragment::Fill {
                shape, transform, ..
            } => super::path::canvas_raster_region(surface, shape.bounds(), 0.0, *transform),
            PaintFragment::Stroke(stroke) => super::path::stroke_raster_region(surface, stroke),
            _ => unreachable!("Canvas geometry contains fills or strokes"),
        }
    }

    pub(super) fn raster(
        &self,
        width: u32,
        height: u32,
        origin: [f64; 2],
    ) -> Result<(Vec<u8>, &dyn PixelSource), PaintError> {
        Ok(match self {
            Self::Layer { paint } => {
                let length = moli_canvas::byte_len(width, height)
                    .ok_or(PaintError::BufferLengthOverflow { width, height })?;
                (vec![255; length], *paint)
            }
            Self::Geometry { fragment, paint } => {
                let mut fragment = (*fragment).clone();
                let transform = match &mut fragment {
                    PaintFragment::Fill { transform, .. } => transform,
                    PaintFragment::Stroke(stroke) => &mut stroke.transform,
                    _ => unreachable!("Canvas geometry contains fills or strokes"),
                };
                transform.coefficients[4] -= origin[0];
                transform.coefficients[5] -= origin[1];
                let mut snapshot = PaintSnapshot::new(
                    PaintViewport::new(width, height, 1.0),
                    PaintColor::new(0.0, 0.0, 0.0, 0.0),
                );
                snapshot.push_fragment(fragment);
                (moli_paint::raster_snapshot(&snapshot)?.rgba, *paint)
            }
            Self::Text {
                text,
                font,
                baseline,
                x,
                y,
                paint,
            } => {
                let mut coverage = vec![
                    0;
                    moli_canvas::byte_len(width, height)
                        .expect("validated drawing dimensions")
                ];
                moli_canvas::draw_text_with_baseline(
                    &mut coverage,
                    width,
                    height,
                    text,
                    x - origin[0],
                    y - origin[1],
                    *font,
                    *baseline,
                    [255; 4],
                );
                (coverage, *paint)
            }
            Self::Path { path, paint } => {
                let translated;
                let path = if origin == [0.0; 2] {
                    *path
                } else {
                    translated = path.transformed_snapshot(LayoutTransform2D::new([
                        1.0, 0.0, 0.0, 1.0, -origin[0], -origin[1],
                    ]));
                    &translated
                };
                let raster = moli_paint::raster_canvas_clip_mask(
                    width,
                    height,
                    &[moli_paint::CanvasClip {
                        path: path.clip_paint_path(width, height)?,
                        fill_rule: PaintFillRule::NonZero,
                    }],
                )?;
                (raster.rgba, *paint)
            }
        })
    }

    fn alpha(&self, region: &ShadowRegion) -> Result<Vec<f32>, PaintError> {
        let width = region.width;
        let (coverage, paint) = self.raster(width, region.height, region.origin)?;
        Ok(coverage
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(index, pixel)| {
                if pixel[3] == 0 {
                    return 0.0;
                }
                let x = (index % width as usize) as f64 + region.origin[0];
                let y = (index / width as usize) as f64 + region.origin[1];
                paint.sample(x, y)[3].clamp(0.0, 1.0) * (f32::from(pixel[3]) / 255.0)
            })
            .collect())
    }
}

struct ShadowPixels {
    width: u32,
    alpha: Vec<f32>,
    color: [f32; 4],
}

impl PixelSource for ShadowPixels {
    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        let mut color = self.color;
        color[3] *= self.alpha[y as usize * self.width as usize + x as usize];
        color
    }
}
