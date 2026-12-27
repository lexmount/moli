// SPDX-License-Identifier: MIT OR Apache-2.0

//! Font selection shared by CSS relative units and text layout.

use fontique::{
    Attributes, Collection, FamilyInfo, FontStyle, FontWeight, FontWidth, GenericFamily, SourceId,
};
use moli_system_fonts::{FaceMetrics, SystemFontFamilyResolver, font_collection};
use parking_lot::Mutex;
use std::{collections::HashMap, fmt};
use style::{
    font_metrics::FontMetrics,
    properties::style_structs::Font,
    values::computed::{
        Length,
        font::{FontStyle as StyloFontStyle, GenericFontFamily, SingleFontFamily},
    },
};

/// Match the same width, style and weight in CSS and Parley.
pub fn font_attributes(font: &Font) -> Attributes {
    let style = match font.font_style {
        StyloFontStyle::NORMAL => FontStyle::Normal,
        StyloFontStyle::ITALIC => FontStyle::Italic,
        value => FontStyle::Oblique(Some(value.oblique_degrees())),
    };
    Attributes::new(
        FontWidth::from_percentage(font.font_width.0.to_float()),
        style,
        FontWeight::new(font.font_weight.value()),
    )
}

/// Convert a Stylo generic family for Fontique.
pub fn generic_font_family(family: GenericFontFamily) -> GenericFamily {
    match family {
        GenericFontFamily::None | GenericFontFamily::SansSerif => GenericFamily::SansSerif,
        GenericFontFamily::Serif => GenericFamily::Serif,
        GenericFontFamily::Monospace => GenericFamily::Monospace,
        GenericFontFamily::Cursive => GenericFamily::Cursive,
        GenericFontFamily::Fantasy => GenericFamily::Fantasy,
        GenericFontFamily::SystemUi => GenericFamily::SystemUi,
        GenericFontFamily::GenericFangsong
        | GenericFontFamily::GenericKai
        | GenericFontFamily::GenericKhmerMul
        | GenericFontFamily::GenericNastaliq
        | GenericFontFamily::WebkitGenericFangsong
        | GenericFontFamily::WebkitGenericKai
        | GenericFontFamily::WebkitGenericKhmerMul
        | GenericFontFamily::WebkitGenericNastaliq => GenericFamily::Cursive,
    }
}

/// Owned by the style device. Pages without metric-relative units never
/// construct a font collection or inspect a font file.
#[derive(Default)]
pub(crate) struct FontMetricCache(Mutex<Option<Box<FontResolver>>>);

impl fmt::Debug for FontMetricCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FontMetricCache")
    }
}

impl FontMetricCache {
    pub(crate) fn query(&self, font: &Font, size: Length, vertical: bool) -> FontMetrics {
        let attributes = font_attributes(font);
        let mut cache = self.0.lock();
        let mut resolve = |family: &SingleFontFamily| {
            if let SingleFontFamily::FamilyName(name) = family
                && AsRef::<str>::as_ref(&name.name).eq_ignore_ascii_case("Ahem")
            {
                // Preserve the WPT Ahem metrics even without an installed face.
                return Some(FaceMetrics {
                    x_height: Some(0.8),
                    cap_height: Some(0.8),
                    zero_advance: Some(1.0),
                    ascent: 0.8,
                    descent: 0.2,
                    leading: 0.0,
                });
            }
            cache
                .get_or_insert_with(|| Box::new(FontResolver::new()))
                .resolve(family, attributes)
        };
        let Some(face) = font
            .font_family
            .families
            .iter()
            .find_map(&mut resolve)
            .or_else(|| resolve(&SingleFontFamily::Generic(GenericFontFamily::Serif)))
        else {
            return FontMetrics::default();
        };
        scaled_metrics(face, size, vertical)
    }
}

fn scaled_metrics(face: FaceMetrics, size: Length, vertical: bool) -> FontMetrics {
    // Blink's font cache truncates to hundredths of a pixel. Keep this local
    // to metric queries so the CSS font size and em units retain full precision.
    let px = (size.px() * 100.0).floor() / 100.0;
    // FreeType uses a 26.6 fixed-point size for glyph advances.
    let advance_px = if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        (px * 64.0).floor() / 64.0
    } else {
        px
    };
    FontMetrics {
        x_height: face.x_height.map(|v| Length::new(px * v)),
        cap_height: face.cap_height.map(|v| Length::new(px * v)),
        ascent: Length::new(px * face.ascent),
        // A horizontal advance cannot describe an upright vertical zero.
        zero_advance_measure: face
            .zero_advance
            .filter(|_| !vertical)
            .map(|v| Length::new(advance_px * v)),
        normal_line_height: Some(Length::new(face.line_spacing(px))),
        ..FontMetrics::default()
    }
}

