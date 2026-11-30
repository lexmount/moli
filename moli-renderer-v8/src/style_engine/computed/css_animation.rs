use moli_selector::StyloElement;
use style::{
    animation::ElementAnimationSet,
    context::{CascadeInputs, StyleContext},
    dom::{TElement, TNode},
    properties::{
        ComputedValues, LonghandId, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId,
        StyleBuilder,
    },
    rule_tree::{CascadeLevel, CascadeOrigin},
    servo_arc::Arc as ServoArc,
    style_resolver::{PseudoElementResolution, StyleResolverForElement},
    stylesheets::{container_rule::ContainerSizeQuery, layer_rule::LayerOrder},
    stylist::RuleInclusion,
    values::{
        computed::{self, ToComputedValue},
        specified::TextSizeAdjust,
    },
};
use style_traits::ToCss;

use super::{
    DomHandle, DomHost, MoliStyleEngine, StyloComputedStyleSnapshot, with_resolution_context,
};

impl MoliStyleEngine {
    /// Sample keyframes against the same DOM and cascade as the observed style.
    /// Keyframe values see the latest sibling order even when the base style is retained.
    pub(crate) fn css_animated_property_from_current_observation(
        &self,
        host: &DomHost,
        handle: DomHandle,
        style: &StyloComputedStyleSnapshot,
        property: &str,
    ) -> Option<String> {
        let base = &style.primary;
        let ui = base.get_ui();
        if !ui.specifies_animations() || base.get_box().clone_display().is_none() {
            return None;
        }
        let property_id = PropertyId::parse_enabled_for_all_content(property).ok()?;
        let declaration = match &property_id {
            PropertyId::NonCustom(id) => PropertyDeclarationId::Longhand(id.as_longhand()?),
            PropertyId::Custom(name) => PropertyDeclarationId::Custom(name),
        }
        .to_physical(base.writing_mode);
        if !declaration.is_animatable() {
            return None;
        }

        let world = self.active_owner_document_world(host, handle)?;
        self.dom_adapter.with_bound_host(host, |adapter| {
            let element = adapter.element(host, handle)?;
            with_resolution_context(&world, adapter, |mut resolution| {
                let stylist = resolution.stylist();
                let animates_property = ui.animation_name_iter().any(|name| {
                    let Some(keyframes) = name
                        .as_atom()
                        .and_then(|name| stylist.lookup_keyframes(name, element))
                    else {
                        return false;
                    };
                    keyframes
                        .properties_changed
                        .iter()
                        .any(|id| id.to_physical(base.writing_mode) == declaration)
                });
                if !animates_property {
                    return None;
                }
                let is_text_size_adjust =
                    declaration.as_longhand() == Some(LonghandId::TextSizeAdjust);
                let declaration = declaration.to_owned();
                resolution.with_stylo(|context| {
                    let shared = context.shared;
                    context.thread_local.current_dom_depth = element.as_node().depth();
                    let mut resolver = StyleResolverForElement::new(
                        element,
                        context,
                        RuleInclusion::All,
                        PseudoElementResolution::IfApplicable,
                    );
                    let mut animations = ElementAnimationSet::default();
                    animations.update_animations_for_new_style(
                        element,
                        shared,
                        base,
                        &mut resolver,
                    );
                    let sampled = animations
                        .get_value_map_for_active_animations(shared.current_time_for_animations)?;
                    if !sampled.contains_key(&declaration) {
                        return None;
                    }

                    let block = PropertyDeclarationBlock::from_animation_value_map(&sampled);
                    let block = ServoArc::new(adapter.shared_lock().wrap(block));
                    let mut inputs = CascadeInputs::new_from_style(base);
                    inputs.rules = Some(shared.stylist.rule_tree().update_rule_at_level(
                        CascadeLevel::new(CascadeOrigin::Animations),
                        LayerOrder::root(),
                        Some(block.borrow_arc()),
                        base.rules(),
                        &shared.guards,
                        &mut false,
                    )?);
                    let computed = resolver
                        .cascade_style_and_visited_with_default_parents(inputs)
                        .0;
                    if is_text_size_adjust
                        && let Some(value) = computed_text_size_adjust(context, element, &computed)
                    {
                        return Some(value);
                    }
                    StyloComputedStyleSnapshot::from_primary(computed)
                        .resolved_property_value(property)
                })
            })
        })
    }
}

fn computed_text_size_adjust<'dom>(
    context: &mut StyleContext<'_, StyloElement<'dom>>,
    element: StyloElement<'dom>,
    style: &ComputedValues,
) -> Option<String> {
    // Stylo retains the specified percentage in its text-size-adjust value.
    let TextSizeAdjust::Percentage(percentage) =
        style.get_inherited_text().clone_text_size_adjust()
    else {
        return None;
    };
    let percentage = percentage.0;
    if !percentage.is_calc() {
        return None;
    }
    let stylist = context.shared.stylist;
    let parent = element
        .traversal_parent()
        .and_then(|parent| parent.borrow_data()?.styles.get_primary().cloned());
    let parent = parent.as_deref();
    let mut conditions = Default::default();
    let computation = computed::Context::new_for_animation(
        StyleBuilder::for_derived_style(stylist.device(), Some(stylist), style, parent),
        stylist.quirks_mode(),
        &mut conditions,
        ContainerSizeQuery::for_element(element, parent, false),
        &element,
        &mut context.thread_local.tree_counting_caches,
    );
    Some(percentage.to_computed_value(&computation).to_css_string())
}
