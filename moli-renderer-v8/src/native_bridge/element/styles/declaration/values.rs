use crate::css_custom_function::custom_css_projection_at_rules;
use crate::{
    dom::native::Node,
    {
        css_style::{
            CssStyleEntry as StyleEntry, box_shorthand_value_components,
            canonical_style_property_name, system_color_rgb,
            top_level_comma_separated_component_values,
        },
        document_runtime::DomHandle,
        native_bridge::element::geometry::{
            ClientRect, observable_bounding_client_rects, observable_used_grid_tracks,
            read_bounding_client_rect,
        },
        style_engine::{
            AnimationStyleContext, ComputedRenderedStyleFacts, FullStyleWorldSnapshot,
            StyleViewport, StylesheetResourceSnapshot, StyloComputedStyleSnapshot,
            StyloStylesheetSource, computed_property_is_queryable,
        },
    },
};
use cssparser::{Parser, Token, serialize_identifier, serialize_string};
use moli_selector::html_directionality;
use std::collections::{HashMap, HashSet};
use style::{properties::ComputedValues, servo_arc::Arc as ServoArc, stylesheets::CssRuleType};

use super::super::super::super::PageScriptHost;
use super::super::ComputedStyleExportValues;
use super::observation::{ComputedStyleRead, StyleComputationContext, StyleObservation};
use super::sizing::{used_horizontal_margins_from_layout_snapshot, used_size_from_layout_snapshot};
use super::{
    StyleMode, all_shorthand_applies_to, css_wide_keyword, font_variant_longhands,
    normalize_css_integer_token, style_entries, transition_shorthand_longhands,
};

fn accessible_pseudo_text(style: Option<&ComputedValues>) -> String {
    use style::{
        computed_values::visibility::T as Visibility,
        values::computed::{Content, ContentItem},
    };
    let Some(style) = style else {
        return String::new();
    };
    if style.clone_display().is_none()
        || style.clone_visibility() != Visibility::Visible
        || crate::style_engine::hides_contents(style)
    {
        return String::new();
    }
    let Content::Items(content) = &style.get_counters().content else {
        return String::new();
    };
    // A slash introduces an alternative for the entire content list, even
    // when it is the empty string. Stylo has already resolved attr() here.
    let (rendered, alternative) = content.items.split_at(content.alt_start);
    let items = if alternative.is_empty() {
        rendered
    } else {
        alternative
    };
    let mut text = String::new();
    for item in items {
        if let ContentItem::String(value) = item {
            text.push_str(value);
        }
    }
    text
}

#[derive(Clone, Copy)]
struct StyleResolutionContext<'a> {
    computation: StyleComputationContext,
    inputs: Option<&'a FullStyleWorldSnapshot>,
    observation: Option<&'a ComputedStyleRead<'a>>,
    retained_style: Option<(DomHandle, &'a StyloComputedStyleSnapshot)>,
}

impl<'a> StyleResolutionContext<'a> {
    const fn independent(computation: StyleComputationContext) -> Self {
        Self {
            computation,
            inputs: None,
            observation: None,
            retained_style: None,
        }
    }

    const fn observed(
        computation: StyleComputationContext,
        inputs: Option<&'a FullStyleWorldSnapshot>,
        observation: &'a ComputedStyleRead<'a>,
        handle: DomHandle,
        style: Option<&'a StyloComputedStyleSnapshot>,
    ) -> Self {
        Self {
            computation,
            inputs,
            observation: Some(observation),
            retained_style: match style {
                Some(style) => Some((handle, style)),
                None => None,
            },
        }
    }

    fn computed_property(
        self,
        runtime: &PageScriptHost,
        handle: DomHandle,
        property: &str,
    ) -> String {
        if let Some(observation) = self.observation {
            let style = observation.value_style_for(handle);
            if style.is_some() || self.inputs.is_some() {
                return computed_style_property_value_after_style_update(
                    runtime,
                    handle,
                    property,
                    StyleResolutionContext::observed(
                        self.computation,
                        self.inputs,
                        observation,
                        handle,
                        style.as_ref(),
                    ),
                );
            }
        }
        style_property_value_with_context(
            runtime,
            handle,
            StyleMode::Computed,
            property,
            self.computation,
        )
    }

