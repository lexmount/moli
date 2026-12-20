use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    ops::ControlFlow,
    rc::Rc,
};
use style::{
    device::Device, properties::ComputedValues, servo_arc::Arc as StyleArc,
    values::computed::UserSelect,
};

use crate::{
    document_runtime::DomHandle,
    native_bridge::animation::{
        css,
        sampling::{AnimationProjection, animation_ancestors, sample_animation_values},
        service,
    },
    style_engine::{
        AncestorQueries, AnimationStyleContext, FullStyleWorldSnapshot, PreparedStyleWorldUpdate,
        StyleObservationSnapshot, StyleResolutionPass, StyleViewport, StyleWorldUpdatePlan,
        StyloComputedStyleSnapshot, StyloStyleEnvironment,
    },
};

use super::super::super::super::PageScriptHost;
use super::super::{computed_style_flat_tree_step, style_viewport_for_document};
use super::sizing::LayoutSizeReads;
use super::style_world::{
    StyleObservationKey, prepare_style_world_update, stylesheet_query_fallback,
    stylesheet_source_document_for_handle, stylo_style_environment,
};

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::native_bridge::element::styles) struct StyleComputationContext {
    pub(in crate::native_bridge::element::styles) viewport: StyleViewport,
    pub(in crate::native_bridge::element::styles) read_document: Option<DomHandle>,
    /// A public read in a connected but non-rendered child Document still
    /// exposes computed values, without projecting used box geometry.
    pub(in crate::native_bridge::element::styles) boxless_document: bool,
}

impl StyleComputationContext {
    pub(in crate::native_bridge::element::styles) const fn new(viewport: StyleViewport) -> Self {
        Self {
            viewport,
            read_document: None,
            boxless_document: false,
        }
    }

    pub(in crate::native_bridge::element::styles) const fn viewport_width(self) -> Option<f64> {
        self.viewport.width
    }

    pub(in crate::native_bridge::element::styles) const fn viewport(self) -> StyleViewport {
        self.viewport
    }

    pub(in crate::native_bridge::element::styles) const fn with_read_document(
        mut self,
        read_document: Option<DomHandle>,
    ) -> Self {
        self.read_document = read_document;
        self
    }

    pub(super) fn resolved_read_document(
        self,
        runtime: &PageScriptHost,
        handle: DomHandle,
    ) -> DomHandle {
        runtime
            .dom_host()
            .owner_document_handle(handle)
            .or(self.read_document)
            .unwrap_or_else(|| runtime.document_handle())
    }
}

/// One synchronous observation of the persistent style worlds it touches.
///
/// The observation drains pending style work once per Document and reads
/// canonical element styles from the retained world. A complete TreeScope
/// input is materialized only if that world must be updated or a specialized
/// query needs it, then shared by every read in this observation.
pub(crate) struct StyleObservation<'a> {
    sampled_at: std::time::Instant,
    runtime: &'a PageScriptHost,
    /// `None` resolves one stable context per touched Document. Layout and
    /// detached CSSOM snapshots use `Some` to pin an exact caller-owned
    /// viewport instead.
    fixed_context: Option<StyleComputationContext>,
    /// A capture may observe a temporary media environment without changing
    /// the Window's live environment or scheduling environment events.
    environment_override: Option<StyloStyleEnvironment>,
    /// Explicit layout observations may intentionally use a caller-owned
    /// viewport that differs from the Window surface. They advance the style
    /// viewport input epoch, but do not become the baseline for ordinary DOM
    /// API observations.
    tracks_persistent_world: bool,
    /// A single-element read memoizes just its result; an explicit multi-node
    /// observation can instead derive a temporary per-Document size lookup.
    sizing_target: Option<DomHandle>,
    drained_document: Option<DomHandle>,
    additional_drained_documents: Vec<DomHandle>,
    primary_document: Option<Rc<StyleObservationInputs<'a>>>,
    additional_documents: Vec<Rc<StyleObservationInputs<'a>>>,
    flat_tree_membership: AncestorQueries<bool>,
    snapshot_ancestors: Option<Box<SnapshotAncestors>>,
    svg_resource_instance_styles: HashMap<DomHandle, StyleArc<ComputedValues>>,
}

