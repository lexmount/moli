#[cfg(feature = "devtools")]
use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[cfg(feature = "devtools")]
use moli_layout::{
    FrozenLayoutTree, LayoutRect, PaintCaptureRequest, PaintSnapshot, RetainedLayoutWorld,
};
use moli_layout::{
    LayoutCssImageReference, LayoutError, LayoutFlushReason, LayoutPassRequest, LayoutPassResult,
    LayoutSourceChange, LayoutViewport, ScrollProjectionRefresh,
};
use style::servo::restyle_damage::ServoRestyleDamage;

#[cfg(feature = "devtools")]
use super::layout_snapshot::LatestLayoutTreeCache;
use super::realtime_animation_frames::RealtimeAnimationFrames;
use super::realtime_environment::RealtimeEnvironmentState;
use super::realtime_events::RealtimeRenderingEvents;
use super::realtime_rendering::RealtimeFrameState;
#[cfg(feature = "devtools")]
use super::screencast_paint::{RendererScreencastPaintSession, ScreenPaintConsumers};
use super::{OwnerDispatchScope, PageScriptHost, WindowDocumentTaskTarget};
use crate::{
    document_runtime::DomHandle,
    layout_renderer::{
        DocumentLayoutRevisions, LayoutPassFeedback, ScreenLayoutFeedback,
        screen_targets_allow_layout_reuse,
    },
    style_engine::{StyleInvalidationScope, StyloStyleEnvironment},
};

mod screen_update;
#[cfg(test)]
mod test_support;

/// The consumer explicitly decides whether a pass may update screen geometry.
/// Trigger reasons remain diagnostic and do not select publication behavior.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LayoutPublicationRequest {
    Screen,
    Transient,
}

pub(crate) struct PreparedLayoutPublication(LayoutPublication);

enum LayoutPublication {
    LegacyLatest(DomHandle),
    CurrentScreen {
        document: DomHandle,
        inputs: ScreenLayoutInputs,
        source_dom_version: u64,
        retain_paint: bool,
    },
    Transient,
}

impl PreparedLayoutPublication {
    pub(crate) fn publishes_screen(&self) -> bool {
        !matches!(self.0, LayoutPublication::Transient)
    }

    pub(crate) fn input_retention(
        &self,
        policy: moli_page_types::LayoutPolicy,
    ) -> crate::layout_renderer::LayoutInputRetention {
        use crate::layout_renderer::LayoutInputRetention;
        match self.0 {
            LayoutPublication::CurrentScreen { .. } => LayoutInputRetention::Realtime,
            LayoutPublication::LegacyLatest(_) if policy == moli_page_types::LayoutPolicy::Lazy => {
                LayoutInputRetention::Frozen
            }
            _ => LayoutInputRetention::Transient,
        }
    }

    pub(crate) fn layout_request(&self, request: LayoutPassRequest) -> LayoutPassRequest {
        if let LayoutPublication::CurrentScreen { retain_paint, .. } = &self.0 {
            request
                .with_frame_coverage(moli_layout::LayoutFrameCoverage::AllLayoutBoxes)
                .with_scroll_projection(true)
                .with_screen_paint(*retain_paint)
        } else {
            request
        }
    }
}

/// The validity and lifecycle state for one Realtime screen publication.
/// Screen paint consumers request optional data on the document's publication.
pub(super) struct RealtimeLayoutState {
    non_dom_revision: Cell<Option<u64>>,
    scroll_projection_dirty: Cell<bool>,
    published: RefCell<Option<ScreenLayoutInputs>>,
    css_images: RefCell<Rc<[LayoutCssImageReference<DomHandle>]>>,
    css_images_need_preparation: Cell<bool>,
    #[cfg(feature = "devtools")]
    screen_paint_consumers: ScreenPaintConsumers,
    #[cfg(test)]
    working_set_metrics: RefCell<
        std::collections::HashMap<DomHandle, crate::layout_renderer::NativeLayoutWorkingSetMetrics>,
    >,
    #[cfg(test)]
    last_solved_documents: RefCell<HashSet<DomHandle>>,
    pub(super) frame: RefCell<RealtimeFrameState>,
    pub(super) animation_frames: RefCell<RealtimeAnimationFrames>,
    pub(super) environment: RefCell<RealtimeEnvironmentState>,
    pub(super) rendering_events: RefCell<RealtimeRenderingEvents>,
    pub(super) font_readiness: RefCell<super::font_loading::RealtimeFontReadiness>,
}

