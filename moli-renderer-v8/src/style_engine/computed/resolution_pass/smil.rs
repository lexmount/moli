use std::collections::HashMap;

use moli_selector::StyloElement;
use moli_svg::SvgAnimationSample;
use style::{
    bezier::Bezier,
    color::{AbsoluteColor, ColorFlags, ColorSpace},
    context::{CascadeInputs, StyleContext},
    dom::{AttributeTracker, TElement},
    matching::MatchMethods,
    properties::{
        ComputedValues, Importance, LonghandId, PropertyDeclarationBlock, PropertyDeclarationId,
        PropertyId, SourcePropertyDeclaration, StyleBuilder, animated_properties::AnimationValue,
        cascade::FirstLineReparenting, parse_one_declaration_into,
    },
    rule_tree::{CascadeLevel, CascadeOrigin},
    servo_arc::Arc as ServoArc,
    shared_lock::SharedRwLock,
    stylesheets::{
        CssRuleType, Origin, UrlExtraData, container_rule::ContainerSizeQuery,
        layer_rule::LayerOrder,
    },
    values::{
        animated::{Animate, Procedure, ToAnimatedZero, color::Color},
        computed,
        distance::ComputeSquaredDistance,
        generics::svg::SVGPaintKind,
    },
};
use style_traits::ParsingMode;

use super::{DomHandle, StyleResolutionPass, StyloComputedStyleSnapshot};
use crate::native_bridge::svg_smil::{
    SvgStyleAnimation, animation_key_times, animation_value_segment, parse_key_splines,
};

impl StyleResolutionPass<'_, '_> {
    /// Reuse the matched rules and apply SMIL at its own cascade origin. Keep
    /// the sampled values out of the retained style table so a seek, a DOM
    /// mutation, or a later observation still starts from the authored style.
    pub(crate) fn apply_svg_style_animations(
        &mut self,
        snapshot: &mut StyloComputedStyleSnapshot,
        path: &[(DomHandle, Vec<SvgStyleAnimation>)],
        url: &UrlExtraData,
    ) {
        let mut animated_parent = None;
        for (handle, animations) in path.iter().rev() {
            if animations.is_empty() && animated_parent.is_none() {
                continue;
            }
            let Some(element) = self.context.adapter.element(self.host, *handle) else {
                return;
            };
            let Some(base) = primary_style(element) else {
                return;
            };
            let parent_element = element.inheritance_parent();
            let parent = parent_element.and_then(primary_style);
            let inherited = animated_parent.as_deref().or(parent.as_deref());
            let layout_parent = parent_element
                .filter(|_| inherited.is_some_and(ComputedValues::is_display_contents))
                .and_then(|parent| primary_style(parent.layout_parent()));
            let layout_parent = layout_parent.as_deref().or(inherited);
            let dom = self.host;
            let lock = self.context.adapter.shared_lock();
            let style = self.context.with_stylo(|context| {
                let inputs = CascadeInputs::new_from_style(&base);
                let base = if animated_parent.is_some() {
                    cascade(context, element, &inputs, inherited, layout_parent)
                } else {
                    base
                };
                let foreground_animations = animations
                    .iter()
                    .filter(|animation| animation.property == LonghandId::Color);
                let mut paint_animations = animations
                    .iter()
                    .filter(|animation| animation.property != LonghandId::Color)
                    .peekable();
                let mut declarations = sample_declarations(
                    context,
                    element,
                    &base,
                    inherited,
                    dom,
                    foreground_animations,
                    url,
                );
                // A paint endpoint using currentColor sees the target's effective
                // color, including its own SMIL color effect and CSS importance.
                let paint_base = if declarations.is_empty() || paint_animations.peek().is_none() {
                    base.clone()
                } else {
                    let color_inputs = with_smil_rule(context, &inputs, declarations.clone(), lock);
                    cascade(context, element, &color_inputs, inherited, layout_parent)
                };
                let paint = sample_declarations(
                    context,
                    element,
                    &paint_base,
                    inherited,
                    dom,
                    paint_animations,
                    url,
                );
                for declaration in paint.declarations() {
                    declarations.push(declaration.clone(), Importance::Normal);
                }
                if declarations.is_empty() {
                    return animated_parent.as_ref().map(|_| base);
                }
                let inputs = with_smil_rule(context, &inputs, declarations, lock);
                Some(cascade(context, element, &inputs, inherited, layout_parent))
            });
            animated_parent = style;
        }
        if let Some(style) = animated_parent {
            snapshot.primary = style;
        }
    }
}

