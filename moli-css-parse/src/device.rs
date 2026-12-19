//! Shared browser font defaults and Stylo devices.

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
    static INITIAL_CSS_DEVICE: Device = standalone_device();
}

pub(crate) fn standalone_device() -> Device {
    create_style_device(
        MediaType::screen(),
        QuirksMode::NoQuirks,
        Size2D::zero(),
        Size2D::zero(),
        Scale::new(1.0),
        PrefersColorScheme::Light,
        None,
    )
}

/// Compute against CSS initial values when there is no context element.
pub(crate) fn with_initial_css_context<R>(compute: impl FnOnce(&Context<'_>) -> R) -> R {
    INITIAL_CSS_DEVICE.with(|device| {
        // Stylo exposes this element-free context through its media-query API.
        Context::for_media_query_evaluation(device, device.quirks_mode(), compute)
    })
}

/// Measurements supplied by a live document's font set for CSS lengths.
pub trait UserFontMetrics: std::fmt::Debug + Send + Sync {
    fn zero_advance(&self, font: &Font, px: f32, vertical: bool) -> Option<f32>;
}

pub struct DocumentFontSettings {
    pub preferred_text_scale: f32,
    pub user_fonts: Option<std::sync::Arc<dyn UserFontMetrics>>,
}

/// Build the initial font and its metrics from the same text scale. Standalone
/// CSS and SVG use unscaled defaults and leave env(preferred-text-scale) unset.
pub fn create_style_device(
    media_type: MediaType,
    quirks_mode: QuirksMode,
    viewport: Size2D<f32, CSSPixel>,
    screen: Size2D<f32, DevicePixel>,
    ratio: Scale<f32, CSSPixel, DevicePixel>,
    color_scheme: PrefersColorScheme,
    fonts: Option<DocumentFontSettings>,
) -> Device {
    let preferred_text_scale = fonts.as_ref().map(|settings| settings.preferred_text_scale);
    let metrics = BrowserFontMetrics::new(fonts);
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
    if let Some(scale) = preferred_text_scale {
        device.set_preferred_text_scale(scale);
    }
    device
}

/// The fixed-width counterpart to Stylo's proportional medium size.
const FIXED_MEDIUM_PX: f32 = 13.0;

/// Base for the CSS keyword size table, including the document's text scale.
pub fn medium_font_size_for_generic(generic: GenericFontFamily, text_scale: f32) -> Length {
    let size = match generic {
        GenericFontFamily::Monospace => FIXED_MEDIUM_PX,
        _ => FONT_MEDIUM_PX,
    };
    Length::new((size * text_scale).round())
}

/// Browser font settings shared by live documents, standalone CSS and SVG images.
#[derive(Debug)]
struct BrowserFontMetrics {
    medium: Length,
    fixed: Length,
    user_fonts: Option<std::sync::Arc<dyn UserFontMetrics>>,
}

impl BrowserFontMetrics {
    /// Scale each default independently before Stylo looks up keyword sizes.
    fn new(fonts: Option<DocumentFontSettings>) -> Self {
        let text_scale = fonts
            .as_ref()
            .map_or(1.0, |settings| settings.preferred_text_scale);
        Self {
            user_fonts: fonts.and_then(|settings| settings.user_fonts),
            medium: medium_font_size_for_generic(GenericFontFamily::None, text_scale),
            fixed: medium_font_size_for_generic(GenericFontFamily::Monospace, text_scale),
        }
    }

    /// Keep the inherited root size in sync with the device's medium keyword.
    fn initial_style(&self) -> Arc<ComputedValues> {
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
        vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        let mut metrics = FontMetrics::default();
        if flags
            .contains(QueryFontMetricsFlags::NEEDS_CH | QueryFontMetricsFlags::USE_USER_FONT_SET)
            && let Some(user_fonts) = &self.user_fonts
            && let Some(advance) = user_fonts.zero_advance(font, base_size.px(), vertical)
        {
            metrics.zero_advance_measure = Some(CSSPixelLength::new(advance));
        } else if let Some(SingleFontFamily::FamilyName(name)) =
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
        medium_font_size_for_generic(generic, 1.0)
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
