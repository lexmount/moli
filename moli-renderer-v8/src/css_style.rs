use crate::webidl;
use style::properties::PropertyId;

pub(crate) use moli_css_parse::{camel_case_style_property_name, canonical_style_property_name};
pub(crate) use moli_dom::native::inline_style::{
    CssInlineStyleDeclarationState, CssomStyleAttribute, InlineStyleParseContext,
};

/// A family-name token that CSSOM can emit without quoting or escaping.
/// This permits one leading hyphen and excludes dashed identifiers. Callers
/// handle reserved family names and CSS-wide keywords in their own grammar.
pub(crate) fn is_unescaped_font_family_identifier(value: &str) -> bool {
    let mut bytes = value.strip_prefix('-').unwrap_or(value).bytes();
    let name_start = |b: u8| b.is_ascii_alphabetic() || b == b'_' || !b.is_ascii();
    bytes.next().is_some_and(name_start)
        && bytes.all(|b| name_start(b) || b.is_ascii_digit() || b == b'-')
}

/// Rule CSSOM may receive a descriptor (for example, @font-face src).
/// Only carry an ID when the calling API has already resolved a property.
#[derive(Clone, Copy)]
pub(crate) enum CssomProperty<'a> {
    Name(&'a str),
    Id(&'a PropertyId),
}

/// A single CSSOM mutation. Resolve URLs and quirks in the destination's
/// parser context and commit any Typed OM inputs with that same declaration.
#[derive(Clone, Copy)]
pub(crate) enum CssPropertyInput<'a> {
    Cssom {
        property: CssomProperty<'a>,
        value: &'a str,
        priority: bool,
    },
    Typed {
        property: &'a PropertyId,
        values: &'a [style::moli_declaration_block::TypedInput],
        append: bool,
    },
}

impl<'a> CssPropertyInput<'a> {
    pub(crate) fn cssom(name: &'a str, value: &'a str, priority: bool) -> Self {
        Self::Cssom {
            property: CssomProperty::Name(name),
            value,
            priority,
        }
    }

    pub(crate) fn cssom_by_id(property: &'a PropertyId, value: &'a str, priority: bool) -> Self {
        Self::Cssom {
            property: CssomProperty::Id(property),
            value,
            priority,
        }
    }

    pub(crate) fn parse(
        self,
        context: &style::parser::ParserContext<'_>,
        existing: Option<&moli_css_parse::CssDeclarationBlock>,
    ) -> Option<moli_css_parse::ParsedCssomProperty> {
        use moli_css_parse::ParsedCssomProperty;
        match self {
            Self::Cssom {
                property,
                value,
                priority,
            } => match property {
                CssomProperty::Name(name) => {
                    moli_css_parse::parse_cssom_property_in_context(name, value, priority, context)
                }
                CssomProperty::Id(id) => {
                    ParsedCssomProperty::parse_by_id(id.clone(), value, priority, context)
                }
            },
            Self::Typed {
                property,
                values,
                append,
            } => {
                let prepare = |previous: Option<&style::properties::PropertyDeclarationBlock>| {
                    ParsedCssomProperty::from_typed_by_id(
                        property.clone(),
                        values,
                        append,
                        previous,
                        context,
                    )
                };
                match existing.filter(|_| append) {
                    Some(block) => block.with_declarations(|previous| prepare(Some(previous))),
                    None => prepare(None),
                }
            }
        }
    }

    pub(crate) fn reject(&self, scope: &mut v8::PinScope<'_, '_>) {
        if let Self::Typed {
            property: _,
            values: [style::moli_declaration_block::TypedInput::Unparsed(_)],
            append: false,
        } = self
        {
            crate::webidl::throw_dom_exception(
                scope,
                "NotSupportedError",
                "Cannot store this unparsed declaration",
            );
        } else if matches!(self, Self::Typed { .. }) {
            crate::util::throw_type_error(scope, "Invalid CSS value for property");
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSStyleDeclaration.item")]
pub(crate) struct CssStyleDeclarationItemArgs {
    #[webidl(
        required,
        missing_message = "Failed to execute 'item' on 'CSSStyleDeclaration'"
    )]
    pub(crate) index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSStyleDeclaration.cssText")]
pub(crate) struct CssStyleDeclarationCssTextArgs {
    // An attribute setter converts undefined even when called with no argument.
    #[webidl(default = "undefined", treat_null_as_empty_string)]
    pub(crate) value: String,
}

/// Named interceptors receive a value rather than function arguments. Use the
/// same WebIDL string conversion as the declaration's generated arguments.
pub(crate) fn css_style_declaration_property_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<String> {
    match webidl::convert_with_options::<webidl::DomString>(
        scope,
        value,
        webidl::Context::argument("CSSStyleDeclaration", 1),
        &webidl::StringOptions {
            treat_null_as_empty_string: true,
        },
    ) {
        Ok(value) => Some(value.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSStyleDeclaration.setProperty")]
pub(crate) struct CssStyleDeclarationSetPropertyArgs {
    #[webidl(
        required,
        missing_message = "Failed to execute 'setProperty' on 'CSSStyleDeclaration'"
    )]
    pub(crate) property: String,
    #[webidl(
        required,
        missing_message = "Failed to execute 'setProperty' on 'CSSStyleDeclaration'",
        treat_null_as_empty_string
    )]
    pub(crate) value: String,
    #[webidl(default = "", treat_null_as_empty_string)]
    pub(crate) priority: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSStyleDeclaration property")]
pub(crate) struct CssStyleDeclarationPropertyArgs {
    #[webidl(
        required,
        missing_message = "Failed to execute CSS property method on 'CSSStyleDeclaration'"
    )]
    pub(crate) property: String,
}