fn with_smil_rule(
    context: &StyleContext<'_, StyloElement<'_>>,
    inputs: &CascadeInputs,
    declarations: PropertyDeclarationBlock,
    lock: &SharedRwLock,
) -> CascadeInputs {
    let declarations = ServoArc::new(lock.wrap(declarations));
    let rule_tree = context.shared.stylist.rule_tree();
    let mut inputs = inputs.clone();
    if let Some(rules) = rule_tree.update_rule_at_level(
        CascadeLevel::new(CascadeOrigin::SMILOverride),
        LayerOrder::root(),
        Some(declarations.borrow_arc()),
        inputs.rules.as_ref().unwrap_or_else(|| rule_tree.root()),
        &context.shared.guards,
        &mut false,
    ) {
        inputs.rules = Some(rules);
    }
    inputs
}

fn primary_style(element: StyloElement<'_>) -> Option<ServoArc<ComputedValues>> {
    element.borrow_data()?.styles.get_primary().cloned()
}

fn cascade(
    context: &mut StyleContext<'_, StyloElement<'_>>,
    element: StyloElement<'_>,
    inputs: &CascadeInputs,
    parent: Option<&ComputedValues>,
    layout_parent: Option<&ComputedValues>,
) -> ServoArc<ComputedValues> {
    context.shared.stylist.cascade_style_and_visited(
        Some(element),
        None,
        inputs,
        &context.shared.guards,
        parent,
        layout_parent,
        FirstLineReparenting::No,
        &Default::default(),
        None,
        &mut Default::default(),
        &mut context.thread_local.tree_counting_caches,
    )
}

fn sample_declarations<'dom, 'sample>(
    context: &mut StyleContext<'_, StyloElement<'dom>>,
    element: StyloElement<'dom>,
    base: &ComputedValues,
    parent: Option<&ComputedValues>,
    dom: &super::DomHost,
    animations: impl IntoIterator<Item = &'sample SvgStyleAnimation>,
    url: &UrlExtraData,
) -> PropertyDeclarationBlock {
    let mut animations = animations.into_iter().peekable();
    if animations.peek().is_none() {
        return PropertyDeclarationBlock::new();
    }
    let mut sampled = HashMap::new();
    let stylist = context.shared.stylist;
    let mut conditions = Default::default();
    let mut computation = computed::Context::new_for_animation(
        StyleBuilder::for_derived_style(stylist.device(), Some(stylist), base, parent),
        stylist.quirks_mode(),
        &mut conditions,
        ContainerSizeQuery::for_element(element, parent, false),
        &element,
        &mut context.thread_local.tree_counting_caches,
    );
    let initial = stylist.device().default_computed_values();
    let foreground = base.clone_color();
    for animation in animations {
        let Some(element_data) = dom.element(animation.element) else {
            continue;
        };
        let property = animation.property;
        let id = PropertyDeclarationId::Longhand(property);
        let attributes = |name: &str| element_data.attribute_ns("", name);
        let mut parse = |value: &str| {
            let mut declarations = SourcePropertyDeclaration::default();
            parse_one_declaration_into(
                &mut declarations,
                PropertyId::NonCustom(property.into()),
                value,
                Origin::Author,
                url,
                None,
                ParsingMode::DEFAULT,
                stylist.quirks_mode(),
                CssRuleType::Style,
            )
            .ok()?;
            let declaration = declarations.drain().declarations.next()?;
            let mut value = AnimationValue::from_declaration(
                &declaration,
                &mut computation,
                base,
                initial,
                &mut AttributeTracker::new(&element),
            )?;
            resolve_current_color(&mut value, &foreground);
            Some(value)
        };
        let value = if element_data.local_name() == "set" {
            attributes("to").and_then(&mut parse)
        } else {
            let mut underlying = sampled
                .get(&property)
                .cloned()
                .or_else(|| AnimationValue::from_computed_values(id, base));
            if let Some(underlying) = underlying.as_mut() {
                resolve_current_color(underlying, &foreground);
            }
            sample_animation(
                attributes,
                animation.sample,
                underlying.as_ref(),
                &mut parse,
            )
        };
        if let Some(value) = value {
            sampled.insert(property, value);
        }
    }
    let mut declarations = PropertyDeclarationBlock::new();
    for value in sampled.values() {
        declarations.push(value.uncompute(), Importance::Normal);
    }
    declarations
}

