//! Stylo device construction for standalone CSS computation.

use euclid::{Scale, Size2D};
use style::{
    context::QuirksMode,
    device::{Device, servo::FontMetricsProvider},
    font_metrics::FontMetrics,
    media_queries::MediaType,
    properties::{ComputedValues, style_structs::Font},
    queries::values::PrefersColorScheme,
    servo::media_features::PointerCapabilities,
    values::{
        computed::{
            CSSPixelLength, Context, Length,
            font::{GenericFontFamily, SingleFontFamily},
        },
        specified::font::QueryFontMetricsFlags,
    },
};
use style_traits::{CSSPixel, DevicePixel};

thread_local! {
    static INITIAL_CSS_DEVICE: Device = standalone_device();
}

pub(crate) fn standalone_device() -> Device {
    create_device(
        MediaType::screen(),
        QuirksMode::NoQuirks,
        Size2D::zero(),
        Size2D::zero(),
        Scale::new(1.0),
        PrefersColorScheme::Light,
        Default::default(),
    )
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
    let initial_style = ComputedValues::initial_values_with_font_override(Font::initial_values());
    let mut device = Device::new(
        media_type,
        quirks_mode,
        viewport,
        screen,
        ratio,
        Box::new(StandaloneFontMetricsProvider),
        initial_style,
        color_scheme,
        PointerCapabilities::default(),
        PointerCapabilities::default(),
    );
    device.set_media_feature_preferences(preferences);
    device
}

#[derive(Debug)]
struct StandaloneFontMetricsProvider;

impl FontMetricsProvider for StandaloneFontMetricsProvider {
    fn query_font_metrics(
        &self,
        _vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        _flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        let mut metrics = FontMetrics::default();
        if font.clone_font_family().families.iter().next().is_some_and(
            |family| matches!(family, SingleFontFamily::FamilyName(name) if AsRef::<str>::as_ref(&name.name).eq_ignore_ascii_case("Ahem")),
        ) {
            metrics.zero_advance_measure = Some(base_size);
        }
        metrics
    }

    fn base_size_for_generic(&self, _generic: GenericFontFamily) -> Length {
        Length::new(16.0)
    }
}

#[cfg(test)]
mod tests {
    use super::with_initial_css_context;
    use style::values::{
        computed::ToComputedValue,
        specified::length::{LengthUnit, NoCalcLength},
    };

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
