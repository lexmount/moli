//! `CanvasRenderingContext2D.measureText` over the same font collection and
//! family resolution that element text layout uses.

use std::borrow::Cow;

use moli_css_parse::{CssFontFamily, CssFontShorthand};
use parley::{
    FontFamily, FontStyle, FontWeight, FontWidth, PositionedLayoutItem, TextStyle,
    WhiteSpaceCollapse,
};
use read_fonts::{FontRef, TableProvider, types::GlyphId};

use super::DocumentLayoutServices;
use crate::stylo_to_parley::{TextBrush, generic_font_family, named_font_family};

/// Where `textBaseline` puts the alphabetic baseline relative to the anchor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CanvasTextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}

/// The `TextMetrics` members Moli reports, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasTextMetrics {
    pub width: f32,
    /// Distance from the `textBaseline` line up to the top of the inked glyphs.
    pub actual_bounding_box_ascent: f32,
    /// Distance from the `textBaseline` line down to the bottom of the inked glyphs.
    pub actual_bounding_box_descent: f32,
}

impl DocumentLayoutServices {
    /// Shapes `text` with the canvas `font` and measures it. Families resolve
    /// through the CSS `font-family` list exactly as for element text: an
    /// unknown family falls through to the next entry and finally to the
    /// collection's default, so a missing font measures like its fallback.
    ///
    /// `None` when the font size cannot be resolved without an element
    /// context (relative units); callers keep their own fallback then.
    pub fn measure_canvas_text(
        &mut self,
        text: &str,
        font: &CssFontShorthand,
        baseline: CanvasTextBaseline,
    ) -> Option<CanvasTextMetrics> {
        let font_size = canvas_font_size_px(&font.size)?;
        // HTML "text preparation": every ASCII whitespace becomes U+0020.
        let text: String = text
            .chars()
            .map(|ch| if ch.is_ascii_whitespace() { ' ' } else { ch })
            .collect();
        let families = font
            .families
            .iter()
            .map(|family| match family {
                CssFontFamily::Named(name) => named_font_family(name),
                CssFontFamily::Generic(generic) => {
                    parley::FontFamilyName::Generic(generic_font_family(*generic))
                }
            })
            .collect::<Vec<_>>();
        let base_style: TextStyle<'static, 'static, TextBrush> = TextStyle {
            font_family: FontFamily::List(Cow::Owned(families)),
            font_size,
            font_weight: FontWeight::new(canvas_font_weight(&font.weight)),
            font_style: canvas_font_style(&font.style),
            font_width: canvas_font_width(&font.stretch),
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..TextStyle::default()
        };
        let parley = self.parley_mut();
        if text.is_empty() {
            let metrics = parley.inline_font_metrics(&base_style, None)?;
            let shift = baseline_shift(baseline, metrics.ascent, metrics.descent);
            return Some(CanvasTextMetrics {
                width: 0.0,
                actual_bounding_box_ascent: -shift,
                actual_bounding_box_descent: shift,
            });
        }
        let mut spans: Vec<(usize, usize, TextStyle<'static, 'static, TextBrush>)> = Vec::new();
        for (index, character) in text.char_indices() {
            let mut style = base_style.clone();
            parley.resolve_font_families(&mut style, Some(character));
            let end = index + character.len_utf8();
            match spans.last_mut() {
                Some((_, previous_end, previous)) if *previous == style => *previous_end = end,
                _ => spans.push((index, end, style)),
            }
        }
        let mut builder =
            parley
                .layout_context
                .style_run_builder(&mut parley.font_context, &text, 1.0, true);
        for (start, end, style) in spans {
            let index = builder.push_style(style);
            builder.push_style_run(index, start..end);
        }
        let mut layout = builder.build(&text);
        layout.break_all_lines(None);
        let line = layout.lines().next()?;
        let line_baseline = line.metrics().baseline;
        let width = line.metrics().advance;
        let (mut font_ascent, mut font_descent) = (None::<f32>, None::<f32>);
        let (mut ink_top, mut ink_bottom) = (f32::NEG_INFINITY, f32::INFINITY);
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                continue;
            };
            let run = glyphs.run();
            let metrics = run.font_metrics();
            font_ascent.get_or_insert(metrics.ascent);
            font_descent.get_or_insert(metrics.descent);
            let font = run.font();
            let Ok(font_ref) = FontRef::from_index(font.font.data.data(), font.font.index) else {
                continue;
            };
            let bounds = GlyphBounds::new(&font_ref, run.font_size());
            for glyph in glyphs.positioned_glyphs() {
                let offset = glyph.y - line_baseline;
                if let Some((top, bottom)) = bounds.vertical_extent(glyph.id) {
                    ink_top = ink_top.max(top - offset);
                    ink_bottom = ink_bottom.min(bottom - offset);
                }
            }
        }
        let shift = baseline_shift(baseline, font_ascent?, font_descent?);
        let (ascent, descent) = if ink_top >= ink_bottom {
            (ink_top, -ink_bottom)
        } else {
            // Only blank glyphs (spaces): no ink above or below the baseline.
            (0.0, 0.0)
        };
        Some(CanvasTextMetrics {
            width,
            actual_bounding_box_ascent: ascent - shift,
            actual_bounding_box_descent: descent + shift,
        })
    }
}