impl Default for RealtimeLayoutState {
    fn default() -> Self {
        Self {
            non_dom_revision: Cell::new(Some(0)),
            scroll_projection_dirty: Cell::new(false),
            published: RefCell::new(None),
            css_images: RefCell::default(),
            css_images_need_preparation: Cell::new(false),
            #[cfg(feature = "devtools")]
            screen_paint_consumers: ScreenPaintConsumers::default(),
            #[cfg(test)]
            working_set_metrics: RefCell::default(),
            #[cfg(test)]
            last_solved_documents: RefCell::default(),
            frame: RefCell::new(RealtimeFrameState::default()),
            animation_frames: RefCell::new(RealtimeAnimationFrames::default()),
            environment: RefCell::new(RealtimeEnvironmentState::default()),
            rendering_events: RefCell::new(RealtimeRenderingEvents::default()),
            font_readiness: RefCell::default(),
        }
    }
}

impl RealtimeLayoutState {
    pub(super) fn invalidate(&self) {
        // Exhaustion fails closed. Saturation or wraparound must not make a
        // later source compare equal to an earlier publication.
        self.non_dom_revision.set(
            self.non_dom_revision
                .get()
                .and_then(|value| value.checked_add(1)),
        );
    }

    fn has_screen_paint_consumers(&self) -> bool {
        #[cfg(feature = "devtools")]
        return self.screen_paint_consumers.is_active();
        #[cfg(not(feature = "devtools"))]
        false
    }

    pub(super) fn clear_publication(&self) {
        self.published.borrow_mut().take();
        self.css_images.take();
        self.css_images_need_preparation.set(false);
        #[cfg(test)]
        self.working_set_metrics.borrow_mut().clear();
        #[cfg(test)]
        self.last_solved_documents.borrow_mut().clear();
    }

    pub(super) fn reset(&self) {
        self.clear_publication();
        self.non_dom_revision.set(Some(0));
        self.scroll_projection_dirty.set(false);
        self.frame.borrow_mut().retire_document();
    }
}

#[derive(Debug, PartialEq)]
struct DocumentLayoutInputs {
    document: DomHandle,
    frame: Option<DomHandle>,
    root: Option<DomHandle>,
    target: Option<WindowDocumentTaskTarget>,
    revisions: DocumentLayoutRevisions,
}

#[derive(Debug, PartialEq)]
struct ScreenLayoutInputs {
    non_dom: u64,
    viewport: LayoutViewport,
    environment: StyloStyleEnvironment,
    scrollbars_hidden: bool,
    // Membership and exact owners are inputs. Child viewports are results of
    // the parent pass and must not invalidate their own successful publication.
    documents: Vec<DocumentLayoutInputs>,
}

impl ScreenLayoutInputs {
    fn permits_reuse(&self) -> bool {
        // Existing source counters saturate. At exhaustion, rebuilding is
        // preferable to falsely treating different inputs as equal.
        self.documents
            .iter()
            .all(|document| document.revisions.permits_reuse())
    }
}

impl PageScriptHost {
    /// Capture the inputs before computing a fresh pass. A temporary viewport
    /// cannot replace Realtime's canonical screen tree or child viewports.
    pub(crate) fn prepare_layout_publication(
        &self,
        document: DomHandle,
        viewport: LayoutViewport,
        request: LayoutPublicationRequest,
    ) -> Result<PreparedLayoutPublication, LayoutError> {
        if request == LayoutPublicationRequest::Transient {
            return Ok(PreparedLayoutPublication(LayoutPublication::Transient));
        }
        if !self.layout_policy.is_realtime() {
            return Ok(PreparedLayoutPublication(LayoutPublication::LegacyLatest(
                document,
            )));
        }
        if document != self.document_handle()
            || viewport != self.layout_viewport_for_document(document)
        {
            return Ok(PreparedLayoutPublication(LayoutPublication::Transient));
        }
        if self.layout_pass_active.get() {
            return Err(LayoutError::ReentrantLayoutPass);
        }
        let state = self
            .realtime_layout_state
            .as_ref()
            .expect("Realtime policy installs its document state");
        let inputs = self.screen_layout_inputs(state)?;
        self.prepare_current_screen_styles(&inputs);
        Ok(self.prepare_current_screen_publication(state, document, inputs))
    }

