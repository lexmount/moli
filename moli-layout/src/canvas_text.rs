// SPDX-License-Identifier: MIT OR Apache-2.0

//! Canvas text measurement. Every value follows Chromium's `measureText`:
//! advances are the 16.16 fixed point values the scaler hands to HarfBuzz,
//! bounds and line metrics come from the same scaler, and the sums follow
//! Chromium's rounding, its Mac ascent adjustment and its spacing rules.

use std::{
    borrow::Cow,
    hash::{Hash, Hasher},
    sync::Arc,
};

use icu_properties::CodePointSetDataBorrowed;
use parley::{
    BaseDirection, FontContext, FontData, FontFamily, FontFamilyName, FontVariation, Layout,
    PositionedLayoutItem, TextStyle,
    fontique::{Attributes, QueryFamily, QueryStatus, Synthesis},
};
use skrifa::{
    FontRef, GlyphId,
    instance::Size,
    metrics::GlyphMetrics,
    raw::{TableProvider, types::F2Dot14, types::Tag},
};
use style::computed_values::direction;

use crate::{
    DocumentLayoutServices, LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
    glyph_metrics::{ScalerFont, em_scale, harfbuzz_position},
    stylo_to_parley::{TextBrush, canvas_text_style},
    text::ParleyDocumentServices,
};

const HANGING_AS_PERCENT_OF_ASCENT: f32 = 80.0;
/// HarfBuzz positions use 16.16 fixed point.
const FIXED_POINT: f32 = 65536.0;
/// Scaler fonts kept per document; each one owns its font data.
const MAX_SCALER_FONTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasTextMetrics {
    pub width: f32,
    pub actual_bounding_box_left: f32,
    pub actual_bounding_box_right: f32,
    pub actual_bounding_box_ascent: f32,
    pub actual_bounding_box_descent: f32,
    pub font_bounding_box_ascent: f32,
    pub font_bounding_box_descent: f32,
    pub em_height_ascent: f32,
    pub em_height_descent: f32,
    pub hanging_baseline: f32,
    pub alphabetic_baseline: f32,
    pub ideographic_baseline: f32,
}

impl CanvasTextMetrics {
    pub const EMPTY: Self = Self {
        width: 0.0,
        actual_bounding_box_left: 0.0,
        actual_bounding_box_right: 0.0,
        actual_bounding_box_ascent: 0.0,
        actual_bounding_box_descent: 0.0,
        font_bounding_box_ascent: 0.0,
        font_bounding_box_descent: 0.0,
        em_height_ascent: 0.0,
        em_height_descent: 0.0,
        hanging_baseline: 0.0,
        alphabetic_baseline: 0.0,
        ideographic_baseline: 0.0,
    };
}

/// A face at a size and variation instance.
#[derive(Clone)]
pub(crate) struct ScalerKey {
    data: FontData,
    size: u32,
    variations: Arc<[FontVariation]>,
}

impl PartialEq for ScalerKey {
    fn eq(&self, other: &Self) -> bool {
        self.data.data.id() == other.data.data.id()
            && self.data.index == other.data.index
            && self.size == other.size
            && same_variations(&self.variations, &other.variations)
    }
}

impl Eq for ScalerKey {}

impl Hash for ScalerKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.data.data.id().hash(state);
        self.data.index.hash(state);
        self.size.hash(state);
        self.variations.len().hash(state);
        for variation in self.variations.iter() {
            variation.tag.hash(state);
            variation.value.to_bits().hash(state);
        }
    }
}

fn same_variations(a: &[FontVariation], b: &[FontVariation]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(a, b)| a.tag == b.tag && a.value.to_bits() == b.value.to_bits())
}

/// Line metrics of the primary font, relative to the alphabetic baseline.
struct PrimaryFont {
    ascent: f32,
    descent: f32,
    em_ascent: f32,
    em_descent: f32,
    hanging_baseline: Option<f32>,
    alphabetic_baseline: Option<f32>,
    ideographic_baseline: Option<f32>,
}

/// Glyphs of one shaping run, before the scaler has been consulted.
struct ShapedRun {
    data: FontData,
    size: f32,
    units_per_em: u16,
    synthesis: Synthesis,
    coords: Vec<F2Dot14>,
    variations: Arc<[FontVariation]>,
    text_start: usize,
    is_rtl: bool,
    visual_x: f32,
    glyphs: Vec<ShapedGlyph>,
}

