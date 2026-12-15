use style::values::specified::color::ColorSchemeFlags;

/// Document inputs to the used color scheme, independent of an element's
/// computed `color-scheme`. A `normal` element can inherit the page's opt-in.
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutColorScheme {
    pub page_schemes: ColorSchemeFlags,
    pub prefers_dark: bool,
}

impl LayoutColorScheme {
    pub(crate) fn canvas(self, mut schemes: ColorSchemeFlags) -> f32 {
        if schemes.is_empty() {
            schemes = self.page_schemes;
        }
        // Match Stylo's Servo device selection and its achromatic Canvas colors.
        if schemes.contains(ColorSchemeFlags::DARK)
            && (self.prefers_dark || !schemes.contains(ColorSchemeFlags::LIGHT))
        {
            30.0 / 255.0
        } else {
            1.0
        }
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