/// Upward offset of the `textBaseline` line from the alphabetic baseline, as
/// Blink derives it from the primary font's ascent and descent.
fn baseline_shift(baseline: CanvasTextBaseline, ascent: f32, descent: f32) -> f32 {
    match baseline {
        CanvasTextBaseline::Top => ascent,
        CanvasTextBaseline::Hanging => ascent * 0.8,
        CanvasTextBaseline::Middle => (ascent - descent) / 2.0,
        CanvasTextBaseline::Alphabetic => 0.0,
        CanvasTextBaseline::Ideographic | CanvasTextBaseline::Bottom => -descent,
    }
}

/// TrueType `glyf` bounding boxes, scaled to the run's font size. CFF fonts
/// have no `glyf`; their glyphs then contribute no ink extent.
struct GlyphBounds<'a> {
    tables: Option<(
        read_fonts::tables::loca::Loca<'a>,
        read_fonts::tables::glyf::Glyf<'a>,
    )>,
    scale: f32,
}

impl<'a> GlyphBounds<'a> {
    fn new(font: &FontRef<'a>, font_size: f32) -> Self {
        let units_per_em = font.head().map_or(1000, |head| head.units_per_em()).max(1);
        let tables = font.loca(None).ok().zip(font.glyf().ok());
        Self {
            tables,
            scale: font_size / f32::from(units_per_em),
        }
    }

    /// (top above baseline, bottom above baseline) in CSS pixels; bottom is
    /// negative below the baseline. `None` for blank glyphs.
    fn vertical_extent(&self, glyph_id: u32) -> Option<(f32, f32)> {
        let (loca, glyf) = self.tables.as_ref()?;
        let glyph = loca.get_glyf(GlyphId::new(glyph_id), glyf).ok()??;
        Some((
            f32::from(glyph.y_max()) * self.scale,
            f32::from(glyph.y_min()) * self.scale,
        ))
    }
}

/// Resolves the shorthand's specified `font-size`. Absolute lengths and
/// absolute-size keywords only: relative units need the canvas element's
/// computed style, which this layer does not have.
fn canvas_font_size_px(size: &str) -> Option<f32> {
    let size = size.trim().to_ascii_lowercase();
    let keyword = match size.as_str() {
        "xx-small" => Some(9.0),
        "x-small" => Some(10.0),
        "small" => Some(13.0),
        "medium" => Some(16.0),
        "large" => Some(18.0),
        "x-large" => Some(24.0),
        "xx-large" => Some(32.0),
        "xxx-large" => Some(48.0),
        _ => None,
    };
    if keyword.is_some() {
        return keyword;
    }
    let split = size
        .find(|ch: char| !(ch.is_ascii_digit() || ch == '.' || ch == '+' || ch == '-' || ch == 'e'))
        .unwrap_or(size.len());
    let (number, unit) = size.split_at(split);
    let value: f32 = number.parse().ok()?;
    let px = match unit {
        "px" => value,
        "pt" => value * 4.0 / 3.0,
        "pc" => value * 16.0,
        "in" => value * 96.0,
        "cm" => value * 96.0 / 2.54,
        "mm" => value * 96.0 / 25.4,
        "q" => value * 96.0 / 101.6,
        _ => return None,
    };
    (px.is_finite() && px >= 0.0).then_some(px)
}

fn canvas_font_weight(weight: &str) -> f32 {
    match weight.trim() {
        "normal" => 400.0,
        "bold" | "bolder" => 700.0,
        "lighter" => 100.0,
        number => number
            .parse::<f32>()
            .ok()
            .filter(|weight| (1.0..=1000.0).contains(weight))
            .unwrap_or(400.0),
    }
}

fn canvas_font_style(style: &str) -> FontStyle {
    let style = style.trim();
    if style == "italic" {
        FontStyle::Italic
    } else if style.starts_with("oblique") {
        FontStyle::Oblique(None)
    } else {
        FontStyle::Normal
    }
}

