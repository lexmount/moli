//! Execute named SVG filter results using the same raster primitives as page paint.

use std::sync::Arc;

use anyrender::{Filter, ImageRenderer, PaintScene, filters::FilterEffect};
use anyrender_vello_cpu::{VelloCpuImageRenderer, VelloCpuScenePainter};
use moli_layout::{
    LayoutPoint, PaintColor, PaintCompositeMode,
    svg::{
        SvgFilterColorTransform, SvgFilterComposite, SvgFilterGraph, SvgFilterInput,
        SvgFilterOperation,
    },
};
use peniko::{
    BlendMode, Blob, Compose, Extend, ImageAlphaType, ImageBrush, ImageData, ImageFormat,
    ImageQuality, ImageSampler, Mix,
    kurbo::{Affine, Rect, Vec2},
};

use crate::{
    PaintError,
    geometry::to_backend_rect,
    scene::{to_backend_blend_mode, to_backend_color},
};

use super::{RasterBufferLayout, raster_buffer_layout, unpremultiply};

/// A device-aligned rectangle in the caller's coordinate space. Each
/// primitive can have a different origin, even far outside the viewport.
#[derive(Clone, Copy)]
pub(super) struct FilterArea {
    pub bounds: Rect,
    pub layout: RasterBufferLayout,
}

impl FilterArea {
    pub(super) fn new(bounds: Rect) -> Result<Option<Self>, PaintError> {
        if empty(bounds) {
            return Ok(None);
        }
        let bounds = bounds.expand();
        let layout = raster_buffer_layout(bounds.width() as f32, bounds.height() as f32, 1.0)?;
        Ok(Some(Self { bounds, layout }))
    }

    pub fn origin(self) -> Vec2 {
        self.bounds.origin().to_vec2()
    }

    fn byte_rows(self, output: Self) -> impl Iterator<Item = std::ops::Range<usize>> {
        let stride = self.layout.width as usize * 4;
        let x = (output.bounds.x0 - self.bounds.x0) as usize * 4;
        let y = (output.bounds.y0 - self.bounds.y0) as usize;
        let width = output.layout.width as usize * 4;
        (y..y + output.layout.height as usize).map(move |row| {
            let start = row * stride + x;
            start..start + width
        })
    }

    pub(super) fn compact_pixels(self, rgba: &mut Vec<u8>, output: Self) {
        if self.bounds == output.bounds {
            return;
        }
        let row_bytes = output.layout.width as usize * 4;
        for (row, source) in self.byte_rows(output).enumerate() {
            rgba.copy_within(source, row * row_bytes);
        }
        rgba.truncate(output.layout.byte_len);
    }
}

struct FilterStage {
    output: FilterArea,
    work: FilterArea,
}

pub(super) struct FilterPlan {
    pub source: Option<FilterArea>,
    pub required_bytes: usize,
    stages: Vec<Option<FilterStage>>,
    uses: Vec<usize>,
    source_alpha: bool,
}

