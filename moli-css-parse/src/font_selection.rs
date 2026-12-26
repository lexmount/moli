use std::cmp::Ordering;

use style::{
    font_face::{FontStyleRange, FontWeightRange, FontWidthRange},
    parser::{Parse, ParserContext},
    properties::shorthands::font,
    stylesheets::CssRuleType,
    values::{
        computed::font::{FontStyle, FontWeight, FontWidth},
        specified::font::{self as specified, SpecifiedFontStyle},
    },
};

fn descriptor<T: Parse>(context: &ParserContext, value: &str) -> Option<T> {
    cssparser::Parser::new(value)
        .parse_entirely(|input| T::parse(context, input))
        .ok()
}

fn slope(style: FontStyle) -> f32 {
    // Matching treats italic like the default oblique slope, while shaping
    // still needs the actual italic face.
    if style == FontStyle::ITALIC {
        14.0
    } else {
        style.oblique_degrees()
    }
}

fn width_percent(width: FontWidth) -> f32 {
    width.to_percentage().0 * 100.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSelectionRange {
    pub min: f32,
    pub max: f32,
}

impl FontSelectionRange {
    pub fn new(first: f32, second: f32) -> Self {
        Self {
            min: first.min(second),
            max: first.max(second),
        }
    }

    fn contains(self, value: f32) -> bool {
        self.min <= value && value <= self.max
    }

    fn width_rank(self, requested: f32) -> (u8, f32) {
        if self.contains(requested) {
            (0, 0.0)
        } else if requested <= 100.0 {
            if self.max < requested {
                (1, requested - self.max)
            } else {
                (2, self.min - requested)
            }
        } else if self.min > requested {
            (1, self.min - requested)
        } else {
            (2, requested - self.max)
        }
    }

    fn weight_rank(self, requested: f32) -> (u8, f32) {
        if self.contains(requested) {
            return (0, 0.0);
        }
        if (400.0..=500.0).contains(&requested) {
            if self.min > requested && self.min <= 500.0 {
                (1, self.min - requested)
            } else if self.max < requested {
                (2, requested - self.max)
            } else {
                (3, self.min - 500.0)
            }
        } else if requested < 400.0 {
            if self.max < requested {
                (1, requested - self.max)
            } else {
                (2, self.min - requested)
            }
        } else if self.min > requested {
            (1, self.min - requested)
        } else {
            (2, requested - self.max)
        }
    }

    fn style_rank(self, requested: f32) -> (u8, f32) {
        if self.contains(requested) {
            return (0, 0.0);
        }
        // Match Blink's slope search: italic and the default oblique slope are
        // 14deg, with asymmetric fallback on either side of zero and +/-14deg.
        if requested >= 14.0 {
            if self.min > requested {
                (1, self.min - requested)
            } else {
                (2, requested - self.max)
            }
        } else if requested >= 0.0 {
            if self.max >= 0.0 && self.max < requested {
                (1, requested - self.max)
            } else if self.min > requested {
                (2, self.min)
            } else {
                (3, -self.max)
            }
        } else if requested > -14.0 {
            if self.min > requested && self.min <= 0.0 {
                (1, self.min - requested)
            } else if self.max < requested {
                (2, -self.max)
            } else {
                (3, self.min)
            }
        } else if self.max < requested {
            (1, requested - self.max)
        } else {
            (2, self.min - requested)
        }
    }
}

/// Font capabilities are selected before testing unicode-range, and do not
/// depend on whether the source has been loaded or contains a particular glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSelectionCapabilities {
    pub width: FontSelectionRange,
    pub slope: FontSelectionRange,
    pub weight: FontSelectionRange,
}

impl FontSelectionCapabilities {
    pub fn new(weight: &str, stretch: &str, style: &str) -> Self {
        Self::parse_descriptors(weight, stretch, style).0
    }

    pub fn parse_descriptors(weight: &str, stretch: &str, style: &str) -> (Self, FontStyle) {
        crate::stylo_stylesheet::with_descriptor_declaration_context(
            CssRuleType::FontFace,
            |context| {
                Some(Self::from_ranges(
                    descriptor::<FontWeightRange>(context, weight).as_ref(),
                    descriptor::<FontWidthRange>(context, stretch).as_ref(),
                    descriptor::<FontStyleRange>(context, style).as_ref(),
                ))
            },
        )
        .unwrap_or_else(|| Self::from_ranges(None, None, None))
    }

    pub fn from_ranges(
        weight: Option<&FontWeightRange>,
        width: Option<&FontWidthRange>,
        style: Option<&FontStyleRange>,
    ) -> (Self, FontStyle) {
        let mut result = Self::single(400.0, 100.0, 0.0);
        if let Some(range) = weight.and_then(FontWeightRange::compute) {
            result.weight = FontSelectionRange::new(range.0.value(), range.1.value());
        }
        if let Some(range) = width.and_then(FontWidthRange::compute) {
            result.width = FontSelectionRange::new(width_percent(range.0), width_percent(range.1));
        }
        let mut first = FontStyle::NORMAL;
        if let Some(range) = style.and_then(FontStyleRange::compute) {
            first = range.0;
            result.slope = FontSelectionRange::new(slope(first), slope(range.1));
        }
        (result, first)
    }