#[derive(Clone, Copy)]
struct ShapedGlyph {
    id: u32,
    /// Shaped advance and offsets in font units.
    total_units: i32,
    x_units: i32,
    y_units: i32,
    spacing_fixed: i64,
}

struct MeasuredRun {
    text_start: usize,
    is_rtl: bool,
    visual_x: f32,
    font: MeasuredFont,
    glyphs: Vec<MeasuredGlyph>,
}

struct MeasuredFont {
    data: FontData,
    size: f32,
    synthesis: Synthesis,
    coords: Vec<F2Dot14>,
}

impl PartialEq for MeasuredFont {
    fn eq(&self, other: &Self) -> bool {
        self.data.data.id() == other.data.data.id()
            && self.data.index == other.data.index
            && self.size.to_bits() == other.size.to_bits()
            && self.synthesis == other.synthesis
            && self.coords == other.coords
    }
}

#[derive(Clone, Copy)]
struct MeasuredGlyph {
    /// 16.16 fixed point, spacing included.
    advance_fixed: i64,
    x_offset: f32,
    y_offset: f32,
    bounds: Option<[f32; 4]>,
}

impl DocumentLayoutServices {
    pub fn measure_canvas_text(
        &mut self,
        computed: &style::properties::ComputedValues,
        text: &str,
    ) -> CanvasTextMetrics {
        let mut style = canvas_text_style(computed);
        if style.font_size.is_nan() || style.font_size <= 0.0 {
            return CanvasTextMetrics::EMPTY;
        }
        // Tab, line feed, form feed and carriage return measure as spaces.
        let normalized;
        let text = if text.contains(['\t', '\n', '\u{b}', '\u{c}', '\r']) {
            normalized = text.replace(['\t', '\n', '\u{b}', '\u{c}', '\r'], " ");
            normalized.as_str()
        } else {
            text
        };
        let base_direction = if computed.clone_direction() == direction::T::Rtl {
            BaseDirection::Rtl
        } else {
            BaseDirection::Ltr
        };
        self.parley_mut()
            .measure_canvas_text(&mut style, base_direction, text)
    }
}

impl ParleyDocumentServices {
    fn measure_canvas_text(
        &mut self,
        style: &mut TextStyle<'static, 'static, TextBrush>,
        base_direction: BaseDirection,
        text: &str,
    ) -> CanvasTextMetrics {
        style.font_family = self.canvas_font_families(style);
        let Some(primary) = self.canvas_primary_font(style) else {
            return CanvasTextMetrics::EMPTY;
        };
        // Chromium applies spacing after shaping, in fixed point.
        let (letter_spacing, word_spacing) = (style.letter_spacing, style.word_spacing);
        style.letter_spacing = 0.0;
        style.word_spacing = 0.0;

        // Like inline layout, each character may select a different face.
        let mut spans: Vec<(
            usize,
            usize,
            Arc<[FontVariation]>,
            TextStyle<'static, 'static, TextBrush>,
        )> = Vec::new();
        for (index, character) in text.char_indices() {
            let mut run_style = style.clone();
            self.resolve_font_families(&mut run_style, Some(character));
            let end = index + character.len_utf8();
            match spans.last_mut() {
                Some((_, last_end, _, previous)) if *previous == run_style => *last_end = end,
                _ => {
                    let variations = style_variations(&run_style);
                    spans.push((index, end, variations, run_style));
                }
            }
        }
        let (letter_fixed, word_fixed) = (
            harfbuzz_position(letter_spacing),
            harfbuzz_position(word_spacing),
        );
        let shaped = {
            let mut builder =
                self.layout_context
                    .style_run_builder(&mut self.font_context, text, 1.0, true);
            builder.set_base_direction(base_direction);
            let variations: Vec<Arc<[FontVariation]>> = spans
                .iter()
                .map(|(_, _, variations, _)| variations.clone())
                .collect();
            for (index, (start, end, _, run_style)) in spans.into_iter().enumerate() {
                let style_index = builder.push_style(run_style);
                debug_assert_eq!(style_index, index as u32);
                builder.push_style_run(style_index, start..end);
            }
            let mut layout = builder.build(text);
            layout.break_all_lines(None);
            shape_runs(&layout, text, &variations, letter_fixed, word_fixed)
        };
        let runs = self.measure_runs(shaped);
        let (width, bounds) = accumulate(runs);
        CanvasTextMetrics {
            width,
            actual_bounding_box_left: -bounds.x,
            actual_bounding_box_right: bounds.right(),
            actual_bounding_box_ascent: -bounds.y,
            actual_bounding_box_descent: bounds.bottom(),
            font_bounding_box_ascent: primary.ascent,
            font_bounding_box_descent: primary.descent,
            em_height_ascent: primary.em_ascent,
            em_height_descent: primary.em_descent,
            hanging_baseline: primary
                .hanging_baseline
                .unwrap_or_else(|| primary.ascent * HANGING_AS_PERCENT_OF_ASCENT / 100.0),
            alphabetic_baseline: primary.alphabetic_baseline.unwrap_or(0.0),
            ideographic_baseline: primary.ideographic_baseline.unwrap_or(-primary.descent),
        }
    }