impl FilterPlan {
    pub fn new(
        graph: &SvgFilterGraph,
        output: Rect,
        transform: Affine,
    ) -> Result<Self, PaintError> {
        let map_region = |region| {
            to_backend_rect(region)
                .map_or(Rect::ZERO, |region| transform.transform_rect_bbox(region))
        };
        let region = map_region(graph.region());
        let nodes = graph.nodes();
        let mut needed = vec![Rect::ZERO; nodes.len()];
        needed[nodes.len() - 1] = output.intersect(region);
        let mut stages: Vec<_> = (0..nodes.len()).map(|_| None).collect();
        let mut uses = vec![0; nodes.len()];
        let mut source = Rect::ZERO;
        let mut source_alpha = false;
        let mut largest_surface = 0;
        // Walk from the visible output back to the inputs. A large offset
        // changes a request's origin without enlarging its allocation.
        for (index, node) in nodes.iter().enumerate().rev() {
            let request = needed[index]
                .intersect(map_region(node.region))
                .intersect(region);
            let Some(output) = FilterArea::new(request)? else {
                continue;
            };
            let input = input_region(&node.operation, output.bounds, transform);
            let work = if matches!(
                node.operation,
                SvgFilterOperation::Blur { .. } | SvgFilterOperation::DropShadow { .. }
            ) {
                // A blur at the edge of a cropped request needs its sampling
                // halo in the render target until the effect has been applied.
                FilterArea::new(union(output.bounds, input))?.unwrap_or(output)
            } else {
                output
            };
            largest_surface = largest_surface.max(work.layout.byte_len);
            for &reference in node.operation.inputs() {
                match reference {
                    SvgFilterInput::SourceGraphic | SvgFilterInput::SourceAlpha => {
                        source = union(source, input.intersect(region));
                        source_alpha |= reference == SvgFilterInput::SourceAlpha;
                    }
                    SvgFilterInput::Result(index) => {
                        needed[index] = union(needed[index], input);
                        uses[index] += 1;
                    }
                    SvgFilterInput::Transparent => {}
                }
            }
            stages[index] = Some(FilterStage { output, work });
        }
        let source = FilterArea::new(source)?;
        if let Some(source) = source {
            largest_surface = largest_surface.max(source.layout.byte_len);
        }
        Ok(Self {
            source,
            stages,
            uses,
            source_alpha,
            required_bytes: largest_surface.saturating_mul(graph.raster_temporary_surfaces()),
        })
    }
}

fn empty(rect: Rect) -> bool {
    !rect.is_finite() || rect.width() <= 0.0 || rect.height() <= 0.0
}

fn union(a: Rect, b: Rect) -> Rect {
    if empty(a) {
        b
    } else if empty(b) {
        a
    } else {
        a.union(b)
    }
}

fn device_offset(transform: Affine, offset: LayoutPoint) -> Vec2 {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let (x, y) = (f64::from(offset.x), f64::from(offset.y));
    Vec2::new(a * x + c * y, b * x + d * y)
}

fn device_sigma(transform: Affine, sigma: f32) -> f32 {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    sigma * (((a.hypot(b) + c.hypot(d)) / 2.0) as f32)
}

fn input_region(operation: &SvgFilterOperation, output: Rect, transform: Affine) -> Rect {
    let halo =
        |sigma| f64::from(device_sigma(transform, sigma) * moli_image::GAUSSIAN_BLUR_OUTSET).ceil();
    match *operation {
        SvgFilterOperation::Blur { sigma, .. } => output.inflate(halo(sigma), halo(sigma)),
        SvgFilterOperation::Offset { offset, .. } => output - device_offset(transform, offset),
        SvgFilterOperation::DropShadow { offset, sigma, .. } => output
            .union((output - device_offset(transform, offset)).inflate(halo(sigma), halo(sigma))),
        _ => output,
    }
}

pub(super) struct FilterImage {
    pub area: FilterArea,
    pub rgba: Arc<Vec<u8>>,
}

impl FilterImage {
    fn pixel(&self, area: FilterArea, index: usize) -> [u8; 4] {
        let width = area.layout.width as usize;
        let x = (index % width) as f64 + (area.bounds.x0 - self.area.bounds.x0);
        let y = (index / width) as f64 + (area.bounds.y0 - self.area.bounds.y0);
        let source = self.area.layout;
        if x >= 0.0 && y >= 0.0 && x < f64::from(source.width) && y < f64::from(source.height) {
            self.rgba.as_chunks::<4>().0[y as usize * source.width as usize + x as usize]
        } else {
            [0; 4]
        }
    }
}

