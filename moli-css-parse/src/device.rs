//! Shared browser font defaults and standalone Stylo devices.

use euclid::{Scale, Size2D};
use style::{
    context::QuirksMode,
    device::{Device, servo::FontMetricsProvider},
    font_metrics::FontMetrics,
    media_queries::MediaType,
    properties::{ComputedValues, style_structs::Font},
    queries::values::PrefersColorScheme,
    servo::media_features::PointerCapabilities,
    servo_arc::Arc,
    values::{
        computed::{
            CSSPixelLength, Context, Length,
            font::{GenericFontFamily, SingleFontFamily},
        },
        specified::font::{FONT_MEDIUM_PX, QueryFontMetricsFlags},
    },
};
use style_traits::{CSSPixel, DevicePixel};

thread_local! {
    static INITIAL_CSS_DEVICE: Device = create_device(
        MediaType::screen(),
        QuirksMode::NoQuirks,
        Size2D::zero(),
        Size2D::zero(),
        Scale::new(1.0),
        PrefersColorScheme::Light,
        Default::default(),
    );
}

/// Compute against CSS initial values when there is no context element.
pub(crate) fn with_initial_css_context<R>(compute: impl FnOnce(&Context<'_>) -> R) -> R {
    INITIAL_CSS_DEVICE.with(|device| {
        // Stylo exposes this element-free context through its media-query API.
        Context::for_media_query_evaluation(device, device.quirks_mode(), compute)
    })
}

pub(crate) fn create_device(
    media_type: MediaType,
    quirks_mode: QuirksMode,
    viewport: Size2D<f32, CSSPixel>,
    screen: Size2D<f32, DevicePixel>,
    ratio: Scale<f32, CSSPixel, DevicePixel>,
    color_scheme: PrefersColorScheme,
    preferences: style::device::servo::ServoMediaFeaturePreferences,
) -> Device {
    let metrics = BrowserFontMetrics::for_document(1.0);
    let initial_style = metrics.initial_style();
    let mut device = Device::new(
        media_type,
        quirks_mode,
        viewport,
        screen,
        ratio,
        Box::new(metrics),
        initial_style,
        color_scheme,
        PointerCapabilities::default(),
        PointerCapabilities::default(),
    );
    device.set_media_feature_preferences(preferences);
    device
}

/// The fixed-width counterpart to Stylo's proportional medium size.
const FIXED_MEDIUM_PX: f32 = 13.0;

/// Browser font settings shared by live documents, standalone CSS and SVG images.
#[derive(Debug)]
pub struct BrowserFontMetrics {
    medium: Length,
    fixed: Length,
    use_ahem_metrics: bool,
}

impl BrowserFontMetrics {
    /// Scale each default independently before Stylo looks up keyword sizes.
    pub fn for_document(text_scale: f32) -> Self {
        Self {
            medium: Length::new((FONT_MEDIUM_PX * text_scale).round()),
            fixed: Length::new((FIXED_MEDIUM_PX * text_scale).round()),
            use_ahem_metrics: true,
        }
    }

    /// Inert SVG images have no document text scaling or test font metrics.
    pub fn for_svg_image() -> Self {
        Self {
            use_ahem_metrics: false,
            ..Self::for_document(1.0)
        }
    }

    /// Keep the inherited root size in sync with the device's medium keyword.
    pub fn initial_style(&self) -> Arc<ComputedValues> {
        let mut font = Font::initial_values();
        let mut size = font.clone_font_size();
        size.computed_size.0 = self.medium;
        size.used_size = size.computed_size;
        font.set_font_size(size);
        ComputedValues::initial_values_with_font_override(font)
    }
}

impl FontMetricsProvider for BrowserFontMetrics {
    fn query_font_metrics(
        &self,
        _vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        _flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        let mut metrics = FontMetrics::default();
        if self.use_ahem_metrics
            && let Some(SingleFontFamily::FamilyName(name)) =
                font.font_family.families.iter().next()
            && AsRef::<str>::as_ref(&name.name).eq_ignore_ascii_case("Ahem")
        {
            metrics.zero_advance_measure = Some(base_size);
        }
        metrics
    }

    fn base_size_for_generic(&self, generic: GenericFontFamily) -> Length {
        match generic {
            GenericFontFamily::Monospace => self.fixed,
            _ => self.medium,
        }
    }

    // Numeric relative sizes use the configured ratio even when OS text
    // scaling has rounded the two keyword defaults to different pixels.
    fn unscaled_base_size_for_generic(&self, generic: GenericFontFamily) -> Length {
        Length::new(match generic {
            GenericFontFamily::Monospace => FIXED_MEDIUM_PX,
            _ => FONT_MEDIUM_PX,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::with_initial_css_context;
    use style::values::{
        computed::{ToComputedValue, font::GenericFontFamily},
        specified::length::{LengthUnit, NoCalcLength},
    };

    #[test]
    fn standalone_css_uses_browser_font_defaults() {
        with_initial_css_context(|context| {
            let device = context.device();
            assert_eq!(
                device
                    .base_size_for_generic(GenericFontFamily::Monospace)
                    .px(),
                13.0
            );
            assert_eq!(
                device.base_size_for_generic(GenericFontFamily::Serif).px(),
                16.0
            );
        });
    }

    #[test]
    fn lengths_use_initial_font_and_viewport() {
        with_initial_css_context(|context| {
            let em = NoCalcLength::new(LengthUnit::Em, 1.0);
            let vw = NoCalcLength::new(LengthUnit::Vw, 1.0);
            assert_eq!(em.to_computed_value(context).px(), 16.0);
            assert_eq!(vw.to_computed_value(context).px(), 0.0);
        });
    }
}