    fn prepare_current_screen_publication(
        &self,
        state: &RealtimeLayoutState,
        document: DomHandle,
        inputs: ScreenLayoutInputs,
    ) -> PreparedLayoutPublication {
        if inputs.documents[0].root.is_none() {
            self.clear_realtime_layout_working_sets();
        }
        let retain_paint = state.has_screen_paint_consumers();
        PreparedLayoutPublication(LayoutPublication::CurrentScreen {
            document,
            inputs,
            source_dom_version: self.dom_host().dom_version(),
            retain_paint,
        })
    }

    pub(crate) fn finish_layout_publication(
        &self,
        publication: PreparedLayoutPublication,
        mut pass: LayoutPassResult<DomHandle>,
        mut feedback: LayoutPassFeedback<'_>,
    ) -> Result<(), LayoutError> {
        match publication.0 {
            LayoutPublication::LegacyLatest(document) => {
                self.publish_layout_pass_for_document(
                    document,
                    pass,
                    std::mem::take(&mut feedback.embedded),
                    false,
                    None,
                );
            }
            LayoutPublication::CurrentScreen {
                document,
                inputs,
                source_dom_version,
                retain_paint,
            } => {
                let state = self.realtime_layout_state.as_ref().ok_or_else(|| {
                    LayoutError::source_contract(
                        "screen layout",
                        "layout policy changed during pass",
                    )
                })?;
                if pass.viewport != inputs.viewport
                    || self.dom_host().dom_version() != source_dom_version
                    || self.screen_layout_inputs(state)? != inputs
                {
                    return Err(LayoutError::source_contract(
                        "screen layout",
                        "source inputs or Document owners changed during layout",
                    ));
                }
                let images = pass.take_css_image_references();
                for input in &inputs.documents {
                    if let Some(member) = feedback.embedded.get_mut(&input.document) {
                        member.revisions = Some(input.revisions);
                    }
                }
                let embedded = std::mem::take(&mut feedback.embedded);
                let feedback = feedback.commit();
                self.publish_layout_pass_for_document(
                    document,
                    pass,
                    embedded,
                    retain_paint && state.has_screen_paint_consumers(),
                    Some(inputs.documents[0].revisions),
                );
                state.css_images_need_preparation.set(!images.is_empty());
                *state.css_images.borrow_mut() = images.into();
                self.did_publish_screen_layout(state, inputs, feedback, true);
            }
            LayoutPublication::Transient => {}
        }
        Ok(())
    }

    pub(crate) fn take_realtime_css_image_preparation(
        &self,
    ) -> Option<Rc<[LayoutCssImageReference<DomHandle>]>> {
        let state = self.realtime_layout_state.as_ref()?;
        (state.css_images_need_preparation.get()
            && crate::document_runtime::DocumentRuntime::css_image_fetch_enabled(self))
        .then(|| {
            state.css_images_need_preparation.set(false);
            state.css_images.borrow().clone()
        })
    }

    pub(crate) fn begin_screen_style_layout(&self, document: DomHandle) {
        self.style_engine.begin_screen_layout(document);
    }

