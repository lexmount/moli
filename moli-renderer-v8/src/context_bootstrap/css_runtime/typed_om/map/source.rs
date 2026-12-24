use super::*;
use crate::context_bootstrap::css_stylesheet_runtime as rules;
use crate::native_bridge::element::{self, StyleMapEntries, StyleMapValue};
use moli_css_parse::CssDeclarationBlock;
use std::ops::ControlFlow;
use style::{moli_declaration_block::CssomDeclaration, properties::PropertyId};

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
        map: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        let object = moli_webapi::css_values::style_property_map_style(scope, map)?;
        Some(
            if !web_api_interfaces::StylePropertyMap::is_instance(scope, map) {
                Self::Computed(object)
            } else if web_api_interfaces::CSSStyleRule::is_instance(scope, object) {
                Self::Declared(Owner::Rule(object))
            } else {
                Self::Declared(Owner::Inline(object))
            },
        )
    }

    pub(super) fn values(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        name: &str,
        selection: MapValueSelection,
    ) -> Option<Vec<StyleMapValue>> {
        match self {
            Self::Computed(style) => {
                computed_style_map_values_from_object(scope, style, name, selection)
            }
            Self::Declared(owner) => owner.read(scope, |block| {
                let Ok(id) = PropertyId::parse_enabled_for_all_content(name) else {
                    return vec![];
                };
                if let Some(values) = block.with_declarations(|decls| {
                    decls
                        .cssom_declaration(&id)
                        .map(|decl| snapshot(decls, decl, selection))
                }) {
                    return values;
                }
                let Some(text) = shorthand(block, &id) else {
                    return vec![];
                };
                block.with_declarations(|decls| {
                    let mut value = None;
                    if let Ok(shorthand) = id.as_shorthand() {
                        let _ = decls.visit_shorthand_item(shorthand, &mut |item| {
                            value = item.reify().map(specified_value);
                            ControlFlow::Break(())
                        });
                    }
                    vec![value.unwrap_or(StyleMapValue::Opaque(text))]
                })
            }),
        }
    }

    pub(super) fn has(self, scope: &mut v8::PinScope<'s, '_>, name: &str) -> Option<bool> {
        match self {
            Self::Computed(style) => computed_style_map_has_from_object(scope, style, name),
            Self::Declared(owner) => owner.read(scope, |block| {
                PropertyId::parse_enabled_for_all_content(name).is_ok_and(|id| {
                    block.with_declarations(|decls| decls.cssom_declaration(&id).is_some())
                        || shorthand(block, &id).is_some()
                })
            }),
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
                        .map(|decl| (decl.name(), snapshot(decls, decl, MapValueSelection::All)))
                        .collect()
                })
            }),
        }
    }
}

fn shorthand(block: &CssDeclarationBlock, id: &PropertyId) -> Option<String> {
    let id = id.as_shorthand().ok()?;
    block.with_declarations(|decls| decls.cssom_shorthand_value(id))
}

fn specified_value(value: style::typed_om::TypedValue) -> StyleMapValue {
    use style::typed_om::{NumericValue, TypedValue};
    match value {
        TypedValue::Numeric(n @ NumericValue::Math(_)) => StyleMapValue::SpecifiedCalculation(n),
        other => StyleMapValue::Typed(other),
    }
}

fn snapshot(
    decls: &style::properties::PropertyDeclarationBlock,
    decl: CssomDeclaration<'_>,
    selection: MapValueSelection,
) -> Vec<StyleMapValue> {
    let mut items = Vec::new();
    let _ = decl.visit_style_values(decls, &mut |value| {
        items.push(value);
        match selection {
            MapValueSelection::First => ControlFlow::Break(()),
            MapValueSelection::All => ControlFlow::Continue(()),
        }
    });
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
                Some(crate::css_style::CssPropertyInput::Cssom {
                    name, value: "", ..
                }) => {
                    rules::remove_rule_style_property(scope, rule, name);
                }
                Some(input) => rules::set_rule_style_property(scope, rule, input),
                None => rules::replace_rule_style_css_text(scope, rule, ""),
            },
        }
    }
}