    /// Replaces the shaped advances by the scaler's fixed point values.
    fn measure_runs(&mut self, shaped: Vec<ShapedRun>) -> Vec<MeasuredRun> {
        shaped
            .into_iter()
            .map(|run| {
                let scaler = self.scaler_font(
                    run.data.clone(),
                    run.size,
                    run.variations.clone(),
                    &run.coords,
                );
                let units_per_em = scaler
                    .as_deref()
                    .map_or(run.units_per_em, |scaler| scaler.units_per_em);
                let scale = harfbuzz_position(run.size);
                // HarfBuzz scales every shaping adjustment separately from
                // the scaler's advance.
                let adjust = |units: i32| em_scale(units, scale, units_per_em);
                let position = |units: i32| adjust(units) as f32 / FIXED_POINT;
                let glyphs = run
                    .glyphs
                    .iter()
                    .map(|glyph| {
                        let advance = match &scaler {
                            Some(scaler) => scaler
                                .advance_fixed(glyph.id)
                                .checked_add(adjust(
                                    glyph.total_units
                                        - scaler.base_advance_units(glyph.id, &run.coords),
                                ))
                                .unwrap_or(i64::MAX),
                            None => adjust(glyph.total_units),
                        };
                        MeasuredGlyph {
                            advance_fixed: advance + glyph.spacing_fixed,
                            x_offset: position(glyph.x_units),
                            y_offset: -position(glyph.y_units),
                            bounds: scaler
                                .as_deref()
                                .and_then(|scaler| scaler.bounds(glyph.id))
                                .or_else(|| {
                                    table_bounds(&run.data, run.size, &run.coords, glyph.id)
                                }),
                        }
                    })
                    .collect();
                MeasuredRun {
                    text_start: run.text_start,
                    is_rtl: run.is_rtl,
                    visual_x: run.visual_x,
                    font: MeasuredFont {
                        data: run.data,
                        size: run.size,
                        synthesis: run.synthesis,
                        coords: run.coords,
                    },
                    glyphs,
                }
            })
            .collect()
    }

    fn scaler_font(
        &mut self,
        data: FontData,
        size: f32,
        variations: Arc<[FontVariation]>,
        coords: &[F2Dot14],
    ) -> Option<Arc<ScalerFont>> {
        let key = ScalerKey {
            data,
            size: size.to_bits(),
            variations,
        };
        if let Some(font) = self.canvas_scaler_fonts.get(&key) {
            return font.clone();
        }
        let font = ScalerFont::load(key.data.clone(), size, &key.variations, coords).map(Arc::new);
        if self.canvas_scaler_fonts.len() >= MAX_SCALER_FONTS {
            self.canvas_scaler_fonts.clear();
        }
        self.canvas_scaler_fonts.insert(key, font.clone());
        font
    }

