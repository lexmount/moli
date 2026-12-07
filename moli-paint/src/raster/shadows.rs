//! Coverage masks and a compact mask cache for CSS box shadows.
//!
//! Like Skia's rounded-rect blur, this keeps corners and straight-edge profiles
//! in a small alpha mask. The box size and the tint belong to the draw call.

mod blur;
mod region;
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
    device_transform, finite_nonnegative, finite_or_zero, normalize_radii, outset_radii, rect_path,
    rounded_rect_path, to_backend_rect,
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
    blurs: (MaskBlur, MaskBlur),
    x: MaskAxis,
    y: MaskAxis,
    inset: bool,
}

#[derive(Clone, Copy)]
struct MaskGeometry {
    caster: Rect,
    radii: PaintCornerRadii,
    blurs: (MaskBlur, MaskBlur),
    inset: bool,
}

impl MaskGeometry {
    fn ink(self) -> Rect {
        let (x, y) = self.blurs;
        self.caster
            .expand()
            .inflate(x.radius() as f64, y.radius() as f64)
    }

    fn raster_bounds(self, region: Rect) -> Rect {
        let (x, y) = self.blurs;
        region
            .inflate(x.radius() as f64, y.radius() as f64)
            .intersect(self.ink().union(region))
    }
}

struct ShadowGeometry {
    // Each axis is sampled independently before the CSS transform is applied.
    to_device: Affine,
    mask: MaskGeometry,
    ink: Rect,
    border: Rect,
    border_radii: PaintCornerRadii,
}

impl ShadowGeometry {
    fn new(shadow: &PaintBoxShadow, scale: f64) -> Option<Self> {
        let rect = to_backend_rect(shadow.rect)?;
        let device = device_transform(shadow.transform, scale);
        let [a, b, c, d, _, _] = device.as_coeffs();
        let (plane, to_device) = if b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0 {
            (device, Affine::IDENTITY)
        } else {
            // The rows of the inverse sample transform have unit length.
            // This bounds the source footprint of a device tile under shear
            // and near-singular transforms, as well as rotation and reflection.
            let det = device.determinant().abs();
            let sx = det / c.hypot(d);
            let sy = det / a.hypot(b);
            let inverse = Affine::scale_non_uniform(sx.recip(), sy.recip());
            let to_device = device * inverse;
            if !to_device.is_finite() || !to_device.inverse().is_finite() {
                return None;
            }
            (Affine::scale_non_uniform(sx, sy), to_device)
        };
        let [sx, _, _, sy, _, _] = plane.as_coeffs();
        let sigma = f64::from(finite_nonnegative(shadow.blur_radius)) * 0.5;
        let blur_x = MaskBlur::new(sigma * sx);
        let blur_y = MaskBlur::new(sigma * sy);
        let spread = finite_or_zero(shadow.spread_radius) * if shadow.inset { -1.0 } else { 1.0 };
        let shadow_rect = rect.inflate(f64::from(spread), f64::from(spread));
        let offset = Vec2::new(
            f64::from(finite_or_zero(shadow.offset.x)) * sx,
            f64::from(finite_or_zero(shadow.offset.y)) * sy,
        );
        let border = plane.transform_rect_bbox(rect);
        let caster = if shadow_rect.width() <= 0.0 || shadow_rect.height() <= 0.0 {
            Rect::ZERO
        } else {
            plane.transform_rect_bbox(shadow_rect) + offset
        };
        if !border.is_finite() || !caster.is_finite() || border.is_zero_area() {
            return None;
        }

        let local_radii = normalize_radii(shadow.radii, rect.width(), rect.height());
        let border_radii = scale_radii(local_radii, sx, sy);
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
                sy,
            )
        };
        let mask = MaskGeometry {
            caster,
            radii,
            blurs: (blur_x, blur_y),
            inset: shadow.inset,
        };
        Some(Self {
            to_device,
            mask,
            ink: mask.ink(),
            border,
            border_radii,
        })
    }

    fn bounds(&self) -> Rect {
        if self.mask.inset {
            self.border
        } else {
            self.ink
        }
    }

    fn clip(&self) -> BezPath {
        if self.mask.inset {
            rounded_rect_path(self.border, self.border_radii, true)
        } else {
            let outer = self.ink.union(self.border).inflate(1.0, 1.0);
            let mut clip = rect_path(outer, true);
            clip.extend(rounded_rect_path(self.border, self.border_radii, false));
            clip
        }
    }

    fn compact_key(&self) -> Option<MaskKey> {
        // Transformed patch edges would be antialiased independently. Sample
        // the visible region as a single mask, tiling only large regions.
        if self.to_device != Affine::IDENTITY {
            return None;
        }
        let (blur_x, blur_y) = self.mask.blurs;
        let radii = self.mask.radii;
        let x = MaskAxis::new(
            self.mask.caster.x0,
            self.mask.caster.x1,
            radii.top_left.x.max(radii.bottom_left.x),
            radii.top_right.x.max(radii.bottom_right.x),
            blur_x.radius(),
        )?;
        let y = MaskAxis::new(
            self.mask.caster.y0,
            self.mask.caster.y1,
            radii.top_left.y.max(radii.top_right.y),
            radii.bottom_left.y.max(radii.bottom_right.y),
            blur_y.radius(),
        )?;
        (x.length().checked_mul(y.length())? <= MAX_MASK_BYTES).then_some(MaskKey {
            radii,
            blurs: (blur_x, blur_y),
            x,
            y,
            inset: self.mask.inset,
        })
    }
}

