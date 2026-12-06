use std::{collections::HashMap, time::Instant};

use indexmap::IndexSet;
use moli_svg::{
    SvgAnimationInstanceTimes, SvgAnimationRestart, SvgAnimationSample, SvgAnimationTiming,
    SvgAttributeGrammar, SvgPresentationClock, parse_clock_value,
};
use style::values::{
    animated::{Animate, Procedure},
    computed::DProperty,
    specified::svg_path::SVGPathData,
};

use super::PageScriptHost;
use crate::{document_runtime::DomHandle, dom::native::DomHost, native_bridge::document::SVG_NS};

mod conditional;
mod eventbase;
mod events;
mod lengths;
mod styles;
mod syncbase;
mod transforms;
mod value_sampling;

pub(crate) use eventbase::{SvgEventInstance, SvgEventbaseListener};
pub(crate) use lengths::parse_key_splines;
pub(crate) use styles::SvgStyleAnimation;
pub(crate) use value_sampling::SvgAnimatableValue;

fn is_animation_element(dom: &DomHost, handle: DomHandle) -> bool {
    dom.node(handle).is_some_and(|node| {
        node.namespace() == Some(SVG_NS)
            && matches!(
                node.local_name(),
                Some("animate" | "set" | "animateMotion" | "animateTransform")
            )
    })
}

pub(super) struct SvgSmilState {
    epoch: Instant,
    clocks: HashMap<DomHandle, SvgPresentationClock>,
    instances: HashMap<DomHandle, SvgAnimationInstanceTimes>,
    effects: HashMap<DomHandle, FragmentEffects>,
    events: events::SvgEventState,
}

struct FragmentEffects {
    version: Option<u64>,
    targets: HashMap<DomHandle, Vec<DomHandle>>,
    animations: IndexSet<DomHandle>,
    has_style_animations: bool,
    has_geometry_length_animations: bool,
    syncbase: Option<syncbase::SyncbaseSchedule>,
    event_bases: eventbase::EventbaseConditions,
}

impl Default for SvgSmilState {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            clocks: HashMap::new(),
            instances: HashMap::new(),
            effects: HashMap::new(),
            events: events::SvgEventState::default(),
        }
    }
}

impl SvgSmilState {
    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }
}

impl PageScriptHost {
    #[cfg(test)]
    pub(crate) fn advance_svg_clocks_for_test(&self, elapsed: std::time::Duration) {
        // Advance natural time without invoking the author-facing seek API or
        // changing the event source's last sampled position.
        self.svg_smil.borrow_mut().epoch -= elapsed;
    }

    /// All nested SVG elements in one SVG document fragment share its clock.
    /// An intervening non-SVG element (for example in foreignObject) starts a
    /// new fragment. Merely having an associated synthetic Window is not enough.
    pub(crate) fn svg_animation_fragment(&self, handle: DomHandle) -> Option<DomHandle> {
        let dom = self.dom_host();
        let mut current = handle;
        let mut root = None;
        loop {
            let node = dom.node(current)?;
            if node.namespace() != Some(SVG_NS) {
                break;
            }
            if node.local_name() == Some("svg") {
                root = Some(current);
            }
            let Some(parent) = node.parent_node() else {
                break;
            };
            current = parent;
        }
        root
    }

    pub(crate) fn record_svg_document_begin(&mut self, document: DomHandle) {
        if self.window_endpoint_for_document(document).is_none() {
            return;
        }
        self.refresh_svg_eventbase_listeners(document);
        let roots = self.svg_document_roots(document);
        let mut state = self.svg_smil.borrow_mut();
        let now = state.now();
        let mut started = Vec::new();
        for root in roots {
            let clock = state.clocks.entry(root).or_default();
            if !clock.has_started() {
                clock.start(now);
                started.push(root);
            }
        }
        drop(state);
        for root in started {
            self.initialize_svg_animation_event_positions(root);
        }
        self.queue_svg_animation_document_update(document);
    }

    fn with_svg_clock<R>(
        &self,
        root: DomHandle,
        update: impl FnOnce(&mut SvgPresentationClock, f64) -> R,
    ) -> R {
        let dom = self.dom_host();
        let active = dom.is_connected_to_document(root)
            && dom.owner_document_handle(root).is_some_and(|document| {
                self.window_endpoint_for_document(document).is_some()
                    && self.document_ready_state_for_handle(document) == "complete"
            });
        let mut state = self.svg_smil.borrow_mut();
        let now = state.now();
        let clock = state.clocks.entry(root).or_default();
        if active {
            clock.start(now);
        }
        update(clock, now)
    }

