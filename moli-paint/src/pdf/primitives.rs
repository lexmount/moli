use std::{collections::HashMap, ops::Range};

use anyrender::{Paint, Scene, recording::RenderCommand};
use krilla::{
    color::rgb,
    geom::{Path, PathBuilder, Transform},
    image::Image,
    num::NormalizedF32,
    paint::{Fill, FillRule, Stroke},
    surface::Surface,
};
use moli_layout::{
    PaintBlendMode, PaintCaptureSurface, PaintColor, PaintCompositeMode, PaintFragment,
    PaintGlyphRun, PaintImage, PaintShape, PaintSnapshot, PaintSvgImage, PaintTransform2D,
};
use peniko::kurbo::{Affine, PathEl, Rect, Shape};

use super::{PdfError, PdfPages, index::PageIndex, text::FontCache};

const EFFECT_RASTER_SCALE: f32 = 2.0;

pub(super) fn transform(affine: Affine) -> Transform {
    let [a, b, c, d, e, f] = affine.as_coeffs().map(|v| v as f32);
    Transform::from_row(a, b, c, d, e, f)
}
pub(super) fn path(shape: &impl Shape) -> Option<Path> {
    let mut out = PathBuilder::new();
    for el in shape.path_elements(0.1) {
        match el {
            PathEl::MoveTo(p) => out.move_to(p.x as f32, p.y as f32),
            PathEl::LineTo(p) => out.line_to(p.x as f32, p.y as f32),
            PathEl::QuadTo(p, q) => out.quad_to(p.x as f32, p.y as f32, q.x as f32, q.y as f32),
            PathEl::CurveTo(p, q, r) => out.cubic_to(
                p.x as f32, p.y as f32, q.x as f32, q.y as f32, r.x as f32, r.y as f32,
            ),
            PathEl::ClosePath => out.close(),
        }
    }
    out.finish()
}
pub(super) fn unit(value: f32) -> NormalizedF32 {
    NormalizedF32::new(if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    })
    .unwrap()
}
pub(super) fn stroke_from_fill(fill: Fill, style: &peniko::kurbo::Stroke) -> Stroke {
    Stroke {
        paint: fill.paint,
        opacity: fill.opacity,
        width: style.width as f32,
        miter_limit: style.miter_limit as f32,
        line_cap: match style.start_cap {
            peniko::kurbo::Cap::Butt => krilla::paint::LineCap::Butt,
            peniko::kurbo::Cap::Round => krilla::paint::LineCap::Round,
            peniko::kurbo::Cap::Square => krilla::paint::LineCap::Square,
        },
        line_join: match style.join {
            peniko::kurbo::Join::Bevel => krilla::paint::LineJoin::Bevel,
            peniko::kurbo::Join::Round => krilla::paint::LineJoin::Round,
            peniko::kurbo::Join::Miter => krilla::paint::LineJoin::Miter,
        },
        dash: (!style.dash_pattern.is_empty()).then(|| krilla::paint::StrokeDash {
            array: style.dash_pattern.iter().map(|v| *v as f32).collect(),
            offset: style.dash_offset as f32,
        }),
    }
}

pub(super) fn fill(color: PaintColor) -> Fill {
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Fill {
        paint: rgb::Color::new(
            channel(color.red),
            channel(color.green),
            channel(color.blue),
        )
        .into(),
        opacity: unit(color.alpha),
        rule: FillRule::NonZero,
    }
}

pub(super) fn fill_rect(surface: &mut Surface<'_>, rect: Rect, color: PaintColor) {
    if let Some(path) = path(&rect) {
        surface.set_fill(Some(fill(color)));
        surface.set_stroke(None);
        surface.draw_path(&path);
    }
}

/// Resolve matching pops once and mark enclosing groups that must be isolated
/// together. A destination mask must include the destination it modifies.
pub(super) fn scope_ends(fragments: &[PaintFragment]) -> Result<Vec<(usize, bool)>, PdfError> {
    let mut scopes = vec![(0, false); fragments.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, fragment) in fragments.iter().enumerate() {
        match fragment {
            PaintFragment::PushLayer {
                filter,
                blend_mode,
                composite,
                ..
            } => {
                if *composite != PaintCompositeMode::SrcOver
                    || *blend_mode == PaintBlendMode::PlusLighter
                {
                    // These operators consume the destination as well as their
                    // source. A source-only fallback would change the result.
                    let parent = stack.iter().rev().find(|&&parent| {
                        matches!(
                            fragments[parent],
                            PaintFragment::PushLayer {
                                composite: PaintCompositeMode::SrcOver,
                                ..
                            }
                        )
                    });
                    let Some(&parent) = parent else {
                        return Err(PdfError::Encoding(
                            "destination-dependent compositing requires an isolated parent layer"
                                .into(),
                        ));
                    };
                    scopes[parent].1 = true;
                }
                scopes[i].1 = filter.is_some()
                    || *blend_mode == PaintBlendMode::PlusLighter
                    || *composite != PaintCompositeMode::SrcOver;
                stack.push(i);
            }
            PaintFragment::PushClip { .. } => stack.push(i),
            PaintFragment::PopLayer => {
                let start = stack.pop().expect("validated paint scopes");
                scopes[start].0 = i;
            }
            _ => {}
        }
    }
    Ok(scopes)
}