    fn raw_property(self, runtime: &PageScriptHost, handle: DomHandle, property: &str) -> String {
        if let Some((retained_handle, style)) = self.retained_style
            && retained_handle == handle
        {
            return style.property_value(property).unwrap_or_default();
        }
        if let Some(inputs) = self.inputs {
            return raw_stylo_computed_style_value_with_inputs(
                runtime,
                handle,
                property,
                inputs,
                self.computation,
            );
        }
        if let Some(observation) = self.observation {
            return observation
                .canonical_style_for(handle)
                .and_then(|style| style.property_value(property))
                .unwrap_or_default();
        }
        raw_stylo_computed_style_value(runtime, handle, property)
    }
}

/// A document snapshot requests the same properties in order for every
/// element. Keep unsupported names in place so column indices stay stable.
#[cfg(any(feature = "devtools", test))]
pub(in crate::native_bridge::element::styles) struct SnapshotProperties(Vec<Option<String>>);

#[cfg(any(feature = "devtools", test))]
impl SnapshotProperties {
    pub(in crate::native_bridge::element::styles) fn new(properties: &[String]) -> Self {
        Self(
            properties
                .iter()
                .map(|name| canonical_computed_cssom_query_property_name(name))
                .collect(),
        )
    }

    pub(in crate::native_bridge::element::styles) fn values_for(
        &self,
        read: &ComputedStyleRead<'_>,
    ) -> Vec<String> {
        if self.0.iter().all(Option::is_none) {
            return vec![String::new(); self.0.len()];
        }
        read.with_style_sample(None, |read, style| {
            self.0
                .iter()
                .map(|name| match name {
                    Some(name) => read.serialize_property(name, style),
                    None => String::new(),
                })
                .collect()
        })
    }
}

impl<'a> ComputedStyleRead<'a> {
    pub(in crate::native_bridge) fn handle_for_animation(&self) -> DomHandle {
        self.handle
    }
    pub(crate) fn new(runtime: &'a PageScriptHost, handle: DomHandle) -> Self {
        StyleObservation::new_for_element(runtime, handle, None).read(handle)
    }

    pub(in crate::native_bridge::element::styles) fn new_with_context(
        runtime: &'a PageScriptHost,
        handle: DomHandle,
        context: StyleComputationContext,
    ) -> Self {
        StyleObservation::new_for_element(runtime, handle, Some(context)).read(handle)
    }

    pub(in crate::native_bridge::element) fn property(&self, property: &str) -> String {
        let Some(property) = canonical_computed_cssom_query_property_name(property) else {
            return String::new();
        };
        self.property_in_prepared_scope(&property)
    }