fn scale_radii(radii: PaintCornerRadii, sx: f64, sy: f64) -> PaintCornerRadii {
    let scaled = |radius: PaintCornerRadius| {
        PaintCornerRadius::new(
            (f64::from(radius.x) * sx) as f32,
            (f64::from(radius.y) * sy) as f32,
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

struct MaskRegion<'a> {
    width: usize,
    height: usize,
    pixels: &'a [u8],
}

impl MaskRegion<'_> {
    fn copy_rect(&self, x: usize, y: usize, width: usize, height: usize, pixels: &mut Vec<u8>) {
        for row in self.pixels.chunks_exact(self.width).skip(y).take(height) {
            pixels.extend_from_slice(&row[x..x + width]);
        }
    }
}

struct MaskScratch {
    renderer: Option<VelloCpuImageRenderer>,
    dimensions: (u32, u32),
    rgba: Vec<u8>,
    alpha: Vec<u8>,
    cropped: Vec<u8>,
}

impl MaskScratch {
    const fn new() -> Self {
        Self {
            renderer: None,
            dimensions: (0, 0),
            rgba: Vec::new(),
            alpha: Vec::new(),
            cropped: Vec::new(),
        }
    }

    fn rasterize_coverage(&mut self, width: u32, height: u32, path: &BezPath) {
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
    }
}

/// Sample the full convolution footprint, then return coverage for the requested
/// integer rectangle. Compact masks and visible regions use the same operation.
fn rasterize_mask_region(
    geometry: MaskGeometry,
    region: Rect,
    scratch: &mut MaskScratch,
) -> MaskRegion<'_> {
    let work = geometry.raster_bounds(region);
    let width = work.width() as usize;
    let height = work.height() as usize;
    let path = rounded_rect_path(
        geometry.caster - work.origin().to_vec2(),
        geometry.radii,
        true,
    );
    scratch.rasterize_coverage(width as u32, height as u32, &path);
    let (x_blur, y_blur) = geometry.blurs;
    x_blur.apply(y_blur, &mut scratch.alpha, width, height);

    let (mask_width, mask_height) = (region.width() as usize, region.height() as usize);
    let pixels = if work == region {
        &mut scratch.alpha
    } else {
        scratch.cropped.clear();
        MaskRegion {
            width,
            height,
            pixels: &scratch.alpha,
        }
        .copy_rect(
            (region.x0 - work.x0) as usize,
            (region.y0 - work.y0) as usize,
            mask_width,
            mask_height,
            &mut scratch.cropped,
        );
        &mut scratch.cropped
    };
    if geometry.inset {
        for alpha in pixels.iter_mut() {
            *alpha = 255 - *alpha;
        }
    }
    MaskRegion {
        width: mask_width,
        height: mask_height,
        pixels,
    }
}