/// Document snapshots resolve all requested styles before reading them.
/// Only those reads may share the answers to flat-tree animation queries.
#[derive(Default)]
struct SnapshotAncestors {
    inline_effects: AncestorQueries<bool>,
    rendered: AncestorQueries<bool>,
}

pub(super) struct StyleObservationInputs<'a> {
    runtime: &'a PageScriptHost,
    key: StyleObservationKey,
    context: StyleComputationContext,
    /// Page-level media inputs are stable for one synchronous observation.
    /// In particular, discovering `<meta name=color-scheme>` requires a
    /// document-order query and must not be repeated for every layout node.
    environment: StyloStyleEnvironment,
    #[cfg(debug_assertions)]
    tracks_persistent_world: bool,
    css_lifecycle_style_sources: OnceCell<bool>,
    animation_samples: OnceCell<Rc<AnimationStyleSamples>>,
    prepared_update: RefCell<Option<Rc<PreparedStyleWorldUpdate>>>,
    stylesheet_query_snapshot: RefCell<Option<Rc<FullStyleWorldSnapshot>>>,
    layout_sizes: LayoutSizeReads,
    shadow_roots: RefCell<AncestorQueries<Option<DomHandle>>>,
}

impl<'a> StyleObservationInputs<'a> {
    fn new(
        runtime: &'a PageScriptHost,
        source_document: Option<DomHandle>,
        context: StyleComputationContext,
        _tracks_persistent_world: bool,
        sizing_target: Option<DomHandle>,
        environment_override: Option<StyloStyleEnvironment>,
    ) -> Self {
        let environment = stylo_style_environment(runtime, source_document, environment_override);
        Self {
            runtime,
            key: StyleObservationKey::for_document(runtime, source_document),
            context,
            environment,
            #[cfg(debug_assertions)]
            tracks_persistent_world: _tracks_persistent_world,
            css_lifecycle_style_sources: OnceCell::new(),
            animation_samples: OnceCell::new(),
            prepared_update: RefCell::new(None),
            stylesheet_query_snapshot: RefCell::new(None),
            layout_sizes: LayoutSizeReads::new(sizing_target),
            shadow_roots: RefCell::new(AncestorQueries::default()),
        }
    }

    pub(super) fn source_document(&self) -> Option<DomHandle> {
        self.key.source_document()
    }

    fn tree_scope_versions(&self) -> crate::style_engine::StyleTreeScopeVersions {
        self.key.tree_scope_versions()
    }

    fn context(&self) -> StyleComputationContext {
        self.context
    }

    fn environment(&self) -> StyloStyleEnvironment {
        self.environment
    }

    fn prepared_update(&self, plan: &StyleWorldUpdatePlan) -> Rc<PreparedStyleWorldUpdate> {
        if let Some(update) = self.prepared_update.borrow().as_ref() {
            return Rc::clone(update);
        }
        let update = prepare_style_world_update(
            self.runtime,
            &self.key,
            self.context,
            self.environment,
            plan,
        );
        *self.prepared_update.borrow_mut() = Some(Rc::clone(&update));
        update
    }

    pub(super) fn stylesheet_query_snapshot(&self) -> Rc<FullStyleWorldSnapshot> {
        if let Some(inputs) = self.stylesheet_query_snapshot.borrow().as_ref() {
            return Rc::clone(inputs);
        }
        let inputs = self
            .source_document()
            .and_then(|document| {
                self.runtime
                    .retained_stylesheet_query_snapshot_for_document(document)
            })
            .unwrap_or_else(|| {
                stylesheet_query_fallback(self.runtime, &self.key, self.context, self.environment)
            });
        *self.stylesheet_query_snapshot.borrow_mut() = Some(Rc::clone(&inputs));
        inputs
    }
}