fn sample_animation<'a>(
    attribute: impl Fn(&str) -> Option<&'a str>,
    sample: SvgAnimationSample,
    underlying: Option<&AnimationValue>,
    parse: &mut impl FnMut(&str) -> Option<AnimationValue>,
) -> Option<AnimationValue> {
    let mut additive = attribute("additive") == Some("sum");
    let mut accumulate = attribute("accumulate") == Some("sum");
    let values = if let Some(values) = attribute("values") {
        let values = values.trim();
        values
            .strip_suffix(';')
            .unwrap_or(values)
            .split(';')
            .map(parse)
            .collect::<Option<Vec<_>>>()?
    } else if let Some(to) = attribute("to") {
        let from = if let Some(from) = attribute("from") {
            parse(from)?
        } else {
            additive = false;
            accumulate = false;
            underlying?.clone()
        };
        vec![from, parse(to)?]
    } else {
        let by = parse(attribute("by")?)?;
        let from = if let Some(from) = attribute("from") {
            parse(from)?
        } else {
            additive = true;
            by.to_animated_zero().ok()?
        };
        let to = compose(&from, &by, Procedure::Add)?;
        vec![from, to]
    };

    let end = values.last()?;
    let mut value = if values.len() == 1 {
        end.clone()
    } else {
        let mode = attribute("calcMode").unwrap_or("linear");
        let discrete = mode == "discrete";
        let times = match mode {
            "linear" | "discrete" | "spline" => {
                animation_key_times(attribute("keyTimes"), values.len(), discrete)?
            }
            "paced" => paced_key_times(&values)?,
            _ => return None,
        };
        let splines = if mode == "spline" {
            parse_key_splines(attribute("keySplines")?, values.len() - 1)?
        } else {
            Vec::new()
        };
        let (index, mut progress) = animation_value_segment(&times, sample.progress);
        if let Some(&[x1, y1, x2, y2]) = splines.get(index) {
            progress = Bezier::calculate_bezier_output(progress, 1e-7, x1, y1, x2, y2);
        }
        if let Some(to) = values.get(index + 1).filter(|_| !discrete) {
            compose(&values[index], to, Procedure::Interpolate { progress })?
        } else {
            values[index].clone()
        }
    };
    if accumulate && sample.iteration > 0.0 {
        value = compose(
            end,
            &value,
            Procedure::Accumulate {
                count: sample.iteration as u64,
            },
        )?;
    }
    if additive {
        value = compose(underlying?, &value, Procedure::Add)?;
    }
    Some(value)
}

fn paced_key_times(values: &[AnimationValue]) -> Option<Vec<f64>> {
    let mut distance = 0.0;
    let mut times = vec![0.0];
    for pair in values.windows(2) {
        distance += pair[0].compute_squared_distance(&pair[1]).ok()?.sqrt();
        times.push(distance);
    }
    if !distance.is_finite() {
        return None;
    }
    if distance == 0.0 {
        return animation_key_times(None, values.len(), false);
    }
    for time in &mut times {
        *time /= distance;
    }
    Some(times)
}

fn solid_color(value: &mut AnimationValue) -> Option<&mut Color> {
    match value {
        AnimationValue::Fill(paint) | AnimationValue::Stroke(paint) => match &mut paint.kind {
            SVGPaintKind::Color(color) => Some(color),
            _ => None,
        },
        AnimationValue::StopColor(color)
        | AnimationValue::FloodColor(color)
        | AnimationValue::LightingColor(color) => Some(color),
        _ => None,
    }
}

fn resolve_current_color(value: &mut AnimationValue, foreground: &AbsoluteColor) {
    if let Some(color) = solid_color(value) {
        *color = Color::Absolute(color.resolve_to_absolute(foreground));
    }
}

fn absolute_color(value: &mut AnimationValue) -> Option<&mut AbsoluteColor> {
    if let AnimationValue::Color(color) = value {
        return Some(color);
    }
    match solid_color(value)? {
        Color::Absolute(color) => Some(color),
        _ => None,
    }
}

fn compose(
    left: &AnimationValue,
    right: &AnimationValue,
    procedure: Procedure,
) -> Option<AnimationValue> {
    let mut result = left.clone();
    let mut right_color = right.clone();
    if let (Some(left), Some(right)) = (
        absolute_color(&mut result),
        absolute_color(&mut right_color),
    ) {
        // SMIL interpolates and adds the channels independently, including
        // when one color is transparent.
        let (a, b) = procedure.weights();
        let sum = |x: f32, y: f32| (f64::from(x) * a + f64::from(y) * b).clamp(0.0, 1.0) as f32;
        let x = left.to_color_space(ColorSpace::Srgb);
        let y = right.to_color_space(ColorSpace::Srgb);
        *left = AbsoluteColor::new(
            ColorSpace::Srgb,
            sum(x.components.0, y.components.0),
            sum(x.components.1, y.components.1),
            sum(x.components.2, y.components.2),
            sum(x.alpha, y.alpha),
        );
        left.flags.insert(ColorFlags::IS_LEGACY_SRGB);
        return Some(result);
    }
    left.animate(right, procedure).ok()
}