pub(super) fn evaluate(
    graph: &SvgFilterGraph,
    plan: FilterPlan,
    source: Option<FilterImage>,
    transform: Affine,
) -> Option<FilterImage> {
    let alpha = source
        .as_ref()
        .filter(|_| plan.source_alpha)
        .map(|source| FilterImage {
            area: source.area,
            rgba: Arc::new(
                source
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|pixel| [0, 0, 0, pixel[3]])
                    .collect(),
            ),
        });
    let mut remaining = plan.uses;
    let mut results: Vec<Option<FilterImage>> = (0..graph.nodes().len()).map(|_| None).collect();
    for (index, (node, stage)) in graph.nodes().iter().zip(plan.stages).enumerate() {
        let Some(stage) = stage else { continue };
        let input = |input| match input {
            SvgFilterInput::SourceGraphic => source.as_ref(),
            SvgFilterInput::SourceAlpha => alpha.as_ref(),
            SvgFilterInput::Transparent => None,
            SvgFilterInput::Result(index) => results[index].as_ref(),
        };
        let rgba = evaluate_node(&node.operation, input, &stage, transform, node.linear_rgb);
        results[index] = Some(FilterImage {
            area: stage.output,
            rgba: Arc::new(rgba),
        });
        for &input in node.operation.inputs() {
            if let SvgFilterInput::Result(input) = input {
                remaining[input] -= 1;
                if remaining[input] == 0 {
                    results[input] = None;
                }
            }
        }
    }
    results.pop().flatten()
}

fn evaluate_node<'a>(
    operation: &SvgFilterOperation,
    input: impl Fn(SvgFilterInput) -> Option<&'a FilterImage>,
    stage: &FilterStage,
    transform: Affine,
    linear_rgb: bool,
) -> Vec<u8> {
    let FilterStage { output, work } = *stage;
    let sample = |source: Option<&FilterImage>, index| {
        source.map_or([0; 4], |source| source.pixel(output, index))
    };
    // Vello supplies transformed sampling, Gaussian blur and blend modes.
    // Its inputs and outputs remain ordinary RGBA surfaces between graph nodes.
    match *operation {
        SvgFilterOperation::Blur {
            input: source,
            sigma,
        } => {
            let rgba = render(work.layout, linear_rgb, |scene| {
                effect_layer(
                    scene,
                    work.layout,
                    FilterEffect::blur(device_sigma(transform, sigma)),
                    |scene| {
                        draw_input(scene, work, input(source), linear_rgb, Vec2::ZERO);
                    },
                );
            });
            crop(rgba, work, output)
        }
        SvgFilterOperation::Offset {
            input: source,
            offset,
        } => {
            let source = input(source);
            let offset = device_offset(transform, offset);
            if offset.x.fract() == 0.0 && offset.y.fract() == 0.0 {
                let area = FilterArea {
                    bounds: output.bounds - offset,
                    ..output
                };
                pixels(output.layout, |index| {
                    source.map_or([0; 4], |source| source.pixel(area, index))
                })
            } else {
                render(output.layout, false, |scene| {
                    draw_input(scene, output, source, false, offset);
                })
            }
        }
        SvgFilterOperation::DropShadow {
            input: source,
            offset,
            sigma,
            color,
        } => {
            let offset = device_offset(transform, offset);
            let effect = FilterEffect::drop_shadow(
                offset.x as f32,
                offset.y as f32,
                device_sigma(transform, sigma),
                to_backend_color(working_color(color, linear_rgb)),
            );
            let rgba = render(work.layout, linear_rgb, |scene| {
                effect_layer(scene, work.layout, effect, |scene| {
                    draw_input(scene, work, input(source), linear_rgb, Vec2::ZERO);
                });
            });
            crop(rgba, work, output)
        }
        SvgFilterOperation::Blend {
            inputs: [front, back],
            mode,
        } => render(output.layout, linear_rgb, |scene| {
            draw_input(scene, output, input(back), linear_rgb, Vec2::ZERO);
            scene.push_layer(
                to_backend_blend_mode(mode, PaintCompositeMode::SrcOver),
                1.0,
                Affine::IDENTITY,
                &surface(output.layout),
                None,
                None,
            );
            draw_input(scene, output, input(front), linear_rgb, Vec2::ZERO);
            scene.pop_layer();
        }),
        SvgFilterOperation::Flood(color) => {
            let rgba = [
                byte(color.red),
                byte(color.green),
                byte(color.blue),
                byte(color.alpha),
            ];
            pixels(output.layout, |_| if rgba[3] == 0 { [0; 4] } else { rgba })
        }
        SvgFilterOperation::Color {
            input: source,
            operation: ref color,
        } => {
            let source = input(source);
            color_transform(
                |index| sample(source, index),
                output.layout,
                color,
                linear_rgb,
            )
        }
        SvgFilterOperation::Merge(ref inputs) => {
            let inputs: Vec<_> = inputs.iter().filter_map(|&node| input(node)).collect();
            pixels(output.layout, |index| {
                let mut color = [0.0; 4];
                for source in &inputs {
                    let source = read_premultiplied(source.pixel(output, index), linear_rgb);
                    color = composite(source, color, SvgFilterComposite::Over);
                }
                write_premultiplied(color, linear_rgb)
            })
        }
        SvgFilterOperation::Composite {
            inputs: [front, back],
            operation,
        } => {
            let front = input(front);
            let back = input(back);
            pixels(output.layout, |index| {
                let front = read_premultiplied(sample(front, index), linear_rgb);
                let back = read_premultiplied(sample(back, index), linear_rgb);
                write_premultiplied(composite(front, back, operation), linear_rgb)
            })
        }
    }
}