impl StyleObservationInputs<'_> {
    pub(super) fn containing_shadow_root(&self, handle: DomHandle) -> Option<DomHandle> {
        let host = self.runtime.dom_host();
        self.shadow_roots.borrow_mut().resolve(handle, |node| {
            #[cfg(test)]
            super::super::snapshot_tests::note_shadow_tree_step();
            if host.is_shadow_root(node) {
                return ControlFlow::Break(Some(node));
            }
            match host
                .node(node)
                .and_then(crate::dom::native::Node::parent_node)
            {
                Some(parent) => ControlFlow::Continue(parent),
                None => ControlFlow::Break(None),
            }
        })
    }

    pub(super) fn used_size(&self, handle: DomHandle) -> Option<moli_layout::LayoutUsedSize> {
        self.layout_sizes
            .get(self.runtime, self.source_document(), handle)
    }

    pub(super) fn style_snapshot(&self, handle: DomHandle) -> Option<StyloComputedStyleSnapshot> {
        #[cfg(debug_assertions)]
        let invariant_input = self
            .tracks_persistent_world
            .then_some(self.source_document())
            .flatten()
            .map(|document| {
                (
                    document,
                    self.runtime.computed_style_observation_input_epochs(
                        document,
                        self.tree_scope_versions(),
                    ),
                )
            });
        let read_document = self.context.resolved_read_document(self.runtime, handle);
        let style = match self
            .runtime
            .computed_style_snapshot_from_current_observation(
                handle,
                read_document,
                self.context.viewport,
                self.environment,
                self.tree_scope_versions(),
            ) {
            StyleObservationSnapshot::Current(style) => style,
            StyleObservationSnapshot::NeedsStyleWorldUpdate(plan) => {
                let update = self.prepared_update(&plan);
                self.runtime.computed_style_snapshot_with_world_update(
                    handle,
                    update.as_ref(),
                    read_document,
                )
            }
        };
        #[cfg(debug_assertions)]
        if let Some((document, input_epochs)) = invariant_input {
            self.runtime
                .complete_computed_style_observation(document, &input_epochs);
        }
        style
    }
}

/// Per-sample computed values. CSS reconciliation reuses the canonical
/// preparation but each reconciled element gets a fresh effect sample scope.
#[derive(Default)]
pub(super) struct AnimationStyleSamples {
    styles: RefCell<HashMap<DomHandle, StyleArc<ComputedValues>>>,
    root_device: OnceCell<Rc<Device>>,
}

impl AnimationStyleSamples {
    pub(super) fn animation_style(
        self: &Rc<Self>,
        inputs: &Rc<StyleObservationInputs<'_>>,
        handle: DomHandle,
        base: &StyloComputedStyleSnapshot,
        now: std::time::Instant,
    ) -> StyleArc<ComputedValues> {
        let runtime = inputs.runtime;
        let ancestry =
            std::iter::once((handle, base.clone())).chain(animation_ancestors(runtime, handle));
        let mut chain = Vec::new();
        let mut projection = AnimationProjection {
            root_device: self.root_device.get().cloned(),
            ..Default::default()
        };
        for (handle, base) in ancestry {
            if let Some(sampled) = self.styles.borrow().get(&handle) {
                projection.style = Some(sampled.clone());
                break;
            }
            chain.push((handle, base));
        }
        for (handle, base) in chain.into_iter().rev() {
            // A descendant can be the first observation of its ancestor's CSS effect.
            let canonical = base.computed_values();
            self.observe_css_style(inputs, handle, base, now);
            let samples = sample_animation_values(runtime, handle, None, now, |owner| {
                if runtime.dom_host().owner_document_handle(owner) == inputs.source_document() {
                    if let Some(style) = inputs.style_snapshot(owner) {
                        self.observe_css_style(inputs, owner, style, now);
                    }
                } else {
                    let _style = ComputedStyleRead::new(runtime, owner);
                }
            });
            let document = inputs.context.resolved_read_document(runtime, handle);
            if projection.root_device.is_none() {
                projection.root_device = self.root_device.get().cloned();
            }
            let sampled = projection.project(runtime, document, handle, &canonical, &samples);
            if self.root_device.get().is_none()
                && let Some(device) = projection.root_device.as_ref()
            {
                let _ = self.root_device.set(device.clone());
            }
            self.styles.borrow_mut().insert(handle, sampled);
        }
        projection.style.unwrap_or_else(|| base.computed_values())
    }

