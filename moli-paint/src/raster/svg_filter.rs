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
    geometry::to_backend_rect,
    scene::{to_backend_blend_mode, to_backend_color},
};

use super::{RasterBufferLayout, unpremultiply};

pub(super) fn evaluate(
    graph: &SvgFilterGraph,
    source: Vec<u8>,
    layout: RasterBufferLayout,
    transform: Affine,
) -> Vec<u8> {
    let source = Arc::new(source);
    let alpha = graph
        .nodes()
        .iter()
        .any(|node| {
            node.operation
                .inputs()
                .contains(&SvgFilterInput::SourceAlpha)
        })
        .then(|| {
            Arc::new(
                source
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|pixel| [0, 0, 0, pixel[3]])
                    .collect(),
            )
        });
    let mut remaining = graph.result_uses();
    let mut results: Vec<Option<Arc<Vec<u8>>>> = Vec::with_capacity(graph.nodes().len());
    for (index, node) in graph.nodes().iter().enumerate() {
        let input = |input| match input {
            SvgFilterInput::SourceGraphic => Some(&source),
            SvgFilterInput::SourceAlpha => alpha.as_ref(),
            SvgFilterInput::Transparent => None,
            SvgFilterInput::Result(index) => results[index].as_ref(),
        };
        let mut result = evaluate_node(&node.operation, input, layout, transform, node.linear_rgb);
        clip_pixels(
            &mut result,
            layout,
            to_backend_rect(node.region)
                .map_or(Rect::ZERO, |region| transform.transform_rect_bbox(region)),
        );
        for &input in node.operation.inputs() {
            if let SvgFilterInput::Result(input) = input {
                remaining[input] -= 1;
                if remaining[input] == 0 {
                    results[input] = None;
                }
            }
        }
        if index + 1 == graph.nodes().len() {
            return result;
        }
        results.push((remaining[index] > 0).then(|| Arc::new(result)));
    }
    unreachable!("an SVG filter graph contains an output node")
}

