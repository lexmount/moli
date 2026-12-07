//! Cache compact device-pixel coverage masks for CSS box shadows.
//!
//! Like Skia's rounded-rect blur, this keeps corners and straight-edge profiles
//! in a small alpha mask. The box size and the tint belong to the draw call.

mod blur;
#[cfg(test)]
mod tests;

use std::{cell::RefCell, collections::VecDeque, sync::Arc};

use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_layout::{PaintBoxShadow, PaintCornerRadii, PaintCornerRadius};
use peniko::kurbo::{Affine, BezPath, PathEl, Rect, Shape, Vec2};
use peniko::{Blob, Color, Fill, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality};

use self::blur::MaskBlur;
use super::RasterPaintResources;
use crate::PaintError;
use crate::geometry::{
    device_transform, normalize_radii, outset_radii, rect_path, rounded_rect_path, to_backend_rect,
};
use crate::scene::to_backend_color;

const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;
const MAX_MASK_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 128;
pub(super) const MAX_RASTER_SHADOW_IMAGE_BYTES: usize = 32 * 1024 * 1024;

thread_local! {
    static SHADOWS: RefCell<ShadowCache> = const { RefCell::new(ShadowCache {
        entries: VecDeque::new(),
        bytes: 0,
        scratch: MaskScratch::new(),
    }) };
}

/// A compact axis has one center texel whose convolution sees only straight
/// edges. The outer sections include the corners and the inner/outer blur
/// support. At draw time only the center section changes length.
#[derive(Clone, Copy, PartialEq)]
struct MaskAxis {
    near_phase: f64,
    far_phase: f64,
    sections: [usize; 3],
}

impl MaskAxis {
    fn new(near: f64, far: f64, near_radius: f32, far_radius: f32, halo: usize) -> Option<Self> {
        let near_phase = near - near.floor();
        let far_phase = far.ceil() - far;
        let first = (f64::from(near_radius) + near_phase).ceil() + (2 * halo) as f64;
        let last = (f64::from(far_radius) + far_phase).ceil() + (2 * halo) as f64;
        let full = far.ceil() - near.floor() + (2 * halo) as f64;
        let compact = first + 1.0 + last;
        let length = compact.min(full);
        if !(1.0..=f64::from(u16::MAX)).contains(&length) {
            return None;
        }
        // A small box has no invariant center column/row. Keep that axis at
        // its natural size if the resulting full mask still fits the budget.
        let sections = if compact < full {
            [first as usize, 1, last as usize]
        } else {
            [0, full as usize, 0]
        };
        Some(Self {
            near_phase,
            far_phase,
            sections,
        })
    }

    fn length(self) -> usize {
        self.sections.into_iter().sum()
    }

    fn destinations(self, near: f64, far: f64) -> [f64; 4] {
        [
            near,
            near + self.sections[0] as f64,
            far - self.sections[2] as f64,
            far,
        ]
    }
}

#[derive(Clone, PartialEq)]
struct MaskKey {
    radii: PaintCornerRadii,
    blur: MaskBlur,
    x: MaskAxis,
    y: MaskAxis,
}

struct ShadowGeometry {
    key: MaskKey,
    ink: Rect,
    border: Rect,
    border_radii: PaintCornerRadii,
}