fn crop(rgba: Vec<u8>, area: FilterArea, output: FilterArea) -> Vec<u8> {
    if area.bounds == output.bounds {
        return rgba;
    }
    let mut cropped = Vec::with_capacity(output.layout.byte_len);
    for row in area.byte_rows(output) {
        cropped.extend_from_slice(&rgba[row]);
    }
    cropped
}

fn surface(layout: RasterBufferLayout) -> Rect {
    Rect::new(0.0, 0.0, f64::from(layout.width), f64::from(layout.height))
}

fn render(
    layout: RasterBufferLayout,
    linear_rgb: bool,
    operation: impl FnOnce(&mut VelloCpuScenePainter),
) -> Vec<u8> {
    let mut rgba = Vec::new();
    VelloCpuImageRenderer::new(layout.width, layout.height).render_to_vec(operation, &mut rgba);
    unpremultiply::<false>(&mut rgba);
    if linear_rgb {
        translate_color_space(&mut rgba, from_linear);
    }
    rgba
}

fn effect_layer(
    scene: &mut VelloCpuScenePainter,
    layout: RasterBufferLayout,
    effect: FilterEffect,
    input: impl FnOnce(&mut VelloCpuScenePainter),
) {
    scene.push_layer(
        BlendMode::new(Mix::Normal, Compose::SrcOver),
        1.0,
        Affine::IDENTITY,
        &surface(layout),
        Some(Arc::new(Filter::single(effect))),
        None,
    );
    input(scene);
    scene.pop_layer();
}

fn draw_input(
    scene: &mut impl PaintScene,
    output: FilterArea,
    source: Option<&FilterImage>,
    linear_rgb: bool,
    offset: Vec2,
) {
    let Some(source) = source else { return };
    let data = if linear_rgb {
        let mut converted = source.rgba.as_ref().clone();
        translate_color_space(&mut converted, to_linear);
        Arc::new(converted)
    } else {
        source.rgba.clone()
    };
    let brush = ImageBrush {
        image: ImageData {
            data: Blob::new(data),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: source.area.layout.width,
            height: source.area.layout.height,
        },
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha: 1.0,
        },
    };
    scene.draw_image(
        brush.as_ref(),
        Affine::translate(source.area.origin() - output.origin() + offset),
    );
}

