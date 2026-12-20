// SPDX-License-Identifier: MIT OR Apache-2.0

use std::sync::Arc;

use anyrender::{ImageRenderer, Paint, recording::RenderCommand};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_svg_dom::SvgImageDocument;
use moli_svg2anyrender::{
    LayoutSize, LayoutTransform2D, PaintError, PaintScene, PaintViewport, Scene, SvgPaintScene,
    SvgRenderError, render_svg,
};
use peniko::{
    Color, Fill,
    kurbo::{Affine, Rect},
};
use url::Url;

fn resolve_svg(source: &[u8], width: f32, height: f32) -> Arc<SvgPaintScene> {
    SvgImageDocument::parse(source, Url::parse("about:blank").unwrap())
        .unwrap()
        .layout(LayoutSize::new(width, height))
        .unwrap()
}

fn with_backdrop(width: u32, height: u32) -> Scene {
    let mut scene = Scene::new();
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        Color::from_rgba8(0, 255, 0, 255),
        None,
        &Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        anyrender::AntiAliasing::Enabled,
    );
    scene
}

fn render_pixels(scene: Scene, width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::new();
    VelloCpuImageRenderer::new(width, height).render_to_vec(
        |destination| destination.append_scene(scene, Affine::IDENTITY),
        &mut pixels,
    );
    pixels
}

fn pixel(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    pixels.as_chunks::<4>().0[y * width + x]
}

#[test]
fn placed_svg_and_nested_svg_keep_vector_commands() {
    let svg = resolve_svg(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8">
            <linearGradient id="paint">
                <stop stop-color="red"/>
                <stop offset=".5" stop-color="red"/>
                <stop offset="1" stop-color="yellow"/>
            </linearGradient>
            <path d="M0 0H12V8H0Z" fill="url(#paint)"/>
            <image x="2" y="2" width="4" height="4"
                href="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20viewBox='0%200%204%204'%3E%3Crect%20width='4'%20height='4'%20fill='blue'/%3E%3C/svg%3E"/>
        </svg>"##,
        12.0,
        8.0,
    );
    let mut scene = with_backdrop(36, 24);
    scene.push_clip_layer(
        Fill::NonZero,
        Affine::IDENTITY,
        &Rect::new(0.0, 0.0, 36.0, 22.0),
    );
    render_svg(
        &mut scene,
        &svg,
        PaintViewport::new(15, 9, 2.0),
        LayoutTransform2D::translation(6.0, 2.0),
    )
    .unwrap();
    assert!(scene.commands.iter().any(|command| {
        matches!(command, RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Gradient(_)))
    }));
    assert!(scene.commands.iter().all(|command| {
        !matches!(command, RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Image(_)))
    }));
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        Color::from_rgba8(255, 255, 0, 255),
        None,
        &Rect::new(31.0, 19.0, 36.0, 24.0),
        anyrender::AntiAliasing::Enabled,
    );
    scene.pop_layer();

    let pixels = render_pixels(scene, 36, 24);
    assert_eq!(pixel(&pixels, 36, 14, 6), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 36, 20, 12), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 36, 31, 6), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 36, 14, 20), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 36, 33, 20), [255, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 36, 33, 23), [0, 255, 0, 255]);
}

#[test]
fn vector_svg_appends_to_surfaces_larger_than_cpu_raster_limits() {
    let svg = resolve_svg(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
            <rect width="1" height="1" fill="red"/>
        </svg>"#,
        1.0,
        1.0,
    );
    for size in [10_000, 100_000] {
        let mut scene = Scene::new();
        render_svg(
            &mut scene,
            &svg,
            PaintViewport::new(size, size, 1.0),
            LayoutTransform2D::IDENTITY,
        )
        .unwrap();
        assert!(scene.commands.iter().any(|command| {
            matches!(command, RenderCommand::Fill(fill) if fill.brush == Paint::Solid(Color::from_rgba8(255, 0, 0, 255)))
        }));
    }
}

#[test]
fn svg_filter_and_mask_composite_over_the_destination() {
    let svg = resolve_svg(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16">
            <filter id="shift" filterUnits="userSpaceOnUse" x="0" y="0" width="18" height="10">
                <feOffset dx="8"/>
            </filter>
            <mask id="half" maskUnits="userSpaceOnUse" x="18" y="1" width="10" height="8">
                <rect x="21" y="1" width="5" height="8" fill="white"/>
            </mask>
            <rect x="1" y="2" width="6" height="4" fill="#060606" filter="url(#shift)"/>
            <rect x="18" y="1" width="10" height="8" fill="red" mask="url(#half)"/>
        </svg>"##,
        32.0,
        16.0,
    );
    let mut pixels = Vec::new();
    VelloCpuImageRenderer::new(80, 40).render_to_vec(
        |scene| {
            scene.append_scene(with_backdrop(80, 40), Affine::IDENTITY);
            render_svg(
                scene,
                &svg,
                PaintViewport::new(10_000, 10_000, 2.0),
                LayoutTransform2D::translation(3.0, 1.0),
            )
            .unwrap();
        },
        &mut pixels,
    );
    assert_eq!(pixel(&pixels, 80, 27, 8), [6, 6, 6, 255]);
    assert_eq!(pixel(&pixels, 80, 10, 8), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 80, 52, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 80, 46, 10), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 80, 62, 10), [0, 255, 0, 255]);
}

#[test]
fn svg_css_image_mask_fallback_preserves_graphics_and_clip_paths() {
    let svg = resolve_svg(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="12">
            <clipPath id="strip"><rect x="12" width="4" height="8"/></clipPath>
            <rect width="8" height="8" fill="red" style="mask-image:linear-gradient(black,black)"/>
            <g clip-path="url(#strip)"
                style="mask-image:linear-gradient(black,black),linear-gradient(black,black)">
                <rect x="12" width="8" height="8" fill="red"/>
            </g>
            <rect x="24" width="8" height="8" fill="red" mask="url(#missing)"/>
        </svg>"##,
        32.0,
        12.0,
    );
    let mut scene = with_backdrop(32, 12);
    render_svg(
        &mut scene,
        &svg,
        PaintViewport::new(32, 12, 1.0),
        LayoutTransform2D::IDENTITY,
    )
    .unwrap();
    let pixels = render_pixels(scene, 32, 12);
    assert_eq!(pixel(&pixels, 32, 4, 4), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 32, 14, 4), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 32, 18, 4), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 32, 28, 4), [0, 255, 0, 255]);
}

#[test]
fn failed_placement_or_filter_leaves_the_destination_unchanged() {
    let svg = resolve_svg(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
            <rect width="8" height="8" fill="lime"/>
            <filter id="blur" filterUnits="userSpaceOnUse" x="0" y="0" width="16" height="16">
                <feGaussianBlur stdDeviation="100000"/>
            </filter>
            <rect width="12" height="12" fill="red" filter="url(#blur)"/>
        </svg>"##,
        16.0,
        16.0,
    );
    let mut scene = with_backdrop(16, 16);
    let original = scene.clone();
    let output = PaintViewport::new(16, 16, 1.0);
    let bad_placement = LayoutTransform2D::translation(f32::NAN, 0.0);
    assert!(matches!(
        render_svg(&mut scene, &svg, output, bad_placement),
        Err(SvgRenderError::NonFinitePlacement)
    ));
    assert!(matches!(
        render_svg(&mut scene, &svg, output, LayoutTransform2D::IDENTITY),
        Err(SvgRenderError::Paint(
            PaintError::BackendDimensionLimit { .. }
        ))
    ));
    assert_eq!(scene, original);
}