    fn resolution_context(&self) -> StyleResolutionContext<'_> {
        StyleResolutionContext::observed(
            self.context,
            None,
            self,
            self.handle,
            self.stylo_style.as_ref(),
        )
    }

    pub(crate) fn rendered_style_facts(&self) -> Option<ComputedRenderedStyleFacts> {
        Some(
            StyloComputedStyleSnapshot::from_primary(self.computed_values()?)
                .rendered_style_facts(),
        )
    }

    /// Retain the before-change computed style without serializing every
    /// potentially transitioned longhand for every element.
    pub(in crate::native_bridge) fn style_snapshot(&self) -> Option<&StyloComputedStyleSnapshot> {
        self.stylo_style.as_ref()
    }

    pub(in crate::native_bridge) fn project_animation_samples(
        &self,
        samples: &[crate::animation_model::EffectSample],
    ) -> Option<StyloComputedStyleSnapshot> {
        let base = self.style_snapshot()?.computed_values();
        let parent = self
            .runtime
            .animation_parent_style(self.handle)
            .map(|(handle, base)| {
                self.animation_samples()
                    .animation_style(self, handle, &base)
            });
        Some(self.project_animation_samples_from(
            &base,
            samples,
            self.animation_samples().context(parent.as_ref()),
        ))
    }

    pub(in crate::native_bridge) fn project_animation_samples_from(
        &self,
        base: &ServoArc<ComputedValues>,
        samples: &[crate::animation_model::EffectSample],
        style_context: AnimationStyleContext<'_>,
    ) -> StyloComputedStyleSnapshot {
        StyloComputedStyleSnapshot::from_primary(
            self.runtime.project_animation_values(
                self.context
                    .resolved_read_document(self.runtime, self.handle),
                self.handle,
                base,
                samples,
                style_context,
            ),
        )
    }

    pub(in crate::native_bridge::element::styles) fn export_values(
        &self,
    ) -> ComputedStyleExportValues {
        use style::{
            computed_values::{flex_direction::T as FlexDirection, visibility::T as Visibility},
            values::{computed::Float, generics::box_::BaselineShift},
        };

        // Preserve the distinction between canonical metadata (before
        // blockification and animation) and the CSSOM sample for this read.
        let base = self.style_snapshot();
        let mut export = ComputedStyleExportValues {
            original_display: base.map(StyloComputedStyleSnapshot::original_display),
            own_visibility: base.is_some_and(StyloComputedStyleSnapshot::has_own_visibility_value),
            hides_contents: base.is_some_and(StyloComputedStyleSnapshot::hides_contents),
            ..Default::default()
        };
        self.with_style_sample(None, |read, sampled| {
            if !computed_style_applies_with_observation(read.runtime, read.handle, Some(read)) {
                return export;
            }
            let Some(sampled) = sampled else {
                export.display = Some(specified_values::default_display(read.runtime, read.handle));
                export.visibility = Some(Visibility::Visible);
                return export;
            };
            let values = sampled.computed_values();
            export.display = Some(values.clone_display());
            export.visibility = Some(values.clone_visibility());
            if let BaselineShift::Keyword(keyword) = values.clone_baseline_shift() {
                export.baseline_shift = Some(keyword);
            }
            export.positioned = values.clone_position().is_absolutely_positioned();
            export.floated = values.clone_float() != Float::None;
            export.flex_column = matches!(
                values.clone_flex_direction(),
                FlexDirection::Column | FlexDirection::ColumnReverse
            );
            export
        })
    }

    pub(crate) fn computed_values(&self) -> Option<ServoArc<ComputedValues>> {
        self.sampled_values.clone().or_else(|| {
            self.stylo_style
                .as_ref()
                .map(StyloComputedStyleSnapshot::computed_values)
        })
    }

    pub(crate) fn accessibility_style(
        &self,
    ) -> Option<moli_dom::accessibility::AccessibilityStyle> {
        Some(
            StyloComputedStyleSnapshot::from_primary(self.computed_values()?).accessibility_style(),
        )
    }

    pub(crate) fn accessibility_style_with_generated_text(
        self,
    ) -> Option<(
        moli_dom::accessibility::AccessibilityStyle,
        moli_dom::accessibility::AccessibilityGeneratedText,
    )> {
        let (primary, before, after) = self.into_element_computed_values()?;
        let style = StyloComputedStyleSnapshot::from_primary(primary).accessibility_style();
        let text = moli_dom::accessibility::AccessibilityGeneratedText {
            before: accessible_pseudo_text(before.as_deref()),
            after: accessible_pseudo_text(after.as_deref()),
        };
        Some((style, text))
    }

    /// Transfers the observation's owned Stylo handles into the consumer.
    /// The only reference-count increments happened when the canonical
    /// `ElementStyles` crossed the renderer borrow boundary.
    pub(crate) fn into_element_computed_values(
        mut self,
    ) -> Option<crate::style_engine::ElementComputedValues> {
        let sampled = self.computed_values()?;
        let (_, before, after) = self.stylo_style.take()?.into_element_computed_values();
        let before = before.map(|style| self.sample_pseudo(style, &sampled));
        let after = after.map(|style| self.sample_pseudo(style, &sampled));
        Some((sampled, before, after))
    }

    /// Returns the typed resource manifest published with this read's exact
    /// retained stylesheet world. No CSS text is serialized or reparsed.
    pub(crate) fn stylesheet_resource_snapshot(&self) -> Option<StylesheetResourceSnapshot> {
        let document = self.observation_inputs.source_document()?;
        self.runtime
            .stylesheet_resource_snapshot_for_document(document)
    }

    pub(in crate::native_bridge) fn animation_marker_style(
        &self,
    ) -> Option<ServoArc<ComputedValues>> {
        use crate::style_engine::{MarkerStyleDecision, marker_style_decision};
        let primary = self.style_snapshot()?.computed_values();
        if !primary.clone_display().is_list_item() {
            return None;
        }
        let marker = self.canonical_pseudo_values("marker")?;
        (marker_style_decision(&primary, &marker) != MarkerStyleDecision::Suppressed)
            .then_some(marker)
    }

    fn canonical_pseudo_values(&self, pseudo_element: &str) -> Option<ServoArc<ComputedValues>> {
        self.stylo_style.as_ref()?;
        let read_document = self
            .context
            .resolved_read_document(self.runtime, self.handle);
        self.runtime
            .computed_pseudo_style_snapshot_from_current_observation(
                self.handle,
                pseudo_element,
                read_document,
            )
            .map(|snapshot| snapshot.computed_values())
    }

    pub(crate) fn pseudo_computed_values(
        &self,
        pseudo_element: &str,
    ) -> Option<ServoArc<ComputedValues>> {
        let values = self.canonical_pseudo_values(pseudo_element)?;
        Some(match self.computed_values() {
            Some(primary) => self.sample_pseudo(values, &primary),
            None => values,
        })
    }

    fn sample_pseudo(
        &self,
        pseudo: ServoArc<ComputedValues>,
        primary: &ServoArc<ComputedValues>,
    ) -> ServoArc<ComputedValues> {
        if self.sampled_values.is_none() {
            return pseudo;
        }
        let samples = if let Some(target) = pseudo.pseudo() {
            crate::native_bridge::animation::sampling::sample_animation_values(
                self.runtime,
                self.handle,
                Some(target),
                self.sampled_at,
                |owner| {
                    let _read = ComputedStyleRead::new(self.runtime, owner);
                },
            )
        } else {
            Vec::new()
        };
        self.runtime.project_animation_values(
            self.context
                .resolved_read_document(self.runtime, self.handle),
            self.handle,
            &pseudo,
            &samples,
            self.animation_samples().context(Some(primary)),
        )
    }

    fn property_in_prepared_scope(&self, property: &str) -> String {
        self.with_style_sample(None, |read, style| read.serialize_property(property, style))
    }

    /// Pair the animation sample with the read that produced it, including
    /// any container measurements, before choosing a value representation.
    fn with_style_sample<T>(
        &self,
        pseudo_element: Option<&str>,
        project: impl FnOnce(&Self, Option<&StyloComputedStyleSnapshot>) -> T,
    ) -> T {
        let sample = |read: &Self| match pseudo_element {
            Some(pseudo) => read
                .pseudo_computed_values(pseudo)
                .map(StyloComputedStyleSnapshot::from_primary),
            None => read.value_style_for(read.handle),
        };
        let style = sample(self);
        // A pseudo can resolve container units from a custom property or
        // inherit an already computed length from the primary animation.
        if style.as_ref().is_some_and(|style| {
            self.sample_uses_container_units(style)
                || (pseudo_element.is_some()
                    && self
                        .value_style_for(self.handle)
                        .as_ref()
                        .is_some_and(|primary| self.sample_uses_container_units(primary)))
        }) && let Some(read) = self.read_after_measuring_containers()
        {
            return project(&read, sample(&read).as_ref());
        }
        project(self, style.as_ref())
    }

    fn serialize_property(
        &self,
        property: &str,
        style: Option<&StyloComputedStyleSnapshot>,
    ) -> String {
        let stylesheet_query_snapshot =
            computed_property_requires_stylesheet_sources(property, self.stylo_style.as_ref())
                .then(|| self.observation_inputs.stylesheet_query_snapshot());
        computed_style_property_value_after_style_update(
            self.runtime,
            self.handle,
            property,
            StyleResolutionContext::observed(
                self.context,
                stylesheet_query_snapshot.as_deref(),
                self,
                self.handle,
                style,
            ),
        )
    }

    pub(in crate::native_bridge) fn sample_uses_container_units(
        &self,
        style: &StyloComputedStyleSnapshot,
    ) -> bool {
        use style::computed_value_flags::ComputedValueFlags;
        let values = style.computed_values();
        values.flags.contains(
            ComputedValueFlags::USES_CONTAINER_UNITS
                | ComputedValueFlags::SELF_OR_ANCESTOR_HAS_SIZE_CONTAINER_TYPE,
        ) && !self
            .stylo_style
            .as_ref()
            .is_some_and(|base| ServoArc::ptr_eq(&values, &base.computed_values()))
    }

    pub(in crate::native_bridge) fn read_after_measuring_containers(&self) -> Option<Self> {
        if !self.runtime.layout_policy().uses_real_layout()
            || !self.runtime.dom_host().is_connected(self.handle)
        {
            return None;
        }
        let document = self.runtime.layout_document_for_source(self.handle)?;
        if !self.runtime.layout_policy().is_realtime()
            && self
                .runtime
                .with_latest_layout_tree_for_document(document, |_| ())
                .is_some()
        {
            return None;
        }
        // A style read can sample before layout has measured the current
        // container. Resolve that dependency at the author-facing boundary.
        let _sample = self
            .runtime
            .common
            .animation_clock
            .enter_script_time(self.sampled_at);
        self.runtime.ensure_observable_layout().ok()?;
        Some(Self::new_with_context(
            self.runtime,
            self.handle,
            self.context,
        ))
    }

    pub(in crate::native_bridge::element) fn raw_pseudo_property(
        &self,
        pseudo_element: &str,
        property: &str,
    ) -> String {
        let Some(property) = canonical_computed_cssom_query_property_name(property) else {
            return String::new();
        };
        self.with_style_sample(Some(pseudo_element), |_, style| {
            style
                .and_then(|style| style.resolved_property_value(&property))
                .unwrap_or_default()
        })
    }

    fn raw_primary_property(&self, property: &str) -> Option<String> {
        let property = canonical_computed_cssom_query_property_name(property)?;
        self.stylo_style
            .as_ref()
            .and_then(|style| style.property_value(&property))
    }

    pub(in crate::native_bridge::element::styles) fn custom_property_names(&self) -> Vec<String> {
        self.with_style_sample(None, |_, style| {
            style.map_or_else(Vec::new, StyloComputedStyleSnapshot::custom_property_names)
        })
    }

    #[cfg(feature = "devtools")]
    pub(in crate::native_bridge::element::styles) fn properties(&self) -> Vec<(String, String)> {
        self.with_style_sample(None, |read, style| {
            let custom_names =
                style.map_or_else(Vec::new, StyloComputedStyleSnapshot::custom_property_names);
            super::super::computed_names::computed_property_names_with_custom(custom_names)
                .into_iter()
                .map(|name| {
                    let value = read.serialize_property(&name, style);
                    (name, value)
                })
                .collect()
        })
    }
}

mod specified_values;
mod typed_om;
use self::specified_values::*;
mod computed_properties;
use self::computed_properties::*;
mod custom_functions;
use self::custom_functions::*;
mod computed_values;
use self::computed_values::*;
mod cssom_accessors;
pub(in crate::native_bridge::element::styles) use self::computed_properties::style_property_value_with_context;
pub(in crate::native_bridge::element::styles) use self::computed_values::style_property_value_for_pseudo_with_context;
use self::cssom_accessors::*;
pub(in crate::native_bridge::element::styles) use self::cssom_accessors::{
    computed_style_applies, style_css_text_for_computed, style_property_count_with_context,
    style_property_index_exists_with_context, style_property_name_at_with_context,
    style_property_names_with_context, style_property_priority,
};
pub(super) use self::specified_values::computed_style_default_value;
pub(crate) use self::specified_values::{
    css_animation_effect_keyframes, raw_inline_style_property_value, style_property_value,
};
