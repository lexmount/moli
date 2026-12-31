//! CSS declarations use field 0 for the Web IDL brand. Field 1 contains a
//! numeric reflector for live styles or the owning CSS rule for rule styles.

pub mod options;

use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::BindError;

const OWNER_FIELD: usize = 1;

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
        let interface = match self {
            Self::Properties => web_api_interfaces::CSSStyleProperties::DESCRIPTOR,
            Self::FontFace => web_api_interfaces::CSSFontFaceDescriptors::DESCRIPTOR,
            Self::Page => web_api_interfaces::CSSPageDescriptors::DESCRIPTOR,
        };
        let style = interface.new_instance(scope)?;
        if !style.set_internal_field(OWNER_FIELD, rule.into()) {
            return Err(BindError::new("missing CSS rule owner field"));
        }
        Ok(style)
    }
}

/// Only inspect a validated CSS declaration or an indexed handler's holder.
pub fn style_rule_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    v8::Local::<v8::Object>::try_from(style.get_internal_field(scope, OWNER_FIELD)?).ok()
}

pub fn is_lightweight_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> bool {
    style_rule_owner(scope, style).is_some()
}
