use std::collections::HashMap;

use moli_svg::SvgAnimationSample;
use style::{properties::LonghandId, stylesheets::UrlExtraData};

use super::PageScriptHost;
use crate::{document_runtime::DomHandle, style_engine::StyloComputedStyleSnapshot};

pub(crate) struct SvgStyleAnimation {
    pub(crate) element: DomHandle,
    pub(crate) property: LonghandId,
    pub(crate) sample: SvgAnimationSample,
}

pub(super) fn animated_style_property(name: &str) -> Option<LonghandId> {
    Some(match name {
        "fill" => LonghandId::Fill,
        "stroke" => LonghandId::Stroke,
        "color" => LonghandId::Color,
        "stop-color" => LonghandId::StopColor,
        "flood-color" => LonghandId::FloodColor,
        "lighting-color" => LonghandId::LightingColor,
        "opacity" => LonghandId::Opacity,
        "display" => LonghandId::Display,
        "fill-opacity" => LonghandId::FillOpacity,
        "stroke-opacity" => LonghandId::StrokeOpacity,
        "stop-opacity" => LonghandId::StopOpacity,
        "flood-opacity" => LonghandId::FloodOpacity,
        _ => return None,
    })
}

impl PageScriptHost {
    pub(crate) fn observe_svg_style_animations(
        &self,
        handle: DomHandle,
        mut style: StyloComputedStyleSnapshot,
    ) -> StyloComputedStyleSnapshot {
        let dom = self.dom_host();
        let version = dom.dom_version();
        let could_have_animation = self.svg_smil.borrow().effects.values().any(|effects| {
            effects.has_style_animations
                || (effects.version != Some(version) && !effects.animations.is_empty())
        });
        if !could_have_animation {
            let Some(root) = self.svg_animation_fragment(handle) else {
                return style;
            };
            self.ensure_svg_fragment_effects(root);
            if !self.svg_smil.borrow().effects[&root].has_style_animations {
                return style;
            }
        }
        if !dom.is_connected_to_document(handle) {
            return style;
        }
        let Some(document) = dom.owner_document_handle(handle) else {
            return style;
        };

        let mut clocks = HashMap::new();
        let mut path = Vec::new();
        for target in std::iter::successors(Some(handle), |&node| dom.flat_tree_parent(node)) {
            let mut animations = Vec::new();
            if let Some(root) = self.svg_animation_fragment(target)
                && let Some(time) = *clocks
                    .entry(root)
                    .or_insert_with(|| self.svg_animation_sample_time(root))
                && let Some(mut samples) = self.svg_animation_samples_at(
                    root,
                    target,
                    time,
                    |local_name| matches!(local_name, "animate" | "set"),
                    animated_style_property,
                )
            {
                // The later interval wins. Preserve tree order when begins coincide.
                samples.sort_by(|(_, _, a), (_, _, b)| a.begin.total_cmp(&b.begin));
                animations.extend(samples.into_iter().map(|(element, property, sample)| {
                    SvgStyleAnimation {
                        element,
                        property,
                        sample,
                    }
                }));
            }
            path.push((target, animations));
        }
        let Some(first_animated) = path.iter().rposition(|(_, samples)| !samples.is_empty()) else {
            return style;
        };
        let url = UrlExtraData::from(self.document_base_url_for_handle(document));
        self.with_style_resolution_pass(document, None, |pass| {
            pass.apply_svg_style_animations(&mut style, &path[..=first_animated], &url);
        });
        style
    }
}
