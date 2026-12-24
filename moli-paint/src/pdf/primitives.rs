use std::{collections::HashMap, ops::Range};

use anyrender::{
    Paint, Scene,
    recording::{ClipShape, RenderCommand},
};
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
    PaintGlyphRun, PaintSnapshot, PaintTransform2D,
};
use peniko::kurbo::{Affine, PathEl, Rect, Shape};

use super::{
    PdfError, PdfPages,
    bounds::{
        EFFECT_RASTER_SCALE, PaintBounds, RasterGroup, primitive_bounds, raster_fragment_bounds,
    },
    index::PageIndex,
    text::FontCache,
};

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
fn scope_ends(fragments: &[PaintFragment]) -> Result<Vec<(usize, bool)>, PdfError> {
    let mut scopes = vec![(0, false); fragments.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, fragment) in fragments.iter().enumerate() {
        match fragment {
            PaintFragment::PushLayer {
                filters,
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
                    if let Some(&parent) = parent {
                        scopes[parent].1 = true;
                    } else if *composite != PaintCompositeMode::SrcOver {
                        return Err(PdfError::Encoding(
                            "destination-dependent compositing requires an isolated parent layer"
                                .into(),
                        ));
                    }
                    // A root plus-lighter reads the page backdrop. It is
                    // replayed with that backdrop in the affected region.
                }
                scopes[i].1 = !filters.is_empty()
                    || *blend_mode == PaintBlendMode::PlusLighter
                    || *composite != PaintCompositeMode::SrcOver;
                stack.push(i);
            }
            PaintFragment::Backdrop {
                ancestor_layers, ..
            } => {
                // A source-only raster may start at the backdrop root. If
                // the read reaches the page, include its enclosing effects
                // in the same page replay used for additive blending.
                let start = stack
                    .len()
                    .saturating_sub(ancestor_layers.saturating_add(1));
                if let Some(&group) = stack.get(start) {
                    scopes[group].1 = true;
                } else {
                    scopes[i] = (i, true);
                }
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

/// Scope and raster allocation metadata shared by every page of one export.
pub(super) struct PdfPaintStream<'a> {
    pub fragments: &'a [PaintFragment],
    scopes: Vec<(usize, bool)>,
    raster_groups: HashMap<usize, RasterGroup>,
    root_blends: Vec<Option<Rect>>,
}

impl<'a> PdfPaintStream<'a> {
    pub fn prepare(
        snapshot: &PaintSnapshot,
        fragments: &'a [PaintFragment],
        glyphs: &mut anyrender_vello_cpu::GlyphMeasurer,
    ) -> Result<Self, PdfError> {
        let scopes = scope_ends(fragments)?;
        let mut raster_groups = HashMap::new();
        let mut root_blends = Vec::new();
        let mut next = 0;
        while next < fragments.len() {
            let index = next;
            let (end, raster) = scopes[index];
            next += 1;
            if hidden_layer(&fragments[index]) {
                next = end + 1;
            } else if raster {
                let group = RasterGroup::prepare(snapshot, &fragments[index..=end], glyphs)?;
                // Nested blends have already promoted their enclosing layer
                // to a raster group. Only page-level blends reach this point.
                if is_additive(&fragments[index]) || group.reads_page {
                    root_blends.push(group.extent);
                }
                raster_groups.insert(index, group);
                next = end + 1;
            }
        }
        Ok(Self {
            fragments,
            scopes,
            raster_groups,
            root_blends,
        })
    }

    /// Intersect before taking the union. A blend on another page must
    /// neither expand this page's raster nor force a vector page to raster.
    pub fn root_region(&self, source: Rect) -> Option<Rect> {
        self.root_blends
            .iter()
            .map(|extent| extent.unwrap_or(source).expand().intersect(source))
            .filter(|rect| rect.width() > 0.0 && rect.height() > 0.0)
            .reduce(|a, b| a.union(b))
    }

    pub fn page_index(
        &self,
        snapshot: &PaintSnapshot,
        page_extent: f64,
        glyphs: &mut anyrender_vello_cpu::GlyphMeasurer,
    ) -> PageIndex {
        let mut entries = Vec::new();
        let mut stack: Vec<(usize, Option<Range<f64>>)> = Vec::new();
        let mut next = 0;
        while next < self.fragments.len() {
            let index = next;
            let (end, raster) = self.scopes[index];
            next += 1;
            let fragment = &self.fragments[index];
            if hidden_layer(fragment) {
                next = end + 1;
                continue;
            }
            let bounds = if raster {
                next = end + 1;
                self.raster_groups[&index].page_bounds()
            } else {
                match fragment {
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
                            .map_or(PaintBounds::Unknown, PaintBounds::from_rect)
                    }
                    _ => primitive_bounds(snapshot, fragment, page_extent),
                }
            };
            if let Some(band) = bounds.page_band() {
                if let Some((_, parent)) = stack.last_mut() {
                    include_band(parent, band.clone());
                }
                entries.push((index, band));
            }
        }
        PageIndex::new(entries)
    }
}

fn include_band(parent: &mut Option<Range<f64>>, band: Range<f64>) {
    if let Some(parent) = parent {
        parent.start = parent.start.min(band.start);
        parent.end = parent.end.max(band.end);
    } else {
        *parent = Some(band);
    }
}

fn is_additive(fragment: &PaintFragment) -> bool {
    matches!(
        fragment,
        PaintFragment::PushLayer {
            blend_mode: PaintBlendMode::PlusLighter,
            ..
        }
    )
}

pub(super) fn hidden_layer(fragment: &PaintFragment) -> bool {
    matches!(fragment, PaintFragment::PushLayer { opacity, filters, .. }
        if *opacity <= 0.0 || filters.iter().any(|f| matches!(f, moli_layout::PaintFilter::Opacity(value) if *value <= 0.0)))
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
        stream: &PdfPaintStream<'_>,
        indices: impl Iterator<Item = usize>,
    ) -> Result<(), PdfError> {
        let fragments = stream.fragments;
        let mut next = 0;
        for i in indices {
            if i < next {
                continue;
            }
            let fragment = &fragments[i];
            let (end, raster) = stream.scopes[i];
            if hidden_layer(fragment) {
                next = end + 1;
                continue;
            }
            if raster {
                let group = &stream.raster_groups[&i];
                let fragments = &fragments[i..=end];
                // Root additive pixels are already covered by the page
                // replay. Preserve searchable text exactly once.
                if is_additive(fragment)
                    || group.reads_page
                    || self.rasterize(fragments, group.extent, group.input_padding)?
                {
                    self.effect_text(fragments)?;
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
                    self.rasterize_fragment(fragment)?;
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
                    self.rasterize_fragment(fragment)?;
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
                        let Some(pixels) = resource.pixels().map_err(crate::PaintError::from)?
                        else {
                            continue;
                        };
                        entry.insert(super::image::from_rgba(&pixels, interpolate)?);
                    }
                    let data = self.images[&key].clone();
                    let (width, height) = resource.dimensions();
                    let matrix = crate::geometry::to_backend_transform(image.transform)
                        * Affine::translate((destination.x as f64, destination.y as f64))
                        * Affine::scale_non_uniform(
                            destination.width as f64 / width as f64,
                            destination.height as f64 / height as f64,
                        );
                    self.surface.push_transform(&transform(matrix));
                    self.surface
                        .draw_image(data, super::image_size(width, height)?);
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
                        self.rasterize_fragment(fragment)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn outside_page(&self, fragment: &PaintFragment) -> bool {
        primitive_bounds(
            self.snapshot,
            fragment,
            self.source.y1.abs().max(self.source.x1.abs()),
        )
        .outside(self.source)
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
                    ..
                } => {
                    let mask = *composite != PaintCompositeMode::SrcOver;
                    let transparent = hidden_layer(fragment);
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
                    let clip = match cmd.clip {
                        ClipShape::Rect(rect) => rect.into_path(0.1),
                        ClipShape::Path(path) => path,
                    };
                    self.surface.push_clip_path(
                        &path(&(cmd.transform * clip)).unwrap(),
                        &fill_rule(cmd.fill),
                    );
                }
                RenderCommand::PopLayer => self.surface.pop(),
                _ => unreachable!("supported recording commands"),
            }
        }
        Ok(())
    }
    fn rasterize_fragment(&mut self, fragment: &PaintFragment) -> Result<(), PdfError> {
        let extent = raster_fragment_bounds(self.snapshot, fragment, &mut self.fonts.glyphs)?;
        self.rasterize(std::slice::from_ref(fragment), extent, 0.0)?;
        Ok(())
    }

    fn rasterize(
        &mut self,
        fragments: &[PaintFragment],
        extent: Option<Rect>,
        input_padding: f64,
    ) -> Result<bool, PdfError> {
        // Keep filter input beyond the page edge. Cropping it at the output
        // clip would remove pixels that blur back into the printable area.
        let bounds = extent.unwrap_or(self.source).intersect(
            self.clips
                .last()
                .unwrap()
                .intersect(self.source)
                .inflate(input_padding, input_padding),
        );
        if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
            return Ok(false);
        }
        self.draw_raster(fragments, bounds, false)
    }

    /// Replay the same ordered canvas and body used by the CPU renderer.
    /// Later overlapping content is included because native PDF drawing
    /// excludes this region. Keep filter inputs outside the output clip.
    pub fn paint_root_region(
        &mut self,
        stream: &PdfPaintStream<'_>,
        region: Rect,
    ) -> Result<(), PdfError> {
        let padding = stream
            .raster_groups
            .values()
            .map(|group| group.input_padding)
            .fold(0.0, f64::max);
        self.draw_raster(
            &self.snapshot.fragments,
            region.inflate(padding, padding),
            true,
        )?;
        Ok(())
    }

    fn draw_raster(
        &mut self,
        fragments: &[PaintFragment],
        bounds: Rect,
        page_backdrop: bool,
    ) -> Result<bool, PdfError> {
        let bounds = bounds.expand();
        let width = bounds.width() as f32;
        let height = bounds.height() as f32;
        let raster_scale = if page_backdrop || matches!(fragments, [PaintFragment::Tiles(_)]) {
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
        // The root has no enclosing PDF layer to apply its blend mode.
        let outer_compositing = if page_backdrop {
            snapshot.canvas_color = self.snapshot.canvas_color;
            None
        } else {
            match snapshot.fragments.first_mut() {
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
            }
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
    run.glyphs = run.glyphs[range].to_vec().into();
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
fn fill_rule(rule: peniko::Fill) -> FillRule {
    match rule {
        peniko::Fill::NonZero => FillRule::NonZero,
        peniko::Fill::EvenOdd => FillRule::EvenOdd,
    }
}
fn brush(paint: &Paint, matrix: Option<Affine>, rule: peniko::Fill) -> Option<Fill> {
    let fill_rule = fill_rule(rule);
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
