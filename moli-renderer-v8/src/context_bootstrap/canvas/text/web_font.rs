//! OpenType advances, ink bounds and outlines for one contiguous face run.

use harfrust::{Feature, Language, ShapeOptions, ShaperData, UnicodeBuffer};
use moli_canvas::{FontVariantCaps, TextFontMetrics, TextMeasurement};
use moli_layout::{FontFaceData, WebFontFace};
use read_fonts::TableProvider;
use skrifa::{
    charmap::Charmap,
    outline::{DrawSettings, OutlinePen},
    prelude::*,
};
use std::sync::Arc;

use super::{Canvas2dPathState, Style};
use crate::font_loading::FontFaceLoad;

pub(super) struct Face {
    data: FontFaceData,
    descriptor: Arc<WebFontFace>,
}

impl Face {
    pub(super) fn from_load(load: FontFaceLoad) -> Option<Self> {
        let face = load.borrow();
        Some(Self {
            data: face.font_data()?,
            descriptor: face.descriptor().clone(),
        })
    }

    pub(super) fn charmap(&self) -> Option<Charmap<'_>> {
        Some(FontRef::new(self.data.bytes()).ok()?.charmap())
    }

    fn includes(&self, ch: char) -> bool {
        let ranges = self.descriptor.unicode_ranges();
        ranges.is_empty() || ranges.iter().any(|range| range.contains(ch))
    }

    pub(super) fn select(faces: &[Self], maps: &[Option<Charmap<'_>>], ch: char) -> Option<usize> {
        // HarfRust can derive the advances for these Unicode spaces from
        // U+0020 and the face metrics. An explicit glyph in a later family
        // still takes priority over a synthetic space.
        let can_synthesize = matches!(
            ch,
            '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        );
        let mut fallback = None;
        for (index, (face, map)) in faces.iter().zip(maps).enumerate() {
            let Some(map) = map else { continue };
            if !face.includes(ch) {
                continue;
            }
            let has_glyph = |c: char| map.map(c).is_some_and(|id| id.to_u32() != 0);
            if has_glyph(ch) {
                return Some(index);
            }
            if can_synthesize && fallback.is_none() && face.includes(' ') && has_glyph(' ') {
                fallback = Some(index);
            }
        }
        fallback
    }

    pub(super) fn line_metrics(&self, px: f64, script: Tag) -> Option<TextFontMetrics> {
        if !self.includes(' ') {
            return None;
        }
        let font = FontRef::new(self.data.bytes()).ok()?;
        let metrics = font.metrics(Size::unscaled(), LocationRef::default());
        if metrics.units_per_em == 0 {
            return None;
        }
        let scale = px / f64::from(metrics.units_per_em);
        let ascent = f64::from(metrics.ascent) * scale;
        let descent = -f64::from(metrics.descent) * scale;
        let coordinate =
            |tag| baseline_coordinate(&font, script, tag).map(|value| f64::from(value) * scale);
        Some(TextFontMetrics::new(
            px,
            ascent,
            descent,
            coordinate(Tag::new(b"hang")).unwrap_or(0.8 * ascent),
            coordinate(Tag::new(b"ideo")).unwrap_or(-descent),
        ))
    }
}

struct Glyph {
    id: GlyphId,
    x: f64,
    y: f64,
}

pub(super) struct WebFontRun {
    data: FontFaceData,
    size: Size,
    glyphs: Vec<Glyph>,
    pub(super) width: f64,
    pub(super) script: Tag,
}

fn baseline_coordinate(font: &FontRef<'_>, script: Tag, tag: Tag) -> Option<i16> {
    let axis = font.base().ok()?.horiz_axis()?.ok()?;
    let tags = axis.base_tag_list()?.ok()?;
    let index = tags
        .baseline_tags()
        .iter()
        .position(|key| key.get() == tag)?;
    let scripts = axis.base_script_list().ok()?;
    let records = scripts.base_script_records();
    let record = records
        .iter()
        .find(|r| r.base_script_tag() == script)
        .or_else(|| {
            records
                .iter()
                .find(|r| r.base_script_tag() == Tag::new(b"DFLT"))
        })?;
    let values = record
        .base_script(scripts.offset_data())
        .ok()?
        .base_values()?
        .ok()?;
    Some(values.base_coords().get(index).ok()?.coordinate())
}

fn features(style: &Style<'_>, kerning: &str) -> Vec<Feature> {
    let mut features = Vec::new();
    if kerning != "auto" {
        features.push(Feature::new(
            Tag::new(b"kern"),
            u32::from(kerning == "normal"),
            ..,
        ));
    }
    if style.letter_spacing != 0.0 {
        features.push(Feature::new(Tag::new(b"liga"), 0, ..));
        features.push(Feature::new(Tag::new(b"clig"), 0, ..));
    }
    let tags: &[&[u8; 4]] = match style.caps {
        FontVariantCaps::Normal => &[],
        FontVariantCaps::SmallCaps => &[b"smcp"],
        FontVariantCaps::AllSmallCaps => &[b"smcp", b"c2sc"],
        FontVariantCaps::PetiteCaps => &[b"pcap"],
        FontVariantCaps::AllPetiteCaps => &[b"pcap", b"c2pc"],
        FontVariantCaps::Unicase => &[b"unic"],
        FontVariantCaps::TitlingCaps => &[b"titl"],
    };
    features.extend(tags.iter().map(|tag| Feature::new(Tag::new(tag), 1, ..)));
    features
}

impl WebFontRun {
    pub(super) fn shape(
        face: &Face,
        text: &str,
        style: &Style<'_>,
        language: &str,
        kerning: &str,
    ) -> Option<Self> {
        let font = FontRef::new(face.data.bytes()).ok()?;
        let px = moli_canvas::font_size_px(style.font);
        let em = font.head().ok()?.units_per_em();
        if em == 0 {
            return None;
        }
        let scale = px / f64::from(em);
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        if let Some(lang) = Language::new(language) {
            buffer.set_language(lang);
        }
        buffer.guess_segment_properties();
        let mut script = buffer.script().tag().to_be_bytes();
        script.make_ascii_lowercase();
        let data = ShaperData::new(&font);
        let shaper = data.shaper(&font).build();
        let result = shaper.shape(
            buffer,
            ShapeOptions::new().features(&features(style, kerning)),
        );
        let infos = result.glyph_infos();
        let mut glyphs = Vec::with_capacity(infos.len());
        let mut width = 0.0;
        for (i, (info, pos)) in infos.iter().zip(result.glyph_positions()).enumerate() {
            glyphs.push(Glyph {
                id: GlyphId::new(info.glyph_id),
                x: width + f64::from(pos.x_offset) * scale,
                y: f64::from(pos.y_offset) * scale,
            });
            width += f64::from(pos.x_advance) * scale;
            // Do not insert tracking between a base glyph and its marks.
            if infos
                .get(i + 1)
                .is_none_or(|next| next.cluster != info.cluster)
            {
                width += style.letter_spacing;
                if text
                    .get(info.cluster as usize..)
                    .is_some_and(|s| s.starts_with([' ', '\u{a0}']))
                {
                    width += style.word_spacing;
                }
            }
        }
        Some(Self {
            data: face.data.clone(),
            size: Size::new(px as f32),
            glyphs,
            width,
            script: Tag::new(&script),
        })
    }

    pub(super) fn measure(&self) -> TextMeasurement {
        let font = FontRef::new(self.data.bytes()).expect("validated face");
        let metrics = font.glyph_metrics(self.size, LocationRef::default());
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut top = f64::INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        for g in &self.glyphs {
            let Some(b) = metrics.bounds(g.id) else {
                continue;
            };
            if b.x_min >= b.x_max || b.y_min >= b.y_max {
                continue;
            }
            left = left.min(g.x + f64::from(b.x_min));
            right = right.max(g.x + f64::from(b.x_max));
            top = top.min(-g.y - f64::from(b.y_max));
            bottom = bottom.max(-g.y - f64::from(b.y_min));
        }
        if left >= right {
            return TextMeasurement {
                width: self.width,
                ..Default::default()
            };
        }
        TextMeasurement {
            width: self.width,
            left,
            right,
            ascent: -top,
            descent: bottom,
        }
    }

    pub(super) fn append_path(&self, path: &mut Canvas2dPathState, x: f64, y: f64, scale_x: f64) {
        let font = FontRef::new(self.data.bytes()).expect("validated face");
        let outlines = font.outline_glyphs();
        for glyph in &self.glyphs {
            let Some(outline) = outlines.get(glyph.id) else {
                continue;
            };
            let mut pen = Pen {
                path,
                x: x + glyph.x * scale_x,
                y: y - glyph.y,
                scale_x,
            };
            let _ = outline.draw(
                DrawSettings::unhinted(self.size, LocationRef::default()),
                &mut pen,
            );
        }
    }
}

struct Pen<'a> {
    path: &'a mut Canvas2dPathState,
    x: f64,
    y: f64,
    scale_x: f64,
}

impl Pen<'_> {
    fn point(&self, x: f32, y: f32) -> (f64, f64) {
        (self.x + f64::from(x) * self.scale_x, self.y - f64::from(y))
    }
}

impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.path.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.path.line_to(x, y);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (cx, cy) = self.point(cx, cy);
        let (x, y) = self.point(x, y);
        self.path.quadratic_curve_to(cx, cy, x, y);
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (ax, ay) = self.point(ax, ay);
        let (bx, by) = self.point(bx, by);
        let (x, y) = self.point(x, y);
        self.path.bezier_curve_to(ax, ay, bx, by, x, y);
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}
