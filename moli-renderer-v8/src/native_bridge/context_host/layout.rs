use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;
use moli_layout::{
    DocumentLayoutServices, FramePlacement, FrozenLayoutTree, GeometryProvider, LayoutAnswers,
    LayoutError, LayoutFlushReason, LayoutPassRequest, LayoutPassResult, LayoutPoint, LayoutPseudo,
    LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutSize, LayoutTransform2D,
    LayoutViewport,
};
use moli_page_types::LayoutPolicy;
use moli_selector::QueryContainerSizes;

#[cfg(feature = "devtools")]
use super::layout_snapshot::PublishedFrameGeometry;
use super::layout_state::InferredFrameStyleViewportCacheKey;
use super::{LayoutPublicationRequest, PageScriptHost};
use crate::{
    css_resource_urls::{
        CompletedStylesheetWebFont, StylesheetLoadBlockingResource, StylesheetSubresourceRequest,
    },
    document_runtime::DomHandle,
    layout_renderer::{
        DocumentLayoutPublication, FrozenContainerSizes, LayoutInputRetention, LayoutPassFeedback,
        PublishedDocumentLayout, SvgViewportSample, SvgViewportSampleKey,
        layout_viewport_for_surface,
    },
    native_bridge::{
        animation::css::{awaits_first_css_lifecycle_scan, note_new_layout},
        element::iframe_handle_viewport,
    },
    script_vm::web_fonts::DocumentWebFontCompletion,
    style_engine::{StyleViewport, StyloStyleEnvironment},
};

/// Invalidation required by a changed native input. Publication is a separate
/// owner decision; these changes retain the last frozen layout for readers.
#[derive(Clone, Copy)]
pub(crate) enum LayoutInputChange {
    /// Media and viewport changes invalidate computed styles through Stylo.
    StyleEnvironment,
    /// A native UI or interaction change requires a fresh screen projection.
    Projection,
}

/// Selects the layout input that a geometry consumer may sample.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutQueryMode {
    Observable,
    Published,
}

struct FrameLayoutPublication {
    // Full layout publication publishes the constraints used for child layout.
    // An absent entry leaves the prior viewport alone. A visited frame
    // without a box records None so publication can apply the layout policy.
    viewports: Option<HashMap<DomHandle, Option<LayoutViewport>>>,
    #[cfg(feature = "devtools")]
    geometry: PublishedFrameGeometry,
}

impl FrameLayoutPublication {
    fn collect<'a>(
        &mut self,
        host: &PageScriptHost,
        document: DomHandle,
        tree: &FrozenLayoutTree<DomHandle>,
        member: &impl Fn(DomHandle) -> Option<&'a PublishedDocumentLayout>,
        frames_by_document: &HashMap<DomHandle, HashSet<DomHandle>>,
        #[cfg(feature = "devtools")] root_to_viewport: Option<LayoutTransform2D>,
    ) {
        let Some(frames) = frames_by_document.get(&document) else {
            return;
        };
        let realtime = host.layout_policy().is_realtime();
        let mut owner_boxes: HashMap<_, _> = tree
            .embedded_frames()
            .filter(|placement| frames.contains(&placement.source))
            .map(|placement| {
                (
                    placement.source,
                    (placement.parent_box(), placement.viewport),
                )
            })
            .collect();
        if !realtime && owner_boxes.len() < frames.len() {
            // Lazy can omit the child layout of a zero-sized frame. A live
            // captured pointer still has a content origin in the parent.
            for layout_box in &tree.boxes {
                if let Some(frame) = layout_box.principal_source
                    && frames.contains(&frame)
                {
                    owner_boxes.entry(frame).or_insert_with(|| {
                        let geometry = &layout_box.geometry;
                        let content = geometry.content_box;
                        let viewport = LayoutViewport::for_embedded_content(
                            LayoutSize::new(content.width, content.height),
                            tree.viewport.device_pixel_ratio,
                        );
                        (geometry.id, viewport)
                    });
                }
            }
        }
        for &frame in frames {
            let placement = owner_boxes.get(&frame);
            let child_viewport = placement.map(|&(_, viewport)| viewport);
            if let Some(viewports) = &mut self.viewports {
                viewports.insert(frame, child_viewport);
            }
            let Some(child_document) = host.child_browsing_context_document_handle(frame) else {
                continue;
            };
            #[cfg(feature = "devtools")]
            let child_transform = root_to_viewport
                .zip(placement.and_then(|&(id, _)| tree.frame_placement(id)?.parent_to_child()))
                .map(|(parent, child)| child.concatenate(parent))
                .filter(|transform| transform.is_finite());
            #[cfg(feature = "devtools")]
            if let Some(transform) = child_transform
                && let Some(owner) = host.current_window_document_task_target_for_dispatch_scope(
                    super::OwnerDispatchScope::Child(frame),
                )
            {
                self.geometry.insert(child_document, owner, transform);
            }
            // The parent can supply this frame's origin before the child's
            // layout is current. Descendants need the child's matching tree.
            if let Some(child) = member(child_document).filter(|child| {
                child.frame == Some(frame)
                    && child_viewport == Some(child.tree.viewport)
                    && host.layout_member_is_live(child_document, child)
            }) {
                self.collect(
                    host,
                    child_document,
                    &child.tree,
                    member,
                    frames_by_document,
                    #[cfg(feature = "devtools")]
                    child_transform,
                );
            }
        }
    }
}

/// Resets the entry flag on every return path, including unwinding.
///
/// This is a synchronous ownership guard, not a generation or a retry fence.
pub(super) struct ActiveLayoutPass<'a> {
    active: &'a std::cell::Cell<bool>,
}

impl<'a> ActiveLayoutPass<'a> {
    pub(super) fn enter(active: &'a std::cell::Cell<bool>) -> Result<Self, LayoutError> {
        if active.replace(true) {
            return Err(LayoutError::ReentrantLayoutPass);
        }
        Ok(Self { active })
    }
}

impl Drop for ActiveLayoutPass<'_> {
    fn drop(&mut self) {
        self.active.set(false);
    }
}

/// The elements and pseudo-elements with a box in the last layout of each document.
pub(super) type LayoutBoxes = HashMap<DomHandle, HashSet<(DomHandle, Option<LayoutPseudo>)>>;

/// Keeps the previous boxes readable while a pass replaces the last layout.
pub(super) struct BoxesBeforeLayoutPass<'a>(&'a RefCell<Option<LayoutBoxes>>);