fn canvas_font_width(stretch: &str) -> FontWidth {
    let percentage = match stretch.trim() {
        "ultra-condensed" => 50.0,
        "extra-condensed" => 62.5,
        "condensed" => 75.0,
        "semi-condensed" => 87.5,
        "semi-expanded" => 112.5,
        "expanded" => 125.0,
        "extra-expanded" => 150.0,
        "ultra-expanded" => 200.0,
        other => other
            .strip_suffix('%')
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(100.0),
    };
    FontWidth::from_percentage(percentage)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(services: &mut DocumentLayoutServices, font: &str) -> CanvasTextMetrics {
        let font = moli_css_parse::parse_font_shorthand(font).expect("valid canvas font");
        services
            .measure_canvas_text("mmmmmmmmmmlli", &font, CanvasTextBaseline::Alphabetic)
            .expect("absolute font size measures")
    }

    #[test]
    fn width_scales_with_size_and_unknown_family_measures_like_its_fallback() {
        let mut services = DocumentLayoutServices::new();
        let mono = measure(&mut services, "72px monospace");
        let half = measure(&mut services, "36px monospace");
        assert!(
            (mono.width - 2.0 * half.width).abs() < 0.5,
            "{mono:?} vs {half:?}"
        );
        let missing_then_mono = measure(&mut services, "72px NoSuchFontFamily123, monospace");
        assert_eq!(missing_then_mono.width, mono.width);
        // Two unknown families both land on the collection default, so the
        // classic width-comparison font probe cannot tell them apart.
        let missing = measure(&mut services, "72px NoSuchFontFamily123");
        let other_missing = measure(&mut services, "72px AnotherMissingFamily456");
        assert_eq!(missing.width, other_missing.width);
        let bold = measure(&mut services, "bold 72px monospace");
        assert!(bold.width >= mono.width, "{bold:?} vs {mono:?}");
        assert!(mono.width > 0.0 && mono.actual_bounding_box_ascent > 0.0);
    }

    #[test]
    fn width_follows_the_resolved_family_and_missing_families_fall_through() {
        use crate::{SystemFontPolicy, WebFontFace, WebFontRegistration};
        let mut services =
            DocumentLayoutServices::with_system_font_policy(SystemFontPolicy::Disabled);
        for (slot, family, bytes) in [
            (
                "narrow",
                "Probe Narrow",
                &include_bytes!("../../tests/fixtures/moli-ahem-narrow.ttf")[..],
            ),
            (
                "wide",
                "Probe Wide",
                &include_bytes!("../../tests/fixtures/moli-ahem-wide.ttf")[..],
            ),
        ] {
            services
                .register_web_font(WebFontRegistration::new(
                    slot,
                    WebFontFace::new(family),
                    bytes.to_vec(),
                ))
                .expect("fixture font registers");
        }
        let narrow = measure(&mut services, "72px 'Probe Narrow'");
        let wide = measure(&mut services, "72px 'Probe Wide'");
        // The font-detection probe: different installed families measure differently…
        assert!(wide.width > narrow.width + 1.0, "{wide:?} vs {narrow:?}");
        // …and a missing family measures exactly like the entry it falls through to.
        let missing_then_wide = measure(&mut services, "72px NoSuchFontFamily123, 'Probe Wide'");
        assert_eq!(missing_then_wide.width, wide.width);
    }

    #[test]
    fn relative_font_size_is_left_to_the_caller() {
        let mut services = DocumentLayoutServices::new();
        let font = moli_css_parse::parse_font_shorthand("2em serif").expect("valid font");
        assert_eq!(
            services.measure_canvas_text("x", &font, CanvasTextBaseline::Alphabetic),
            None
        );
    }

    #[test]
    fn text_baseline_moves_ascent_into_descent() {
        let mut services = DocumentLayoutServices::new();
        let font = moli_css_parse::parse_font_shorthand("40px sans-serif").expect("valid font");
        let alphabetic = services
            .measure_canvas_text("Hg", &font, CanvasTextBaseline::Alphabetic)
            .unwrap();
        let top = services
            .measure_canvas_text("Hg", &font, CanvasTextBaseline::Top)
            .unwrap();
        let sum =
            |m: CanvasTextMetrics| m.actual_bounding_box_ascent + m.actual_bounding_box_descent;
        assert!((sum(alphabetic) - sum(top)).abs() < 0.01);
        assert!(top.actual_bounding_box_ascent < alphabetic.actual_bounding_box_ascent);
        assert_eq!(alphabetic.width, top.width);
    }
}
