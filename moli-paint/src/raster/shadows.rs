//! Cache compact device-pixel coverage masks for CSS box shadows.
//!
//! Like Skia's rounded-rect blur, this keeps corners and straight-edge profiles
//! in a small alpha mask. The box size and the tint belong to the draw call.

mod blur;
#[cfg(test)]
mod tests;
mod tile;

use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use anyrender::{AlphaMask, PaintScene};
use anyrender_vello_cpu::MaskRasterizer;
use moli_layout::{PaintBoxShadow, PaintCornerRadii, PaintCornerRadius};
use peniko::kurbo::{Affine, BezPath, Rect, Vec2};
use peniko::{Color, Fill};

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
thread_local! {
    static SHADOWS: RefCell<ShadowCache> = const { RefCell::new(ShadowCache {
        entries: VecDeque::new(),
        bytes: 0,
        capacity: MAX_CACHE_BYTES,
        scratch: None,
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
    blur_x: MaskBlur,
    blur_y: MaskBlur,
    x: MaskAxis,
    y: MaskAxis,
    inset: bool,
}

struct ShadowGeometry {
    // Each axis is sampled independently before the CSS transform is applied.
    to_device: Affine,
    caster: Rect,
    radii: PaintCornerRadii,
    blurs: (MaskBlur, MaskBlur),
    ink: Rect,
    border: Rect,
    border_radii: PaintCornerRadii,
    inset: bool,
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

        let border_radii = device_radii(shadow.radii, rect, sx, sy);
        let radii = device_radii(
            outset_radii(
                normalize_radii(shadow.radii, rect.width(), rect.height()),
                spread,
            ),
            shadow_rect,
            sx,
            sy,
        );
        Some(Self {
            to_device,
            caster,
            radii,
            blurs: (blur_x, blur_y),
            ink: caster
                .expand()
                .inflate(blur_x.radius() as f64, blur_y.radius() as f64),
            border,
            border_radii,
            inset: shadow.inset,
        })
    }

    fn bounds(&self) -> Rect {
        if self.inset { self.border } else { self.ink }
    }

    fn clip(&self) -> BezPath {
        if self.inset {
            rounded_rect_path(self.border, self.border_radii, true)
        } else {
            let outer = self.ink.union(self.border).inflate(1.0, 1.0);
            let mut clip = rect_path(outer, true);
            clip.extend(rounded_rect_path(self.border, self.border_radii, false));
            clip
        }
    }

    fn compact_key(&self) -> Option<MaskKey> {
        // Transformed patch edges would be antialiased independently. Use
        // device-clipped tiles for transformed shadows.
        if self.to_device != Affine::IDENTITY {
            return None;
        }
        let (blur_x, blur_y) = self.blurs;
        let radii = self.radii;
        let x = MaskAxis::new(
            self.caster.x0,
            self.caster.x1,
            radii.top_left.x.max(radii.bottom_left.x),
            radii.top_right.x.max(radii.bottom_right.x),
            blur_x.radius(),
        )?;
        let y = MaskAxis::new(
            self.caster.y0,
            self.caster.y1,
            radii.top_left.y.max(radii.top_right.y),
            radii.bottom_left.y.max(radii.bottom_right.y),
            blur_y.radius(),
        )?;
        (x.length().checked_mul(y.length())? <= MAX_MASK_BYTES).then_some(MaskKey {
            radii,
            blur_x,
            blur_y,
            x,
            y,
            inset: self.inset,
        })
    }
}

fn device_radii(radii: PaintCornerRadii, rect: Rect, sx: f64, sy: f64) -> PaintCornerRadii {
    let radii = normalize_radii(radii, rect.width(), rect.height());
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
    mask: AlphaMask,
}

struct ShadowMask {
    patches: Vec<MaskPatch>,
    bytes: usize,
}

impl ShadowMask {
    fn render(key: &MaskKey, rasterizer: &mut MaskRasterizer) -> Self {
        let width = key.x.length();
        let height = key.y.length();
        let halo_x = key.blur_x.radius() as f64;
        let halo_y = key.blur_y.radius() as f64;
        let caster = Rect::new(
            halo_x + key.x.near_phase,
            halo_y + key.y.near_phase,
            width as f64 - halo_x - key.x.far_phase,
            height as f64 - halo_y - key.y.far_phase,
        );
        let mut alpha = rasterize_coverage(
            caster,
            key.radii,
            (key.blur_x, key.blur_y),
            Rect::new(0.0, 0.0, width as f64, height as f64),
            rasterizer,
        );
        if key.inset {
            for coverage in &mut alpha {
                *coverage = 255 - *coverage;
            }
        }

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
                            mask: AlphaMask::new(
                                patch_width as u16,
                                patch_height as u16,
                                pixels.into(),
                            )
                            .expect("patch dimensions match its A8 coverage"),
                        });
                    }
                }
                x += patch_width;
            }
            y += patch_height;
        }
        let bytes = patches.iter().map(|patch| patch.mask.pixels().len()).sum();
        Self { patches, bytes }
    }

    fn paint(
        &self,
        scene: &mut impl PaintScene,
        geometry: &ShadowGeometry,
        key: &MaskKey,
        color: Color,
        output: Option<Rect>,
        resources: &mut RasterPaintResources,
    ) -> Result<(), PaintError> {
        let x = key.x.destinations(geometry.ink.x0, geometry.ink.x1);
        let y = key.y.destinations(geometry.ink.y0, geometry.ink.y1);
        if geometry.inset {
            let mut exterior =
                rect_path(geometry.ink.union(geometry.border).inflate(1.0, 1.0), true);
            exterior.extend(rect_path(geometry.ink, false));
            scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &exterior);
        }
        self.patches.iter().try_for_each(|patch| {
            let dst = Rect::new(
                x[patch.column],
                y[patch.row],
                x[patch.column + 1],
                y[patch.row + 1],
            );
            if output.is_none_or(|output| !output.intersect(dst).is_zero_area()) {
                resources.reserve_shadow_mask(&patch.mask)?;
                scene.draw_alpha_mask(
                    &patch.mask,
                    color,
                    Affine::translate(dst.origin().to_vec2())
                        * Affine::scale_non_uniform(
                            dst.width() / f64::from(patch.mask.width()),
                            dst.height() / f64::from(patch.mask.height()),
                        ),
                );
            }
            Ok(())
        })
    }
}