    fn observe_css_style(
        self: &Rc<Self>,
        inputs: &Rc<StyleObservationInputs<'_>>,
        handle: DomHandle,
        snapshot: StyloComputedStyleSnapshot,
        now: std::time::Instant,
    ) {
        let runtime = inputs.runtime;
        let read = ComputedStyleRead {
            runtime,
            handle,
            context: inputs.context,
            observation_inputs: inputs.clone(),
            isolated_animation_samples: Some(OnceCell::from(self.clone())),
            stylo_style: Some(snapshot),
            sampled_at: now,
            sample_animations: true,
            sampled_values: OnceCell::new(),
        };
        css::observe_animation_style(runtime, &read);
        if let Some(style) = read.style_snapshot() {
            runtime.observe_initial_transition_style(handle, style, || {
                read.css_lifecycle_is_rendered()
            });
        }
    }

    pub(super) fn context<'a>(
        &'a self,
        parent: Option<&'a StyleArc<ComputedValues>>,
    ) -> AnimationStyleContext<'a> {
        AnimationStyleContext {
            parent,
            device: self.root_device.get().map(Rc::as_ref),
            container_sizes: None,
        }
    }
}

impl<'a> StyleObservation<'a> {
    pub(crate) fn new(runtime: &'a PageScriptHost) -> Self {
        Self::new_with_fixed_context(runtime, None, true, None)
    }

    /// Creates one synchronous style-observation scope for an exact document
    /// viewport selected by layout.
    ///
    /// Embedded documents cannot derive their used viewport from the iframe's
    /// authored width/height alone: parent layout may change it through
    /// box-sizing, padding, constraints, flex/grid sizing, or transforms. The
    /// scoped context keeps viewport units and media queries aligned with the
    /// numeric layout demand without mutating retained document state.
    pub(crate) fn new_for_document_viewport(
        runtime: &'a PageScriptHost,
        document: DomHandle,
        viewport: StyleViewport,
        environment_override: Option<StyloStyleEnvironment>,
    ) -> Self {
        runtime.note_layout_style_environment(document, viewport, environment_override);
        let mut observation = Self::new_with_fixed_context(
            runtime,
            Some(StyleComputationContext::new(viewport).with_read_document(Some(document))),
            false,
            None,
        );
        observation.environment_override = environment_override;
        observation
    }

    pub(super) fn new_for_element(
        runtime: &'a PageScriptHost,
        handle: DomHandle,
        context: Option<StyleComputationContext>,
    ) -> Self {
        Self::new_with_fixed_context(runtime, context, true, Some(handle))
    }

    fn new_with_fixed_context(
        runtime: &'a PageScriptHost,
        fixed_context: Option<StyleComputationContext>,
        tracks_persistent_world: bool,
        sizing_target: Option<DomHandle>,
    ) -> Self {
        Self {
            runtime,
            sampled_at: runtime.animation_time(),
            fixed_context,
            environment_override: None,
            tracks_persistent_world,
            sizing_target,
            drained_document: None,
            additional_drained_documents: Vec::new(),
            primary_document: None,
            additional_documents: Vec::new(),
            flat_tree_membership: AncestorQueries::default(),
            snapshot_ancestors: None,
            svg_resource_instance_styles: HashMap::new(),
        }
    }

