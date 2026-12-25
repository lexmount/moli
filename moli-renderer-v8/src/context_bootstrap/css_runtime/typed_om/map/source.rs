use super::*;
use crate::context_bootstrap::css_stylesheet_runtime as rules;
use crate::native_bridge::element::{self, StyleMapValue};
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
                // A shorthand has no independent declaration after expansion.
                shorthand(block, &id)
                    .map(StyleMapValue::Opaque)
                    .into_iter()
                    .collect()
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

    pub(super) fn entries(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<Vec<(String, Vec<StyleMapValue>)>> {
        match self {
            Self::Computed(style) => computed_style_map_entries_from_object(scope, style),
            Self::Declared(owner) => owner.read(scope, |block| {
                block.with_declarations(|decls| {
                    (0..decls.cssom_len())
                        .filter_map(|i| decls.cssom_declaration_at(i))
                        .map(|decl| {
                            (
                                decl.name().into_owned(),
                                snapshot(decls, decl, MapValueSelection::All),
                            )
                        })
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

fn snapshot(
    decls: &style::properties::PropertyDeclarationBlock,
    decl: CssomDeclaration<'_>,
    selection: MapValueSelection,
) -> Vec<StyleMapValue> {
    let units = match decl {
        CssomDeclaration::Property(declaration) => declaration
            .id()
            .as_longhand()
            .map(|id| decls.specified_units(id))
            .unwrap_or_default(),
        _ => &[],
    };
    let mut units = units.iter().peekable();
    let mut items = Vec::new();
    let _ = decl.visit_specified_items(&mut |item| {
        let value = if let Some(unit) = units.next_if(|unit| unit.index == items.len()) {
            StyleMapValue::SpecifiedUnit(unit.clone())
        } else {
            match item.reify() {
                Some(style::typed_om::TypedValue::Numeric(
                    n @ style::typed_om::NumericValue::Math(_),
                )) => StyleMapValue::SpecifiedCalculation(n),
                Some(other) => StyleMapValue::Typed(other),
                None => StyleMapValue::Opaque(item.css_text()),
            }
        };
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
                Some(input) if input.value.is_empty() => {
                    rules::remove_rule_style_property(scope, rule, input.name);
                }
                Some(input) => rules::set_rule_style_property(scope, rule, input),
                None => rules::replace_rule_style_css_text(scope, rule, ""),
            },
        }
    }
}