pub(super) fn paint_index(
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    scopes: &[(usize, bool)],
    width: f64,
    bottom: f64,
    glyphs: &mut anyrender_vello_cpu::GlyphMeasurer,
) -> PageIndex {
    let mut entries = Vec::new();
    let mut stack: Vec<(usize, Option<Range<f64>>)> = Vec::new();
    let mut next = 0;
    while next < fragments.len() {
        let index = next;
        next += 1;
        let fragment = &fragments[index];
        if hidden_layer(fragment) {
            next = scopes[index].0 + 1;
            continue;
        }
        let band = if scopes[index].1 {
            // Raster groups consume their full substream and can move or
            // expand ink. Leave their culling to the raster fallback.
            next = scopes[index].0 + 1;
            f64::NEG_INFINITY..f64::INFINITY
        } else {
            let bounds = match fragment {
                PaintFragment::PushClip { .. } | PaintFragment::PushLayer { .. } => {
                    stack.push((index, None));
                    continue;
                }
                PaintFragment::PopLayer => {
                    let (start, band) = stack.pop().expect("validated paint scopes");
                    let Some(band) = band else { continue };
                    entries.push((start, band.clone()));
                    entries.push((index, band.clone()));
                    if let Some((_, parent)) = stack.last_mut() {
                        include_band(parent, band);
                    }
                    continue;
                }
                PaintFragment::GlyphRun(run) => {
                    super::text::native_run_bounds(snapshot, run, glyphs)
                }
                _ => primitive_bounds(snapshot, fragment, width.max(bottom))
                    .map(|(rect, pad)| rect.inflate(pad, pad)),
            };
            bounds.map_or(f64::NEG_INFINITY..f64::INFINITY, |rect| rect.y0..rect.y1)
        };
        if let Some((_, parent)) = stack.last_mut() {
            include_band(parent, band.clone());
        }
        entries.push((index, band));
    }
    PageIndex::new(entries)
}

fn include_band(parent: &mut Option<Range<f64>>, band: Range<f64>) {
    if let Some(parent) = parent {
        parent.start = parent.start.min(band.start);
        parent.end = parent.end.max(band.end);
    } else {
        *parent = Some(band);
    }
}

fn hidden_layer(fragment: &PaintFragment) -> bool {
    matches!(fragment, PaintFragment::PushLayer { opacity, filter, .. }
        if *opacity <= 0.0 || matches!(filter, Some(moli_layout::PaintFilter::Opacity(value)) if *value <= 0.0))
}