fn evaluate_node<'a>(
    operation: &SvgFilterOperation,
    input: impl Fn(SvgFilterInput) -> Option<&'a Arc<Vec<u8>>>,
    layout: RasterBufferLayout,
    transform: Affine,
    linear_rgb: bool,
) -> Vec<u8> {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let scale = ((a.hypot(b) + c.hypot(d)) / 2.0) as f32;
    let device_offset = |offset: LayoutPoint| {
        let (x, y) = (f64::from(offset.x), f64::from(offset.y));
        Vec2::new(a * x + c * y, b * x + d * y)
    };
    // Vello supplies transformed sampling, Gaussian blur and blend modes.
    // Its inputs and outputs remain ordinary RGBA surfaces between graph nodes.
    match *operation {
        SvgFilterOperation::Blur {
            input: source,
            sigma,
        } => render(layout, linear_rgb, |scene| {
            effect_layer(scene, layout, FilterEffect::blur(sigma * scale), |scene| {
                draw_input(scene, layout, input(source), linear_rgb, Affine::IDENTITY);
            });
        }),
        SvgFilterOperation::Offset {
            input: source,
            offset,
        } => render(layout, linear_rgb, |scene| {
            draw_input(
                scene,
                layout,
                input(source),
                linear_rgb,
                Affine::translate(device_offset(offset)),
            );
        }),
        SvgFilterOperation::DropShadow {
            input: source,
            offset,
            sigma,
            color,
        } => {
            let offset = device_offset(offset);
            let effect = FilterEffect::drop_shadow(
                offset.x as f32,
                offset.y as f32,
                sigma * scale,
                to_backend_color(working_color(color, linear_rgb)),
            );
            render(layout, linear_rgb, |scene| {
                effect_layer(scene, layout, effect, |scene| {
                    draw_input(scene, layout, input(source), linear_rgb, Affine::IDENTITY);
                });
            })
        }
        SvgFilterOperation::Blend {
            inputs: [front, back],
            mode,
        } => render(layout, linear_rgb, |scene| {
            draw_input(scene, layout, input(back), linear_rgb, Affine::IDENTITY);
            scene.push_layer(
                to_backend_blend_mode(mode, PaintCompositeMode::SrcOver),
                1.0,
                Affine::IDENTITY,
                &surface(layout),
                None,
                None,
            );
            draw_input(scene, layout, input(front), linear_rgb, Affine::IDENTITY);
            scene.pop_layer();
        }),
        SvgFilterOperation::Flood(color) => {
            let rgba = [
                byte(color.red),
                byte(color.green),
                byte(color.blue),
                byte(color.alpha),
            ];
            let mut output = vec![0; layout.byte_len];
            if rgba[3] != 0 {
                output.as_chunks_mut::<4>().0.fill(rgba);
            }
            output
        }
        SvgFilterOperation::Color {
            input: source,
            operation: ref color,
        } => color_transform(
            input(source).map(|data| data.as_slice()),
            layout,
            color,
            linear_rgb,
        ),
        SvgFilterOperation::Merge(ref inputs) => {
            let inputs: Vec<_> = inputs.iter().filter_map(|&node| input(node)).collect();
            pixels(layout, |index| {
                let mut color = [0.0; 4];
                for source in &inputs {
                    let source = read_premultiplied(source.as_slice(), index, linear_rgb);
                    color = composite(source, color, SvgFilterComposite::Over);
                }
                write_premultiplied(color, linear_rgb)
            })
        }
        SvgFilterOperation::Composite {
            inputs: [front, back],
            operation,
        } => {
            let front = input(front).map_or(&[][..], |bytes| bytes.as_slice());
            let back = input(back).map_or(&[][..], |bytes| bytes.as_slice());
            pixels(layout, |index| {
                let front = read_premultiplied(front, index, linear_rgb);
                let back = read_premultiplied(back, index, linear_rgb);
                write_premultiplied(composite(front, back, operation), linear_rgb)
            })
        }
    }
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
    layout: RasterBufferLayout,
    source: Option<&Arc<Vec<u8>>>,
    linear_rgb: bool,
    transform: Affine,
) {
    let Some(source) = source else { return };
    let data = if linear_rgb {
        let mut converted = source.as_ref().clone();
        translate_color_space(&mut converted, to_linear);
        Arc::new(converted)
    } else {
        source.clone()
    };
    let brush = ImageBrush {
        image: ImageData {
            data: Blob::new(data),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: layout.width,
            height: layout.height,
        },
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha: 1.0,
        },
    };
    scene.draw_image(brush.as_ref(), transform);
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
    input: Option<&[u8]>,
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
        let rgba = read(input.unwrap_or_default(), index, linear_rgb);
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

fn read(bytes: &[u8], index: usize, linear_rgb: bool) -> [f32; 4] {
    let Some(pixel) = bytes.as_chunks::<4>().0.get(index) else {
        return [0.0; 4];
    };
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

fn read_premultiplied(bytes: &[u8], index: usize, linear_rgb: bool) -> [f32; 4] {
    let [r, g, b, a] = read(bytes, index, linear_rgb);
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

fn clip_pixels(rgba: &mut [u8], layout: RasterBufferLayout, region: Rect) {
    let region = region.intersect(surface(layout));
    if region.is_zero_area() || !region.is_finite() {
        rgba.fill(0);
        return;
    }
    let left = region.x0.floor() as usize * 4;
    let right = region.x1.ceil() as usize * 4;
    let rows = region.y0.floor() as usize..region.y1.ceil() as usize;
    for (y, row) in rgba.chunks_exact_mut(layout.width as usize * 4).enumerate() {
        if rows.contains(&y) {
            row[..left].fill(0);
            row[right..].fill(0);
        } else {
            row.fill(0);
        }
    }
}
