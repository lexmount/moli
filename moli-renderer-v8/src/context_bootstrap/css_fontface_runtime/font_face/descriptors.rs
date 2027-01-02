use super::super::state::FaceDescriptors;
use super::*;
use moli_webapi::font_face::FontFaceDescriptors;
use style::font_face::DescriptorId;

#[derive(Clone, Copy)]
pub(super) enum Attribute {
    Family,
    Variant,
    Css(DescriptorId),
}

#[derive(Clone, Copy)]
pub(super) struct FontFaceDescriptor {
    pub(super) attribute: Attribute,
    initial: &'static str,
    dictionary_member: fn(&FontFaceDescriptors) -> Option<&str>,
}

impl FontFaceDescriptor {
    const fn new(
        attribute: Attribute,
        initial: &'static str,
        dictionary_member: fn(&FontFaceDescriptors) -> Option<&str>,
    ) -> Self {
        Self {
            attribute,
            initial,
            dictionary_member,
        }
    }

    pub(super) fn css(self, descriptors: &FaceDescriptors, id: DescriptorId) -> String {
        if descriptors.invalid[id as usize] {
            return String::new();
        }
        let mut text = style_traits::CssStringWriter::new();
        descriptors
            .native
            .get(id, &mut text)
            .expect("writing a CSS string");
        if text.is_empty() {
            self.initial.to_owned()
        } else {
            text.trim().to_owned()
        }
    }
}

// FontFace still exposes the CSS 2.1 variant. It has no @font-face descriptor.
pub(super) fn variant(value: &str) -> Option<String> {
    let mut parser = cssparser::Parser::new(value);
    let ident = parser.expect_ident().ok()?.to_ascii_lowercase();
    parser.expect_exhausted().ok()?;
    matches!(ident.as_str(), "normal" | "small-caps").then_some(ident)
}

// Keep the order aligned with the accessor callback-data indexes.
pub(super) const FONT_FACE_WRITABLE_ATTRIBUTES: &[FontFaceDescriptor] = &[
    FontFaceDescriptor::new(Attribute::Family, "", |_| None),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::FontStyle),
        "normal",
        |options| options.style.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::FontWeight),
        "normal",
        |options| options.weight.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::FontWidth),
        "normal",
        |options| options.width.as_deref().or(options.stretch.as_deref()),
    ),
    FontFaceDescriptor::new(Attribute::Variant, "normal", |options| {
        options.variant.as_deref()
    }),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::FontFeatureSettings),
        "normal",
        |options| options.feature_settings.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::FontVariationSettings),
        "normal",
        |options| options.variation_settings.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::FontDisplay),
        "auto",
        |options| options.display.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::UnicodeRange),
        "U+0-10FFFF",
        |options| options.unicode_range.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::AscentOverride),
        "normal",
        |options| options.ascent_override.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::DescentOverride),
        "normal",
        |options| options.descent_override.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::LineGapOverride),
        "normal",
        |options| options.line_gap_override.as_deref(),
    ),
    FontFaceDescriptor::new(
        Attribute::Css(DescriptorId::SizeAdjust),
        "100%",
        |options| options.size_adjust.as_deref(),
    ),
];

pub(super) fn parse_font_face_descriptors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<(FaceDescriptors, String)> {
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
    let mut descriptors = FaceDescriptors::default();
    let mut variant_value = "normal".to_owned();
    for descriptor in FONT_FACE_WRITABLE_ATTRIBUTES {
        let Some(raw) = (descriptor.dictionary_member)(&parsed) else {
            continue;
        };
        match descriptor.attribute {
            Attribute::Family => {}
            Attribute::Variant => variant_value = variant(raw).unwrap_or_default(),
            Attribute::Css(id) => {
                descriptors.invalid[id as usize] =
                    moli_css_parse::set_font_face_descriptor_with_stylo(
                        std::sync::Arc::make_mut(&mut descriptors.native),
                        id,
                        raw,
                    )
                    .is_none();
            }
        }
    }
    Some((descriptors, variant_value))
}
