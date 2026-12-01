use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    ops::ControlFlow,
    rc::Rc,
};
use style::{device::Device, properties::ComputedValues, servo_arc::Arc as StyleArc};

use crate::{
    document_runtime::DomHandle,
    style_engine::{
        AnimationStyleContext, FullStyleWorldSnapshot, PreparedStyleWorldUpdate,
        StyleObservationSnapshot, StyleResolutionPass, StyleViewport, StyleWorldUpdatePlan,
        StyloComputedStyleSnapshot, StyloStyleEnvironment, sampled_root_font_basis_changed,
    },
};

use super::super::super::super::PageScriptHost;
use super::super::{
    ancestry::AncestorQueries, computed_style_flat_tree_step, style_viewport_for_document,
};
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
    svg_resource_instance_styles: HashMap<DomHandle, ServoArc<ComputedValues>>,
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
    sampled_styles: RefCell<HashMap<DomHandle, StyleArc<ComputedValues>>>,
    /// Created only when the sampled root changes the basis for root-relative units.
    sampled_root_device: OnceCell<Box<Device>>,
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
            sampled_styles: RefCell::new(HashMap::new()),
            sampled_root_device: OnceCell::new(),
            prepared_update: RefCell::new(None),
            stylesheet_query_snapshot: RefCell::new(None),
            layout_sizes: LayoutSizeReads::new(sizing_target),
            shadow_roots: RefCell::new(AncestorQueries::default()),
        }
    }

    pub(super) fn animation_style(
        self: &Rc<Self>,
        handle: DomHandle,
        base: &StyleArc<ComputedValues>,
        now: std::time::Instant,
    ) -> StyleArc<ComputedValues> {
        let mut chain = Vec::new();
        let mut current = (handle, base.clone());
        let mut sampled_parent = loop {
            if let Some(sampled) = self.sampled_styles.borrow().get(&current.0) {
                break Some(sampled.clone());
            }
            let parent = self.runtime.animation_parent_style(current.0);
            chain.push(current);
            let Some(parent) = parent else {
                break None;
            };
            current = parent;
        };
        for (handle, base) in chain.into_iter().rev() {
            let snapshot = StyloComputedStyleSnapshot::from_primary(base.clone());
            let read = ComputedStyleRead {
                runtime: self.runtime,
                handle,
                context: self.context,
                observation_inputs: self.clone(),
                stylo_style: Some(snapshot),
                sampled_at: now,
                sample_animations: true,
                sampled_values: std::cell::OnceCell::new(),
            };
            // Reading a descendant can be the first observation of an ancestor's
            // CSS effect. Admission is separate from sampling and runs no JS.
            crate::native_bridge::element::observe_animation_style(self.runtime, &read);
            if let Some(style) = read.style_snapshot() {
                self.runtime
                    .observe_initial_transition_style(handle, style, || {
                        read.css_lifecycle_is_rendered()
                    });
            }
            let values =
                crate::native_bridge::element::sample_animation_values(self.runtime, handle, now);
            let document = self.context.resolved_read_document(self.runtime, handle);
            let sampled = self.runtime.project_animation_values(
                document,
                handle,
                &base,
                &values,
                self.animation_style_context(sampled_parent.as_ref()),
            );
            if sampled_root_font_basis_changed(&base, &sampled)
                && let Some(device) = self
                    .runtime
                    .animation_device_for_root_style(document, &sampled)
            {
                let _ = self.sampled_root_device.set(Box::new(device));
            }
            self.sampled_styles
                .borrow_mut()
                .insert(handle, sampled.clone());
            sampled_parent = Some(sampled);
        }
        sampled_parent.unwrap_or_else(|| base.clone())
    }

    pub(super) fn animation_style_context<'b>(
        &'b self,
        parent: Option<&'b StyleArc<ComputedValues>>,
    ) -> AnimationStyleContext<'b> {
        AnimationStyleContext {
            parent,
            device: self.sampled_root_device.get().map(Box::as_ref),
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

pub(super) trait RetainedStyleObservation {
    fn style_snapshot(&self, handle: DomHandle) -> Option<StyloComputedStyleSnapshot>;
    fn used_size(&self, handle: DomHandle) -> Option<moli_layout::LayoutUsedSize>;
    fn containing_shadow_root(&self, handle: DomHandle) -> Option<DomHandle>;
}

impl RetainedStyleObservation for StyleObservationInputs<'_> {
    fn containing_shadow_root(&self, handle: DomHandle) -> Option<DomHandle> {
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

    fn used_size(&self, handle: DomHandle) -> Option<moli_layout::LayoutUsedSize> {
        self.layout_sizes
            .get(self.runtime, self.source_document(), handle)
    }

    fn style_snapshot(&self, handle: DomHandle) -> Option<StyloComputedStyleSnapshot> {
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
        mut select: style::values::computed::UserSelect,
    ) -> bool {
        let dom = self.runtime.dom_host();
        while select == style::values::computed::UserSelect::Auto {
            let Some(element) = parent.filter(|&node| dom.element(node).is_some()) else {
                break;
            };
            let Some(style) = self.read(element).computed_values() else {
                break;
            };
            select = style.get_ui().user_select;
            parent = dom.flat_tree_parent(element);
        }
        select != style::values::computed::UserSelect::None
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
    ) -> Option<ServoArc<ComputedValues>> {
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
        let read = ComputedStyleRead {
            runtime: self.runtime,
            handle,
            context,
            observation_inputs,
            stylo_style,
            sampled_at: self.sampled_at,
            sample_animations: crate::native_bridge::element::animation_style_may_apply(
                self.runtime,
                handle,
            ),
            sampled_values: std::cell::OnceCell::new(),
        };
        if self.tracks_persistent_world
            && let Some(style) = read.stylo_style.as_ref()
        {
            crate::native_bridge::element::observe_animation_style(self.runtime, &read);
            self.runtime
                .observe_initial_transition_style(handle, style, || {
                    read.css_lifecycle_is_rendered()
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
    pub(super) stylo_style: Option<StyloComputedStyleSnapshot>,
    pub(super) sampled_at: std::time::Instant,
    pub(super) sample_animations: bool,
    pub(super) sampled_values:
        std::cell::OnceCell<style::servo_arc::Arc<style::properties::ComputedValues>>,
}

#[cfg(test)]
mod sizing_tests;
