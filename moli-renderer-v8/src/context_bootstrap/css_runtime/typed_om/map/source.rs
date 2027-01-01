use super::*;
use crate::context_bootstrap::css_stylesheet_runtime as rules;
use crate::native_bridge::element::{self, StyleMapEntries};
use moli_css_parse::CssDeclarationBlock;
use style::moli_declaration_block::CssomDeclaration;

#[derive(Clone, Copy)]
pub(super) enum MapSource<'s> {
    Computed(v8::Local<'s, v8::Object>),
    Declared(Owner<'s>),
}

#[derive(Clone, Copy)]
pub(super) enum Owner<'s> {
    Inline(v8::Local<'s, v8::Object>),
    Rule(v8::Local<'s, v8::Object>),
}

impl<'s> MapSource<'s> {
    pub(super) fn from_map(
        scope: &mut v8::PinScope<'s, '_>,
        map: WebApiInstance<'s>,
    ) -> Option<Self> {
        let object = moli_webapi::css_values::style_property_map_style(scope, map.target())?;
        Some(
            if !map.implements(scope, web_api_interfaces::StylePropertyMap::DESCRIPTOR) {
                Self::Computed(object)
            } else if web_api_interfaces::CSSStyleRule::is_instance(scope, object) {
                Self::Declared(Owner::Rule(object))
            } else {
                Self::Declared(Owner::Inline(object))
            },
        )
    }

    pub(super) fn values<V: StyleMapValues>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        property: &StyleMapProperty,
    ) -> Option<V> {
        match self {
            Self::Computed(style) => computed_style_map_values_from_object(scope, style, property),
            Self::Declared(owner) => owner.read(scope, |block| {
                let id = &property.id;
                block.with_declarations(|decls| {
                    if let Some(decl) = decls.cssom_declaration(id) {
                        return snapshot(decls, decl);
                    }
                    let mut items = V::default();
                    if let Ok(id) = id.as_shorthand()
                        && let Some(value) = decls.shorthand_style_value(id)
                    {
                        let _ = items.accept(value);
                    }
                    items
                })
            }),
        }
    }

    pub(super) fn has(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        property: &StyleMapProperty,
    ) -> Option<bool> {
        match self {
            Self::Computed(style) => computed_style_map_has_from_object(scope, style, property),
            Self::Declared(owner) => owner.read(scope, |block| {
                block.with_declarations(|decls| decls.has_cssom_value(&property.id))
            }),
        }
    }

    pub(super) fn size(self, scope: &mut v8::PinScope<'s, '_>) -> Option<usize> {
        match self {
            Self::Computed(style) => element::computed_style_map_size_from_object(scope, style),
            Self::Declared(owner) => owner.read(scope, CssDeclarationBlock::len),
        }
    }

    pub(super) fn property_names(self, scope: &mut v8::PinScope<'s, '_>) -> Option<Vec<String>> {
        match self {
            Self::Computed(style) => computed_style_property_names_from_object(scope, style),
            Self::Declared(owner) => owner.read(scope, |block| {
                block.with_declarations(|decls| {
                    (0..decls.cssom_len())
                        .filter_map(|i| decls.cssom_item(i).map(|name| name.into_owned()))
                        .collect()
                })
            }),
        }
    }

    pub(super) fn entries(self, scope: &mut v8::PinScope<'s, '_>) -> Option<StyleMapEntries> {
        match self {
            Self::Computed(style) => computed_style_map_entries_from_object(scope, style),
            Self::Declared(owner) => owner.read(scope, |block| {
                block.with_declarations(|decls| {
                    (0..decls.cssom_len())
                        .filter_map(|i| decls.cssom_declaration_at(i))
                        .map(|decl| (decl.name(), snapshot(decls, decl)))
                        .collect()
                })
            }),
        }
    }
}

fn snapshot<V: StyleMapValues>(
    decls: &style::properties::PropertyDeclarationBlock,
    decl: CssomDeclaration<'_>,
) -> V {
    let mut items = V::default();
    let _ = decl.visit_style_values(decls, &mut |value| items.accept(value));
    items
}

impl<'s> Owner<'s> {
    pub(super) fn read<R>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        read: impl FnOnce(&CssDeclarationBlock) -> R,
    ) -> Option<R> {
        match self {
            Self::Inline(element) => element::with_inline_style_declarations(scope, element, read),
            Self::Rule(rule) => rules::with_rule_style_declarations(scope, rule, read),
        }
    }

    pub(super) fn change(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        change: Option<crate::css_style::CssPropertyInput<'_>>,
    ) {
        match self {
            Self::Inline(element) => element::edit_inline_style_declaration(scope, element, change),
            Self::Rule(rule) => match change {
                Some(input) => rules::set_rule_style_property(scope, rule, input),
                None => rules::replace_rule_style_css_text(scope, rule, ""),
            },
        }
    }
}