impl ShadowGeometry {
    fn new(shadow: &PaintBoxShadow, scale: f64) -> Option<Self> {
        let rect = to_backend_rect(shadow.rect)?;
        let device = device_transform(shadow.transform, scale);
        let [sx, yx, xy, sy, _, _] = device.as_coeffs();
        if shadow.inset
            || !shadow.transform.is_finite()
            || !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
            || !shadow.spread_radius.is_finite()
            || sx != sy
            || sx <= 0.0
            || yx != 0.0
            || xy != 0.0
        {
            return None;
        }
        let blur = MaskBlur::new(f64::from(shadow.blur_radius) * sx * 0.5)?;
        let spread = shadow.spread_radius;
        let shadow_rect = rect.inflate(f64::from(spread), f64::from(spread));
        if shadow_rect.width() <= 0.0 || shadow_rect.height() <= 0.0 {
            return None;
        }
        let offset = Vec2::new(
            f64::from(shadow.offset.x) * sx,
            f64::from(shadow.offset.y) * sy,
        );
        let border = device.transform_rect_bbox(rect);
        let caster = device.transform_rect_bbox(shadow_rect) + offset;
        if !border.is_finite() || !caster.is_finite() || caster.is_zero_area() {
            return None;
        }

        let local_radii = normalize_radii(shadow.radii, rect.width(), rect.height());
        let border_radii = scale_radii(local_radii, sx);
        let radii = if spread == 0.0 {
            border_radii
        } else {
            scale_radii(
                normalize_radii(
                    outset_radii(local_radii, spread),
                    shadow_rect.width(),
                    shadow_rect.height(),
                ),
                sx,
            )
        };
        let halo = blur.radius();
        let x = MaskAxis::new(
            caster.x0,
            caster.x1,
            radii.top_left.x.max(radii.bottom_left.x),
            radii.top_right.x.max(radii.bottom_right.x),
            halo,
        )?;
        let y = MaskAxis::new(
            caster.y0,
            caster.y1,
            radii.top_left.y.max(radii.top_right.y),
            radii.bottom_left.y.max(radii.bottom_right.y),
            halo,
        )?;
        if x.length().checked_mul(y.length())? > MAX_MASK_BYTES {
            return None;
        }
        let ink = Rect::new(
            caster.x0.floor(),
            caster.y0.floor(),
            caster.x1.ceil(),
            caster.y1.ceil(),
        )
        .inflate(halo as f64, halo as f64);
        Some(Self {
            key: MaskKey { radii, blur, x, y },
            ink,
            border,
            border_radii,
        })
    }
}

fn scale_radii(radii: PaintCornerRadii, scale: f64) -> PaintCornerRadii {
    let scaled = |radius: PaintCornerRadius| {
        PaintCornerRadius::new(
            (f64::from(radius.x) * scale) as f32,
            (f64::from(radius.y) * scale) as f32,
        )
    };
    PaintCornerRadii {
        top_left: scaled(radii.top_left),
        top_right: scaled(radii.top_right),
        bottom_right: scaled(radii.bottom_right),
        bottom_left: scaled(radii.bottom_left),
    }
}

struct MaskPatch {
    column: usize,
    row: usize,
    width: usize,
    height: usize,
    alpha: Vec<u8>,
}

struct ShadowMask {
    patches: Vec<MaskPatch>,
    bytes: usize,
}

struct MaskScratch {
    renderer: Option<VelloCpuImageRenderer>,
    dimensions: (u32, u32),
    rgba: Vec<u8>,
    alpha: Vec<u8>,
}

impl MaskScratch {
    const fn new() -> Self {
        Self {
            renderer: None,
            dimensions: (0, 0),
            rgba: Vec::new(),
            alpha: Vec::new(),
        }
    }

    fn coverage(&mut self, width: u32, height: u32, path: &BezPath) -> &mut [u8] {
        let dimensions = (width, height);
        match &mut self.renderer {
            Some(renderer) if self.dimensions == dimensions => renderer.reset(),
            Some(renderer) => renderer.resize(width, height),
            None => self.renderer = Some(VelloCpuImageRenderer::new(width, height)),
        }
        self.dimensions = dimensions;
        self.rgba.clear();
        self.renderer
            .as_mut()
            .expect("mask renderer was initialized")
            .render_to_vec(
                |scene| scene.fill(Fill::NonZero, Affine::IDENTITY, Color::WHITE, None, path),
                &mut self.rgba,
            );
        self.alpha.clear();
        self.alpha
            .extend(self.rgba.as_chunks::<4>().0.iter().map(|pixel| pixel[3]));
        &mut self.alpha
    }
}

