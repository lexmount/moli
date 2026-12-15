use style::values::specified::color::ColorSchemeFlags;

use crate::PaintColor;

/// Document inputs to the used color scheme, independent of an element's
/// computed `color-scheme`. A `normal` element can inherit the page's opt-in.
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutColorScheme {
    pub page_schemes: ColorSchemeFlags,
    pub prefers_dark: bool,
}

impl LayoutColorScheme {
    // Match the used scheme and system colors in Stylo's Servo device.
    fn is_dark(self, mut schemes: ColorSchemeFlags) -> bool {
        if schemes.is_empty() {
            schemes = self.page_schemes;
        }
        schemes.contains(ColorSchemeFlags::DARK)
            && (self.prefers_dark || !schemes.contains(ColorSchemeFlags::LIGHT))
    }

    pub(crate) fn canvas(self, schemes: ColorSchemeFlags) -> f32 {
        if self.is_dark(schemes) {
            30.0 / 255.0
        } else {
            1.0
        }
    }

    pub(crate) fn auto_accent_colors(self, schemes: ColorSchemeFlags) -> (PaintColor, PaintColor) {
        let accent = if self.is_dark(schemes) {
            PaintColor::new(10.0 / 255.0, 132.0 / 255.0, 1.0, 1.0)
        } else {
            PaintColor::new(0.0, 0.4, 0.8, 1.0)
        };
        // AccentColorText is white in both schemes.
        (accent, PaintColor::WHITE)
    }
}

/// Document-wide runtime inputs for one layout demand.
///
/// These values are independent of authored CSS and apply to every generated
/// box, including pseudo elements and anonymous boxes. The renderer supplies
/// the same target policy when composing embedded documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutEnvironment {
    /// Suppresses painting and hit testing of overlay scrollbar controls.
    pub scrollbars_hidden: bool,
}