impl ShadowMask {
    fn render(key: &MaskKey, scratch: &mut MaskScratch) -> Self {
        let width = key.x.length();
        let height = key.y.length();
        let halo_x = key.blurs.0.radius() as f64;
        let halo_y = key.blurs.1.radius() as f64;
        let caster = Rect::new(
            halo_x + key.x.near_phase,
            halo_y + key.y.near_phase,
            width as f64 - halo_x - key.x.far_phase,
            height as f64 - halo_y - key.y.far_phase,
        );
        let mask = rasterize_mask_region(
            MaskGeometry {
                caster,
                radii: key.radii,
                blurs: key.blurs,
                inset: key.inset,
            },
            Rect::new(0.0, 0.0, width as f64, height as f64),
            scratch,
        );

        let mut patches = Vec::with_capacity(9);
        let mut y = 0;
        for (row, patch_height) in key.y.sections.into_iter().enumerate() {
            let mut x = 0;
            for (column, patch_width) in key.x.sections.into_iter().enumerate() {
                if patch_width > 0 && patch_height > 0 {
                    let mut pixels = Vec::with_capacity(patch_width * patch_height);
                    mask.copy_rect(x, y, patch_width, patch_height, &mut pixels);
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
        key: &MaskKey,
        color: Color,
        output: Rect,
        resources: &mut RasterPaintResources,
    ) -> Result<(), PaintError> {
        let x = key.x.destinations(geometry.ink.x0, geometry.ink.x1);
        let y = key.y.destinations(geometry.ink.y0, geometry.ink.y1);
        let mut visible = self.patches.iter().filter_map(|patch| {
            let dst = Rect::new(
                x[patch.column],
                y[patch.row],
                x[patch.column + 1],
                y[patch.row + 1],
            );
            (!output.intersect(dst).is_zero_area()).then_some((patch, dst))
        });
        let bytes = visible
            .clone()
            .map(|(patch, _)| patch.image_bytes())
            .sum::<usize>();
        let use_images = bytes <= resources.shadow_image_bytes && resources.reserve(bytes).is_ok();
        if use_images {
            resources.shadow_image_bytes -= bytes;
        }
        let tint = tint_table(color);
        if key.inset {
            let mut exterior =
                rect_path(geometry.ink.union(geometry.border).inflate(1.0, 1.0), true);
            exterior.extend(rect_path(geometry.ink, false));
            scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &exterior);
        }
        visible.try_for_each(|(patch, dst)| {
            if patch.alpha.len() == 1 {
                let color = color.multiply_alpha(f32::from(patch.alpha[0]) / 255.0);
                scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &dst);
            } else if use_images {
                paint_mask_image(
                    scene,
                    MaskRegion {
                        width: patch.width,
                        height: patch.height,
                        pixels: &patch.alpha,
                    },
                    Affine::translate(dst.origin().to_vec2())
                        * Affine::scale_non_uniform(
                            dst.width() / patch.width as f64,
                            dst.height() / patch.height as f64,
                        ),
                    &tint,
                );
            } else {
                patch.paint_coverage_runs(scene, dst, output, &tint, resources)?;
            }
            Ok(())
        })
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

    fn paint_coverage_runs(
        &self,
        scene: &mut impl PaintScene,
        dst: Rect,
        output: Rect,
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
                    if !rect.intersect(output).is_zero_area() {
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

fn tint_table(color: Color) -> [[u8; 4]; 256] {
    let [r, g, b, opacity] = color.components;
    std::array::from_fn(|coverage| {
        let a = coverage as f32 * opacity;
        [
            (r * a).round() as u8,
            (g * a).round() as u8,
            (b * a).round() as u8,
            a.round() as u8,
        ]
    })
}

fn paint_mask_image(
    scene: &mut impl PaintScene,
    mask: MaskRegion<'_>,
    transform: Affine,
    tint: &[[u8; 4]; 256],
) {
    let mut rgba = Vec::with_capacity(4 * mask.pixels.len());
    for &alpha in mask.pixels {
        rgba.extend_from_slice(&tint[usize::from(alpha)]);
    }
    let image = ImageBrush::new(ImageData {
        data: Blob::new(Arc::new(rgba)),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::AlphaPremultiplied,
        width: mask.width as u32,
        height: mask.height as u32,
    })
    .with_quality(ImageQuality::Low);
    scene.draw_image(image.as_ref(), transform);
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

#[cfg(feature = "pdf")]
pub(crate) fn box_shadow_bounds(shadow: &PaintBoxShadow, scale: f64) -> Rect {
    ShadowGeometry::new(shadow, scale).map_or(Rect::ZERO, |geometry| {
        geometry.to_device.transform_rect_bbox(geometry.bounds())
    })
}

pub(crate) fn paint_box_shadow(
    scene: &mut impl PaintScene,
    shadow: &PaintBoxShadow,
    scale: f64,
    output: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    let color = to_backend_color(shadow.color);
    let sharp = finite_nonnegative(shadow.blur_radius) == 0.0;
    if color.components[3] == 0.0
        || (sharp && shadow.spread_radius == 0.0 && shadow.offset == moli_layout::PaintPoint::ZERO)
    {
        return Ok(());
    }
    let Some(geometry) = ShadowGeometry::new(shadow, scale) else {
        return Ok(());
    };
    if geometry
        .to_device
        .transform_rect_bbox(geometry.bounds())
        .intersect(output)
        .is_zero_area()
    {
        return Ok(());
    }
    if geometry.mask.caster.is_zero_area() {
        if geometry.mask.inset {
            scene.fill(
                Fill::NonZero,
                geometry.to_device,
                color,
                None,
                &geometry.clip(),
            );
        }
        return Ok(());
    }

    scene.push_clip_layer(geometry.to_device, &geometry.clip());
    if sharp {
        let caster = geometry.mask.caster;
        let path = if geometry.mask.inset {
            let mut path = rect_path(geometry.border.union(caster).inflate(1.0, 1.0), true);
            path.extend(rounded_rect_path(caster, geometry.mask.radii, false));
            path
        } else {
            rounded_rect_path(caster, geometry.mask.radii, true)
        };
        scene.fill(Fill::NonZero, geometry.to_device, color, None, &path);
        scene.pop_layer();
        return Ok(());
    }
    let result = SHADOWS.with_borrow_mut(|cache| {
        if let Some(key) = geometry.compact_key() {
            cache
                .get(&key)
                .paint(scene, &geometry, &key, color, output, resources)
        } else {
            region::paint(
                scene,
                &geometry,
                &tint_table(color),
                output,
                resources,
                &mut cache.scratch,
            )
        }
    });
    scene.pop_layer();
    result
}