pub(super) struct PdfPainter<'a, 's> {
    pub surface: &'a mut Surface<'s>,
    snapshot: &'a PaintSnapshot,
    pub source: Rect,
    points_per_css_pixel: f64,
    pages: &'a PdfPages,
    page_index: usize,
    fonts: &'a mut FontCache,
    images: &'a mut HashMap<(usize, bool), Image>,
    clips: Vec<Rect>,
    clip_shapes: Vec<PaintFragment>,
    layers: Vec<usize>,
}
impl<'a, 's> PdfPainter<'a, 's> {
    pub fn new(
        surface: &'a mut Surface<'s>,
        snapshot: &'a PaintSnapshot,
        source: Rect,
        points_per_css_pixel: f64,
        pages: &'a PdfPages,
        page_index: usize,
        fonts: &'a mut FontCache,
        images: &'a mut HashMap<(usize, bool), Image>,
    ) -> Self {
        Self {
            surface,
            snapshot,
            source,
            points_per_css_pixel,
            pages,
            page_index,
            fonts,
            images,
            clips: vec![Rect::new(
                0.0,
                0.0,
                source.x1,
                f64::from(snapshot.surface.css_height).max(source.y1),
            )],
            clip_shapes: Vec::new(),
            layers: Vec::new(),
        }
    }
    pub fn fill_canvas(&mut self) {
        fill_rect(
            self.surface,
            self.source.intersect(Rect::new(
                0.0,
                0.0,
                f64::from(self.snapshot.surface.css_width),
                f64::from(self.snapshot.surface.css_height),
            )),
            self.snapshot.canvas_color,
        );
    }
    pub fn paint(
        &mut self,
        fragments: &[PaintFragment],
        scopes: &[(usize, bool)],
        indices: impl Iterator<Item = usize>,
    ) -> Result<(), PdfError> {
        let mut next = 0;
        for i in indices {
            if i < next {
                continue;
            }
            let fragment = &fragments[i];
            if hidden_layer(fragment) {
                next = scopes[i].0 + 1;
                continue;
            }
            if scopes[i].1 {
                let end = scopes[i].0;
                if self.rasterize(&fragments[i..=end])? {
                    self.effect_text(&fragments[i..=end])?;
                }
                next = end + 1;
                continue;
            }
            if self.outside_page(fragment) {
                continue;
            }
            match fragment {
                PaintFragment::GlyphRun(run) => self.glyphs(run, false)?,
                PaintFragment::TextShadow(_) | PaintFragment::BoxShadow(_) => {
                    self.rasterize(std::slice::from_ref(fragment))?;
                }
                PaintFragment::PushClip {
                    shape,
                    transform: matrix,
                } => {
                    self.push_clip(shape, *matrix);
                    self.layers.push(1);
                }
                PaintFragment::PushLayer {
                    clip,
                    transform: matrix,
                    opacity,
                    blend_mode,
                    ..
                } => {
                    self.push_clip(clip, *matrix);
                    self.surface.push_isolated();
                    self.surface.push_blend_mode(blend(*blend_mode));
                    self.surface.push_opacity(unit(*opacity));
                    self.layers.push(4);
                }
                PaintFragment::PopLayer => {
                    for _ in 0..self.layers.pop().expect("validated layers") {
                        self.surface.pop();
                    }
                    self.clips.pop();
                    self.clip_shapes.pop();
                }
                PaintFragment::Tiles(tiles)
                    if matches!(tiles.source, moli_layout::PaintTileSource::Image(..))
                        || (tiles.grid.x.count as usize)
                            .saturating_mul(tiles.grid.y.count as usize)
                            > crate::scene::tiles::MAX_VECTOR_TILES =>
                {
                    // Use the same constrained sampler inside the bounded PDF region.
                    self.rasterize(std::slice::from_ref(fragment))?;
                }
                PaintFragment::Image(image) => {
                    let Some(destination) = self.snapshot.pixel_grid().snap_rect(image.destination)
                    else {
                        continue;
                    };
                    let resource = self.snapshot.image(image.image).expect("validated image");
                    let interpolate = image.sampling == moli_layout::PaintImageSampling::Linear;
                    let key = (image.image.index(), interpolate);
                    if let std::collections::hash_map::Entry::Vacant(entry) = self.images.entry(key)
                    {
                        entry.insert(super::image::from_rgba(&resource.image, interpolate)?);
                    }
                    let data = self.images[&key].clone();
                    let matrix = crate::geometry::to_backend_transform(image.transform)
                        * Affine::translate((destination.x as f64, destination.y as f64))
                        * Affine::scale_non_uniform(
                            destination.width as f64 / resource.image.width as f64,
                            destination.height as f64 / resource.image.height as f64,
                        );
                    self.surface.push_transform(&transform(matrix));
                    self.surface.draw_image(
                        data,
                        super::image_size(resource.image.width, resource.image.height)?,
                    );
                    self.surface.pop();
                }
                _ => {
                    // Share the existing lowering of border styles, decorations,
                    // gradients and SVG paths. Text bypasses AnyRender entirely.
                    let output = self
                        .source
                        .intersect(*self.clips.last().expect("document clip"));
                    let scene = crate::raster::record_fragment(self.snapshot, fragment, output)?;
                    if supported(&scene) {
                        self.commands(scene)?;
                    } else {
                        self.rasterize(std::slice::from_ref(fragment))?;
                    }
                }
            }
        }
        Ok(())
    }
    fn outside_page(&self, fragment: &PaintFragment) -> bool {
        let Some((bounds, padding)) = primitive_bounds(
            self.snapshot,
            fragment,
            self.source.y1.abs().max(self.source.x1.abs()),
        ) else {
            return false;
        };
        let page = self.source.inflate(padding, padding);
        bounds.x1 < page.x0 || bounds.x0 > page.x1 || bounds.y1 < page.y0 || bounds.y0 > page.y1
    }
    fn push_clip(&mut self, shape: &moli_layout::PaintShape, matrix: PaintTransform2D) {
        self.clip_shapes.push(PaintFragment::PushClip {
            shape: shape.clone(),
            transform: matrix,
        });
        let shape = crate::geometry::to_backend_shape(shape);
        let matrix = crate::geometry::to_backend_transform(matrix);
        let shape = matrix * shape;
        let bounds = self.clips.last().unwrap().intersect(shape.bounding_box());
        self.clips.push(bounds);
        // A degenerate clip must remain empty, never turn into an absent clip.
        let clip = path(&shape).or_else(|| path(&Rect::ZERO)).unwrap();
        self.surface.push_clip_path(&clip, &FillRule::NonZero);
    }
    fn glyphs(&mut self, run: &PaintGlyphRun, invisible: bool) -> Result<(), PdfError> {
        super::text::draw(
            self.surface,
            self.snapshot,
            run,
            self.fonts,
            *self.clips.last().unwrap(),
            self.source,
            &self.clip_shapes,
            self.pages,
            self.page_index,
            invisible,
        )
    }
    fn effect_text(&mut self, fragments: &[PaintFragment]) -> Result<(), PdfError> {
        // A transparent text overlay is valid for ordinary filters, but not for
        // arbitrary destination masks: those can erase only part of a cluster.
        // Refuse that combination until its coverage can be proven, rather
        // than exporting invisible source text. Entirely transparent groups
        // have already been eliminated by the raster result's alpha channel.
        if fragments.iter().any(|f| {
            matches!(f,
            PaintFragment::PushLayer { composite, .. } if *composite != PaintCompositeMode::SrcOver)
        }) && fragments.iter().any(|f| {
            matches!(f,
                PaintFragment::GlyphRun(run) if run.text.is_some() && run.color.alpha > 0.0)
        }) {
            return Err(PdfError::Encoding(
                "searchable text inside destination masks is not supported".into(),
            ));
        }
        let mut mask_depth = 0usize;
        let mut masks = Vec::new();
        let mut hidden = 0usize;
        let mut result = Ok(());
        for fragment in fragments {
            match fragment {
                PaintFragment::PushLayer {
                    clip,
                    transform,
                    composite,
                    opacity,
                    filter,
                    ..
                } => {
                    let mask = *composite != PaintCompositeMode::SrcOver;
                    let transparent = *opacity <= 0.0
                        || matches!(filter, Some(moli_layout::PaintFilter::Opacity(value)) if *value <= 0.0);
                    masks.push((mask, transparent));
                    mask_depth += usize::from(mask);
                    hidden += usize::from(transparent);
                    self.push_clip(clip, *transform);
                }
                PaintFragment::PushClip { shape, transform } => {
                    masks.push((false, false));
                    self.push_clip(shape, *transform);
                }
                PaintFragment::PopLayer => {
                    let (mask, transparent) = masks.pop().unwrap();
                    mask_depth -= usize::from(mask);
                    hidden -= usize::from(transparent);
                    self.surface.pop();
                    self.clips.pop();
                    self.clip_shapes.pop();
                }
                PaintFragment::GlyphRun(run)
                    if mask_depth == 0 && hidden == 0 && run.text.is_some() && result.is_ok() =>
                {
                    result = self.glyphs(run, true);
                }
                _ => {}
            }
        }
        result
    }
    fn commands(&mut self, scene: Scene) -> Result<(), PdfError> {
        for command in scene.commands {
            match command {
                RenderCommand::Fill(cmd) => {
                    self.surface.push_transform(&transform(cmd.transform));
                    self.surface.set_stroke(None);
                    self.surface.set_fill(Some(
                        brush(&cmd.brush, cmd.brush_transform, cmd.fill).unwrap(),
                    ));
                    if let Some(shape) = path(&cmd.shape) {
                        self.surface.draw_path(&shape);
                    }
                    self.surface.pop();
                }
                RenderCommand::Stroke(cmd) => {
                    let fill =
                        brush(&cmd.brush, cmd.brush_transform, peniko::Fill::NonZero).unwrap();
                    self.surface.push_transform(&transform(cmd.transform));
                    self.surface.set_fill(None);
                    self.surface
                        .set_stroke(Some(stroke_from_fill(fill, &cmd.style)));
                    if let Some(shape) = path(&cmd.shape) {
                        self.surface.draw_path(&shape);
                    }
                    self.surface.pop();
                }
                RenderCommand::PushClipLayer(cmd) => {
                    self.surface.push_clip_path(
                        &path(&(cmd.transform * cmd.clip)).unwrap(),
                        &FillRule::NonZero,
                    );
                }
                RenderCommand::PopLayer => self.surface.pop(),
                _ => unreachable!("supported recording commands"),
            }
        }
        Ok(())
    }
    fn rasterize(&mut self, fragments: &[PaintFragment]) -> Result<bool, PdfError> {
        let Some(first) = fragments.first() else {
            return Ok(false);
        };
        let extent = if fragments.len() > 1 {
            effect_bounds(self.snapshot, fragments, &mut self.fonts.glyphs)?.unwrap_or(self.source)
        } else {
            fragment_bounds(self.snapshot, first, &mut self.fonts.glyphs)?.unwrap_or(self.source)
        };
        // Keep filter input beyond the page edge. Cropping it at the output
        // clip would remove pixels that blur back into the printable area.
        let padding = filter_padding(fragments);
        let bounds = extent.intersect(
            self.clips
                .last()
                .unwrap()
                .intersect(self.source)
                .inflate(padding, padding),
        );
        if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
            return Ok(false);
        }
        let bounds = bounds.expand();
        let width = bounds.width() as f32;
        let height = bounds.height() as f32;
        let raster_scale = if matches!(fragments, [PaintFragment::Tiles(_)]) {
            // A grid can fill a whole page even when wide CSS content has
            // been shrunk to fit. Rasterize at the unscaled print density
            // (192 dpi), subject to the raster budget on large sheets.
            let print_scale = self.points_per_css_pixel as f32 * (96.0 / 72.0);
            // Reserve a pixel for rounding up each axis in the rasterizer.
            let max_axis = ((crate::MAX_TRANSIENT_RASTER_BYTES / 4).isqrt() - 1) as f32;
            (EFFECT_RASTER_SCALE * print_scale)
                .min(EFFECT_RASTER_SCALE)
                .min(max_axis / width.max(height))
        } else {
            EFFECT_RASTER_SCALE
        };
        let mut snapshot = PaintSnapshot::new(self.snapshot.viewport, PaintColor::TRANSPARENT);
        snapshot.surface = PaintCaptureSurface::new(width, height, raster_scale);
        snapshot.fonts = self.snapshot.fonts.clone();
        snapshot.images = self.snapshot.images.clone();
        snapshot.svg_images = self.snapshot.svg_images.clone();
        snapshot.fragments = fragments.to_vec();
        let outer_compositing = match snapshot.fragments.first_mut() {
            Some(PaintFragment::PushLayer {
                opacity,
                blend_mode,
                composite: PaintCompositeMode::SrcOver,
                ..
            }) => {
                let saved = (*opacity, *blend_mode);
                *opacity = 1.0;
                *blend_mode = PaintBlendMode::Normal;
                Some(saved)
            }
            _ => None,
        };
        let translation = Affine::translate((-bounds.x0, -bounds.y0));
        for fragment in &mut snapshot.fragments {
            crate::geometry::translate_fragment(fragment, translation);
        }
        let image = crate::raster_snapshot(&snapshot)?;
        if image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 0)
        {
            return Ok(false);
        }
        let size = super::image_size(image.width, image.height)?;
        if let Some((opacity, mode)) = outer_compositing {
            self.surface.push_blend_mode(blend(mode));
            self.surface.push_opacity(unit(opacity));
        }
        self.surface.push_transform(&transform(
            Affine::translate((bounds.x0, bounds.y0))
                * Affine::scale(f64::from(raster_scale).recip()),
        ));
        self.surface.draw_image(
            Image::from_rgba8(image.rgba, image.width, image.height),
            size,
        );
        self.surface.pop();
        if outer_compositing.is_some() {
            self.surface.pop();
            self.surface.pop();
        }
        Ok(true)
    }
}
fn primitive_bounds(
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    page_extent: f64,
) -> Option<(Rect, f64)> {
    let (rect, matrix) = match fragment {
        PaintFragment::Fill {
            shape: PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. },
            transform,
            ..
        } => (*rect, *transform),
        PaintFragment::Border {
            rect, transform, ..
        }
        | PaintFragment::Image(PaintImage {
            destination: rect,
            transform,
            ..
        }) => (snapshot.pixel_grid().snap_rect(*rect)?, *transform),
        _ => return None,
    };
    let rect = crate::geometry::to_backend_rect(rect)?;
    let matrix = crate::geometry::to_backend_transform(matrix);
    let bounds = matrix.transform_rect_bbox(rect);
    // Include the operands so a large translation cannot hide rounding error.
    let [a, b, c, d, x, y] = matrix.as_coeffs();
    let max_x = rect.x0.abs().max(rect.x1.abs());
    let max_y = rect.y0.abs().max(rect.y1.abs());
    let rounding = (a.abs().max(b.abs()) * max_x
        + c.abs().max(d.abs()) * max_y
        + x.abs().max(y.abs())
        + page_extent)
        * f64::from(f32::EPSILON)
        * 4.0;
    bounds.is_finite().then_some((bounds, 1.0 + rounding))
}