    pub(crate) fn svg_presentation_time(&self, handle: DomHandle) -> f64 {
        self.svg_animation_fragment(handle)
            .map(|root| self.with_svg_clock(root, |clock, now| clock.current_time(now)))
            .unwrap_or(0.0)
    }

    pub(crate) fn svg_animations_paused(&self, handle: DomHandle) -> bool {
        self.svg_animation_fragment(handle)
            .is_some_and(|root| self.with_svg_clock(root, |clock, _| clock.is_paused()))
    }

    pub(crate) fn pause_svg_animations(&mut self, handle: DomHandle, pause: bool) {
        if self.svg_animation_fragment(handle) == Some(handle) {
            self.prepare_svg_fragment_events(handle);
            self.with_svg_clock(handle, |clock, now| {
                if pause {
                    clock.pause(now);
                } else {
                    clock.unpause(now);
                }
            });
            if let Some(document) = self.dom_host().owner_document_handle(handle) {
                self.queue_svg_animation_document_update(document);
            }
        }
    }

    pub(crate) fn seek_svg_animations(&mut self, handle: DomHandle, seconds: f32) {
        if self.svg_animation_fragment(handle) == Some(handle) {
            self.prepare_svg_fragment_events(handle);
            let before = self.svg_presentation_time(handle);
            self.with_svg_clock(handle, |clock, now| clock.seek(now, f64::from(seconds)));
            let after = self.svg_presentation_time(handle);
            self.prepare_svg_seek_events(handle, before, after);
            if let Some(document) = self.dom_host().owner_document_handle(handle) {
                self.queue_svg_animation_document_update(document);
            }
        }
    }

    pub(crate) fn svg_animation_target(&self, animation: DomHandle) -> Option<DomHandle> {
        let dom = self.dom_host();
        if !dom.is_connected_to_document(animation) {
            return None;
        }
        let href = dom
            .get_attribute_ns(animation, None, "href")
            .or_else(|| {
                dom.get_attribute_ns(animation, Some("http://www.w3.org/1999/xlink"), "href")
            })
            .unwrap_or_default();
        let target = if href.is_empty() {
            dom.node(animation)?.parent_node()?
        } else {
            let fragment = if let Some(fragment) = href.strip_prefix('#') {
                fragment.to_owned()
            } else {
                let document = dom.owner_document_handle(animation)?;
                let mut url = self
                    .document_base_url_for_handle(document)
                    .join(&href)
                    .ok()?;
                let fragment = url.fragment()?.to_owned();
                url.set_fragment(None);
                let mut document_url = self.document_url_for_handle(document);
                document_url.set_fragment(None);
                if url != document_url {
                    return None;
                }
                fragment
            };
            if fragment.is_empty() {
                return None;
            }
            let id = percent_encoding::percent_decode_str(&fragment).decode_utf8_lossy();
            dom.element_handle_by_id_in_subtree(dom.root_node_handle(animation)?, &id)?
        };
        dom.node(target)
            .is_some_and(|node| node.namespace() == Some(SVG_NS))
            .then_some(target)
    }

    pub(crate) fn svg_animation_simple_duration(&self, animation: DomHandle) -> Option<f64> {
        self.dom_host()
            .get_attribute(animation, "dur")
            .and_then(|raw| parse_clock_value(&raw))
            .filter(|v| *v >= 0.0)
    }

    fn svg_animation_timing(&self, animation: DomHandle) -> SvgAnimationTiming {
        let attribute = |name| self.dom_host().get_attribute(animation, name);
        let times = |raw: Option<String>, default| {
            raw.map(|raw| raw.split(';').filter_map(parse_clock_value).collect())
                .unwrap_or(default)
        };
        let repeat_duration = attribute("repeatDur").and_then(|raw| {
            if raw.trim() == "indefinite" {
                Some(f64::INFINITY)
            } else {
                parse_clock_value(&raw).filter(|duration| *duration >= 0.0)
            }
        });
        SvgAnimationTiming {
            begins: times(attribute("begin"), vec![0.0]),
            ends: times(attribute("end"), vec![]),
            simple_duration: self
                .svg_animation_simple_duration(animation)
                .unwrap_or(f64::INFINITY),
            repeat_count: attribute("repeatCount")
                .and_then(|raw| {
                    let raw = raw.trim();
                    if raw == "indefinite" {
                        Some(f64::INFINITY)
                    } else {
                        raw.parse::<f64>()
                            .ok()
                            .filter(|v| v.is_finite() && *v > 0.0)
                    }
                })
                .unwrap_or(if repeat_duration.is_some() {
                    f64::INFINITY
                } else {
                    1.0
                }),
            repeat_duration: repeat_duration.unwrap_or(f64::INFINITY),
            freeze: attribute("fill").as_deref() == Some("freeze"),
            restart: match attribute("restart").as_deref() {
                Some("never") => SvgAnimationRestart::Never,
                Some("whenNotActive") => SvgAnimationRestart::WhenNotActive,
                _ => SvgAnimationRestart::Always,
            },
        }
    }