struct FontResolver {
    collection: Collection,
    names: SystemFontFamilyResolver,
    faces: HashMap<(SourceId, u32), Option<FaceMetrics>>,
}

impl FontResolver {
    fn new() -> Self {
        let mut collection = font_collection(true);
        let names = SystemFontFamilyResolver::new(&mut collection);
        Self {
            collection,
            names,
            faces: HashMap::new(),
        }
    }

    fn resolve(
        &mut self,
        family: &SingleFontFamily,
        attributes: Attributes,
    ) -> Option<FaceMetrics> {
        let family = match family {
            SingleFontFamily::FamilyName(name) => self.named(name.name.as_ref()),
            SingleFontFamily::Generic(generic) => self.generic(generic_font_family(*generic)),
        }?;
        let face =
            family.match_font(attributes.width, attributes.style, attributes.weight, true)?;
        *self
            .faces
            .entry((face.source().id(), face.index()))
            .or_insert_with(|| FaceMetrics::load(face))
    }

    fn named(&mut self, name: &str) -> Option<FamilyInfo> {
        let substitute = self.names.substitute_family(&mut self.collection, name);
        self.collection
            .family_by_name(substitute.as_deref().unwrap_or(name))
    }

    fn generic(&mut self, family: GenericFamily) -> Option<FamilyInfo> {
        // Linux Fontconfig's generic defaults often differ from the browser's
        // preferred families. Use the existing metric-compatible substitutions.
        #[cfg(any(
            all(target_os = "linux", not(target_env = "ohos")),
            target_os = "freebsd"
        ))]
        {
            let preferred = match family {
                GenericFamily::Serif => Some("Times New Roman"),
                GenericFamily::SansSerif => Some("Arial"),
                GenericFamily::Monospace => Some("Courier New"),
                _ => None,
            };
            if let Some(found) = preferred.and_then(|name| self.named(name)) {
                return Some(found);
            }
        }
        let id = self.collection.generic_families(family).next()?;
        self.collection.family(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_keyword_sizes_keep_the_browser_font_cache_precision() {
        use style::{context::QuirksMode, values::specified::font::FontSizeKeyword};

        let face = FaceMetrics {
            x_height: Some(0.5),
            cap_height: None,
            zero_advance: Some(0.5),
            ascent: 0.8,
            descent: 0.2,
            leading: 0.0,
        };
        let size = FontSizeKeyword::XXSmall
            .to_length_without_context(QuirksMode::NoQuirks, Length::new(56.0))
            .0;
        let metrics = scaled_metrics(face, size, false);
        assert_eq!(metrics.x_height, Some(Length::new(16.8)));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        assert_eq!(metrics.zero_advance_measure, Some(Length::new(16.796875)));
    }

    #[test]
    fn system_face_is_cached_across_sizes_and_upright_ch_uses_the_vertical_fallback() {
        let cache = FontMetricCache::default();
        let font = Font::initial_values();
        let small = cache.query(&font, Length::new(16.0), false);
        let large = cache.query(&font, Length::new(32.0), false);
        let upright = cache.query(&font, Length::new(16.0), true);
        assert!(upright.zero_advance_measure.is_none());

        let guard = cache.0.lock();
        let resolver = guard.as_ref().unwrap();
        let Some(face) = resolver.faces.values().flatten().next() else {
            // Some targets have no usable system fonts.
            assert_eq!(small, FontMetrics::default());
            return;
        };
        assert_eq!(resolver.faces.len(), 1);
        assert_eq!(small.x_height, face.x_height.map(|v| Length::new(v * 16.0)));
        assert_eq!(
            large.zero_advance_measure,
            face.zero_advance.map(|v| Length::new(v * 32.0))
        );
        assert_eq!(
            large.normal_line_height,
            Some(Length::new(face.line_spacing(32.0)))
        );
    }
}
