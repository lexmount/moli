use std::{collections::HashSet, fmt};

use parking_lot::Mutex;
use parley::{FontWeight, TextStyle, fontique::QueryStatus};
use read_fonts::{FontRef, TableProvider, types::Tag};
use skrifa::{MetadataProvider, instance::Size};
use style::{computed_values::font_optical_sizing, properties::style_structs::Font};

use super::{
    DocumentLayoutServices, LayoutFontInputs, ParleyDocumentServices, WebFontDeclaration,
    WebFontFace, build_parley_services,
};
use crate::stylo_to_parley::{font_family, font_style, font_variations, font_width};

/// Loaded font inputs for one document's style device. Cascading styles can
/// query advances without borrowing the live document or starting layout.
#[derive(Default)]
pub struct DocumentFontMetrics {
    state: Mutex<FontMetricsState>,
}

#[derive(Default)]
struct FontMetricsState {
    loaded: Option<LayoutFontInputs>,
    stylesheets: Vec<OwnedFontDeclaration>,
    selected: Option<LayoutFontInputs>,
    resolver: Option<Box<FontMetricResolver>>,
}

#[derive(PartialEq)]
struct OwnedFontDeclaration {
    slot: String,
    source_key: String,
    face: WebFontFace,
}

struct FontMetricResolver {
    parley: ParleyDocumentServices,
    web_font_ids: HashSet<u64>,
}

impl FontMetricsState {
    fn update_selection(&mut self) -> bool {
        let selected = self.loaded.clone().and_then(|mut inputs| {
            inputs.select_stylesheet_fonts(self.stylesheets.iter().map(|font| {
                WebFontDeclaration {
                    slot: &font.slot,
                    source_key: &font.source_key,
                    face: &font.face,
                }
            }));
            (!inputs.web_fonts.is_empty()).then_some(inputs)
        });
        // Resource retirement can happen after a style observation has
        // already excluded those faces. Retire styles only on an effective
        // selection change so a current Realtime layout stays reusable.
        if self.selected == selected {
            return false;
        }
        self.selected = selected;
        self.resolver = None;
        true
    }
}

impl fmt::Debug for DocumentFontMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentFontMetrics")
            .finish_non_exhaustive()
    }
}

impl DocumentFontMetrics {
    /// Publishes the committed font set and reports whether style inputs changed.
    pub fn update(&self, services: &DocumentLayoutServices) -> bool {
        let mut state = self.state.lock();
        let loaded = (!services.web_fonts.is_empty()).then(|| services.font_inputs());
        if state.loaded == loaded {
            return false;
        }
        state.loaded = loaded;
        state.update_selection()
    }

    /// Selects faces for the current style world before asynchronous resource
    /// cleanup can retire registrations from an earlier stylesheet view.
    pub fn update_stylesheets<'a>(
        &self,
        declarations: impl IntoIterator<Item = WebFontDeclaration<'a>>,
    ) -> bool {
        let stylesheets = declarations
            .into_iter()
            .map(|declaration| OwnedFontDeclaration {
                slot: declaration.slot.to_owned(),
                source_key: declaration.source_key.to_owned(),
                face: declaration.face.clone(),
            })
            .collect::<Vec<_>>();
        let mut state = self.state.lock();
        if state.stylesheets == stylesheets {
            return false;
        }
        state.stylesheets = stylesheets;
        state.update_selection()
    }

    pub fn clear(&self) {
        *self.state.lock() = FontMetricsState::default();
    }
}

impl moli_css_parse::UserFontMetrics for DocumentFontMetrics {
    fn zero_advance(&self, font: &Font, px: f32, vertical: bool) -> Option<f32> {
        let mut state = self.state.lock();
        let FontMetricsState {
            selected, resolver, ..
        } = &mut *state;
        let selected = selected.as_ref()?;
        let resolver = resolver.get_or_insert_with(|| {
            let web_font_ids = selected
                .web_fonts
                .values()
                .map(|font| font.sfnt_bytes.id())
                .collect();
            let parley = build_parley_services(
                selected.system_font_policy,
                &selected.web_fonts,
                &selected.web_font_order,
            );
            Box::new(FontMetricResolver {
                parley,
                web_font_ids,
            })
        });
        let parley = &mut resolver.parley;
        let mut text = TextStyle {
            font_family: font_family(font),
            font_width: font_width(font.font_width),
            font_style: font_style(font.font_style),
            font_weight: FontWeight::new(font.font_weight.value()),
            ..TextStyle::default()
        };
        parley.resolve_font_families(&mut text, Some('0'));
        let mut advance = None;
        parley.query_fonts(&text, |candidate| {
            let Some(face) = FontRef::from_index(candidate.blob.as_ref(), candidate.index).ok()
            else {
                return QueryStatus::Continue;
            };
            let Some(zero) = face.charmap().map('0') else {
                return QueryStatus::Continue;
            };
            // Respect a preceding platform face and preserve the existing
            // device fallback when the selected face is outside the font set.
            if resolver.web_font_ids.contains(&candidate.blob.id()) {
                let optical_size =
                    (font.font_optical_sizing == font_optical_sizing::T::Auto).then_some(px);
                let variations = font_variations(&font.font_variation_settings, optical_size);
                let location = face.axes().location(
                    candidate
                        .synthesis
                        .variation_settings()
                        .iter()
                        .copied()
                        .chain(
                            variations
                                .iter()
                                .map(|setting| (Tag::new(&setting.tag.to_bytes()), setting.value)),
                        ),
                );
                let design_advance = if vertical {
                    let metrics = face.vmtx().ok().and_then(|table| table.advance(zero));
                    metrics.map(|base| {
                        let delta = face
                            .vvar()
                            .ok()
                            .and_then(|table| {
                                table.advance_height_delta(zero, location.coords()).ok()
                            })
                            .map_or(0.0, |delta| delta.to_f32());
                        f32::from(base) + delta
                    })
                } else {
                    face.glyph_metrics(Size::unscaled(), &location)
                        .advance_width(zero)
                };
                // Scale the design-space advance once in CSS pixels. The
                // rasterizer's fixed-point scale introduces rounding even
                // when the unscaled advance is exactly one em.
                let units_per_em = face.head().ok().map(|head| head.units_per_em());
                advance = design_advance
                    .zip(units_per_em)
                    .map(|(advance, units)| advance / f32::from(units) * px);
            }
            QueryStatus::Stop
        });
        advance.filter(|advance| advance.is_finite() && *advance >= 0.0)
    }
}
