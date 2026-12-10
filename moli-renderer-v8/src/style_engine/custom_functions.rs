use super::{DomHost, MoliStyleEngine};
use crate::document_runtime::DomHandle;
use style::{
    Atom,
    properties::{ComputedValues, CustomFunctionInvocation, compute_custom_function_body},
    properties_and_values::syntax::Descriptor,
    shared_lock::SharedRwLockReadGuard,
    stylesheets::{
        CssRule, EffectiveRules, FunctionRule, Origin, RulesIterator,
        function_rule::{FunctionDeclarations, FunctionParameter},
    },
    stylist::{CascadeData, Stylist},
};
use style_traits::ToCss;

pub(crate) struct CssFunctionBody {
    pub(crate) scope_index: usize,
    pub(crate) parameters: Vec<FunctionParameter>,
    pub(crate) return_type: Descriptor,
    pub(crate) groups: Vec<CssFunctionGroup>,
}

pub(crate) enum CssFunctionGroup {
    Declarations(FunctionDeclarations),
    Container {
        name: String,
        width_px: f64,
        declarations: Vec<FunctionDeclarations>,
    },
}

impl MoliStyleEngine {
    pub(crate) fn retained_css_function_body(
        &self,
        document: DomHandle,
        shadow_scopes: &[DomHandle],
        name: &Atom,
    ) -> Option<CssFunctionBody> {
        let world = self.document_worlds.active_world(document)?;
        let guard = self.dom_adapter.shared_lock().read();
        world
            .document_state
            .try_with_retained_style_system(|retained| {
                let shadow_cascades =
                    shadow_scopes
                        .iter()
                        .enumerate()
                        .filter_map(|(index, root)| {
                            retained
                                .shadow_scopes
                                .iter()
                                .find(|scope| scope.root() == *root)
                                .map(|scope| (index, &*scope.author_styles().data))
                        });
                let author = retained
                    .stylist
                    .cascade_data()
                    .borrow_for_origin(Origin::Author);
                let (scope_index, data, rule) = shadow_cascades
                    .chain(std::iter::once((shadow_scopes.len(), author)))
                    .find_map(|(index, data)| {
                        data.function_rule(name).map(|rule| (index, data, rule))
                    })?;
                Some(effective_function_body(
                    rule,
                    &retained.stylist,
                    data,
                    &guard,
                    scope_index,
                ))
            })?
    }

    pub(crate) fn compute_css_function_body(
        &self,
        host: &DomHost,
        handle: DomHandle,
        caller_style: &ComputedValues,
        caller_property: &Atom,
        invocation: CustomFunctionInvocation<'_>,
    ) -> Option<Result<String, ()>> {
        let world = self.active_owner_document_world(host, handle)?;
        self.dom_adapter.with_bound_host(host, |adapter| {
            let element = adapter.element(host, handle)?;
            world
                .document_state
                .try_with_retained_style_system(|retained| {
                    compute_custom_function_body(
                        &retained.stylist,
                        element,
                        caller_style,
                        caller_property,
                        invocation,
                    )
                })
        })
    }
}

fn effective_function_body(
    rule: &FunctionRule,
    stylist: &Stylist,
    data: &CascadeData,
    guard: &SharedRwLockReadGuard<'_>,
    scope_index: usize,
) -> CssFunctionBody {
    let mut rules = RulesIterator::<EffectiveRules, _>::new(
        stylist.device(),
        stylist.quirks_mode(),
        data.custom_media_map(),
        guard,
        rule.rules.read_with(guard).0.iter(),
    );
    let mut groups = Vec::new();
    while let Some(rule) = rules.next() {
        if matches!(rule, CssRule::Container(_)) {
            rules.skip_children();
            groups.extend(container_declarations(rule, guard));
        } else {
            groups.extend(function_declarations(rule, guard).map(CssFunctionGroup::Declarations));
        }
    }
    CssFunctionBody {
        scope_index,
        parameters: rule.signature.parameters.clone(),
        return_type: rule.signature.return_type.clone(),
        groups,
    }
}

fn function_declarations(
    rule: &CssRule,
    guard: &SharedRwLockReadGuard<'_>,
) -> Option<FunctionDeclarations> {
    let CssRule::FunctionDeclarations(block) = rule else {
        return None;
    };
    Some(block.read_with(guard).clone())
}

fn container_declarations(
    rule: &CssRule,
    guard: &SharedRwLockReadGuard<'_>,
) -> Option<CssFunctionGroup> {
    let CssRule::Container(rule) = rule else {
        return None;
    };
    let [condition] = &*rule.conditions.0 else {
        return None;
    };
    let query = condition.query_condition()?.to_css_string();
    let (feature, value) = query
        .trim()
        .strip_prefix('(')?
        .strip_suffix(')')?
        .split_once('=')?;
    if feature.trim() != "width" {
        return None;
    }
    let width_px =
        moli_css_parse::parse_px_length(value, moli_css_parse::UnitlessLength::ZeroOnly)?;
    let name = condition
        .name()
        .0
        .first()
        .map_or_else(String::new, |name| name.0.to_string());
    let declarations = rule
        .rules
        .read_with(guard)
        .0
        .iter()
        .filter_map(|rule| function_declarations(rule, guard))
        .collect();
    Some(CssFunctionGroup::Container {
        name,
        width_px,
        declarations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use style::stylesheets::StylesheetInDocument;

    #[test]
    fn custom_css_function_uses_native_container_results() {
        let sheet = style::moli_rule_tree::parse_stylesheet_rule_tree(
            r#"
            @function --b() {
              @container --cont (width = 5px) { result: 5px; }
              @container --next (width = 10px) { result: 10px; }
            }
            "#,
        );
        let guard = sheet.shared_lock.read();
        let [CssRule::Function(function)] = sheet.contents(&guard).rules(&guard) else {
            panic!("expected a custom function rule");
        };
        let [first, second] = &function.rules.read_with(&guard).0[..] else {
            panic!("expected two container rules");
        };
        for (rule, expected) in [
            (first, ("--cont", 5.0, "5px")),
            (second, ("--next", 10.0, "10px")),
        ] {
            let Some(CssFunctionGroup::Container {
                name,
                width_px,
                declarations,
            }) = container_declarations(rule, &guard)
            else {
                panic!("expected a container result");
            };
            let [block] = declarations.as_slice() else {
                panic!("expected one declaration block");
            };
            let [(descriptor, value)] = block.descriptors.as_slice() else {
                panic!("expected one result descriptor");
            };
            assert_eq!(
                *descriptor,
                style::stylesheets::function_rule::FunctionDescriptorName::Result
            );
            assert_eq!((name.as_str(), width_px, value.css_text()), expected);
        }
    }
}