fn fragment_bounds(
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    glyphs: &mut anyrender_vello_cpu::GlyphMeasurer,
) -> Result<Option<Rect>, PdfError> {
    let (bounds, matrix) = match fragment {
        PaintFragment::Fill {
            shape, transform, ..
        }
        | PaintFragment::PushClip { shape, transform } => (super::rect(shape.bounds()), *transform),
        PaintFragment::PushLayer {
            clip, transform, ..
        } => (super::rect(clip.bounds()), *transform),
        PaintFragment::Image(PaintImage {
            destination,
            transform,
            ..
        })
        | PaintFragment::SvgImage(PaintSvgImage {
            destination,
            transform,
            ..
        })
        | PaintFragment::Border {
            rect: destination,
            transform,
            ..
        } => {
            let Some(rect) = snapshot.pixel_grid().snap_rect(*destination) else {
                return Ok(None);
            };
            (super::rect(rect), *transform)
        }
        PaintFragment::Tiles(tiles) => {
            let Some(bounds) =
                crate::scene::tiles::grid_coverage(tiles.grid, snapshot.pixel_grid())
            else {
                return Ok(None);
            };
            (bounds, tiles.transform)
        }
        PaintFragment::Stroke(stroke) => (
            super::rect(stroke.path.bounds).inflate(
                (stroke.width * stroke.miter_limit.max(1.0)) as f64,
                (stroke.width * stroke.miter_limit.max(1.0)) as f64,
            ),
            stroke.transform,
        ),
        PaintFragment::TextDecoration(decoration) => (
            Rect::new(
                decoration.x as f64,
                decoration.y as f64,
                (decoration.x + decoration.width) as f64,
                decoration.y as f64,
            )
            .inflate(
                decoration.thickness as f64 * 4.0,
                decoration.thickness as f64 * 4.0,
            ),
            decoration.transform,
        ),
        PaintFragment::GlyphRun(run) => {
            return super::text::ink_bounds(snapshot, run, glyphs).map(Some);
        }
        PaintFragment::BoxShadow(shadow) => {
            let scale = f64::from(EFFECT_RASTER_SCALE);
            let bounds = crate::raster::box_shadow_bounds(shadow, scale);
            return Ok(Some(
                Affine::scale(scale.recip()).transform_rect_bbox(bounds),
            ));
        }
        PaintFragment::TextShadow(shadow) => {
            let mut bounds = Rect::ZERO;
            for (i, g) in shadow.run.glyphs.iter().enumerate() {
                let point = Rect::new(g.x as f64, g.y as f64, g.x as f64, g.y as f64);
                bounds = if i == 0 { point } else { bounds.union(point) };
            }
            let padding = (shadow.run.font_size * 2.0
                + shadow.blur_radius * 3.0
                + shadow.offset.x.abs().max(shadow.offset.y.abs()))
                as f64;
            (bounds.inflate(padding, padding), shadow.run.transform)
        }
        _ => return Ok(None),
    };
    Ok(Some(
        crate::geometry::to_backend_transform(matrix).transform_rect_bbox(bounds),
    ))
}

