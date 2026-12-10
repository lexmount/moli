use super::MoliStyleEngine;
use crate::document_runtime::DomHandle;
use style::{
    Atom,
    shared_lock::SharedRwLockReadGuard,
    stylesheets::{
        CssRule, EffectiveRules, FunctionRule, Origin, RulesIterator,
        function_rule::FunctionDescriptorName,
    },
    stylist::{CascadeData, Stylist},
};
use style_traits::ToCss;

pub(crate) enum CssFunctionResult {
    Value(String),
    Container {
        name: String,
        width_px: f64,
        value: String,
    },
}

impl MoliStyleEngine {
    pub(crate) fn retained_css_function_results(
        &self,
        document: DomHandle,
        shadow_scopes: &[DomHandle],
        name: &Atom,
    ) -> Vec<CssFunctionResult> {
        let Some(world) = self.document_worlds.active_world(document) else {
            return Vec::new();
        };
        let guard = self.dom_adapter.shared_lock().read();
        world
            .document_state
            .try_with_retained_style_system(|retained| {
                let shadow_cascades = shadow_scopes.iter().filter_map(|root| {
                    retained
                        .shadow_scopes
                        .iter()
                        .find(|scope| scope.root() == *root)
                        .map(|scope| &*scope.author_styles().data)
                });
                let author = retained
                    .stylist
                    .cascade_data()
                    .borrow_for_origin(Origin::Author);
                shadow_cascades
                    .chain(std::iter::once(author))
                    .find_map(|data| {
                        let rule = data.function_rule(name)?;
                        Some(effective_function_results(
                            rule,
                            &retained.stylist,
                            data,
                            &guard,
                        ))
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }
}

fn effective_function_results(
    rule: &FunctionRule,
    stylist: &Stylist,
    data: &CascadeData,
    guard: &SharedRwLockReadGuard<'_>,
) -> Vec<CssFunctionResult> {
    if !rule.signature.parameters.is_empty() {
        return Vec::new();
    }

    let mut rules = RulesIterator::<EffectiveRules, _>::new(
        stylist.device(),
        stylist.quirks_mode(),
        data.custom_media_map(),
        guard,
        rule.rules.read_with(guard).0.iter(),
    );
    let mut results = Vec::new();
    while let Some(rule) = rules.next() {
        if matches!(rule, CssRule::Container(_)) {
            rules.skip_children();
            results.extend(container_result(rule, guard));
        } else {
            results.extend(result_descriptor(rule, guard).map(CssFunctionResult::Value));
        }
    }
    results
}

fn result_descriptor(rule: &CssRule, guard: &SharedRwLockReadGuard<'_>) -> Option<String> {
    let CssRule::FunctionDeclarations(block) = rule else {
        return None;
    };
    let (_, value) = block
        .read_with(guard)
        .descriptors
        .iter()
        .find(|(name, _)| *name == FunctionDescriptorName::Result)?;
    Some(value.css_text().to_owned())
}

fn container_result(
    rule: &CssRule,
    guard: &SharedRwLockReadGuard<'_>,
) -> Option<CssFunctionResult> {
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
    let value = rule
        .rules
        .read_with(guard)
        .0
        .iter()
        .rev()
        .find_map(|rule| result_descriptor(rule, guard))?;
    Some(CssFunctionResult::Container {
        name,
        width_px,
        value,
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
            let Some(CssFunctionResult::Container {
                name,
                width_px,
                value,
            }) = container_result(rule, &guard)
            else {
                panic!("expected a container result");
            };
            assert_eq!((name.as_str(), width_px, value.as_str()), expected);
        }
    }
}