    pub(crate) fn svg_animation_start_time(&self, animation: DomHandle) -> Option<f64> {
        self.svg_animation_target(animation)?;
        let root = self.svg_animation_fragment(animation)?;
        if !self.svg_animation_is_scheduled(root, animation) {
            return None;
        }
        let time = self.svg_presentation_time(root);
        self.resolve_svg_syncbase(root, time);
        let timing = self.svg_animation_timing(animation);
        let instances = self.svg_smil.borrow().instance_times(root, animation);
        timing
            .current_interval(&instances, time)
            .map(|interval| interval.begin)
    }

    pub(crate) fn add_svg_animation_instance(
        &mut self,
        animation: DomHandle,
        begin: bool,
        offset: f32,
    ) {
        let Some(root) = self.svg_animation_fragment(animation) else {
            return;
        };
        self.add_svg_animation_instance_at(root, animation, begin, None, f64::from(offset));
    }

    fn add_svg_animation_instance_at(
        &mut self,
        root: DomHandle,
        animation: DomHandle,
        begin: bool,
        source_time: Option<f64>,
        offset: f64,
    ) {
        let current_time = self.svg_presentation_time(root);
        let time = source_time.unwrap_or(current_time) + offset;
        if !time.is_finite() || !self.svg_animation_is_scheduled(root, animation) {
            return;
        }
        self.prepare_svg_fragment_events_at(root, current_time);
        self.resolve_svg_syncbase(root, current_time);
        let timing = self.svg_animation_timing(animation);
        let before = timing.active_interval(
            &self.svg_smil.borrow().instance_times(root, animation),
            current_time,
        );
        let mut state = self.svg_smil.borrow_mut();
        let instances = state.instances.entry(animation).or_default();
        let list = if begin {
            &mut instances.begins
        } else {
            &mut instances.ends
        };
        if !list.contains(&time) {
            list.push(time);
            if let Some(schedule) = state
                .effects
                .get_mut(&root)
                .and_then(|fragment| fragment.syncbase.as_mut())
            {
                schedule.invalidate();
            }
        }
        drop(state);
        self.resolve_svg_syncbase(root, current_time);
        let after = timing.active_interval(
            &self.svg_smil.borrow().instance_times(root, animation),
            current_time,
        );
        self.prepare_svg_instance_events(root, animation, before, after, current_time);
        if let Some(document) = self.dom_host().owner_document_handle(animation) {
            self.queue_svg_animation_document_update(document);
        }
    }

    fn svg_animation_is_scheduled(&self, root: DomHandle, animation: DomHandle) -> bool {
        self.ensure_svg_fragment_effects(root);
        self.svg_smil.borrow().effects[&root]
            .animations
            .contains(&animation)
    }

    pub(super) fn refresh_svg_language_conditions(&mut self, document: DomHandle) {
        let dom = self.dom_host();
        let mut invalidated = false;
        for (&root, effects) in &mut self.svg_smil.borrow_mut().effects {
            if dom.owner_document_handle(root) == Some(document) {
                effects.version = None;
                invalidated = true;
            }
        }
        if invalidated {
            self.refresh_svg_eventbase_listeners(document);
            if self.document_ready_state_for_handle(document) == "complete" {
                self.queue_svg_animation_document_update(document);
            }
        }
    }