    pub(crate) const fn runtime(&self) -> &'a PageScriptHost {
        self.runtime
    }

    /// The used value of user-select:auto follows flat-tree ancestors.
    /// Cursor feedback, mouse selection and highlighting must agree.
    pub(crate) fn allows_text_selection(
        &mut self,
        mut parent: Option<DomHandle>,
        mut select: UserSelect,
    ) -> bool {
        let dom = self.runtime.dom_host();
        while select == UserSelect::Auto {
            let Some(element) = parent.filter(|&node| dom.element(node).is_some()) else {
                break;
            };
            let Some(style) = self.read(element).computed_values() else {
                break;
            };
            select = style.get_ui().user_select;
            parent = dom.flat_tree_parent(element);
        }
        select != UserSelect::None
    }

    pub(crate) fn for_layout_subtree(&self) -> Self {
        let mut observation = Self::new_with_fixed_context(
            self.runtime,
            self.fixed_context,
            self.tracks_persistent_world,
            None,
        );
        observation.environment_override = self.environment_override;
        observation
    }

    /// Prepare the retained document world before borrowing its Stylo state.
    /// The callback runs synchronously with fixed DOM and style inputs.
    pub(crate) fn with_resolution_pass<R>(
        &mut self,
        document: DomHandle,
        resolve: impl FnOnce(&mut StyleResolutionPass<'_, '_>) -> R,
    ) -> R {
        self.with_source_resolution_pass(document, document, resolve)
    }

    fn with_source_resolution_pass<R>(
        &mut self,
        document: DomHandle,
        consumer_document: DomHandle,
        resolve: impl FnOnce(&mut StyleResolutionPass<'_, '_>) -> R,
    ) -> R {
        self.drain_invalidations(document);
        let inputs = self.observation_inputs(Some(document), consumer_document);
        let tree_scope_versions = inputs.tree_scope_versions();
        #[cfg(debug_assertions)]
        let input_epochs = self.tracks_persistent_world.then(|| {
            self.runtime
                .computed_style_observation_input_epochs(document, tree_scope_versions)
        });
        let update = self
            .runtime
            .style_world_update_plan_for_observation(
                document,
                inputs.context().viewport,
                inputs.environment(),
                tree_scope_versions,
            )
            .map(|plan| inputs.prepared_update(&plan));
        let result = self
            .runtime
            .with_style_resolution_pass(document, update.as_deref(), resolve);
        #[cfg(debug_assertions)]
        if let Some(input_epochs) = input_epochs {
            self.runtime
                .complete_computed_style_observation(document, &input_epochs);
        }
        result
    }

    pub(in crate::native_bridge::element::styles) fn prepare_targets(
        &mut self,
        handles: impl IntoIterator<Item = DomHandle>,
    ) {
        let mut documents = indexmap::IndexMap::<DomHandle, Vec<DomHandle>>::new();
        for handle in handles {
            if let Some(document) = self.runtime.dom_host().owner_document_handle(handle) {
                documents.entry(document).or_default().push(handle);
            }
        }
        for (document, handles) in documents {
            self.with_resolution_pass(document, |pass| pass.prepare_targets(&handles));
        }
        self.snapshot_ancestors = Some(Box::default());
    }

    pub(in crate::native_bridge::element::styles) fn target_is_in_flat_tree(
        &mut self,
        handle: DomHandle,
    ) -> bool {
        self.flat_tree_membership.resolve(handle, |node| {
            computed_style_flat_tree_step(self.runtime, node)
        })
    }

    pub(crate) fn svg_computed_values(
        &mut self,
        handle: DomHandle,
    ) -> Option<StyleArc<ComputedValues>> {
        let dom = self.runtime.dom_host();
        let mut current = handle;
        let mut pending = Vec::new();
        let mut inherited = loop {
            if let Some(style) = self.svg_resource_instance_styles.get(&current) {
                break style.clone();
            }
            let Some((source_document, _)) = dom.svg_use_resource_source_for_node(current) else {
                break self.read(current).computed_values()?;
            };
            let consumer_document = dom.owner_document_handle(current)?;
            pending.push((current, source_document, consumer_document));
            let parent = dom.parent_node(current)?;
            current = dom.shadow_root_host(parent).unwrap_or(parent);
        };
        for (element, source, consumer) in pending.into_iter().rev() {
            inherited = self.with_source_resolution_pass(source, consumer, |pass| {
                pass.svg_resource_instance_style(element, &inherited)
            })?;
            self.svg_resource_instance_styles
                .insert(element, inherited.clone());
        }
        Some(inherited)
    }

    pub(crate) fn read(&mut self, handle: DomHandle) -> ComputedStyleRead<'a> {
        self.read_style(handle, false)
    }

    pub(in crate::native_bridge) fn read_for_animation_reconciliation(
        &mut self,
        handle: DomHandle,
    ) -> ComputedStyleRead<'a> {
        self.read_style(handle, true)
    }

    fn read_style(&mut self, handle: DomHandle, reconciling: bool) -> ComputedStyleRead<'a> {
        let read_document = self
            .fixed_context
            .unwrap_or_default()
            .resolved_read_document(self.runtime, handle);
        let source_document = stylesheet_source_document_for_handle(self.runtime, handle);
        self.drain_invalidations(read_document);
        let observation_inputs = self.observation_inputs(source_document, read_document);
        let context = observation_inputs.context();
        #[cfg(debug_assertions)]
        let invariant_input = self
            .tracks_persistent_world
            .then_some(source_document)
            .flatten()
            .map(|document| {
                (
                    document,
                    self.runtime.computed_style_observation_input_epochs(
                        document,
                        observation_inputs.tree_scope_versions(),
                    ),
                )
            });
        let stylo_style = match self
            .runtime
            .computed_style_snapshot_from_current_observation(
                handle,
                read_document,
                context.viewport,
                observation_inputs.environment(),
                observation_inputs.tree_scope_versions(),
            ) {
            StyleObservationSnapshot::Current(style) => style,
            StyleObservationSnapshot::NeedsStyleWorldUpdate(plan) => {
                let prepared_update = observation_inputs.prepared_update(&plan);
                self.runtime.computed_style_snapshot_with_world_update(
                    handle,
                    prepared_update.as_ref(),
                    read_document,
                )
            }
        };
        #[cfg(debug_assertions)]
        if let Some((document, input_epochs)) = invariant_input {
            self.runtime
                .complete_computed_style_observation(document, &input_epochs);
        }
        let mut read = ComputedStyleRead {
            runtime: self.runtime,
            handle,
            context,
            isolated_animation_samples: reconciling.then(OnceCell::new),
            observation_inputs,
            stylo_style,
            sampled_at: self.sampled_at,
            sample_animations: false,
            sampled_values: std::cell::OnceCell::new(),
        };
        read.sample_animations = !reconciling
            && css::animation_style_may_apply(
                self.runtime,
                &read,
                self.snapshot_ancestors
                    .as_mut()
                    .map(|cache| &mut cache.inline_effects),
            );
        if self.tracks_persistent_world
            && let Some(style) = read.stylo_style.as_ref()
        {
            if read.sample_animations {
                css::observe_animation_style(self.runtime, &read);
            }
            self.runtime
                .observe_initial_transition_style(handle, style, || {
                    self.runtime.is_rendered_with_observed_ancestors(
                        handle,
                        self.snapshot_ancestors
                            .as_mut()
                            .map(|cache| &mut cache.rendered),
                    )
                });
        }
        read
    }

    fn drain_invalidations(&mut self, document: DomHandle) {
        if self.drained_document == Some(document)
            || self.additional_drained_documents.contains(&document)
        {
            return;
        }
        if self.drained_document.is_none() {
            self.drained_document = Some(document);
        } else {
            self.additional_drained_documents.push(document);
        }
        self.runtime
            .drain_pending_style_invalidations_for_computed_style_read_for_document(document);
    }

    fn observation_inputs(
        &mut self,
        source_document: Option<DomHandle>,
        read_document: DomHandle,
    ) -> Rc<StyleObservationInputs<'a>> {
        if let Some(observation) = self.primary_document.as_ref()
            && observation.source_document() == source_document
        {
            return Rc::clone(observation);
        }
        if let Some(observation) = self
            .additional_documents
            .iter()
            .find(|observation| observation.source_document() == source_document)
        {
            return Rc::clone(observation);
        }

        let context = self
            .fixed_context
            .map(|context| {
                if context.read_document.is_some() && context.read_document != Some(read_document) {
                    StyleComputationContext::new(style_viewport_for_document(
                        self.runtime,
                        read_document,
                    ))
                    .with_read_document(Some(read_document))
                } else {
                    context
                }
            })
            .unwrap_or_else(|| {
                StyleComputationContext::new(style_viewport_for_document(
                    self.runtime,
                    read_document,
                ))
            });
        let observation = Rc::new(StyleObservationInputs::new(
            self.runtime,
            source_document,
            context,
            self.tracks_persistent_world,
            self.sizing_target,
            self.environment_override,
        ));
        if self.primary_document.is_none() {
            self.primary_document = Some(Rc::clone(&observation));
        } else {
            self.additional_documents.push(Rc::clone(&observation));
        }
        observation
    }
}

