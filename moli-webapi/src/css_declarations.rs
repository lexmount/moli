//! The final field holds the source of a declaration. A CSS rule is an
//! Object and a live reflector is a Number. Style properties also reserve
//! the preceding field for the realm of a foreign computed style.

pub mod options;

use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::{BindError, WebApiPayload};

pub const STYLE_PROPERTIES: WebApiPayload = WebApiPayload::new(2);
pub const RULE_DESCRIPTORS: WebApiPayload = WebApiPayload::new(1);

pub enum RuleStyle {
    Properties,
    FontFace,
    Page,
}

impl RuleStyle {
    pub fn bind<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        rule: v8::Local<'s, v8::Object>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let fields = match self {
            Self::Properties => STYLE_PROPERTIES,
            Self::FontFace | Self::Page => RULE_DESCRIPTORS,
        };
        let interface = match self {
            Self::Properties => web_api_interfaces::CSSStyleProperties::DESCRIPTOR,
            Self::FontFace => web_api_interfaces::CSSFontFaceDescriptors::DESCRIPTOR,
            Self::Page => web_api_interfaces::CSSPageDescriptors::DESCRIPTOR,
        };
        let style = interface.new_instance(scope)?;
        let missing = || BindError::new("missing CSS rule owner field");
        fields.offset(style).ok_or_else(missing)?;
        let source = style.internal_field_count() - 1;
        // An unmanaged generic shell can have just its committed type.
        // Do not use that slot as a rule owner.
        let empty = style
            .get_internal_field(scope, source)
            .and_then(|field| v8::Local::<v8::Value>::try_from(field).ok())
            .is_some_and(|value| value.is_undefined());
        if !empty || !style.set_internal_field(source, rule.into()) {
            return Err(missing());
        }
        Ok(style)
    }
}

/// Only inspect a validated CSS declaration or an indexed handler's holder.
pub fn style_rule_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    v8::Local::<v8::Object>::try_from(
        style.get_internal_field(scope, style.internal_field_count().checked_sub(1)?)?,
    )
    .ok()
}