    /// The first listed family that has a face, which is the font Chromium
    /// takes line metrics from.
    fn canvas_primary_font(
        &mut self,
        style: &TextStyle<'static, 'static, TextBrush>,
    ) -> Option<PrimaryFont> {
        let mut resolved = style.clone();
        self.resolve_font_families(&mut resolved, None);
        let FontFamily::List(families) = &resolved.font_family else {
            return None;
        };
        let attributes = Attributes::new(style.font_width, style.font_style, style.font_weight);
        let variations = style_variations(style);
        let data = families.iter().find_map(|family| {
            let query_family = match family {
                FontFamilyName::Named(name) => QueryFamily::Named(name),
                FontFamilyName::Generic(family) => QueryFamily::Generic(*family),
            };
            let FontContext {
                collection,
                source_cache,
            } = &mut self.font_context;
            let mut query = collection.query(source_cache);
            query.set_families([query_family]);
            query.set_attributes(attributes);
            let mut data = None;
            query.matches_with(|font| {
                data = Some(FontData::new(font.blob.clone(), font.index));
                QueryStatus::Stop
            });
            data
        })?;
        let scaler = self.scaler_font(data.clone(), style.font_size, variations, &[])?;
        let (ascent, descent) = scaler.ascent_descent();
        let scale = style.font_size / f32::from(scaler.units_per_em);
        let font = FontRef::from_index(data.data.data(), data.index).ok()?;
        let baseline = |tag: &[u8; 4]| base_baseline(&font, tag).map(|value| value * scale);
        let (em_ascent, em_descent) =
            normalized_em_metrics(&font, style.font_size, ascent, descent);
        Some(PrimaryFont {
            ascent,
            descent,
            em_ascent,
            em_descent,
            hanging_baseline: baseline(b"hang"),
            alphabetic_baseline: baseline(b"romn"),
            ideographic_baseline: baseline(b"idmo"),
        })
    }

    /// Chromium shapes with its last-resort family when no requested family
    /// is installed, instead of skipping to a generic one.
    fn canvas_font_families(
        &mut self,
        style: &TextStyle<'static, 'static, TextBrush>,
    ) -> FontFamily<'static> {
        let families = match &style.font_family {
            FontFamily::Single(family) => vec![family.clone()],
            FontFamily::List(families) => families.iter().cloned().collect(),
            FontFamily::Source(source) => FontFamilyName::parse_css_list(source)
                .filter_map(Result::ok)
                .map(FontFamilyName::into_owned)
                .collect(),
        };
        let installed = families.iter().any(|family| match family {
            FontFamilyName::Named(name) => self.named_family_is_installed(name),
            FontFamilyName::Generic(_) => true,
        });
        if installed {
            FontFamily::List(Cow::Owned(families))
        } else {
            FontFamily::Single(FontFamilyName::Named(Cow::Borrowed(
                moli_system_fonts::last_resort_font_family(),
            )))
        }
    }
}

fn style_variations(style: &TextStyle<'static, 'static, TextBrush>) -> Arc<[FontVariation]> {
    match &style.font_variations {
        parley::FontVariations::List(list) => list.as_ref().into(),
        parley::FontVariations::Source(_) => Arc::from([]),
    }
}

/// Collects the shaped glyph data that needs no font access.
fn shape_runs(
    layout: &Layout<TextBrush>,
    text: &str,
    variations: &[Arc<[FontVariation]>],
    letter_fixed: i64,
    word_fixed: i64,
) -> Vec<ShapedRun> {
    let default_ignorable =
        CodePointSetDataBorrowed::new::<icu_properties::props::DefaultIgnorableCodePoint>();
    let mut runs = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                continue;
            };
            let run = glyphs.run();
            let data = FontData::new(run.font().font.data.clone(), run.font().font.index);
            let units_per_em = FontRef::from_index(data.data.data(), data.index)
                .and_then(|font| font.head())
                .map_or(0, |head| head.units_per_em());
            let mut shaped = ShapedRun {
                data,
                size: run.font_size(),
                units_per_em,
                synthesis: run.synthesis(),
                coords: run
                    .normalized_coords()
                    .iter()
                    .map(|coord| F2Dot14::from_bits(coord.to_bits()))
                    .collect(),
                variations: variations
                    .get(glyphs.style_index() as usize)
                    .cloned()
                    .unwrap_or_default(),
                text_start: run.text_range().start,
                is_rtl: run.is_rtl(),
                visual_x: glyphs.offset(),
                glyphs: Vec::new(),
            };
            // Shaping works in font units; recover them from the scaled values.
            let scale_factor = f64::from(run.font_size() / f32::from(units_per_em));
            let units = |pixels: f32| (f64::from(pixels) / scale_factor).round() as i32;
            for cluster in run.visual_clusters() {
                let range = cluster.text_range();
                let glyphs_in_cluster: Vec<_> = cluster.glyphs().collect();
                for (index, glyph) in glyphs_in_cluster.iter().enumerate() {
                    // Spacing follows the last glyph of each grapheme cluster.
                    let is_cluster_end = index + 1 == glyphs_in_cluster.len();
                    let spacing = if is_cluster_end {
                        text.get(range.clone())
                            .and_then(|cluster| cluster.chars().next())
                            .map_or(0, |first| {
                                cluster_spacing(
                                    first,
                                    range.start,
                                    letter_fixed,
                                    word_fixed,
                                    default_ignorable,
                                )
                            })
                    } else {
                        0
                    };
                    shaped.glyphs.push(ShapedGlyph {
                        id: glyph.id,
                        total_units: units(glyph.advance),
                        x_units: units(glyph.x),
                        y_units: units(-glyph.y),
                        spacing_fixed: spacing,
                    });
                }
            }
            runs.push(shaped);
        }
    }
    runs
}