impl ShadowMask {
    fn render(key: &MaskKey, scratch: &mut MaskScratch) -> Self {
        let width = key.x.length();
        let height = key.y.length();
        let halo = key.blur.radius() as f64;
        let caster = Rect::new(
            halo + key.x.near_phase,
            halo + key.y.near_phase,
            width as f64 - halo - key.x.far_phase,
            height as f64 - halo - key.y.far_phase,
        );
        let path = rounded_rect_path(caster, key.radii, true);
        let alpha = scratch.coverage(width as u32, height as u32, &path);
        key.blur.apply(alpha, width, height);

        let mut patches = Vec::with_capacity(9);
        let mut y = 0;
        for (row, patch_height) in key.y.sections.into_iter().enumerate() {
            let mut x = 0;
            for (column, patch_width) in key.x.sections.into_iter().enumerate() {
                if patch_width > 0 && patch_height > 0 {
                    let mut pixels = Vec::with_capacity(patch_width * patch_height);
                    for line in alpha.chunks_exact(width).skip(y).take(patch_height) {
                        pixels.extend_from_slice(&line[x..x + patch_width]);
                    }
                    if pixels.iter().any(|&coverage| coverage != 0) {
                        patches.push(MaskPatch {
                            column,
                            row,
                            width: patch_width,
                            height: patch_height,
                            alpha: pixels,
                        });
                    }
                }
                x += patch_width;
            }
            y += patch_height;
        }
        let bytes = patches.iter().map(|patch| patch.alpha.len()).sum();
        Self { patches, bytes }
    }

    fn paint(
        &self,
        scene: &mut impl PaintScene,
        geometry: &ShadowGeometry,
        color: Color,
        output: Option<Rect>,
        resources: &mut RasterPaintResources,
    ) -> Result<(), PaintError> {
        let x = geometry
            .key
            .x
            .destinations(geometry.ink.x0, geometry.ink.x1);
        let y = geometry
            .key
            .y
            .destinations(geometry.ink.y0, geometry.ink.y1);
        let mut visible = self.patches.iter().filter_map(|patch| {
            let dst = Rect::new(
                x[patch.column],
                y[patch.row],
                x[patch.column + 1],
                y[patch.row + 1],
            );
            output
                .is_none_or(|output| !output.intersect(dst).is_zero_area())
                .then_some((patch, dst))
        });
        let bytes = visible
            .clone()
            .map(|(patch, _)| patch.image_bytes())
            .sum::<usize>();
        let use_images = bytes <= resources.shadow_image_bytes;
        if use_images {
            resources.shadow_image_bytes -= bytes;
        }
        let [r, g, b, opacity] = color.components;
        let tint = std::array::from_fn(|coverage| {
            let a = coverage as f32 * opacity;
            [
                (r * a).round() as u8,
                (g * a).round() as u8,
                (b * a).round() as u8,
                a.round() as u8,
            ]
        });
        let mut clip = rect_path(geometry.ink.union(geometry.border).inflate(1.0, 1.0), true);
        clip.extend(rounded_rect_path(
            geometry.border,
            geometry.border_radii,
            false,
        ));
        scene.push_clip_layer(Affine::IDENTITY, &clip);
        let result = visible.try_for_each(|(patch, dst)| {
            if patch.alpha.len() == 1 {
                let color = color.multiply_alpha(f32::from(patch.alpha[0]) / 255.0);
                scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &dst);
            } else if use_images {
                patch.paint_image(scene, dst, &tint);
            } else {
                patch.paint_coverage_runs(scene, dst, output, &tint, resources)?;
            }
            Ok(())
        });
        scene.pop_layer();
        result
    }
}

impl MaskPatch {
    fn image_bytes(&self) -> usize {
        if self.alpha.len() == 1 {
            0
        } else {
            4 * self.alpha.len()
        }
    }