fn to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(value: f32) -> f32 {
    if value <= 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn translate_color_space(pixels: &mut [u8], convert: fn(f32) -> f32) {
    let lookup: [u8; 256] = std::array::from_fn(|value| byte(convert(value as f32 / 255.0)));
    for pixel in pixels.as_chunks_mut::<4>().0 {
        for channel in &mut pixel[..3] {
            *channel = lookup[usize::from(*channel)];
        }
    }
}

fn working_color(color: PaintColor, linear_rgb: bool) -> PaintColor {
    if linear_rgb {
        PaintColor::new(
            to_linear(color.red),
            to_linear(color.green),
            to_linear(color.blue),
            color.alpha,
        )
    } else {
        color
    }
}

fn byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn pixels(layout: RasterBufferLayout, color: impl Fn(usize) -> [u8; 4]) -> Vec<u8> {
    let mut rgba = vec![0; layout.byte_len];
    for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *pixel = color(index);
    }
    rgba
}

fn color_transform(
    input: impl Fn(usize) -> [u8; 4],
    layout: RasterBufferLayout,
    operation: &SvgFilterColorTransform,
    linear_rgb: bool,
) -> Vec<u8> {
    use anyrender::filters::color_transformation::ColorMatrix;
    let matrix = match *operation {
        SvgFilterColorTransform::Matrix(matrix) => matrix,
        SvgFilterColorTransform::Saturate(amount) => ColorMatrix::saturate(amount).0,
        SvgFilterColorTransform::HueRotate(angle) => ColorMatrix::hue_rotate(angle).0,
        SvgFilterColorTransform::LuminanceToAlpha => [
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2125,
            0.7154, 0.0721, 0.0, 0.0,
        ],
    };
    pixels(layout, |index| {
        let rgba = read(input(index), linear_rgb);
        let result: [f32; 4] = std::array::from_fn(|channel| {
            let row = &matrix[channel * 5..channel * 5 + 5];
            (row[0] * rgba[0] + row[1] * rgba[1] + row[2] * rgba[2] + row[3] * rgba[3] + row[4])
                .clamp(0.0, 1.0)
        });
        if result[3] <= 0.0 {
            return [0; 4];
        }
        write(result, linear_rgb)
    })
}

fn read(pixel: [u8; 4], linear_rgb: bool) -> [f32; 4] {
    let mut color = pixel.map(|byte| f32::from(byte) / 255.0);
    if linear_rgb {
        color[..3]
            .iter_mut()
            .for_each(|channel| *channel = to_linear(*channel));
    }
    color
}

fn write(mut color: [f32; 4], linear_rgb: bool) -> [u8; 4] {
    if linear_rgb {
        color[..3]
            .iter_mut()
            .for_each(|channel| *channel = from_linear(*channel));
    }
    color.map(byte)
}

fn read_premultiplied(pixel: [u8; 4], linear_rgb: bool) -> [f32; 4] {
    let [r, g, b, a] = read(pixel, linear_rgb);
    [r * a, g * a, b * a, a]
}

fn write_premultiplied(color: [f32; 4], linear_rgb: bool) -> [u8; 4] {
    let [r, g, b, a] = color;
    if a <= 0.0 {
        return [0; 4];
    }
    write([r / a, g / a, b / a, a], linear_rgb)
}

fn composite(source: [f32; 4], destination: [f32; 4], operator: SvgFilterComposite) -> [f32; 4] {
    let (a, b) = (source[3], destination[3]);
    let (source_factor, destination_factor) = match operator {
        SvgFilterComposite::Over => (1.0, 1.0 - a),
        SvgFilterComposite::In => (b, 0.0),
        SvgFilterComposite::Out => (1.0 - b, 0.0),
        SvgFilterComposite::Atop => (b, 1.0 - a),
        SvgFilterComposite::Xor => (1.0 - b, 1.0 - a),
        SvgFilterComposite::Arithmetic([k1, k2, k3, k4]) => {
            let mut result: [f32; 4] = std::array::from_fn(|index| {
                let (s, d) = (source[index], destination[index]);
                (k1 * s * d + k2 * s + k3 * d + k4).clamp(0.0, 1.0)
            });
            let alpha = result[3];
            result[..3]
                .iter_mut()
                .for_each(|value| *value = value.min(alpha));
            return result;
        }
    };
    std::array::from_fn(|index| {
        source[index] * source_factor + destination[index] * destination_factor
    })
}