/// Letter and word spacing after one grapheme cluster, as Chromium computes
/// them in `ShapeResultSpacing::ComputeSpacing`.
fn cluster_spacing(
    first: char,
    index: usize,
    letter_fixed: i64,
    word_fixed: i64,
    default_ignorable: CodePointSetDataBorrowed<'static>,
) -> i64 {
    // Chromium looks at the first UTF-16 unit of the cluster.
    let unit = if first.len_utf16() == 2 {
        0xD800 + ((u32::from(first) - 0x10000) >> 10)
    } else {
        u32::from(first)
    };
    let treat_as_space = matches!(unit, 0x20 | 0x09 | 0x0A | 0xA0);
    let zero_width = matches!(unit, 0x0C | 0x0D | 0x200C | 0x200D | 0xFFFC)
        || default_ignorable.contains32(unit);
    let mut spacing = 0;
    if !zero_width {
        spacing += letter_fixed;
    }
    if treat_as_space && (index != 0 || unit == 0xA0) {
        spacing += word_fixed;
    }
    spacing
}

/// Ink bounds from the font tables, for fonts the platform scaler can't load.
fn table_bounds(data: &FontData, size: f32, coords: &[F2Dot14], glyph: u32) -> Option<[f32; 4]> {
    let font = FontRef::from_index(data.data.data(), data.index).ok()?;
    let bounds = GlyphMetrics::new(&font, Size::unscaled(), coords).bounds(GlyphId::new(glyph))?;
    let scale = f64::from(size) / f64::from(font.head().ok()?.units_per_em());
    let scale = |value: f64| (value * scale) as f32;
    Some([
        scale(f64::from(bounds.x_min)),
        -scale(f64::from(bounds.y_max)),
        scale(f64::from(bounds.x_max - bounds.x_min)),
        scale(f64::from(bounds.y_max - bounds.y_min)),
    ])
}

/// Sums the runs the way Chromium does: runs of one direction form an item,
/// items are laid out in logical order and runs in visual order, advances are
/// added in fixed point and the item widths in floating point.
fn accumulate(mut runs: Vec<MeasuredRun>) -> (f32, RectF) {
    runs.sort_by_key(|run| run.text_start);
    let mut width = 0.0;
    let mut bounds = RectF::default();
    let mut start = 0;
    while let Some(first) = runs.get(start) {
        let is_rtl = first.is_rtl;
        let end = start + runs[start..].partition_point(|run| run.is_rtl == is_rtl);
        let mut item: Vec<usize> = (start..end).collect();
        item.sort_by(|a, b| runs[*a].visual_x.total_cmp(&runs[*b].visual_x));
        let (mut item_width, mut run_advance, mut item_bounds) = (0.0, 0.0, RectF::default());
        let mut index = 0;
        while index < item.len() {
            // A font change starts a new run, and origins accumulate in fixed
            // point within one.
            let font = &runs[item[index]].font;
            let mut origin = (run_advance * FIXED_POINT).ceil() as i64;
            let mut ink = GlyphBounds::default();
            let mut total = 0_i64;
            while index < item.len() && &runs[item[index]].font == font {
                for glyph in &runs[item[index]].glyphs {
                    ink.unite(
                        glyph.bounds,
                        origin as f32 / FIXED_POINT,
                        (glyph.x_offset, glyph.y_offset),
                    );
                    origin = origin.saturating_add(glyph.advance_fixed);
                    total = total.saturating_add(glyph.advance_fixed);
                }
                index += 1;
            }
            item_bounds.union(ink.build());
            let run_width = total.max(0) as f32 / FIXED_POINT;
            run_advance += run_width;
            item_width += run_width;
        }
        item_bounds.offset(width, 0.0);
        bounds.union(item_bounds);
        width += item_width;
        start = end;
    }
    (width, bounds)
}

