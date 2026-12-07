//! Cache compact device-pixel coverage masks for CSS box shadows.
//!
//! Like Skia's rounded-rect blur, this keeps corners and straight-edge profiles
//! in a small alpha mask. The box size and the tint belong to the draw call.

mod blur;
#[cfg(test)]
mod tests;

use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use anyrender::{AlphaMask, PaintScene};
use anyrender_vello_cpu::MaskRasterizer;
use moli_layout::{PaintBoxShadow, PaintCornerRadii, PaintCornerRadius};
use peniko::kurbo::{Affine, Rect, Vec2};
use peniko::{Color, Fill};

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
        if !shadow.transform.is_finite()
            || !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
            || !shadow.spread_radius.is_finite()
            || sx <= 0.0
            || sy <= 0.0
            || yx != 0.0
            || xy != 0.0
        {
            return None;
        }
        let blur_x = MaskBlur::new(f64::from(shadow.blur_radius) * sx * 0.5)?;
        let blur_y = MaskBlur::new(f64::from(shadow.blur_radius) * sy * 0.5)?;
        let spread = if shadow.inset {
            -shadow.spread_radius
        } else {
            shadow.spread_radius
        };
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
        let halo_x = blur_x.radius();
        let halo_y = blur_y.radius();
        let x = MaskAxis::new(
            caster.x0,
            caster.x1,
            radii.top_left.x.max(radii.bottom_left.x),
            radii.top_right.x.max(radii.bottom_right.x),
            halo_x,
        )?;
        let y = MaskAxis::new(
            caster.y0,
            caster.y1,
            radii.top_left.y.max(radii.top_right.y),
            radii.bottom_left.y.max(radii.bottom_right.y),
            halo_y,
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
        .inflate(halo_x as f64, halo_y as f64);
        Some(Self {
            key: MaskKey {
                radii,
                blur_x,
                blur_y,
                x,
                y,
                inset: shadow.inset,
            },
            ink,
            border,
            border_radii,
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
        let path = rounded_rect_path(caster, key.radii, true);
        let mut alpha = vec![0; width * height];
        rasterizer.rasterize(
            &path,
            Fill::NonZero,
            Affine::IDENTITY,
            width as u16,
            height as u16,
            &mut alpha,
        );
        key.blur_x.apply(key.blur_y, &mut alpha, width, height);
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
        let clip = if geometry.key.inset {
            rounded_rect_path(geometry.border, geometry.border_radii, true)
        } else {
            let outer = geometry.ink.union(geometry.border).inflate(1.0, 1.0);
            let mut clip = rect_path(outer, true);
            clip.extend(rounded_rect_path(
                geometry.border,
                geometry.border_radii,
                false,
            ));
            clip
        };
        scene.push_clip_layer(Affine::IDENTITY, &clip);
        if geometry.key.inset {
            let mut exterior =
                rect_path(geometry.ink.union(geometry.border).inflate(1.0, 1.0), true);
            exterior.extend(rect_path(geometry.ink, false));
            scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &exterior);
        }
        let result = self.patches.iter().try_for_each(|patch| {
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
        });
        scene.pop_layer();
        result
    }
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
    if shadow.blur_radius == 0.0
        && shadow.spread_radius == 0.0
        && shadow.offset.x == 0.0
        && shadow.offset.y == 0.0
    {
        return Ok(true);
    }
    if let Some(rect) = to_backend_rect(shadow.rect) {
        let spread = f64::from(if shadow.inset {
            -shadow.spread_radius
        } else {
            shadow.spread_radius
        });
        if rect.width() + 2.0 * spread <= 0.0 || rect.height() + 2.0 * spread <= 0.0 {
            if shadow.inset {
                let clip = rounded_rect_path(
                    rect,
                    normalize_radii(shadow.radii, rect.width(), rect.height()),
                    true,
                );
                scene.fill(
                    Fill::NonZero,
                    device_transform(shadow.transform, scale),
                    color,
                    None,
                    &clip,
                );
            }
            return Ok(true);
        }
    }
    let Some(geometry) = ShadowGeometry::new(shadow, scale) else {
        return Ok(false);
    };
    let bounds = if shadow.inset {
        geometry.border
    } else {
        geometry.ink
    };
    if output.is_some_and(|output| output.intersect(bounds).is_zero_area()) {
        return Ok(true);
    }
    let mask = SHADOWS.with_borrow_mut(|cache| cache.get(&geometry.key));
    mask.paint(scene, &geometry, color, output, resources)?;
    Ok(true)
}
