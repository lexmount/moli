use super::*;
use moli_webapi::font_face::FontFaceDescriptors;

#[derive(Clone, Copy)]
pub(super) struct FontFaceDescriptor {
    pub(super) slot: &'static str,
    css_name: &'static str,
    initial: &'static str,
    dictionary_member: fn(&FontFaceDescriptors) -> Option<&str>,
}

impl FontFaceDescriptor {
    const fn new(
        slot: &'static str,
        css_name: &'static str,
        initial: &'static str,
        dictionary_member: fn(&FontFaceDescriptors) -> Option<&str>,
    ) -> Self {
        Self {
            slot,
            css_name,
            initial,
            dictionary_member,
        }
    }

    pub(super) fn parse(self, value: &str) -> Option<String> {
        if self.slot == FONT_FACE_FAMILY_SLOT {
            return Some(value.to_owned());
        }
        if self.slot == FONT_FACE_VARIANT_SLOT {
            // The legacy FontFace variant attribute uses the CSS 2.1 values;
            // Stylo no longer exposes font-variant as an @font-face descriptor.
            let input = value;
            let mut parser = cssparser::Parser::new(input);
            let ident = parser.expect_ident().ok()?.to_ascii_lowercase();
            parser.expect_exhausted().ok()?;
            return matches!(ident.as_str(), "normal" | "small-caps").then_some(ident);
        }
        moli_css_parse::parse_font_face_descriptor_entry_with_stylo(self.css_name, value)
            .map(|entry| entry.value)
    }
}

// Keep the order aligned with the accessor callback-data indexes.
pub(super) const FONT_FACE_WRITABLE_ATTRIBUTES: &[FontFaceDescriptor] = &[
    FontFaceDescriptor::new(FONT_FACE_FAMILY_SLOT, "font-family", "", |_| None),
    FontFaceDescriptor::new(FONT_FACE_STYLE_SLOT, "font-style", "normal", |options| {
        options.style.as_deref()
    }),
    FontFaceDescriptor::new(FONT_FACE_WEIGHT_SLOT, "font-weight", "normal", |options| {
        options.weight.as_deref()
    }),
    FontFaceDescriptor::new(
        FONT_FACE_STRETCH_SLOT,
        "font-stretch",
        "normal",
        |options| options.stretch.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_VARIANT_SLOT,
        "font-variant",
        "normal",
        |options| options.variant.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_FEATURE_SETTINGS_SLOT,
        "font-feature-settings",
        "normal",
        |options| options.feature_settings.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_VARIATION_SETTINGS_SLOT,
        "font-variation-settings",
        "normal",
        |options| options.variation_settings.as_deref(),
    ),
    FontFaceDescriptor::new(FONT_FACE_DISPLAY_SLOT, "font-display", "auto", |options| {
        options.display.as_deref()
    }),
    FontFaceDescriptor::new(
        FONT_FACE_UNICODE_RANGE_SLOT,
        "unicode-range",
        "U+0-10FFFF",
        |options| options.unicode_range.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_ASCENT_OVERRIDE_SLOT,
        "ascent-override",
        "normal",
        |options| options.ascent_override.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_DESCENT_OVERRIDE_SLOT,
        "descent-override",
        "normal",
        |options| options.descent_override.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_LINE_GAP_OVERRIDE_SLOT,
        "line-gap-override",
        "normal",
        |options| options.line_gap_override.as_deref(),
    ),
    FontFaceDescriptor::new(
        FONT_FACE_SIZE_ADJUST_SLOT,
        "size-adjust",
        "100%",
        |options| options.size_adjust.as_deref(),
    ),
];

pub(super) fn parse_font_face_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<([String; 12], bool)> {
    let parsed = match webidl::parse_dictionary::<FontFaceDescriptors>(
        scope,
        value,
        webidl::Context::argument("FontFace", 3),
    ) {
        Ok(parsed) => parsed.unwrap_or_default(),
        Err(error) => {
            webidl::throw_error(scope, &error);
            return None;
        }
    };
    let mut invalid = false;
    let values = std::array::from_fn(|index| {
        let descriptor = FONT_FACE_WRITABLE_ATTRIBUTES[index + 1];
        let Some(raw) = (descriptor.dictionary_member)(&parsed) else {
            return descriptor.initial.to_owned();
        };
        descriptor.parse(raw).unwrap_or_else(|| {
            invalid = true;
            String::new()
        })
    });
    Some((values, invalid))
}