fn rasterize_coverage(
    caster: Rect,
    radii: PaintCornerRadii,
    (blur_x, blur_y): (MaskBlur, MaskBlur),
    area: Rect,
    rasterizer: &mut MaskRasterizer,
) -> Vec<u8> {
    let (width, height) = (area.width() as usize, area.height() as usize);
    let path = rounded_rect_path(caster - area.origin().to_vec2(), radii, true);
    let mut alpha = vec![0; width * height];
    rasterizer.rasterize(
        &path,
        Fill::NonZero,
        Affine::IDENTITY,
        width.try_into().expect("bounded mask width"),
        height.try_into().expect("bounded mask height"),
        &mut alpha,
    );
    blur_x.apply(blur_y, &mut alpha, width, height);
    alpha
}

#[cfg(feature = "pdf")]
pub(crate) fn box_shadow_bounds(shadow: &PaintBoxShadow, scale: f64) -> Rect {
    ShadowGeometry::new(shadow, scale).map_or(Rect::ZERO, |geometry| {
        geometry.to_device.transform_rect_bbox(geometry.bounds())
    })
}

struct ShadowCache {
    entries: VecDeque<(MaskKey, Rc<ShadowMask>)>,
    bytes: usize,
    capacity: usize,
    scratch: Option<MaskRasterizer>,
}

impl ShadowCache {
    fn get(&mut self, key: &MaskKey) -> Rc<ShadowMask> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(existing, _)| existing == key)
        {
            let entry = self.entries.remove(index).expect("located shadow entry");
            let mask = Rc::clone(&entry.1);
            self.entries.push_back(entry);
            return mask;
        }
        let mask = Rc::new(ShadowMask::render(
            key,
            self.scratch.get_or_insert_with(Default::default),
        ));
        if self.capacity > 0 && mask.bytes <= self.capacity {
            while self.entries.len() >= MAX_ENTRIES || self.bytes + mask.bytes > self.capacity {
                self.bytes -= self
                    .entries
                    .pop_front()
                    .expect("bounded shadow cache")
                    .1
                    .bytes;
            }
            self.bytes += mask.bytes;
            self.entries.push_back((key.clone(), Rc::clone(&mask)));
        }
        mask
    }
}

pub(super) fn paint_box_shadow(
    scene: &mut impl PaintScene,
    shadow: &PaintBoxShadow,
    scale: f64,
    output: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    let color = to_backend_color(shadow.color);
    if color.components[3] == 0.0
        || (shadow.blur_radius == 0.0
            && shadow.spread_radius == 0.0
            && shadow.offset.x == 0.0
            && shadow.offset.y == 0.0)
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
    if geometry.caster.is_zero_area() {
        if geometry.inset {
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
    let result = if let Some(key) = geometry.compact_key() {
        let mask = SHADOWS.with_borrow_mut(|cache| cache.get(&key));
        mask.paint(scene, &geometry, &key, color, Some(output), resources)
    } else {
        SHADOWS.with_borrow_mut(|cache| {
            let rasterizer = cache.scratch.get_or_insert_with(Default::default);
            tile::paint(scene, &geometry, color, output, resources, rasterizer)
        })
    };
    scene.pop_layer();
    result
}