/// For curved/rotated clips a bounding-box intersection is not sufficient to
/// decide whether text exists in the visible result. Probe only the candidate
/// cluster's clipped ink, with the same CPU clip implementation as screenshots.
/// The PDF glyph itself is still emitted natively. Axis-aligned rectangular
/// clips are already resolved exactly by the caller's bounds intersection.
pub(super) fn visible_cluster_bounds(
    snapshot: &PaintSnapshot,
    run: &PaintGlyphRun,
    range: std::ops::Range<usize>,
    bounds: Rect,
    clips: &[PaintFragment],
    whitespace: bool,
) -> Result<Option<Rect>, PdfError> {
    if clips.iter().all(|clip| {
        matches!(clip,
        PaintFragment::PushClip { shape: moli_layout::PaintShape::Rect(_), transform }
            if transform.coefficients[1] == 0.0 && transform.coefficients[2] == 0.0)
    }) {
        return Ok(Some(bounds));
    }
    let bounds = bounds.expand();
    let mut probe = PaintSnapshot::new(snapshot.viewport, PaintColor::TRANSPARENT);
    probe.surface = PaintCaptureSurface::new(bounds.width() as f32, bounds.height() as f32, 2.0);
    probe.fonts = snapshot.fonts.clone();
    probe.fragments = clips.to_vec();
    let mut run = run.clone();
    run.glyphs = run.glyphs[range].to_vec();
    run.text = None;
    if whitespace {
        probe.fragments.push(PaintFragment::Fill {
            fill_rule: moli_layout::PaintFillRule::NonZero,
            shape: moli_layout::PaintShape::Rect(moli_layout::PaintRect::new(
                bounds.x0 as f32,
                bounds.y0 as f32,
                bounds.width() as f32,
                bounds.height() as f32,
            )),
            brush: moli_layout::PaintBrush::Solid(PaintColor::BLACK),
            transform: PaintTransform2D::IDENTITY,
        });
    } else {
        probe.fragments.push(PaintFragment::GlyphRun(run));
    }
    probe
        .fragments
        .extend(clips.iter().map(|_| PaintFragment::PopLayer));
    let translation = Affine::translate((-bounds.x0, -bounds.y0));
    for fragment in &mut probe.fragments {
        crate::geometry::translate_fragment(fragment, translation);
    }
    let pixels = crate::raster_snapshot(&probe)?;
    let mut covered: Option<Rect> = None;
    for (i, pixel) in pixels.rgba.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] != 0 {
            let x = bounds.x0 + (i % pixels.width as usize) as f64 * 0.5;
            let y = bounds.y0 + (i / pixels.width as usize) as f64 * 0.5;
            let pixel = Rect::new(x, y, x + 0.5, y + 0.5);
            covered = Some(covered.map_or(pixel, |rect| rect.union(pixel)));
        }
    }
    Ok(covered)
}
fn supported(scene: &Scene) -> bool {
    scene.commands.iter().all(|command| match command {
        RenderCommand::Fill(cmd) => brush(&cmd.brush, cmd.brush_transform, cmd.fill).is_some(),
        RenderCommand::Stroke(cmd) => {
            cmd.style.start_cap == cmd.style.end_cap
                && brush(&cmd.brush, cmd.brush_transform, peniko::Fill::NonZero).is_some()
        }
        RenderCommand::PushClipLayer(_) | RenderCommand::PopLayer => true,
        _ => false,
    })
}
fn brush(paint: &Paint, matrix: Option<Affine>, rule: peniko::Fill) -> Option<Fill> {
    let fill_rule = match rule {
        peniko::Fill::NonZero => FillRule::NonZero,
        peniko::Fill::EvenOdd => FillRule::EvenOdd,
    };
    match paint {
        Paint::Solid(color) => {
            let [r, g, b, a] = color.components;
            let mut result = fill(PaintColor::new(r, g, b, a));
            result.rule = fill_rule;
            Some(result)
        }
        Paint::Gradient(gradient) => {
            use krilla::paint::{LinearGradient, RadialGradient, SpreadMethod, Stop};
            // Preserve non-sRGB interpolation and repeating radial gradients
            // through the CPU fallback; PDF's native shading differs there.
            if gradient.interpolation_cs != peniko::color::ColorSpaceTag::Srgb {
                return None;
            }
            let stops = gradient
                .stops
                .iter()
                .map(|stop| {
                    let color = stop.color.to_alpha_color::<peniko::color::Srgb>();
                    let [r, g, b, a] = color.components;
                    Stop {
                        offset: unit(stop.offset),
                        color: rgb::Color::new(
                            (r * 255.0).round() as u8,
                            (g * 255.0).round() as u8,
                            (b * 255.0).round() as u8,
                        )
                        .into(),
                        opacity: unit(a),
                    }
                })
                .collect();
            let spread_method = match gradient.extend {
                peniko::Extend::Pad => SpreadMethod::Pad,
                peniko::Extend::Repeat => SpreadMethod::Repeat,
                peniko::Extend::Reflect => SpreadMethod::Reflect,
            };
            let matrix = transform(matrix.unwrap_or(Affine::IDENTITY));
            let paint = match gradient.kind {
                peniko::GradientKind::Linear(line) => LinearGradient {
                    x1: line.start.x as f32,
                    y1: line.start.y as f32,
                    x2: line.end.x as f32,
                    y2: line.end.y as f32,
                    transform: matrix,
                    spread_method,
                    stops,
                    anti_alias: true,
                }
                .into(),
                peniko::GradientKind::Radial(radial) if gradient.extend == peniko::Extend::Pad => {
                    RadialGradient {
                        fx: radial.start_center.x as f32,
                        fy: radial.start_center.y as f32,
                        fr: radial.start_radius,
                        cx: radial.end_center.x as f32,
                        cy: radial.end_center.y as f32,
                        cr: radial.end_radius,
                        transform: matrix,
                        spread_method,
                        stops,
                        anti_alias: true,
                    }
                    .into()
                }
                _ => return None,
            };
            Some(Fill {
                paint,
                opacity: NormalizedF32::ONE,
                rule: fill_rule,
            })
        }
        _ => None,
    }
}
fn blend(mode: PaintBlendMode) -> krilla::blend::BlendMode {
    use krilla::blend::BlendMode as B;
    match mode {
        PaintBlendMode::Normal | PaintBlendMode::PlusLighter => B::Normal,
        PaintBlendMode::Multiply => B::Multiply,
        PaintBlendMode::Screen => B::Screen,
        PaintBlendMode::Overlay => B::Overlay,
        PaintBlendMode::Darken => B::Darken,
        PaintBlendMode::Lighten => B::Lighten,
        PaintBlendMode::ColorDodge => B::ColorDodge,
        PaintBlendMode::ColorBurn => B::ColorBurn,
        PaintBlendMode::HardLight => B::HardLight,
        PaintBlendMode::SoftLight => B::SoftLight,
        PaintBlendMode::Difference => B::Difference,
        PaintBlendMode::Exclusion => B::Exclusion,
        PaintBlendMode::Hue => B::Hue,
        PaintBlendMode::Saturation => B::Saturation,
        PaintBlendMode::Color => B::Color,
        PaintBlendMode::Luminosity => B::Luminosity,
    }
}