    fn paint_image(&self, scene: &mut impl PaintScene, dst: Rect, tint: &[[u8; 4]; 256]) {
        // AnyRender's sampled images are RGBA/BGRA. Tint only the compact
        // patches submitted to the scene and keep the shared mask in A8.
        let mut rgba = Vec::with_capacity(self.image_bytes());
        for &alpha in &self.alpha {
            rgba.extend_from_slice(&tint[usize::from(alpha)]);
        }
        let image = ImageBrush::new(ImageData {
            data: Blob::new(Arc::new(rgba)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            width: self.width as u32,
            height: self.height as u32,
        })
        .with_quality(ImageQuality::Low);
        scene.draw_image(
            image.as_ref(),
            Affine::translate(dst.origin().to_vec2())
                * Affine::scale_non_uniform(
                    dst.width() / self.width as f64,
                    dst.height() / self.height as f64,
                ),
        );
    }

    fn paint_coverage_runs(
        &self,
        scene: &mut impl PaintScene,
        dst: Rect,
        output: Option<Rect>,
        tint: &[[u8; 4]; 256],
        resources: &mut RasterPaintResources,
    ) -> Result<(), PaintError> {
        // A patch either keeps its source length or stretches a single
        // texel on an axis. Every texel maps to whole device pixels, so
        // solid runs reproduce nearest-neighbor sampling of the same mask.
        // Account for the path elements and allocation slack when images
        // cannot be used; the runs are kept by the paint scene until raster.
        const RUN_PATH_BYTES: usize = 2 * 5 * size_of::<PathEl>();
        let mut paths: [BezPath; 256] = std::array::from_fn(|_| BezPath::new());
        let sx = dst.width() / self.width as f64;
        let sy = dst.height() / self.height as f64;
        for (y, row) in self.alpha.chunks_exact(self.width).enumerate() {
            let mut x = 0;
            for run in row.chunk_by(|&a, &b| tint[usize::from(a)] == tint[usize::from(b)]) {
                let coverage = usize::from(run[0]);
                let end = x + run.len();
                if tint[coverage][3] != 0 {
                    let rect = Rect::new(
                        dst.x0 + x as f64 * sx,
                        dst.y0 + y as f64 * sy,
                        dst.x0 + end as f64 * sx,
                        dst.y0 + (y + 1) as f64 * sy,
                    );
                    if output.is_none_or(|output| !rect.intersect(output).is_zero_area()) {
                        resources.reserve(RUN_PATH_BYTES)?;
                        paths[coverage].extend(rect.path_elements(0.0));
                    }
                }
                x = end;
            }
        }
        for (path, [r, g, b, a]) in paths.iter().zip(tint) {
            if !path.is_empty() {
                let a = f32::from(*a);
                let color = Color::new([
                    f32::from(*r) / a,
                    f32::from(*g) / a,
                    f32::from(*b) / a,
                    a / 255.0,
                ]);
                scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, path);
            }
        }
        Ok(())
    }
}

struct ShadowCache {
    entries: VecDeque<(MaskKey, ShadowMask)>,
    bytes: usize,
    scratch: MaskScratch,
}

impl ShadowCache {
    fn get(&mut self, key: &MaskKey) -> &ShadowMask {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(existing, _)| existing == key)
        {
            let entry = self.entries.remove(index).expect("located shadow entry");
            self.entries.push_back(entry);
        } else {
            let mask = ShadowMask::render(key, &mut self.scratch);
            while self.entries.len() >= MAX_ENTRIES || self.bytes + mask.bytes > MAX_CACHE_BYTES {
                self.bytes -= self
                    .entries
                    .pop_front()
                    .expect("bounded shadow cache")
                    .1
                    .bytes;
            }
            self.bytes += mask.bytes;
            self.entries.push_back((key.clone(), mask));
        }
        &self.entries.back().expect("shadow entry was inserted").1
    }
}

pub(super) fn paint_masked_shadow(
    scene: &mut impl PaintScene,
    shadow: &PaintBoxShadow,
    scale: f64,
    output: Option<Rect>,
    resources: &mut RasterPaintResources,
) -> Result<bool, PaintError> {
    let color = to_backend_color(shadow.color);
    if color.components[3] == 0.0 {
        return Ok(true);
    }
    let Some(geometry) = ShadowGeometry::new(shadow, scale) else {
        return Ok(false);
    };
    if output.is_some_and(|output| output.intersect(geometry.ink).is_zero_area()) {
        return Ok(true);
    }
    SHADOWS.with_borrow_mut(|cache| {
        cache
            .get(&geometry.key)
            .paint(scene, &geometry, color, output, resources)
    })?;
    Ok(true)
}