impl Drop for BoxesBeforeLayoutPass<'_> {
    fn drop(&mut self) {
        self.0.take();
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutSnapshotCacheObservability {
    pub(crate) hits: u64,
    pub(crate) misses: u64,
    pub(crate) publishes: u64,
    pub(crate) cached: Option<(DomHandle, moli_layout::LayoutTreeRetentionMetrics)>,
}

impl PageScriptHost {
    pub(crate) fn set_layout_policy(&mut self, policy: moli_page_types::LayoutPolicy) {
        if self.layout_policy == policy && policy.is_realtime() {
            return;
        }
        // The scheduler and its ticket survive configuration. Leaving
        // Realtime still requires its layout and font consumers to be idle.
        assert!(
            self.realtime_layout_state.as_ref().is_none_or(|state| self
                .rendering
                .frame
                .borrow()
                .is_idle()
                && self.rendering.animation_frames.borrow().is_empty()
                && state.font_readiness.borrow().is_idle()),
            "layout policy can change only at an idle realtime boundary"
        );
        if !policy.uses_real_layout() {
            self.document_layout_state
                .borrow_mut()
                .clear_latest_layout();
        }
        if self.layout_policy != policy {
            let mut state = self.document_layout_state.borrow_mut();
            state.latest_layout.clear_work();
            self.dom_host().track_layout_changes(None);
            self.realtime_layout_state = policy.is_realtime().then(Box::default);
        }
        self.layout_policy = policy;
        self.initialize_realtime_document_fonts();
        self.request_realtime_rendering_opportunity();
    }

    pub(super) fn retire_page_presentation(&self) {
        self.document_layout_state
            .borrow_mut()
            .clear_latest_layout();
        if let Some(realtime) = &self.realtime_layout_state {
            self.dom_host().track_layout_changes(None);
            realtime.clear_publication();
        }
        self.layout_rect_cache.take();
        self.layout_flow_top_cache.take();
        self.layout_mock_rendered_element_cache.take();
        self.layout_preceding_flow_count_cache.take();
        self.layout_flow_prefix_cursor_cache.take();
        self.style_engine.clear_presentation();
    }

    pub(crate) const fn layout_policy(&self) -> moli_page_types::LayoutPolicy {
        self.layout_policy
    }

    pub(crate) fn set_scrollbars_hidden(&mut self, hidden: bool) -> bool {
        let changed = self.scrollbars_hidden != hidden;
        if changed {
            self.scrollbars_hidden = hidden;
            self.invalidate_layout_inputs(LayoutInputChange::Projection);
        }
        changed
    }

    pub(crate) fn invalidate_layout_inputs(&self, change: LayoutInputChange) {
        self.note_realtime_layout_input_change();
        match change {
            LayoutInputChange::StyleEnvironment => self
                .style_engine
                .bump_target_context_epoch_for_document(self.document_handle()),
            LayoutInputChange::Projection => self.invalidate_layout_projection(),
        }
    }

    /// Whether the last layout had a box for an element or its pseudo-element.
    /// `None` without a layout of its document. A pass that replaces the layout
    /// has kept the boxes of the documents that need this answer.
    pub(in crate::native_bridge) fn had_box_in_last_layout(
        &self,
        handle: DomHandle,
        pseudo: Option<LayoutPseudo>,
    ) -> Option<bool> {
        let document = self.dom_host().owner_document_handle(handle)?;
        if let Some(boxes) = &*self.boxes_before_layout_pass.borrow() {
            return Some(boxes.get(&document)?.contains(&(handle, pseudo)));
        }

        let state = self.document_layout_state.try_borrow().ok()?;
        let main_layout = &state.latest_layout.main;
        if let Some(has_box) = main_layout.has_measured_box(document, handle, pseudo) {
            return Some(has_box);
        }

        let tree = state.latest_layout(document)?;
        Some(match pseudo {
            Some(pseudo) => tree.has_pseudo_box_for_source(handle, pseudo),
            None => tree.principal_box_for_source(handle).is_some(),
        })
    }

    /// Whether the last layout had a box for anything inside of an element,
    /// its pseudo-elements included.
    pub(in crate::native_bridge) fn had_box_inside_in_last_layout(
        &self,
        container: DomHandle,
    ) -> bool {
        let host = self.dom_host();
        let Some(document) = host.owner_document_handle(container) else {
            return false;
        };
        let is_inside = |(source, _): (DomHandle, Option<LayoutPseudo>)| {
            std::iter::successors(Some(source), |&node| host.flat_tree_parent(node))
                .any(|node| node == container)
        };

        if let Some(boxes) = &*self.boxes_before_layout_pass.borrow() {
            return boxes
                .get(&document)
                .is_some_and(|boxes| boxes.iter().copied().any(is_inside));
        }

        let Ok(state) = self.document_layout_state.try_borrow() else {
            return false;
        };
        if let Some(measured) = state.latest_layout.main.unpublished_measurement(document) {
            return measured.box_sources().any(is_inside);
        }
        state
            .latest_layout(document)
            .is_some_and(|tree| tree.box_sources().any(is_inside))
    }

    /// Only a document whose first animation scan is still to come asks for its
    /// previous boxes, so an ordinary pass copies nothing.
    pub(super) fn keep_boxes_before_layout_pass(&self) -> BoxesBeforeLayoutPass<'_> {
        let mut boxes = LayoutBoxes::new();
        {
            let state = self.document_layout_state.borrow();
            let layout = &state.latest_layout;
            for (document, member) in layout.members() {
                if awaits_first_css_lifecycle_scan(self, document) {
                    boxes.insert(document, member.tree.box_sources().collect());
                }
            }

            let document = self.document_handle();
            if let Some(measured) = layout.main.unpublished_measurement(document)
                && awaits_first_css_lifecycle_scan(self, document)
            {
                boxes.insert(document, measured.box_sources().collect());
            }
        }
        self.boxes_before_layout_pass.replace(Some(boxes));

        BoxesBeforeLayoutPass(&self.boxes_before_layout_pass)
    }

    pub(crate) fn invalidate_layout_projection(&self) {
        self.clear_layout_rect_cache();
        self.document_layout_state
            .borrow_mut()
            .mark_visual_state_dirty();
    }

    pub(crate) const fn scrollbars_hidden(&self) -> bool {
        self.scrollbars_hidden
    }

    pub(crate) fn active_layout_document_handles(&self) -> Vec<DomHandle> {
        let mut documents = vec![self.document_handle()];
        documents.extend(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .filter(|frame| self.child_browsing_context_host_is_active(*frame))
                .filter_map(|frame| self.child_browsing_context_document_handle(frame)),
        );
        documents.sort_by_key(|document| document.index());
        documents.dedup();
        documents
    }

    pub(crate) fn visual_state_generation(&self) -> u64 {
        self.document_layout_state
            .borrow()
            .visual_state_generation()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn visual_state_token(
        &self,
        document: crate::runtime::RendererDocumentLifecycleIdentity,
        viewport: moli_layout::PaintViewport,
        base_background_color: [u8; 4],
    ) -> crate::runtime::RendererVisualStateToken {
        crate::runtime::RendererVisualStateToken::new(
            document,
            self.dom_host().dom_version(),
            self.style_engine
                .visual_style_input_generations(self.active_layout_document_handles()),
            self.visual_state_generation(),
            self.visual_resource_generation(),
            viewport,
            base_background_color,
        )
    }

    pub(crate) fn layout_document_for_source(&self, source: DomHandle) -> Option<DomHandle> {
        self.dom_host().owner_document_handle(source)
    }

    pub(crate) fn layout_frame_for_document(&self, document: DomHandle) -> Option<DomHandle> {
        if document == self.document_handle() {
            return None;
        }
        // A warm read can use the layout slot's frame after verifying its live
        // Document. During recursive paint the slot can be temporarily lent out.
        self.document_layout_state
            .try_borrow()
            .ok()
            .and_then(|state| state.latest_layout.member(document)?.frame)
            .filter(|&frame| {
                self.child_browsing_contexts.contains_key(&frame)
                    && self.child_browsing_context_document_handle(frame) == Some(document)
            })
            .or_else(|| self.child_browsing_context_host_for_document_handle(document))
    }

    pub(crate) fn layout_viewport_for_document(&self, document: DomHandle) -> LayoutViewport {
        let surface = self.viewport_surface().unwrap_or_default();
        if document == self.document_handle() {
            return layout_viewport_for_surface(surface);
        }

        let child_viewport = self
            .layout_frame_for_document(document)
            .and_then(|frame| iframe_handle_viewport(self, frame));
        LayoutViewport::new(
            child_viewport
                .and_then(|viewport| viewport.width)
                .map(css_viewport_dimension)
                .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.inner_width as u32),
            child_viewport
                .and_then(|viewport| viewport.height)
                .map(css_viewport_dimension)
                .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.inner_height as u32),
            surface.device_pixel_ratio as f32,
        )
    }

    /// Returns the last exact used content viewport published by the iframe's
    /// parent layout. A non-blocking borrow is intentional: child style
    /// resolution can run while the document layout state is already lent to
    /// a recursive paint pass, in which case the caller uses its ordinary
    /// authored-style fallback.
    pub(crate) fn frame_viewport(&self, frame: DomHandle) -> Option<LayoutViewport> {
        self.document_layout_state
            .try_borrow()
            .ok()?
            .frame_viewport(frame)
    }

    pub(crate) fn invalidate_mock_frame_viewports(
        &self,
        frames: impl IntoIterator<Item = DomHandle>,
    ) {
        if self.layout_policy != LayoutPolicy::Mock {
            return;
        }
        let frames = frames.into_iter().collect::<Vec<_>>();
        if frames.is_empty() {
            return;
        }
        let changed = {
            let mut state = self.document_layout_state.borrow_mut();
            let changed =
                state.update_frame_viewports(frames.into_iter().map(|frame| (frame, None)));
            state.clear_latest_layout();
            changed
        };
        if changed {
            self.style_viewport_generation
                .set(self.style_viewport_generation.get().saturating_add(1));
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn style_viewport_generation(&self) -> u64 {
        self.style_viewport_generation.get()
    }

    /// Marks the exact style environment selected by an active layout pass
    /// before that pass reads the Document's styles.
    ///
    /// An embedded Document's persistent frame viewport is published only
    /// after the recursive pass succeeds. Advancing this input generation
    /// first also distinguishes an explicit main-Document capture viewport
    /// or media from ordinary DOM APIs selecting conflicting implicit inputs.
    /// This observation epoch does not invalidate canonical screen geometry or
    /// schedule lifecycle work: the live source inputs have not changed.
    pub(crate) fn note_layout_style_environment(
        &self,
        document: DomHandle,
        viewport: StyleViewport,
        environment_override: Option<StyloStyleEnvironment>,
    ) {
        let matches_cached = if document == self.document_handle() {
            viewport == self.style_viewport()
        } else {
            self.child_browsing_context_host_for_document_handle(document)
                .and_then(|frame| self.frame_viewport(frame))
                .is_some_and(|cached| {
                    viewport.width == Some(f64::from(cached.css_width))
                        && viewport.height == Some(f64::from(cached.css_height))
                })
        };
        let different_media = environment_override.is_some_and(|environment| {
            environment != StyloStyleEnvironment::from_emulated_media(self.emulated_media())
        });
        if !matches_cached || different_media {
            self.style_viewport_generation
                .set(self.style_viewport_generation.get().saturating_add(1));
        }
    }

    pub(crate) fn inferred_frame_style_viewport(
        &self,
        frame: DomHandle,
        parent_document: DomHandle,
        parent_viewport: StyleViewport,
        compute: impl FnOnce() -> StyleViewport,
    ) -> StyleViewport {
        let key = InferredFrameStyleViewportCacheKey {
            dom_version: self.dom_host().dom_version(),
            parent_style_epoch: self
                .style_engine
                .target_context_epoch_for_document(parent_document),
            parent_viewport,
            environment: StyloStyleEnvironment::from_emulated_media(self.emulated_media()),
        };
        if let Ok(mut state) = self.document_layout_state.try_borrow_mut()
            && let Some(viewport) = state.inferred_frame_style_viewport(frame, key)
        {
            return viewport;
        }
        let viewport = compute();
        if let Ok(mut state) = self.document_layout_state.try_borrow_mut() {
            state.publish_inferred_frame_style_viewport(frame, key, viewport);
        }
        viewport
    }

    #[cfg(test)]
    pub(crate) fn inferred_frame_style_viewport_cache_observability(&self) -> (u64, u64, usize) {
        self.document_layout_state
            .borrow()
            .inferred_frame_style_viewport_cache_observability()
    }

    /// Lazily publishes a missing screen layout for this main Document.
    ///
    /// Every consumer shares the same recursive tree. Missing nodes or newly
    /// navigated frames in an existing tree must not refresh the whole page.
    pub(crate) fn ensure_initial_layout(&self) -> Result<(), LayoutError> {
        if !self.layout_policy.uses_real_layout() {
            return Ok(());
        }
        if self.layout_pass_active.get() {
            return Err(LayoutError::ReentrantLayoutPass);
        }
        let document = self.document_handle();
        if self
            .document_layout_state
            .borrow()
            .latest_layout(document)
            .is_some()
        {
            return Ok(());
        }
        let request = LayoutPassRequest::new(
            self.layout_viewport_for_document(document),
            moli_layout::LayoutFlushReason::SynchronousGeometry,
        );
        let publication = self.prepare_layout_publication(
            document,
            request.viewport,
            LayoutPublicationRequest::Screen,
        )?;
        let (pass, feedback) = self
            .build_layout_pass_for_document_in_environment(
                document,
                publication.layout_request(request),
                None,
                publication.input_retention(self.layout_policy),
            )?
            .ok_or(LayoutError::NoLayoutRoot)?;
        self.finish_layout_publication(publication, pass, feedback)
    }

    /// FontFace and Canvas use the document's font service without requesting a
    /// layout pass or changing the frozen synchronous DOM geometry snapshot.
    pub(crate) fn with_font_services<T>(
        &self,
        document: DomHandle,
        consume: impl FnOnce(&mut DocumentLayoutServices) -> T,
    ) -> T {
        let services = self
            .layout_services_for_document(document)
            .expect("font services need an accessible Document layout slot");
        consume(&mut services.borrow_mut())
    }

    pub(crate) fn invalidate_document_font_layout(&self, document: DomHandle) {
        if document != self.document_handle()
            && self
                .child_browsing_context_host_for_document_handle(document)
                .is_none()
        {
            return;
        }
        // A real font registration change invalidates sampled glyph advances.
        // Unchanged registration and read-only projections retain the tree.
        self.note_realtime_document_layout_input_change(document);
        self.note_realtime_font_loading(document);
        self.queue_realtime_font_readiness(document);
        self.clear_layout_rect_cache();
        if !self.layout_policy().is_realtime() {
            self.document_layout_state
                .borrow_mut()
                .clear_latest_layout();
        }
    }

    pub(crate) fn replace_layout_container_sizes(
        &self,
        document: DomHandle,
        sizes: QueryContainerSizes,
    ) -> Option<QueryContainerSizes> {
        self.style_engine
            .replace_layout_container_sizes(self.dom_host(), document, sizes)
    }

    #[cfg(test)]
    pub(crate) fn build_layout_pass_for_document(
        &self,
        document: DomHandle,
        request: LayoutPassRequest,
    ) -> Result<Option<LayoutPassResult<DomHandle>>, LayoutError> {
        use crate::layout_renderer::LayoutInputRetention;
        let inputs = if self.layout_policy == moli_page_types::LayoutPolicy::Lazy {
            LayoutInputRetention::Frozen
        } else {
            LayoutInputRetention::Transient
        };
        self.build_layout_pass_for_document_in_environment(document, request, None, inputs)
            .map(|pass| pass.map(|(layout, _)| layout))
    }

    #[cfg(test)]
    pub(crate) fn has_retained_layout_for_test(&self) -> bool {
        self.document_layout_state.borrow().has_reusable_layout()
    }

    pub(crate) fn build_layout_pass_for_document_in_environment(
        &self,
        document: DomHandle,
        request: LayoutPassRequest,
        environment_override: Option<StyloStyleEnvironment>,
        inputs: crate::layout_renderer::LayoutInputRetention,
    ) -> Result<Option<(LayoutPassResult<DomHandle>, LayoutPassFeedback<'_>)>, LayoutError> {
        let Some(root) = self
            .dom_host()
            .dom()
            .document_element_handle_for_document(document)
        else {
            return Ok(None);
        };
        let _active = ActiveLayoutPass::enter(&self.layout_pass_active)?;
        let _previous_boxes = self.keep_boxes_before_layout_pass();
        let realtime_screen = inputs == LayoutInputRetention::Realtime;
        let mut feedback = LayoutPassFeedback::new(self, realtime_screen);
        let (retained, measured) = if realtime_screen {
            self.take_screen_capture_layout(request, &mut feedback)?
        } else {
            (None, None)
        };
        let pass = {
            let mut state = self.document_layout_state.borrow_mut();
            state.retain_live_embedded_document_services(|candidate| {
                self.child_browsing_context_host_for_document_handle(candidate)
                    .is_some()
            });
            state.with_services_for_document(
                document,
                self.document_handle(),
                |services, embedded_document_services| {
                    crate::layout_renderer::build_native_layout_pass(
                        self,
                        root,
                        services,
                        embedded_document_services,
                        request,
                        environment_override,
                        inputs,
                        &mut feedback,
                        retained,
                        measured,
                    )
                },
            )?
        };
        self.record_layout_pass(pass.metrics);
        feedback.validate_geometry(&pass.tree)?;
        Ok(Some((pass, feedback)))
    }

    pub(super) fn record_layout_pass(&self, metrics: moli_layout::LayoutPassMetrics) {
        self.completed_layout_pass_count
            .set(self.completed_layout_pass_count.get().saturating_add(1));
        self.completed_layout_pass_time.set(
            self.completed_layout_pass_time
                .get()
                .saturating_add(metrics.elapsed),
        );
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "layout_pass",
                reason = ?metrics.reason,
                total_us = metrics.elapsed.as_micros(),
                box_tree_us = metrics.box_tree_elapsed.as_micros(),
                list_marker_us = metrics.list_marker_elapsed.as_micros(),
                form_control_us = metrics.form_control_elapsed.as_micros(),
                inline_preparation_us = metrics.inline_preparation_elapsed.as_micros(),
                numeric_layout_us = metrics.numeric_layout_elapsed.as_micros(),
                numeric_first_pass_us = metrics.numeric_first_pass_elapsed.as_micros(),
                numeric_followup_passes_us = metrics.numeric_followup_passes_elapsed.as_micros(),
                overflow_detection_us = metrics.overflow_detection_elapsed.as_micros(),

                embedded_frame_us = metrics.embedded_frame_elapsed.as_micros(),
                projection_us = metrics.projection_elapsed.as_micros(),
                numeric_layout_pass_count = metrics.numeric_layout_pass_count,
                subtree_layout_root_count = metrics.subtree_layout_root_count,
                box_count = metrics.box_count,
                retained_box_count = metrics.retained_box_count,
                pruned_source_count = metrics.pruned_source_count,
                retained_embedded_box_count = metrics.retained_embedded_box_count,
                retained_numeric_layout_hits = metrics.retained_numeric_layout_hits,
                retained_numeric_tree = metrics.retained_numeric_tree,
                reused_inline_contexts = metrics.reused_inline_contexts,
                reused_overflow_projection = metrics.reused_overflow_projection,
                fragment_count = metrics.fragment_count,
                paint_event_count = metrics.paint_event_count,
                paint_culled_event_count = metrics.paint_culled_event_count,
                paint_text_line_count = metrics.paint_text_line_count,
                paint_culled_text_line_count = metrics.paint_culled_text_line_count,
                paint_operation_count = metrics.paint_operation_count,
                fallback_count = metrics.fallback_count,
            );
        }
    }

    pub(super) fn publish_legacy_layout_pass(
        &self,
        document: DomHandle,
        mut pass: LayoutPassResult<DomHandle>,
        mut embedded: HashMap<DomHandle, DocumentLayoutPublication>,
        mut container_sizes: FrozenContainerSizes,
    ) {
        let metrics = pass.metrics;
        let viewport = pass.viewport;
        let work = pass.take_retained_layout();
        let mut main = DocumentLayoutPublication::new(
            None,
            self.current_main_document_task_owner(),
            pass.into_tree(),
            work,
            None,
        );
        main.geometry.frozen_container_sizes = container_sizes.remove(&document);
        for (document, publication) in &mut embedded {
            publication.geometry.frozen_container_sizes = container_sizes.remove(document);
        }
        {
            let mut state = self.document_layout_state.borrow_mut();
            state.latest_layout.publish(document, main, embedded);
            state.discard_full_screen_paint();
            for (document, member) in state.latest_layout.members() {
                self.accept_image_layout(document, &member.tree);
                note_new_layout(self, document);
            }
        }
        self.finish_layout_geometry_publication(document, viewport, Some(metrics), true);
    }

    pub(super) fn finish_layout_geometry_publication(
        &self,
        document: DomHandle,
        pass_viewport: LayoutViewport,
        metrics: Option<moli_layout::LayoutPassMetrics>,
        frame_placements_changed: bool,
    ) {
        #[cfg(feature = "devtools")]
        {
            let state = self.document_layout_state.borrow();
            self.note_wheel_scroll_target_layout(document, |candidate| {
                state.latest_layout(candidate)
            });
        }
        if frame_placements_changed {
            self.publish_frame_layout_geometry(document, pass_viewport);
        }
        if let Some(metrics) = metrics {
            self.last_layout_pass_metrics.set(Some(metrics));
        }
        self.layout_snapshot_cache_publishes
            .set(self.layout_snapshot_cache_publishes.get().saturating_add(1));
    }

    fn publish_frame_layout_geometry(&self, document: DomHandle, pass_viewport: LayoutViewport) {
        let live_frames = self.child_browsing_context_handles_in_document_order();
        let frames = {
            let state = self.document_layout_state.borrow();
            let tree = state
                .latest_layout(document)
                .expect("published Document has its local tree");
            self.collect_frame_layout_publication(
                document,
                tree,
                |candidate| state.latest_layout.member(candidate),
                &live_frames,
                true,
            )
        };
        let placed_viewports = frames
            .viewports
            .expect("full layout publication collects frame viewports");
        let frame_viewports = live_frames
            .into_iter()
            .filter_map(|frame| {
                let viewport = placed_viewports.get(&frame);
                if viewport.is_none() && !self.layout_policy.is_realtime() {
                    return None;
                }
                let viewport = viewport.copied().flatten();
                let viewport = if self.layout_policy.is_realtime() {
                    // Hiding a live frame removes its geometry, not its last
                    // Window viewport. Initially hidden frames start at zero.
                    viewport.or_else(|| {
                        Some(self.frame_viewport(frame).unwrap_or(LayoutViewport::new(
                            0,
                            0,
                            pass_viewport.device_pixel_ratio,
                        )))
                    })
                } else {
                    viewport
                };
                Some((frame, viewport))
            })
            .collect::<Vec<_>>();
        let sampled_viewports = if self.layout_policy.is_realtime() {
            frame_viewports
                .iter()
                .filter_map(|(frame, viewport)| {
                    let viewport = viewport.as_ref()?;
                    let target = self.current_window_document_task_target_for_dispatch_scope(
                        super::OwnerDispatchScope::Child(*frame),
                    )?;
                    Some((target, (viewport.css_width, viewport.css_height)))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let frame_viewports_changed = {
            let mut state = self.document_layout_state.borrow_mut();
            state.retain_live_frame_viewports(|frame| self.child_browsing_context_is_live(frame));
            state.update_frame_viewports(frame_viewports)
        };
        if frame_viewports_changed {
            self.style_viewport_generation
                .set(self.style_viewport_generation.get().saturating_add(1));
        }
        #[cfg(feature = "devtools")]
        self.document_layout_state
            .borrow_mut()
            .latest_layout
            .set_frame_geometry(frames.geometry);
        for (target, size) in sampled_viewports {
            self.sample_realtime_frame_viewport(target, size);
        }
    }

    fn collect_frame_layout_publication<'a>(
        &self,
        document: DomHandle,
        tree: &FrozenLayoutTree<DomHandle>,
        member: impl Fn(DomHandle) -> Option<&'a PublishedDocumentLayout>,
        live_frames: &[DomHandle],
        collect_viewports: bool,
    ) -> FrameLayoutPublication {
        let mut frames_by_document: HashMap<_, HashSet<_>> = HashMap::new();
        for &frame in live_frames {
            if let Some(parent) = self.dom_host().owner_document_handle(frame) {
                frames_by_document.entry(parent).or_default().insert(frame);
            }
        }
        let mut frames = FrameLayoutPublication {
            viewports: collect_viewports.then(HashMap::new),
            #[cfg(feature = "devtools")]
            geometry: PublishedFrameGeometry::new(
                self.current_window_document_task_target_for_dispatch_scope(
                    super::OwnerDispatchScope::Top,
                ),
            ),
        };
        frames.collect(
            self,
            document,
            tree,
            &member,
            &frames_by_document,
            #[cfg(feature = "devtools")]
            (document == self.document_handle()).then_some(LayoutTransform2D::IDENTITY),
        );
        frames
    }

    #[cfg(feature = "devtools")]
    pub(super) fn publish_scroll_frame_geometry(&self) {
        let document = self.document_handle();
        let geometry = {
            let state = self.document_layout_state.borrow();
            let Some(tree) = state.latest_layout(document) else {
                return;
            };
            self.collect_frame_layout_publication(
                document,
                tree,
                |document| state.latest_layout.member(document),
                &self.child_browsing_context_handles_in_document_order(),
                false,
            )
            .geometry
        };
        self.document_layout_state
            .borrow_mut()
            .latest_layout
            .set_frame_geometry(geometry);
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn published_frame_geometry(&self) -> Option<std::rc::Rc<PublishedFrameGeometry>> {
        self.document_layout_state
            .borrow()
            .frame_geometry()
            .cloned()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn input_frame_transform(
        &self,
        document: DomHandle,
        fallback_sample: Option<&PublishedFrameGeometry>,
    ) -> Option<LayoutTransform2D> {
        if document == self.document_handle() || !self.layout_policy().uses_real_layout() {
            return Some(LayoutTransform2D::IDENTITY);
        }
        let state = self.document_layout_state.borrow();
        // A current publication is authoritative even when the frame has no transform.
        let publication = state
            .frame_geometry()
            .map(std::rc::Rc::as_ref)
            .or(fallback_sample)?;
        publication.root_to_viewport(self, document)
    }

    pub(crate) fn answer_layout_for_document(
        &self,
        document: DomHandle,
        queries: &LayoutQueryBatch<DomHandle>,
        mode: LayoutQueryMode,
    ) -> Result<LayoutAnswers<DomHandle>, LayoutError> {
        self.with_layout_answers(document, &queries.queries, mode, |tree, metrics| {
            tree.answer_queries_with(queries, metrics, |query| {
                self.specialize_layout_query(tree, query)
            })
        })
    }

    pub(crate) fn answer_layout_query_for_document(
        &self,
        document: DomHandle,
        query: &LayoutQuery<DomHandle>,
        mode: LayoutQueryMode,
    ) -> Result<LayoutQueryAnswer<DomHandle>, LayoutError> {
        if mode == LayoutQueryMode::Observable
            && self.layout_policy.is_realtime()
            && document == self.document_handle()
            && query.can_use_numeric_layout()
        {
            self.ensure_layout_current(LayoutFlushReason::SynchronousGeometry)?;
            if let Some(answer) = self
                .document_layout_state
                .borrow()
                .latest_layout
                .main
                .answer_numeric_query(document, query)
            {
                return Ok(answer);
            }
        }
        self.with_layout_answers(document, std::slice::from_ref(query), mode, |tree, _| {
            self.answer_layout_query(tree, query)
        })
    }

    fn with_layout_answers<T>(
        &self,
        document: DomHandle,
        queries: &[LayoutQuery<DomHandle>],
        mode: LayoutQueryMode,
        inspect: impl FnOnce(&FrozenLayoutTree<DomHandle>, moli_layout::LayoutPassMetrics) -> T,
    ) -> Result<T, LayoutError> {
        if mode == LayoutQueryMode::Observable {
            self.ensure_observable_document_layout(document)?;
        }
        // A snapshot-only reader can hydrate frozen inputs even when the live
        // DOM has changed. Realtime sampling requires a current publication.
        if self.layout_policy.uses_real_layout()
            && (!self.layout_policy.is_realtime() || mode == LayoutQueryMode::Observable)
        {
            self.prepare_svg_query_geometry(document, queries, None)?;
        }
        let value = self
            .with_latest_layout_tree_for_document(document, |tree| {
                self.last_layout_pass_metrics
                    .get()
                    .map(|metrics| inspect(tree, metrics))
            })
            .flatten();
        if let Some(value) = value {
            self.layout_snapshot_cache_hits
                .set(self.layout_snapshot_cache_hits.get().saturating_add(1));
            Ok(value)
        } else {
            self.layout_snapshot_cache_misses
                .set(self.layout_snapshot_cache_misses.get().saturating_add(1));
            Err(LayoutError::NoLayoutSnapshot)
        }
    }

    /// Inspects the latest published local geometry of one exact Document.
    ///
    /// The callback cannot retain the tree or force a refresh. Consumers
    /// such as lazy-image admission may combine this sampled geometry with
    /// cheap live browser state, but must tolerate the snapshot being absent
    /// or stale after DOM/style mutation.
    pub(crate) fn with_latest_layout_tree_for_document<T>(
        &self,
        document: DomHandle,
        inspect: impl FnOnce(&FrozenLayoutTree<DomHandle>) -> T,
    ) -> Option<T> {
        let state = self.document_layout_state.borrow();
        let member = state.latest_layout.member(document)?;
        self.layout_member_is_live(document, member)
            .then(|| inspect(&member.tree))
    }

    pub(crate) fn lazy_svg_viewport_coordinates(
        &self,
        document: DomHandle,
        root: DomHandle,
    ) -> Option<(LayoutSize, LayoutTransform2D)> {
        let main = self.document_handle();
        let viewport = self.layout_viewport_for_document(document);
        let key = SvgViewportSampleKey {
            document,
            viewport,
            environment: StyloStyleEnvironment::from_emulated_media(self.emulated_media()),
            dom: self.dom_host().dom_version(),
            style_inputs: self
                .style_engine
                .visual_style_input_generation_for_document(document),
            stylesheets: self
                .style_engine
                .source_set_generation_for_document(document),
            visual: self.visual_state_generation(),
            resources: self.visual_resource_generation(),
        };
        if let Some(sample) = self
            .document_layout_state
            .borrow()
            .document_layout(document, main)
            .and_then(|slot| slot.svg_viewports.as_deref())
            && sample.key == key
        {
            return sample.coordinates.get(&root).copied();
        }

        // SVG DOM queries are live in Lazy mode. Measure without replacing
        // the publication read by ordinary CSS geometry queries.
        let request = LayoutPassRequest::new(viewport, LayoutFlushReason::SynchronousGeometry);
        let (pass, feedback) = self
            .build_layout_pass_for_document_in_environment(
                document,
                request,
                None,
                LayoutInputRetention::SvgViewports,
            )
            .ok()??;
        let coordinates: HashMap<_, _> = pass.tree.svg_viewports_in_document().collect();
        let requested = coordinates.get(&root).copied();
        drop(feedback);
        // Resource decoding can complete independently of the layout owner.
        if key.dom != u64::MAX
            && key.resources == self.visual_resource_generation()
            && let Some(slot) = self
                .document_layout_state
                .borrow_mut()
                .document_layout_mut(document, main)
        {
            slot.svg_viewports = Some(Box::new(SvgViewportSample { key, coordinates }));
        }
        requested
    }

    /// SVG metrics are live, even when the ordinary Lazy layout APIs keep
    /// reporting a snapshot. Reuse an observable SVG result in Realtime.
    pub(crate) fn retained_svg_dom_metrics(
        &self,
        node: DomHandle,
        prepare_scene: bool,
    ) -> Option<moli_layout::SvgDomMetrics> {
        if !self.layout_policy.is_realtime() || !self.dom_host().is_connected(node) {
            return None;
        }
        let document = self.dom_host().owner_document_handle(node)?;
        let metrics = || {
            self.with_latest_layout_tree_for_document(document, |tree| tree.svg_dom_metrics(node))?
        };
        if !prepare_scene {
            // A shape can answer a local bound without solving all its siblings.
            metrics()?;
        }
        self.ensure_observable_document_layout(document).ok()?;
        if let Some(metrics) = metrics() {
            return Some(metrics);
        }
        if !prepare_scene {
            return None;
        }
        self.prepare_svg_query_geometry(document, &[], Some(node))
            .ok()?;
        metrics()
    }

    fn layout_member_is_live(&self, document: DomHandle, member: &PublishedDocumentLayout) -> bool {
        let root = self
            .dom_host()
            .dom()
            .document_element_handle_for_document(document);
        let owner = if let Some(frame) = member.frame {
            if self.child_browsing_context_document_handle(frame) != Some(document) {
                return false;
            }
            self.current_child_document_task_owner(frame)
        } else {
            self.current_main_document_task_owner()
        };
        member.owner == owner && Some(member.tree.source_root()) == root
    }

    pub(crate) fn published_frame_placement(
        &self,
        document: DomHandle,
    ) -> Option<(DomHandle, DomHandle, FramePlacement)> {
        let frame = self
            .document_layout_state
            .borrow()
            .latest_layout
            .member(document)?
            .frame?;
        let viewport = self.with_latest_layout_tree_for_document(document, |tree| tree.viewport)?;
        let parent = self.dom_host().owner_document_handle(frame)?;
        let transform = self.with_latest_layout_tree_for_document(parent, |tree| {
            let placement = tree
                .embedded_frames()
                .find(|placement| placement.source == frame && placement.viewport == viewport)?;
            tree.frame_placement(placement.parent_box())
        })??;
        Some((frame, parent, transform))
    }

    pub(crate) fn document_shares_top_origin(&self, document: DomHandle) -> bool {
        if document == self.document_handle() {
            return true;
        }
        let Some(frame) = self.child_browsing_context_host_for_document_handle(document) else {
            return false;
        };
        self.child_browsing_context_child_is_same_origin(None, frame)
    }

    fn layout_services_for_document(
        &self,
        document: DomHandle,
    ) -> Option<Rc<RefCell<DocumentLayoutServices>>> {
        let main = self.document_handle();
        let existing = self
            .document_layout_state
            .try_borrow()
            .ok()?
            .document_layout(document, main)
            .map(|slot| Rc::clone(slot.layout_services()));
        existing.or_else(|| {
            let mut state = self.document_layout_state.try_borrow_mut().ok()?;
            Some(state.layout_services_for_document(document, main))
        })
    }

    pub(crate) fn with_inline_svg_text_services<R>(
        &self,
        document: DomHandle,
        use_services: impl FnOnce(Option<&mut DocumentLayoutServices>) -> R,
    ) -> R {
        // Resolving text styles can read the published iframe viewport. The
        // service handle lets that read proceed without borrowing layout state here.
        let Some(services) = self.layout_services_for_document(document) else {
            return use_services(None);
        };
        let Ok(mut services) = services.try_borrow_mut() else {
            return use_services(None);
        };
        self.with_layout_font_declarations(document, &mut services, use_services)
    }

    pub(crate) fn with_layout_font_declarations<R>(
        &self,
        document: DomHandle,
        services: &mut DocumentLayoutServices,
        use_services: impl FnOnce(Option<&mut DocumentLayoutServices>) -> R,
    ) -> R {
        if !services.has_stylesheet_web_fonts() {
            return use_services(Some(services));
        }
        let Some(resources) = self.stylesheet_resource_snapshot_for_document(document) else {
            return use_services(None);
        };
        services.with_stylesheet_font_declarations(
            resources.web_fonts().iter().filter_map(|resource| {
                let font = resource.web_font()?;
                Some(moli_layout::WebFontDeclaration {
                    slot: font.registration_slot(),
                    source_key: font.resource_key(),
                    face: font.face(),
                })
            }),
            |services| use_services(Some(services)),
        )
    }

    pub(crate) fn prepare_svg_query_geometry(
        &self,
        document: DomHandle,
        queries: &[LayoutQuery<DomHandle>],
        svg_metrics_source: Option<DomHandle>,
    ) -> Result<(), LayoutError> {
        let points = queries.iter().filter_map(|query| match *query {
            LayoutQuery::HitTest { point, .. } | LayoutQuery::HitTestAll { point, .. } => {
                Some(point)
            }
            _ => None,
        });
        let mut points = points.peekable();
        let mut sources = queries
            .iter()
            .filter_map(|query| match *query {
                LayoutQuery::BoxModel { source }
                | LayoutQuery::ClientRects { source }
                | LayoutQuery::ContentQuads { source }
                | LayoutQuery::TextRangeRects { source, .. }
                | LayoutQuery::ElementMetrics { source }
                | LayoutQuery::OffsetSize { source }
                | LayoutQuery::ResizeObserverMetrics { source }
                | LayoutQuery::UsedGridTracks { source }
                | LayoutQuery::EventRelativePosition { source, .. }
                | LayoutQuery::ScrollIntoViewGeometry { source } => Some(source),
                LayoutQuery::IntersectionGeometry { target, .. } => Some(target),
                _ => None,
            })
            .chain(svg_metrics_source)
            .peekable();
        if sources.peek().is_none() && points.peek().is_none() {
            return Ok(());
        }

        let prepared = if self.layout_policy.is_realtime() {
            let Some((root, viewport, pending, mut resolved)) = self
                .with_latest_layout_tree_for_document(document, |tree| {
                    let mut pending =
                        crate::layout_renderer::pending_svg_geometry(self, tree, sources);
                    if let Some(source) = svg_metrics_source
                        && let Some(size) = tree.pending_svg_viewport(source)
                    {
                        pending.push((source, size));
                    }
                    if points.peek().is_some() {
                        let mut seen: std::collections::HashSet<_> =
                            pending.iter().map(|(root, _)| *root).collect();
                        pending.extend(
                            points
                                .flat_map(|point| tree.pending_svg_hit_viewports(point))
                                .filter(|(root, _)| seen.insert(*root)),
                        );
                    }
                    if pending.is_empty() {
                        return None;
                    }
                    let mut resolved = Vec::new();
                    pending.retain(|(root, _)| {
                        let Some(input) = tree.svg_layout_result(*root) else {
                            return true;
                        };
                        resolved.push(moli_layout::SvgLayoutUpdate {
                            root: *root,
                            objects: crate::layout_renderer::project_svg_geometry(input),
                            result: None,
                        });
                        false
                    });
                    Some((tree.source_root(), tree.viewport, pending, resolved))
                })
                .flatten()
            else {
                return Ok(());
            };
            if !pending.is_empty() {
                let state = self.document_layout_state.borrow();
                let slot = state
                    .latest_layout
                    .slot(document)
                    .ok_or(LayoutError::NoLayoutSnapshot)?;
                let work = slot.retained_work();
                let mut services = slot.layout_services().borrow_mut();
                resolved.extend(self.with_layout_font_declarations(
                    document,
                    &mut services,
                    |services| {
                        crate::layout_renderer::prepare_svg_geometry_for_layout(
                            self, document, viewport, pending, work, services,
                        )
                    },
                ));
            }
            Some((root, resolved))
        } else {
            self.with_latest_layout_tree_for_document(document, |tree| {
                let mut seen = std::collections::HashSet::new();
                let geometry = sources
                    .filter_map(|source| tree.pending_published_svg_layout(source))
                    .filter(|(root, _)| seen.insert(*root))
                    .map(|(root, input)| moli_layout::SvgLayoutUpdate {
                        root,
                        objects: crate::layout_renderer::project_svg_geometry(input),
                        result: None,
                    })
                    .collect();
                (tree.source_root(), geometry)
            })
        };
        let Some((root, geometry)) = prepared else {
            return Ok(());
        };
        if geometry.is_empty() {
            return Ok(());
        }
        self.append_screen_svg_geometry(document, root, geometry)
    }

    pub(super) fn append_screen_svg_geometry(
        &self,
        document: DomHandle,
        root: DomHandle,
        scenes: crate::layout_renderer::SvgGeometry,
    ) -> Result<(), LayoutError> {
        // A geometry query or retained paint may solve foreignObject CSS
        // after the outer layout was published. Quad-only updates add no boxes.
        let adds_css = scenes.iter().any(|scene| {
            scene
                .result
                .as_ref()
                .is_some_and(|input| !input.embedded.is_empty())
        });
        let mut state = self.document_layout_state.borrow_mut();
        state
            .latest_layout
            .append_svg_geometry(document, root, scenes)?;
        if adds_css && let Some(tree) = state.latest_layout(document) {
            self.accept_image_layout(document, tree);
        }
        Ok(())
    }

    pub(crate) fn prepare_svg_point(
        &self,
        document: DomHandle,
        point: LayoutPoint,
    ) -> Result<(), LayoutError> {
        self.prepare_svg_query_geometry(
            document,
            &[LayoutQuery::HitTest {
                point,
                ignore_pointer_events_none: false,
            }],
            None,
        )
    }

    fn answer_layout_query(
        &self,
        tree: &FrozenLayoutTree<DomHandle>,
        query: &LayoutQuery<DomHandle>,
    ) -> LayoutQueryAnswer<DomHandle> {
        self.specialize_layout_query(tree, query)
            .unwrap_or_else(|| tree.answer_query(query))
    }

    fn specialize_layout_query(
        &self,
        tree: &FrozenLayoutTree<DomHandle>,
        query: &LayoutQuery<DomHandle>,
    ) -> Option<LayoutQueryAnswer<DomHandle>> {
        // Geometry and its coordinate environment come from the same
        // published frame, even after live viewport changes.
        Some(match query {
            LayoutQuery::ElementMetrics { source } => LayoutQueryAnswer::ElementMetrics(
                tree.element_metrics_for_source_with_offset_parent_filter(*source, |candidate| {
                    self.offset_parent_candidate_is_exposed(*source, candidate)
                }),
            ),
            // An out-of-viewport point needs no fragment walk.
            LayoutQuery::HitTest { point, .. } if !tree.viewport.contains(*point) => {
                LayoutQueryAnswer::HitTest(None)
            }
            LayoutQuery::HitTestAll { point, .. } if !tree.viewport.contains(*point) => {
                LayoutQueryAnswer::HitTestAll(Vec::new())
            }
            LayoutQuery::CaretPosition { point } if !tree.viewport.contains(*point) => {
                LayoutQueryAnswer::CaretPosition(None)
            }
            _ => return None,
        })
    }

    /// Blink exposes only offset-parent candidates whose TreeScope is one of
    /// the queried element's ancestor TreeScopes. This makes a slotted light
    /// child skip positioned wrappers inside the host's shadow tree while an
    /// element physically inside that shadow tree can still return them.
    fn offset_parent_candidate_is_exposed(&self, source: DomHandle, candidate: DomHandle) -> bool {
        let dom = self.dom_host();
        let candidate_scope = dom
            .containing_shadow_root(candidate)
            .or_else(|| dom.owner_document_handle(candidate));
        let Some(candidate_scope) = candidate_scope else {
            return false;
        };

        let mut scope_node = source;
        loop {
            let Some(scope) = dom
                .containing_shadow_root(scope_node)
                .or_else(|| dom.owner_document_handle(scope_node))
            else {
                return false;
            };
            if scope == candidate_scope {
                return true;
            }
            if !dom.is_shadow_root(scope) {
                return false;
            }
            let Some(host) = dom.shadow_root_host(scope) else {
                return false;
            };
            scope_node = host;
        }
    }

    pub(crate) fn reset_document_layout_state(&self) {
        *self.document_layout_state.borrow_mut() = Default::default();
        if let Some(state) = &self.realtime_layout_state {
            self.dom_host().track_layout_changes(None);
            state.reset();
        }
        self.reset_rendering_for_document();
        self.prune_animation_frames();
        self.prune_media_queries();
        self.prune_rendering_environment();
        self.prune_rendering_events();
        if self.layout_policy().is_realtime() {
            crate::observer_runtime::prune_realtime_resize_observers(self);
        }
        self.style_viewport_generation
            .set(self.style_viewport_generation.get().saturating_add(1));
        self.request_realtime_rendering_opportunity();
    }

    pub(crate) fn invalidate_layout_after_interaction_state_change(&self) {
        self.invalidate_layout_inputs(LayoutInputChange::Projection);
    }

    pub(crate) fn document_web_font_resources_are_current(
        &self,
        document: DomHandle,
        generation: crate::style_engine::StylesheetResourceGeneration,
    ) -> bool {
        self.document_layout_state
            .borrow()
            .web_font_resources_are_current(document, self.document_handle(), generation)
    }

    pub(crate) fn document_web_font_sidecar_is_pristine(&self, document: DomHandle) -> bool {
        self.document_layout_state
            .borrow()
            .web_font_sidecar_is_pristine(document, self.document_handle())
    }

    pub(crate) fn publish_document_web_font_resource_generation(
        &self,
        document: DomHandle,
        generation: crate::style_engine::StylesheetResourceGeneration,
    ) {
        self.document_layout_state
            .borrow_mut()
            .publish_web_font_resource_generation(document, self.document_handle(), generation);
    }

    pub(crate) fn retain_document_web_font_slots<'a>(
        &self,
        document: DomHandle,
        resources: impl IntoIterator<Item = &'a StylesheetLoadBlockingResource>,
    ) {
        let changed = self.document_layout_state.borrow_mut().retain_active_slots(
            document,
            self.document_handle(),
            resources,
        );
        // Realtime passes select active CSS fonts from current styles. Retiring
        // obsolete registrations is cleanup, not another layout source change.
        if changed && !self.layout_policy().is_realtime() {
            self.invalidate_document_font_layout(document);
        }
    }

    pub(crate) fn admit_document_web_font(
        &self,
        document: DomHandle,
        resource: StylesheetLoadBlockingResource,
    ) -> Option<StylesheetSubresourceRequest> {
        let prepared = self.document_layout_state.borrow_mut().admit(
            document,
            self.document_handle(),
            resource,
        );
        if prepared.fonts_changed
            && (!self.layout_policy().is_realtime() || prepared.font_inputs_changed)
        {
            self.invalidate_document_font_layout(document);
        }
        if prepared.request.is_some() {
            self.note_realtime_font_loading(document);
        }
        prepared.request
    }

    pub(crate) fn complete_document_web_font(
        &self,
        document: DomHandle,
        terminal: CompletedStylesheetWebFont,
    ) -> DocumentWebFontCompletion {
        let completion = self.document_layout_state.borrow_mut().complete(
            document,
            self.document_handle(),
            terminal,
        );
        if let DocumentWebFontCompletion::Registered(outcome) = &completion {
            let changed = *outcome != moli_layout::WebFontRegistrationOutcome::Unchanged;
            if changed {
                self.note_realtime_document_layout_input_change(document);
            }
            // Geometry sampled while the request was pending contains fallback
            // glyph advances. Retire that tree before fonts.ready observers run.
            // Preserve the legacy policy; identical Realtime registrations
            // leave its valid sample reusable.
            if !self.layout_policy().is_realtime() {
                self.document_layout_state
                    .borrow_mut()
                    .clear_latest_layout();
            }
        }
        if !matches!(completion, DocumentWebFontCompletion::Stale) {
            self.queue_realtime_font_readiness(document);
        }
        completion
    }

    pub(crate) fn document_web_fonts_have_pending_requests(&self, document: DomHandle) -> bool {
        self.document_layout_state
            .borrow()
            .web_fonts_have_pending_requests(document, self.document_handle())
    }

    pub(crate) fn stylesheet_web_font_document(
        &self,
        binding: crate::frame_owner_model::StylesheetSubresourceLoadDelayBinding,
    ) -> Option<DomHandle> {
        if !self.stylesheet_subresource_load_delay_is_current(binding) {
            return None;
        }
        match binding.child_handle() {
            Some(child) => self.child_browsing_context_document_handle(child),
            None => Some(self.document_handle()),
        }
    }

    pub(super) fn retire_embedded_document_fonts(&self, document: DomHandle) {
        self.document_layout_state
            .borrow_mut()
            .retire_embedded_document_fonts(document);
    }

    pub(crate) fn observe_document_font_face(
        &self,
        document: DomHandle,
        font: &crate::css_resource_urls::StylesheetWebFont,
    ) -> crate::font_loading::FontFaceLoad {
        self.document_layout_state
            .borrow_mut()
            .observe_font(document, self.document_handle(), font)
    }

    #[cfg(test)]
    pub(crate) fn document_web_font_counts_for_test(&self) -> (usize, usize, usize) {
        self.document_layout_state.borrow().web_font_counts()
    }

    #[cfg(test)]
    pub(crate) fn layout_pass_observability_for_test(
        &self,
    ) -> (
        bool,
        u64,
        std::time::Duration,
        Option<moli_layout::LayoutPassMetrics>,
    ) {
        (
            self.layout_pass_active.get(),
            self.completed_layout_pass_count.get(),
            self.completed_layout_pass_time.get(),
            self.last_layout_pass_metrics.get(),
        )
    }

    #[cfg(test)]
    pub(crate) fn register_layout_test_font(&self, family: &str, bytes: Vec<u8>) {
        let document = self.document_handle();
        self.document_layout_state
            .borrow_mut()
            .with_services_for_document(document, document, |services, _| {
                services
                    .register_web_font(moli_layout::WebFontRegistration::new(
                        "layout-test-font",
                        moli_layout::WebFontFace::new(family),
                        bytes,
                    ))
                    .expect("valid layout test font");
            });
    }

    #[cfg(test)]
    pub(crate) fn simulate_active_layout_pass_for_test(&self, active: bool) {
        self.layout_pass_active.set(active);
    }

    #[cfg(test)]
    pub(crate) fn layout_snapshot_cache_observability_for_test(
        &self,
    ) -> LayoutSnapshotCacheObservability {
        LayoutSnapshotCacheObservability {
            hits: self.layout_snapshot_cache_hits.get(),
            misses: self.layout_snapshot_cache_misses.get(),
            publishes: self.layout_snapshot_cache_publishes.get(),
            cached: self
                .document_layout_state
                .borrow()
                .latest_layout_observability(),
        }
    }
}

impl GeometryProvider for PageScriptHost {
    type NodeId = DomHandle;

    fn answer(
        &mut self,
        queries: &LayoutQueryBatch<Self::NodeId>,
    ) -> Result<LayoutAnswers<Self::NodeId>, LayoutError> {
        let document = self.document_handle();
        self.answer_layout_for_document(document, queries, LayoutQueryMode::Published)
    }
}

fn css_viewport_dimension(value: f64) -> u32 {
    value.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests {
    use super::ActiveLayoutPass;

    #[test]
    fn active_layout_scope_rejects_reentry_and_resets_on_drop() {
        let active = std::cell::Cell::new(false);
        let outer = ActiveLayoutPass::enter(&active).expect("first pass should enter");
        assert!(active.get());
        assert!(matches!(
            ActiveLayoutPass::enter(&active),
            Err(moli_layout::LayoutError::ReentrantLayoutPass)
        ));
        drop(outer);
        assert!(!active.get());
        drop(ActiveLayoutPass::enter(&active).expect("later pass should enter"));
        assert!(!active.get());
    }
}