/// `gfx::RectF`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RectF {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl RectF {
    const fn right(self) -> f32 {
        self.x + self.width
    }

    const fn bottom(self) -> f32 {
        self.y + self.height
    }

    const fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    fn offset(&mut self, horizontal: f32, vertical: f32) {
        self.x += horizontal;
        self.y += vertical;
    }

    fn union(&mut self, other: Self) {
        if self.is_empty() {
            *self = other;
            return;
        }
        if other.is_empty() {
            return;
        }
        let (right, bottom) = (
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        );
        self.set(
            self.x.min(other.x),
            self.y.min(other.y),
            right - self.x.min(other.x),
            bottom - self.y.min(other.y),
        );
        // Floating point error can leave the union short of its far edges.
        if self.right() < right {
            self.width = f32::from_bits(self.width.to_bits() + 1);
        }
        if self.bottom() < bottom {
            self.height = f32::from_bits(self.height.to_bits() + 1);
        }
    }

    fn set(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.x = x;
        self.y = y;
        self.width = width.clamp(0.0, f32::MAX);
        self.height = height.clamp(0.0, f32::MAX);
    }
}

/// Blink's `GlyphBoundsAccumulator`.
#[derive(Default)]
struct GlyphBounds {
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
}

impl GlyphBounds {
    fn unite(&mut self, bounds: Option<[f32; 4]>, origin: f32, offset: (f32, f32)) {
        let Some([x, y, width, height]) = bounds else {
            return;
        };
        let mut bounds = RectF {
            x,
            y,
            width,
            height,
        };
        if bounds.is_empty() {
            return;
        }
        bounds.x += origin;
        bounds.offset(offset.0, offset.1);
        let (right, bottom) = (bounds.right(), bounds.bottom());
        if self.min_x == 0.0 && self.max_x == 0.0 {
            (self.min_x, self.max_x) = (bounds.x, right);
            (self.min_y, self.max_y) = (bounds.y, bottom);
        } else {
            self.min_x = self.min_x.min(bounds.x);
            self.max_x = self.max_x.max(right);
            self.min_y = self.min_y.min(bounds.y);
            self.max_y = self.max_y.max(bottom);
        }
    }

    fn build(&self) -> RectF {
        RectF {
            x: self.min_x,
            y: self.min_y,
            width: self.max_x - self.min_x,
            height: self.max_y - self.min_y,
        }
    }
}

/// The top, middle and bottom baselines use the em box. Preserve the OS/2
/// typographic ascent ratio while rounding the full em to layout precision.
fn normalized_em_metrics(font: &FontRef<'_>, size: f32, ascent: f32, descent: f32) -> (f32, f32) {
    let (a, d) = font
        .os2()
        .ok()
        .map(|table| {
            (
                f32::from(table.s_typo_ascender()),
                -f32::from(table.s_typo_descender()),
            )
        })
        .filter(|&(a, d)| a > 0.0 && d >= 0.0)
        .unwrap_or((ascent, descent));
    if a < 0.0 || d < 0.0 || a + d <= 0.0 {
        return (0.0, 0.0);
    }
    let round = |value: f32| {
        (value * LAYOUT_SUBPIXELS_PER_CSS_PIXEL).round() / LAYOUT_SUBPIXELS_PER_CSS_PIXEL
    };
    let above = round(a * size / (a + d));
    (above, round(size) - above)
}

/// Baseline position from the BASE table for the default script, in font
/// units. HarfBuzz reads design coordinates only; a contour point would
/// need the base glyph.
fn base_baseline(font: &FontRef<'_>, tag: &[u8; 4]) -> Option<f32> {
    let base = font.base().ok()?;
    let axis = base.horiz_axis()?.ok()?;
    let index = axis
        .base_tag_list()?
        .ok()?
        .baseline_tags()
        .iter()
        .position(|baseline_tag| baseline_tag.get() == Tag::new(tag))?;
    let scripts = axis.base_script_list().ok()?;
    let script = [b"DFLT", b"dflt", b"latn"]
        .into_iter()
        .find_map(|script_tag| {
            scripts
                .base_script_records()
                .iter()
                .find(|record| record.base_script_tag() == Tag::new(script_tag))
                .and_then(|record| record.base_script(scripts.offset_data()).ok())
        })?;
    let values = script.base_values()?.ok()?;
    let coordinate = values.base_coords().get(index).ok()?;
    (coordinate.base_coord_format() != 2).then(|| f32::from(coordinate.coordinate()))
}