    fn ensure_svg_fragment_effects(&self, root: DomHandle) {
        let dom = self.dom_host();
        let version = dom.dom_version();
        let mut state = self.svg_smil.borrow_mut();
        if state
            .effects
            .get(&root)
            .is_some_and(|effects| effects.version == Some(version))
        {
            return;
        }
        let loader = dom
            .owner_document_handle(root)
            .and_then(|document| self.owner_dispatch_scope_for_node(document))
            .and_then(|scope| self.document_resource_loader_for_dispatch_scope(scope));
        let fallback_identity;
        let languages = if let Some(loader) = &loader {
            loader.request_client().browser_identity().languages()
        } else {
            fallback_identity = moli_browser_profile::BrowserIdentityProfile::default();
            fallback_identity.languages()
        };
        let mut targets: HashMap<DomHandle, Vec<DomHandle>> = HashMap::new();
        let mut animations = IndexSet::new();
        let mut has_style_animations = false;
        let mut has_geometry_length_animations = false;
        let mut nodes = vec![root];
        while let Some(handle) = nodes.pop() {
            let Some(node) = dom.node(handle) else {
                continue;
            };
            if node.namespace() != Some(SVG_NS) || !conditional::passes(dom, handle, languages) {
                continue;
            }
            if is_animation_element(dom, handle) {
                animations.insert(handle);
                if let Some(target) = self.svg_animation_target(handle) {
                    targets.entry(target).or_default().push(handle);
                    if let Some(attribute) = dom
                        .element(handle)
                        .and_then(|element| element.attribute_ns("", "attributeName"))
                    {
                        has_style_animations |=
                            styles::animated_style_property(attribute).is_some();
                        has_geometry_length_animations |=
                            matches!(node.local_name(), Some("animate" | "set"))
                                && dom.svg_element(target).is_some_and(|element| {
                                    element.as_geometry().is_some()
                                        && element
                                            .descriptor()
                                            .attribute_named("", attribute)
                                            .is_some_and(|spec| {
                                                spec.grammar == SvgAttributeGrammar::Length
                                            })
                                });
                    }
                }
            }
            if node.local_name() == Some("switch") {
                nodes.extend(conditional::selected_switch_child(dom, handle, languages));
            } else {
                nodes.extend(dom.child_handles_reversed(handle));
            }
        }
        let previous = state.effects.remove(&root);
        if let Some(previous) = &previous {
            for &animation in previous.animations.difference(&animations) {
                // A condition change resets the timing state of an animation
                // that is still in this fragment. The removal path separately
                // handles pending boundaries when an element leaves it.
                if self.svg_animation_fragment(animation) == Some(root)
                    && dom.is_connected_to_document(animation)
                {
                    state.instances.remove(&animation);
                    state.events.clear_animation_position(root, animation);
                }
            }
        }
        let syncbase = syncbase::SyncbaseSchedule::rebuild(
            self,
            root,
            &animations,
            previous.and_then(|fragment| fragment.syncbase),
        );
        let event_bases = eventbase::EventbaseConditions::for_fragment(self, root, &animations);
        state.effects.insert(
            root,
            FragmentEffects {
                version: Some(version),
                targets,
                animations,
                has_style_animations,
                has_geometry_length_animations,
                syncbase,
                event_bases,
            },
        );
    }

    pub(crate) fn has_svg_geometry_length_animations(&self, handle: DomHandle) -> bool {
        let Some(root) = self.svg_animation_fragment(handle) else {
            return false;
        };
        self.ensure_svg_fragment_effects(root);
        self.svg_smil.borrow().effects[&root].has_geometry_length_animations
    }

    /// Native path sampling is applied to an observation's typed style, shared
    /// by CSSOM, SVG geometry and box construction. Its base cascade and the
    /// authored d attribute remain unchanged.
    pub(crate) fn sampled_svg_path(
        &self,
        target: DomHandle,
        base: &DProperty,
    ) -> Option<SVGPathData> {
        let dom = self.dom_host();
        if !dom.node(target).is_some_and(|node| {
            node.namespace() == Some(SVG_NS) && node.local_name() == Some("path")
        }) {
            return None;
        }
        let mut result = None;
        for (animation, sample) in self.svg_animation_samples(target, "d")? {
            if let Some(path) = sample_path(self, animation, base, sample.progress) {
                result = Some(path);
            }
        }
        result
    }

    fn svg_animation_samples(
        &self,
        target: DomHandle,
        attribute: &str,
    ) -> Option<Vec<(DomHandle, SvgAnimationSample)>> {
        self.svg_animation_samples_for(target, attribute, |local_name| {
            matches!(local_name, "animate" | "set")
        })
    }

    fn svg_animation_samples_for(
        &self,
        target: DomHandle,
        attribute: &str,
        accepts_element: impl Fn(&str) -> bool,
    ) -> Option<Vec<(DomHandle, SvgAnimationSample)>> {
        let dom = self.dom_host();
        if !dom.is_connected_to_document(target) {
            return None;
        }
        let root = self.svg_animation_fragment(target)?;
        let time = self.svg_animation_sample_time(root)?;
        self.svg_animation_samples_at(root, target, time, accepts_element, |name| {
            (name == attribute).then_some(())
        })
        .map(|samples| {
            samples
                .into_iter()
                .map(|(animation, (), sample)| (animation, sample))
                .collect()
        })
    }