impl Drop for PdfPainter<'_, '_> {
    fn drop(&mut self) {
        // Krilla requires balanced scopes even when encoding fails partway through a page.
        for count in self.layers.drain(..).rev() {
            for _ in 0..count {
                self.surface.pop();
            }
        }
    }
}

fn filter_padding(fragments: &[PaintFragment]) -> f64 {
    fragments
        .iter()
        .filter_map(|fragment| {
            let PaintFragment::PushLayer {
                filter: Some(filter),
                transform,
                ..
            } = fragment
            else {
                return None;
            };
            let radius = match filter {
                moli_layout::PaintFilter::Blur(radius) => radius * 3.0,
                moli_layout::PaintFilter::Offset(offset) => offset.x.abs().max(offset.y.abs()),
                moli_layout::PaintFilter::DropShadow {
                    offset,
                    blur_radius,
                    ..
                } => blur_radius * 3.0 + offset.x.abs().max(offset.y.abs()),
                // SVG graphs rasterize their requested input regions themselves.
                _ => 0.0,
            };
            let [a, b, c, d, _, _] = transform.coefficients;
            Some(radius as f64 * (a.abs() + c.abs()).max(b.abs() + d.abs()))
        })
        .sum()
}
fn effect_bounds(
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    glyphs: &mut anyrender_vello_cpu::GlyphMeasurer,
) -> Result<Option<Rect>, PdfError> {
    let mut bounds: Option<Rect> = None;
    for fragment in fragments {
        if let PaintFragment::PushLayer {
            filter: Some(moli_layout::PaintFilter::SvgGraph(graph)),
            transform,
            ..
        } = fragment
        {
            let region = super::rect(graph.region());
            let output = super::rect(graph.nodes().last().unwrap().region).intersect(region);
            if output.width() > 0.0 && output.height() > 0.0 {
                let output =
                    crate::geometry::to_backend_transform(*transform).transform_rect_bbox(output);
                bounds = Some(bounds.map_or(output, |bounds| bounds.union(output)));
            }
            continue;
        }
        if matches!(
            fragment,
            PaintFragment::PushLayer { .. }
                | PaintFragment::PushClip { .. }
                | PaintFragment::PopLayer
        ) {
            continue;
        }
        let Some(local) = fragment_bounds(snapshot, fragment, glyphs)? else {
            return Ok(None);
        };
        if local.width() > 0.0 && local.height() > 0.0 {
            bounds = Some(bounds.map_or(local, |bounds| bounds.union(local)));
        }
    }
    let padding = filter_padding(fragments);
    Ok(Some(bounds.map_or(Rect::ZERO, |bounds| {
        bounds.inflate(padding, padding)
    })))
}
