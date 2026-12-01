use style::{
    animation::ElementAnimationSet,
    dom::{TElement, TNode},
    properties::{
        ComputedValues, LonghandId, PropertyDeclarationBlock,
        animated_properties::AnimationValueMap,
    },
    rule_tree::CascadeOrigin,
    servo_arc::Arc,
    stylesheets::{AllRules, CssRule, CustomMediaMap, StylesheetInDocument},
};

use super::css_animation::cascade_animation_values;
use super::resolution_pass::{with_resolution_context, with_transition_resolution_context};
use super::script_animation::{ScriptAnimationSample, animation_base_url, apply_script_animations};
use super::{DomHandle, DomHost, MoliStyleEngine, populate_inline_style_attribute_for_resolution};

impl MoliStyleEngine {
    pub(crate) fn observed_document_may_have_css_transitions(
        &self,
        host: &DomHost,
        document: DomHandle,
    ) -> bool {
        let Some(world) = self.document_worlds.active_world(document) else {
            return false;
        };
        let Some((rule_may_transition, quirks_mode)) = world
            .document_state
            .try_with_retained_style_system(|retained| {
                let custom_media = CustomMediaMap::default();
                let rule_may_transition = retained
                    .document_stylesheets
                    .entries()
                    .iter()
                    .chain(
                        retained
                            .shadow_scopes
                            .iter()
                            .flat_map(|scope| scope.active_stylesheets().entries().iter()),
                    )
                    .any(|active| {
                        let sheet = active.stylesheet();
                        let guard = sheet.0.shared_lock.read();
                        sheet
                            .contents(&guard)
                            .iter_rules::<AllRules, _>(
                                retained.stylist.device(),
                                &custom_media,
                                &guard,
                            )
                            .any(|rule| {
                                let block = match rule {
                                    CssRule::Style(rule) => &rule.read_with(&guard).block,
                                    CssRule::NestedDeclarations(rule) => {
                                        &rule.read_with(&guard).block
                                    }
                                    _ => return false,
                                };
                                specifies_transition_timing(block.read_with(&guard))
                            })
                    });
                (rule_may_transition, retained.key.quirks_mode)
            })
        else {
            return false;
        };
        if rule_may_transition {
            return true;
        }
        let Some(base_url) = host
            .node(document)
            .and_then(|node| node.as_document())
            .map(|document| document.base_url())
        else {
            return false;
        };
        self.dom_adapter.with_bound_host(host, |adapter| {
            host.shadow_including_subtree(document)
                .filter(|&handle| host.dom().find_attribute(handle, "style").is_some())
                .any(|handle| {
                    populate_inline_style_attribute_for_resolution(
                        self,
                        host,
                        base_url,
                        handle,
                        quirks_mode,
                    );
                    adapter.element(host, handle).is_some_and(|element| {
                        element.style_attribute().is_some_and(|block| {
                            let guard = adapter.shared_lock().read();
                            specifies_transition_timing(block.read_with(&guard))
                        })
                    })
                })
        })
    }

    pub(crate) fn update_css_transitions(
        &self,
        host: &DomHost,
        handle: DomHandle,
        styles: (&Arc<ComputedValues>, &Arc<ComputedValues>),
        effects: &[ScriptAnimationSample],
        time: f64,
        transitions: &mut ElementAnimationSet,
    ) -> (Arc<ComputedValues>, Arc<ComputedValues>) {
        let (mut before, mut after) = (styles.0.clone(), styles.1.clone());
        let Some(world) = self.active_owner_document_world(host, handle) else {
            return (before, after);
        };
        self.dom_adapter.with_bound_host(host, |adapter| {
            with_transition_resolution_context(&world, adapter, time, |mut resolution| {
                resolution.with_stylo(|context| {
                    if !effects.is_empty()
                        && let Some(element) = adapter.element(host, handle)
                    {
                        // Use the same animation sample on both sides of the style change.
                        let url = animation_base_url(host, handle);
                        context.thread_local.current_dom_depth = element.as_node().depth();
                        for base in [&mut before, &mut after] {
                            let mut values = AnimationValueMap::default();
                            apply_script_animations(
                                context,
                                element,
                                base,
                                None,
                                &url,
                                effects,
                                &mut values,
                            );
                            if !values.is_empty()
                                && let Some(style) = cascade_animation_values(
                                    context,
                                    element,
                                    adapter.shared_lock(),
                                    base,
                                    None,
                                    [(CascadeOrigin::Animations, values)],
                                )
                            {
                                *base = style;
                            }
                        }
                    }
                    transitions.update_transitions_for_new_style(
                        true,
                        context.shared,
                        Some(&before),
                        &after,
                    );
                });
            });
        });
        (before, after)
    }

    pub(crate) fn transition_start_values(
        &self,
        host: &DomHost,
        handle: DomHandle,
        previous: &ComputedValues,
        effects: &[ScriptAnimationSample],
    ) -> AnimationValueMap {
        let mut values = AnimationValueMap::default();
        if !effects.is_empty()
            && let Some(world) = self.active_owner_document_world(host, handle)
        {
            let url = animation_base_url(host, handle);
            self.dom_adapter.with_bound_host(host, |adapter| {
                let Some(element) = adapter.element(host, handle) else {
                    return;
                };
                with_resolution_context(&world, adapter, |mut resolution| {
                    resolution.with_stylo(|context| {
                        context.thread_local.current_dom_depth = element.as_node().depth();
                        apply_script_animations(
                            context,
                            element,
                            previous,
                            None,
                            &url,
                            effects,
                            &mut values,
                        );
                    });
                });
            });
        }
        values
    }
}

fn specifies_transition_timing(block: &PropertyDeclarationBlock) -> bool {
    block.declarations().iter().any(|declaration| {
        matches!(
            declaration.id().as_longhand(),
            Some(LonghandId::TransitionDuration | LonghandId::TransitionDelay)
        )
    })
}