    fn svg_animation_sample_time(&self, root: DomHandle) -> Option<f64> {
        let time = self.with_svg_clock(root, |clock, now| {
            clock.has_started().then(|| clock.current_time(now))
        })?;
        self.resolve_svg_syncbase(root, time);
        Some(time)
    }

    fn svg_animation_samples_at<T>(
        &self,
        root: DomHandle,
        target: DomHandle,
        time: f64,
        accepts_element: impl Fn(&str) -> bool,
        property: impl Fn(&str) -> Option<T>,
    ) -> Option<Vec<(DomHandle, T, SvgAnimationSample)>> {
        let state = self.svg_smil.borrow();
        let animations = state.effects.get(&root)?.targets.get(&target)?;
        Some(
            animations
                .iter()
                .copied()
                .filter_map(|animation| {
                    let node = self.dom_host().node(animation)?;
                    if !accepts_element(node.local_name()?) {
                        return None;
                    }
                    let property = property(
                        node.data()
                            .as_element()?
                            .attribute_ns("", "attributeName")?,
                    )?;
                    let instances = state.instance_times(root, animation);
                    let sample = self
                        .svg_animation_timing(animation)
                        .sample(&instances, time)?;
                    Some((animation, property, sample))
                })
                .collect(),
        )
    }
}

fn sample_path(
    runtime: &PageScriptHost,
    animation: DomHandle,
    base: &DProperty,
    progress: f64,
) -> Option<SVGPathData> {
    let dom = runtime.dom_host();
    let attribute = |name| dom.get_attribute(animation, name);
    let parse = |raw: &str| {
        let (path, valid) = SVGPathData::parse_bytes(raw.as_bytes());
        valid.then_some(path)
    };
    if dom.node(animation)?.local_name() == Some("set") {
        return parse(&attribute("to")?);
    }
    // Do not silently interpret unsupported additive/spline/paced functions as
    // linear replacement. They need their own composition and distance model.
    if attribute("additive").as_deref() == Some("sum")
        || attribute("accumulate").as_deref() == Some("sum")
    {
        return None;
    }
    let discrete = match attribute("calcMode").as_deref() {
        None | Some("linear") => false,
        Some("discrete") => true,
        _ => return None,
    };
    let paths = if let Some(values) = attribute("values") {
        values
            .split(';')
            .map(|raw| parse(raw.trim()))
            .collect::<Option<Vec<_>>>()?
    } else {
        let from = if let Some(from) = attribute("from") {
            parse(&from)?
        } else {
            match base {
                DProperty::Path(path) => path.clone(),
                DProperty::None => return None,
            }
        };
        vec![from, parse(&attribute("to")?)?]
    };
    if paths.len() < 2 {
        return paths.into_iter().next();
    }
    let times = animation_key_times(attribute("keyTimes").as_deref(), paths.len(), discrete)?;
    let (index, progress) = animation_value_segment(&times, progress);
    if discrete || index == paths.len() - 1 {
        return Some(paths[index].clone());
    }
    paths[index]
        .animate(&paths[index + 1], Procedure::Interpolate { progress })
        .ok()
}

pub(crate) fn animation_key_times(
    raw: Option<&str>,
    count: usize,
    discrete: bool,
) -> Option<Vec<f64>> {
    if let Some(times) = raw {
        let times = times.trim();
        let times = times
            .strip_suffix(';')
            .unwrap_or(times)
            .split(';')
            .map(|v| v.trim().parse::<f64>().ok())
            .collect::<Option<Vec<_>>>()?;
        if times.len() != count
            || times[0] != 0.0
            || (!discrete && times[count - 1] != 1.0)
            || !times
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            || !times.windows(2).all(|pair| pair[0] <= pair[1])
        {
            return None;
        }
        Some(times)
    } else {
        let denominator = if discrete { count } else { count - 1 } as f64;
        Some((0..count).map(|i| i as f64 / denominator).collect())
    }
}

pub(crate) fn animation_value_segment(times: &[f64], progress: f64) -> (usize, f64) {
    let index = times
        .iter()
        .rposition(|time| *time <= progress)
        .unwrap_or(0);
    let fraction = times
        .get(index + 1)
        .map_or(1.0, |end| (progress - times[index]) / (end - times[index]));
    (index, fraction)
}