    pub(crate) fn from_shorthand(font: &font::Longhands) -> Self {
        // FontFaceSet resolves relative weights against initial normal.
        let weight = match &font.font_weight {
            specified::FontWeight::Absolute(value) => value.compute().unwrap_or(FontWeight::NORMAL),
            specified::FontWeight::Bolder => FontWeight::NORMAL.bolder(),
            specified::FontWeight::Lighter => FontWeight::NORMAL.lighter(),
            specified::FontWeight::System(_) => FontWeight::NORMAL,
        };
        let width = match &font.font_width {
            specified::FontWidth::Keyword(keyword) => keyword.compute(),
            specified::FontWidth::Width(value) => value
                .compute()
                .map(|v| FontWidth::from_percentage(v.0))
                .unwrap_or(FontWidth::NORMAL),
            specified::FontWidth::System(_) => FontWidth::NORMAL,
        };
        let style = match &font.font_style {
            specified::FontStyle::Specified(SpecifiedFontStyle::Italic) => FontStyle::ITALIC,
            specified::FontStyle::Specified(SpecifiedFontStyle::Oblique(angle)) => {
                FontStyle::oblique(angle.degrees().unwrap_or_default())
            }
            specified::FontStyle::System(_) => FontStyle::NORMAL,
        };
        Self::single(weight.value(), width_percent(width), slope(style))
    }

    /// Capabilities from a single font or one computed style request.
    pub fn single(weight: f32, width: f32, slope: f32) -> Self {
        Self {
            weight: FontSelectionRange::new(weight, weight),
            width: FontSelectionRange::new(width, width),
            slope: FontSelectionRange::new(slope, slope),
        }
    }

    pub fn compare(self, other: Self, requested: Self) -> Ordering {
        let first = [
            self.width.width_rank(requested.width.min),
            self.slope.style_rank(requested.slope.min),
            self.weight.weight_rank(requested.weight.min),
        ];
        let second = [
            other.width.width_rank(requested.width.min),
            other.slope.style_rank(requested.slope.min),
            other.weight.weight_rank(requested.weight.min),
        ];
        for (first, second) in first.into_iter().zip(second) {
            let ordering = first
                .0
                .cmp(&second.0)
                .then_with(|| first.1.total_cmp(&second.1));
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_search_prefers_500_then_lower_weights_before_600_for_normal() {
        let face = |weight| FontSelectionCapabilities::new(weight, "normal", "normal");
        assert_eq!(
            face("500").compare(face("300"), face("400")),
            Ordering::Less
        );
        assert_eq!(
            face("300").compare(face("600"), face("400")),
            Ordering::Less
        );
        assert_eq!(
            face("400").compare(face("500"), face("450")),
            Ordering::Greater
        );
        assert_eq!(
            face("600").compare(face("400"), face("550")),
            Ordering::Less
        );
    }

    #[test]
    fn descriptor_ranges_and_width_then_style_then_weight_control_matching() {
        let query = FontSelectionCapabilities::new("700", "normal", "oblique 20deg");
        assert_eq!(
            FontSelectionCapabilities::new("100 900", "normal", "oblique 10deg 30deg").compare(
                FontSelectionCapabilities::new("700", "normal", "normal"),
                query
            ),
            Ordering::Less
        );
        assert_eq!(
            FontSelectionCapabilities::new("400", "normal", "normal").compare(
                FontSelectionCapabilities::new("700", "condensed", "oblique 20deg"),
                query
            ),
            Ordering::Less
        );
        let narrow = FontSelectionCapabilities::new("400", "75%", "normal");
        let wide = FontSelectionCapabilities::new("400", "125%", "normal");
        assert_eq!(
            narrow.compare(
                wide,
                FontSelectionCapabilities::new("400", "normal", "normal")
            ),
            Ordering::Less
        );
        assert_eq!(
            narrow.compare(
                wide,
                FontSelectionCapabilities::new("400", "110%", "normal")
            ),
            Ordering::Greater
        );
    }

    #[test]
    fn calculation_components_keep_whitespace_and_descriptor_range_boundaries() {
        let ranged = FontSelectionCapabilities::new(
            "calc(100 + 200) calc(800 - 100)",
            "calc(50% + 25%) calc(100% + 25%)",
            "oblique calc(5deg + 5deg) calc(15deg + 15deg)",
        );
        let requested = FontSelectionCapabilities::new(
            "calc(400 + 100)",
            "normal",
            "oblique calc(10deg + 10deg)",
        );
        assert_eq!(
            ranged.compare(
                FontSelectionCapabilities::new("400", "normal", "normal"),
                requested
            ),
            Ordering::Less,
            "ranged={ranged:?}, requested={requested:?}"
        );
    }
}