/// One synchronous computed-style read after the pending style lifecycle has
/// been drained. Chromium updates style once and lets all properties in the
/// read observe the same retained ComputedStyle; Moli follows that model with
/// canonical Stylo `ElementData` and a lazy observation-local slow path.
pub(crate) struct ComputedStyleRead<'a> {
    pub(super) runtime: &'a PageScriptHost,
    pub(super) handle: DomHandle,
    pub(super) context: StyleComputationContext,
    pub(super) observation_inputs: Rc<StyleObservationInputs<'a>>,
    isolated_animation_samples: Option<OnceCell<Rc<AnimationStyleSamples>>>,
    pub(super) stylo_style: Option<StyloComputedStyleSnapshot>,
    pub(super) sampled_at: std::time::Instant,
    pub(super) sample_animations: bool,
    pub(super) sampled_values:
        std::cell::OnceCell<style::servo_arc::Arc<style::properties::ComputedValues>>,
}

impl ComputedStyleRead<'_> {
    /// Stylesheet sources are fixed for one synchronous observation of a
    /// Document. Inline declarations and live effects still vary per element.
    pub(in crate::native_bridge) fn has_css_lifecycle_style_sources(&self) -> bool {
        let inputs = &self.observation_inputs;
        *inputs.css_lifecycle_style_sources.get_or_init(|| {
            inputs.source_document().is_some_and(|document| {
                self.runtime
                    .document_has_css_lifecycle_style_sources(document)
            })
        })
    }

    pub(super) fn animation_samples(&self) -> &Rc<AnimationStyleSamples> {
        self.isolated_animation_samples
            .as_ref()
            .unwrap_or(&self.observation_inputs.animation_samples)
            .get_or_init(Rc::default)
    }

    pub(super) fn canonical_style_for(
        &self,
        handle: DomHandle,
    ) -> Option<StyloComputedStyleSnapshot> {
        if handle == self.handle {
            self.stylo_style.clone()
        } else {
            self.observation_inputs.style_snapshot(handle)
        }
    }

    pub(super) fn value_style_for(&self, handle: DomHandle) -> Option<StyloComputedStyleSnapshot> {
        let canonical = self.canonical_style_for(handle)?;
        if !self.sample_animations
            || service::animation_owner_for_node(self.runtime, handle)
                .is_some_and(|owner| self.runtime.animation_service().is_reconciling_style(owner))
        {
            return Some(canonical);
        }
        let sampled = if handle == self.handle {
            self.computed_values()?
        } else {
            self.animation_samples().animation_style(
                &self.observation_inputs,
                handle,
                &canonical,
                self.sampled_at,
            )
        };
        Some(StyloComputedStyleSnapshot::from_primary(sampled))
    }

    pub(super) fn used_size(&self, handle: DomHandle) -> Option<moli_layout::LayoutUsedSize> {
        self.observation_inputs.used_size(handle)
    }

    pub(super) fn containing_shadow_root(&self, handle: DomHandle) -> Option<DomHandle> {
        self.observation_inputs.containing_shadow_root(handle)
    }
}

#[cfg(test)]
mod sizing_tests;