    fn did_publish_screen_layout(
        &self,
        state: &RealtimeLayoutState,
        inputs: ScreenLayoutInputs,
        mut feedback: ScreenLayoutFeedback,
        complete: bool,
    ) {
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "screen_style_publication",
                documents = feedback.documents.len(),
                lazy_pseudo_owners = feedback.documents
                    .values()
                    .map(|document| document.lazy_pseudo_owners.len())
                    .sum::<usize>(),
            );
        }
        {
            let layout = self.document_layout_state.borrow();
            let main = self.document_handle();
            let main_was_solved = feedback.documents.contains_key(&main);
            #[cfg(test)]
            {
                *state.last_solved_documents.borrow_mut() =
                    feedback.documents.keys().copied().collect();
                let mut metrics = state.working_set_metrics.borrow_mut();
                metrics.retain(|document, _| {
                    !feedback.documents.contains_key(document)
                        && layout.latest_layout.member(*document).is_some()
                });
                metrics.extend(feedback.working_set_metrics);
            }
            for input in &inputs.documents {
                let document = input.document;
                if let Some(coverage) = feedback.documents.remove(&document) {
                    self.style_engine.publish_screen_styles(document, coverage);
                } else if complete && layout.latest_layout.member(document).is_none() {
                    self.style_engine
                        .publish_screen_styles(document, Default::default());
                }
            }
            let retain_main = layout.has_reusable_layout();
            // A child publication may refresh the main tree's scroll
            // projection while its retained world still has pending changes.
            if main_was_solved || !retain_main {
                self.dom_host()
                    .track_layout_changes(retain_main.then_some(main));
            }
        }
        // Verify all publications before admitting observers and deferred work.
        state.scroll_projection_dirty.set(false);
        if complete {
            *state.published.borrow_mut() = Some(inputs);
            crate::observer_runtime::did_publish_realtime_resize_observer_layout(self);
            self.did_publish_realtime_font_layout();
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn paint_current_screen_layout(
        &self,
        session: Option<&RendererScreencastPaintSession>,
        viewport: LayoutViewport,
        capture: moli_layout::PaintCaptureRequest,
        reason: LayoutFlushReason,
    ) -> Result<Option<moli_layout::PaintSnapshot>, LayoutError> {
        let Some(state) = &self.realtime_layout_state else {
            return Ok(None);
        };
        let document = self.document_handle();
        if viewport != self.layout_viewport_for_document(document) {
            return Ok(None);
        }
        if let Some(session) = session {
            state
                .screen_paint_consumers
                .attach(session, &self.document_layout_state);
        } else {
            let (full_paint, has_frames) = {
                let layout = self.document_layout_state.borrow();
                let Some((tree, retained)) = layout.retained_screen_paint(document) else {
                    return Ok(None);
                };
                (
                    retained.has_full_paint(),
                    tree.embedded_frames().next().is_some(),
                )
            };
            if full_paint && !state.has_screen_paint_consumers() {
                return Ok(None);
            }
            // A dirty one-shot capture with one Document can compute and paint
            // together. Embedded Documents can update and paint independently.
            if !has_frames && !full_paint && !self.realtime_screen_layout_is_current() {
                return Ok(None);
            }
        }
        self.ensure_current_screen_layout(reason)?;
        let paint_geometry =
            RefCell::new(HashMap::<DomHandle, crate::layout_renderer::SvgGeometry>::new());
        let snapshot = {
            let layout = self.document_layout_state.borrow();
            let Some((tree, retained)) = layout.retained_screen_paint(document) else {
                return Ok(None);
            };
            if session.is_some() && !retained.has_full_paint() {
                return Ok(None);
            }
            self.paint_retained_document(
                &layout.latest_layout,
                retained,
                tree,
                capture,
                None,
                &self.css_image_paint_snapshot(),
                &paint_geometry,
            )
        };
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(LayoutError::PaintProjectionNotRequested) => return Ok(None),
            Err(error) => return Err(error),
        };
        let geometry = paint_geometry.into_inner();
        if !geometry.is_empty() {
            let mut layout = self.document_layout_state.borrow_mut();
            for (root, scenes) in geometry {
                if let Some(document) = self.layout_document_for_source(root) {
                    layout.append_svg_geometry(document, root, scenes)?;
                }
            }
        }
        Ok(Some(snapshot))
    }

    #[cfg(feature = "devtools")]
    fn paint_retained_document(
        &self,
        layouts: &LatestLayoutTreeCache,
        retained: &RetainedLayoutWorld<DomHandle>,
        tree: &FrozenLayoutTree<DomHandle>,
        capture: PaintCaptureRequest,
        cull_rect: Option<LayoutRect>,
        images: &crate::native_bridge::CssImagePaintSnapshot,
        paint_geometry: &RefCell<HashMap<DomHandle, crate::layout_renderer::SvgGeometry>>,
    ) -> Result<PaintSnapshot, LayoutError> {
        let css_image = |root, url: &str| {
            self.layout_document_for_source(root)
                .map_or_else(moli_layout::LayoutCssImageState::default, |document| {
                    images.image(document, url)
                })
        };
        let replaced_image =
            |source, kind| crate::layout_renderer::native_replaced_image(self, source, kind);
        let inline_svg =
            |root,
             viewport,
             node,
             style: &moli_layout::ResolvedLayoutStyle,
             size,
             _input: Option<&moli_layout::InlineSvgInput<DomHandle>>| {
                let collect_geometry = tree.pending_svg_viewport(node).is_some();
                let (image, objects) = crate::layout_renderer::prepare_svg_paint(
                    self,
                    root,
                    viewport,
                    node,
                    style,
                    size,
                    collect_geometry,
                )
                .map_or_else(
                    || (None, Vec::new()),
                    |(image, objects)| (Some(image), objects),
                );
                if collect_geometry {
                    paint_geometry
                        .borrow_mut()
                        .entry(root)
                        .or_default()
                        .push((node, objects));
                }
                image
            };
        retained.paint(
            tree,
            capture,
            cull_rect,
            &css_image,
            &replaced_image,
            &inline_svg,
            &mut |frame, capture, cull_rect| {
                let Some(document) = self.child_browsing_context_document_handle(frame.source)
                else {
                    return Ok(None);
                };
                let Some(root) = self
                    .dom_host()
                    .dom()
                    .document_element_handle_for_document(document)
                else {
                    return Ok(None);
                };
                let placement = || {
                    let owner = self.current_child_document_task_owner(frame.source)?;
                    let child = layouts.member(document)?;
                    (child.owner == Some(owner)
                        && child.frame == Some(frame.source)
                        && child.tree.source_root() == root
                        && child.tree.viewport == frame.viewport)
                        .then_some((child.work.as_deref()?, child.tree.as_ref()))
                };
                let (work, child_tree) =
                    placement().ok_or(LayoutError::PaintProjectionNotRequested)?;
                self.paint_retained_document(
                    layouts,
                    work,
                    child_tree,
                    capture,
                    cull_rect,
                    images,
                    paint_geometry,
                )
                .map(Some)
            },
        )
    }

    /// Drop computation data without changing geometry or scheduling.
    fn clear_realtime_layout_working_sets(&self) {
        if let Some(_state) = &self.realtime_layout_state {
            self.document_layout_state
                .borrow_mut()
                .latest_layout
                .clear_work();
            self.dom_host().track_layout_changes(None);
            #[cfg(test)]
            _state.working_set_metrics.borrow_mut().clear();
        }
    }

    pub(super) fn retire_document_layout_publication(
        &self,
        document: DomHandle,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) {
        let mut layout = self.document_layout_state.borrow_mut();
        layout.latest_layout.retire_owner(document, owner);
        if document == self.document_handle() && !layout.has_reusable_layout() {
            self.dom_host().track_layout_changes(None);
        }
        #[cfg(test)]
        if let Some(state) = &self.realtime_layout_state {
            state.working_set_metrics.borrow_mut().remove(&document);
        }
    }

    /// Called at native source commits, before any callback can observe them.
    /// Legacy modes do not allocate state, advance revisions, or enqueue work.
    pub(crate) fn note_realtime_layout_input_change(&self) {
        self.dom_host().track_layout_changes(None);
        if let Some(state) = &self.realtime_layout_state {
            state.invalidate();
            self.request_realtime_rendering_opportunity();
        }
    }

    pub(super) fn note_realtime_document_layout_input_change(&self, document: DomHandle) {
        if self.realtime_layout_state.is_some()
            && (document == self.document_handle()
                || self
                    .child_browsing_context_host_for_document_handle(document)
                    .is_some())
        {
            if document == self.document_handle() {
                self.dom_host().track_layout_changes(None);
            }
            self.document_layout_state
                .borrow_mut()
                .invalidate_document_resources(document, self.document_handle());
            self.request_realtime_rendering_opportunity();
        }
    }

    pub(super) fn note_selection_paint_change(&self) {
        self.dom_host().track_layout_changes(None);
        #[cfg(feature = "devtools")]
        if self.realtime_layout_state.is_some() {
            let mut layout = self.document_layout_state.borrow_mut();
            layout.discard_screen_paint();
            layout.mark_visual_state_dirty();
        }
    }

    /// Scrolling changes the projection and lifecycle demand, but leaves the
    /// dimensions that were computed by the last layout pass intact.
    pub(crate) fn note_realtime_scroll_change(&self, target: Option<DomHandle>) {
        if let Some(state) = &self.realtime_layout_state {
            if let Some(target) = target {
                self.dom_host().note_tracked_scroll_target(target);
            }
            state.scroll_projection_dirty.set(true);
            self.invalidate_layout_projection();
            self.request_realtime_rendering_opportunity();
        }
    }

    pub(crate) fn retained_box_tree_changes(
        &self,
        document: DomHandle,
    ) -> Option<Vec<LayoutSourceChange<DomHandle>>> {
        let host = self.dom_host();
        let mut changes: Vec<_> = host
            .tracked_layout_targets(document)?
            .into_iter()
            .map(|(target, scroll_only)| {
                if scroll_only {
                    LayoutSourceChange::Scroll(target)
                } else {
                    LayoutSourceChange::Node(target)
                }
            })
            .collect();
        changes.extend(
            self.style_engine
                .screen_layout_style_targets(host, document)?
                .into_iter()
                .map(|(target, scope)| match scope {
                    StyleInvalidationScope::Element => LayoutSourceChange::ElementStyle(target),
                    StyleInvalidationScope::Subtree => LayoutSourceChange::Subtree(target),
                }),
        );
        Some(changes)
    }

    /// Public geometry and coordinate input share this policy decision.
    /// Explicitly sampled geometry continues to use the snapshot-only APIs.
    pub(crate) fn ensure_observable_layout(&self) -> Result<(), LayoutError> {
        match self.layout_policy {
            moli_page_types::LayoutPolicy::Mock | moli_page_types::LayoutPolicy::Lazy => {
                self.ensure_initial_layout()
            }
            moli_page_types::LayoutPolicy::Realtime => {
                self.ensure_current_screen_layout(LayoutFlushReason::SynchronousGeometry)
            }
        }
    }

    pub(crate) fn ensure_observable_document_layout(
        &self,
        document: DomHandle,
    ) -> Result<(), LayoutError> {
        if self.layout_policy.is_realtime() {
            self.ensure_screen_layout(LayoutFlushReason::SynchronousGeometry, Some(document))
        } else {
            self.ensure_observable_layout()
        }
    }

    fn screen_layout_inputs(
        &self,
        state: &RealtimeLayoutState,
    ) -> Result<ScreenLayoutInputs, LayoutError> {
        let non_dom = state.non_dom_revision.get().ok_or_else(|| {
            LayoutError::source_contract("screen layout", "source revision exhausted")
        })?;
        let layout = self.document_layout_state.borrow();
        let main = self.document_handle();
        let document_input = |document, dispatch_scope| DocumentLayoutInputs {
            document,
            frame: match dispatch_scope {
                OwnerDispatchScope::Child(frame) => Some(frame),
                _ => None,
            },
            root: self
                .dom_host()
                .dom()
                .document_element_handle_for_document(document),
            target: self.current_window_document_task_target_for_dispatch_scope(dispatch_scope),
            revisions: DocumentLayoutRevisions {
                dom: self.dom_host().document_layout_version(document),
                stylesheets: self
                    .style_engine
                    .source_set_generation_for_document(document),
                resources: layout.layout_resource_revision(document, main),
            },
        };
        let document = self.document_handle();
        let mut documents = vec![document_input(document, OwnerDispatchScope::Top)];
        documents.extend(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .filter(|frame| self.child_browsing_context_host_is_active(*frame))
                .filter_map(|frame| {
                    self.child_browsing_context_document_handle(frame)
                        .map(|document| document_input(document, OwnerDispatchScope::Child(frame)))
                }),
        );
        Ok(ScreenLayoutInputs {
            non_dom,
            viewport: self.layout_viewport_for_document(document),
            environment: StyloStyleEnvironment::from_emulated_media(self.emulated_media()),
            scrollbars_hidden: self.scrollbars_hidden,
            documents,
        })
    }

    pub(super) fn ensure_current_screen_layout(
        &self,
        reason: LayoutFlushReason,
    ) -> Result<(), LayoutError> {
        self.ensure_screen_layout(reason, None)
    }

    fn ensure_screen_layout(
        &self,
        reason: LayoutFlushReason,
        requested: Option<DomHandle>,
    ) -> Result<(), LayoutError> {
        if self.layout_pass_active.get() {
            return Err(LayoutError::ReentrantLayoutPass);
        }
        let state = self
            .realtime_layout_state
            .as_ref()
            .expect("Realtime policy installs its document state");
        let inputs = self.screen_layout_inputs(state)?;
        let document = self.document_handle();
        let resolve_style_changes = self.has_screen_style_invalidations(&inputs);
        if resolve_style_changes {
            self.prepare_current_screen_styles(&inputs);
        }
        let inline_style_update = resolve_style_changes
            && self.published_layout_matches_inline_style_update(state, &inputs);
        if (self.screen_layout_matches_inputs(state, &inputs) || inline_style_update)
            && (!resolve_style_changes || self.screen_styles_allow_layout_reuse(&inputs))
            && (inputs.documents[0].root.is_none()
                || !state.scroll_projection_dirty.get()
                || self.refresh_published_scroll_projection()?
                    != ScrollProjectionRefresh::Unavailable)
        {
            if resolve_style_changes {
                self.document_layout_state
                    .borrow_mut()
                    .clear_inline_svg_content();
                for document in &inputs.documents {
                    self.style_engine
                        .consume_screen_style_work(document.document);
                }
            }
            if inline_style_update {
                if let Some(member) = self
                    .document_layout_state
                    .borrow_mut()
                    .latest_layout
                    .main_mut()
                {
                    member.revisions = Some(inputs.documents[0].revisions);
                }
                *state.published.borrow_mut() = Some(inputs);
                self.dom_host().track_layout_changes(Some(document));
            }
            state.scroll_projection_dirty.set(false);
            return Ok(());
        }

        // Native invalidation/geometry only: no input dispatch, callbacks,
        // network admission, or nested event-loop checkpoint at this boundary.
        if !resolve_style_changes {
            self.prepare_current_screen_styles(&inputs);
        }
        let publication = self.prepare_current_screen_publication(state, document, inputs);
        let LayoutPublication::CurrentScreen {
            inputs,
            source_dom_version,
            retain_paint,
            ..
        } = publication.0
        else {
            unreachable!("prepared a current screen publication")
        };
        if inputs.documents[0].root.is_none() {
            if self.dom_host().dom_version() != source_dom_version
                || self.screen_layout_inputs(state)? != inputs
            {
                return Err(LayoutError::source_contract(
                    "screen layout",
                    "source inputs or Document owners changed during layout",
                ));
            }
            // Publish an empty result and retire the previous geometry.
            self.clear_layout_rect_cache();
            self.document_layout_state
                .borrow_mut()
                .clear_latest_layout();
            state.clear_publication();
            self.did_publish_screen_layout(state, inputs, ScreenLayoutFeedback::default(), true);
            return Ok(());
        };
        self.update_screen_documents(
            state,
            inputs,
            source_dom_version,
            retain_paint,
            reason,
            requested,
        )
    }

    pub(crate) fn has_published_realtime_screen_layout(&self) -> bool {
        self.realtime_layout_state
            .as_ref()
            .is_some_and(|state| state.published.borrow().is_some())
    }

    pub(crate) fn realtime_screen_layout_is_current(&self) -> bool {
        let Some(state) = &self.realtime_layout_state else {
            return false;
        };
        if !state
            .published
            .borrow()
            .as_ref()
            .is_some_and(|published| Some(published.non_dom) == state.non_dom_revision.get())
        {
            return false;
        }
        self.screen_layout_inputs(state).is_ok_and(|inputs| {
            self.screen_layout_matches_inputs(state, &inputs)
                && !self.has_screen_style_invalidations(&inputs)
        })
    }

    fn screen_layout_matches_inputs(
        &self,
        state: &RealtimeLayoutState,
        inputs: &ScreenLayoutInputs,
    ) -> bool {
        inputs.permits_reuse()
            && state.published.borrow().as_ref() == Some(inputs)
            && (inputs.documents[0].root.is_none()
                || self
                    .document_layout_state
                    .borrow()
                    .latest_layout(self.document_handle())
                    .is_some())
    }

    fn published_layout_matches_inline_style_update(
        &self,
        state: &RealtimeLayoutState,
        inputs: &ScreenLayoutInputs,
    ) -> bool {
        let document = self.document_handle();
        if inputs.documents.len() != 1
            || !inputs.permits_reuse()
            || !self
                .dom_host()
                .tracked_layout_changes_are_inline_style_only(document)
            || !self.document_layout_state.borrow().has_reusable_layout()
        {
            return false;
        }
        let published = state.published.borrow();
        let Some(published) = published
            .as_ref()
            .filter(|previous| previous.documents.len() == 1)
        else {
            return false;
        };
        let previous_document = &published.documents[0];
        let current = &inputs.documents[0];
        published.viewport == inputs.viewport
            && published.environment == inputs.environment
            && published.scrollbars_hidden == inputs.scrollbars_hidden
            && previous_document.document == current.document
            && previous_document.target == current.target
            && previous_document.root == current.root
            && previous_document.revisions.stylesheets == current.revisions.stylesheets
            && previous_document.revisions.resources == current.revisions.resources
    }

    fn has_screen_style_invalidations(&self, inputs: &ScreenLayoutInputs) -> bool {
        inputs.documents.iter().any(|document| {
            self.style_engine
                .has_screen_style_invalidation(document.document)
        })
    }

    fn screen_styles_allow_layout_reuse(&self, inputs: &ScreenLayoutInputs) -> bool {
        let supported_damage = if inputs.documents.len() == 1
            && self.document_layout_state.borrow().has_reusable_layout()
        {
            ServoRestyleDamage::RECALCULATE_OVERFLOW
        } else {
            ServoRestyleDamage::empty()
        };
        if !inputs.documents.iter().all(|document| {
            let Some(restyles) = self.style_engine.screen_restyle_targets(
                self.dom_host(),
                document.document,
                supported_damage,
            ) else {
                return false;
            };
            restyles.targets.is_empty()
                || screen_targets_allow_layout_reuse(
                    self,
                    document.document,
                    restyles.targets,
                    restyles.after,
                    supported_damage,
                )
        }) {
            return false;
        }
        if supported_damage.is_empty() {
            return true;
        }

        let document = self.document_handle();
        let Some(updates) = self
            .style_engine
            .screen_projection_style_updates(document, supported_damage)
        else {
            return false;
        };
        if updates.styles.is_empty() {
            return true;
        }
        if ServoRestyleDamage::REPAINT.contains(updates.damage) {
            return self
                .document_layout_state
                .borrow_mut()
                .update_repaint_styles(updates.styles);
        }

        let reprojected = self
            .document_layout_state
            .borrow_mut()
            .update_screen_style_projection(updates.styles, |source| {
                crate::layout_renderer::native_scroll_offset(self.dom_host(), source)
            });
        if reprojected {
            self.clear_layout_rect_cache();
        }
        reprojected
    }

    fn prepare_current_screen_styles(&self, inputs: &ScreenLayoutInputs) {
        for document in &inputs.documents {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(
                document.document,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_revision_exhaustion_does_not_alias_an_old_input() {
        let state = RealtimeLayoutState::default();
        state.non_dom_revision.set(Some(u64::MAX));
        state.invalidate();
        assert_eq!(state.non_dom_revision.get(), None);
        state.invalidate();
        assert_eq!(state.non_dom_revision.get(), None);
        state.reset();
        assert_eq!(state.non_dom_revision.get(), Some(0));
    }
}
