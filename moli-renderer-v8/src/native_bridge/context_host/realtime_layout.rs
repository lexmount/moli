#[cfg(feature = "devtools")]
use std::collections::HashMap;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Instant,
};

use moli_dom::native::{LayoutTargetChange, LayoutUpdateScope};
#[cfg(feature = "devtools")]
use moli_layout::{FrozenLayoutTree, PaintCaptureRequest, PaintSnapshot, RetainedLayoutWorld};
use moli_layout::{
    LayoutCssImageReference, LayoutError, LayoutFlushReason, LayoutPassRequest, LayoutPassResult,
    LayoutSourceChange, LayoutSourceUpdate, LayoutViewport,
};

use super::PageScriptHost;
#[cfg(feature = "devtools")]
use super::layout_snapshot::LatestLayoutTreeCache;
#[cfg(feature = "devtools")]
use super::screencast_paint::{RendererScreencastPaintSession, ScreenPaintConsumers};
use crate::{
    document_runtime::DomHandle,
    layout_renderer::{
        DocumentLayoutInputs, LayoutPassFeedback, ScreenLayoutEnvironment, ScreenLayoutFeedback,
    },
    style_engine::StyleInvalidationScope,
};

mod intrinsic_size;
mod screen_update;
mod scroll;
mod scroll_restoration;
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
        context: ScreenLayoutContext,
        documents: Vec<DocumentLayoutInputs>,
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
                .with_retained_layout_world()
                .with_published_paint(cfg!(feature = "devtools"))
                .with_screen_paint(*retain_paint)
        } else {
            request
        }
    }
}

/// The validity and lifecycle state for one Realtime screen publication.
/// Screen paint consumers request optional data on the document's publication.
pub(super) struct RealtimeLayoutState {
    intrinsic_sizes: RefCell<std::collections::HashMap<DomHandle, intrinsic_size::IntrinsicSize>>,
    non_dom_revision: Cell<Option<u64>>,
    dirty_scroll_documents: RefCell<HashSet<DomHandle>>,
    scroll_positions: RefCell<std::collections::HashMap<DomHandle, (f64, f64)>>,
    waiting_scroll_position: Cell<Option<scroll_restoration::WaitingScrollPosition>>,
    // Completing a page pass admits post-layout work. Reuse is checked against
    // the live inputs of each Document.
    has_complete_publication: Cell<bool>,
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
    #[cfg(test)]
    last_checked_documents: RefCell<Vec<DomHandle>>,
    #[cfg(test)]
    main_numeric_solves: Cell<usize>,
    #[cfg(all(test, feature = "devtools"))]
    fragment_updates: Cell<usize>,
    #[cfg(all(test, feature = "devtools"))]
    reject_fragment_update: Cell<bool>,
    pub(super) font_readiness: RefCell<super::font_loading::RealtimeFontReadiness>,
}

impl Default for RealtimeLayoutState {
    fn default() -> Self {
        Self {
            intrinsic_sizes: RefCell::default(),
            non_dom_revision: Cell::new(Some(0)),
            dirty_scroll_documents: RefCell::default(),
            scroll_positions: RefCell::default(),
            waiting_scroll_position: Cell::new(None),
            has_complete_publication: Cell::new(false),
            css_images: RefCell::default(),
            css_images_need_preparation: Cell::new(false),
            #[cfg(feature = "devtools")]
            screen_paint_consumers: ScreenPaintConsumers::default(),
            #[cfg(test)]
            working_set_metrics: RefCell::default(),
            #[cfg(test)]
            last_solved_documents: RefCell::default(),
            #[cfg(test)]
            last_checked_documents: RefCell::default(),
            #[cfg(test)]
            main_numeric_solves: Cell::new(0),
            #[cfg(all(test, feature = "devtools"))]
            fragment_updates: Cell::new(0),
            #[cfg(all(test, feature = "devtools"))]
            reject_fragment_update: Cell::new(false),
            font_readiness: RefCell::default(),
        }
    }
}

impl RealtimeLayoutState {
    #[cfg(feature = "devtools")]
    pub(super) fn notify_screencast_frame_ready(&self, sample: Instant) {
        self.screen_paint_consumers.notify_frame_ready(sample);
    }

    #[cfg(feature = "devtools")]
    pub(super) fn has_screencast_frame_subscribers(&self) -> bool {
        self.screen_paint_consumers.has_frame_subscribers()
    }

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
        self.has_complete_publication.set(false);
        self.dirty_scroll_documents.borrow_mut().clear();
        self.css_images.take();
        self.css_images_need_preparation.set(false);
        #[cfg(test)]
        self.working_set_metrics.borrow_mut().clear();
        #[cfg(test)]
        self.last_solved_documents.borrow_mut().clear();
        #[cfg(test)]
        self.last_checked_documents.borrow_mut().clear();
    }

    pub(super) fn reset(&self) {
        self.clear_publication();
        self.intrinsic_sizes.take();
        self.scroll_positions.take();
        self.non_dom_revision.set(Some(0));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ScreenLayoutContext {
    document: DomHandle,
    viewport: LayoutViewport,
    environment: ScreenLayoutEnvironment,
    source_dom_version: u64,
    animation_sample: Option<Instant>,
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
        let context = self.screen_layout_context(state, self.animation_layout_sample())?;
        let documents = self.screen_capture_inputs(context);
        if documents[0].root.is_none() {
            self.clear_realtime_layout_working_sets();
        }
        for input in &documents {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(
                input.document,
            );
        }
        Ok(PreparedLayoutPublication(
            LayoutPublication::CurrentScreen {
                context,
                documents,
                retain_paint: state.has_screen_paint_consumers(),
            },
        ))
    }

    pub(crate) fn finish_layout_publication(
        &self,
        publication: PreparedLayoutPublication,
        pass: LayoutPassResult<DomHandle>,
        mut feedback: LayoutPassFeedback<'_>,
    ) -> Result<(), LayoutError> {
        match publication.0 {
            LayoutPublication::LegacyLatest(document) => {
                let container_sizes = if self.layout_policy == moli_page_types::LayoutPolicy::Lazy {
                    feedback.freeze_container_sizes()
                } else {
                    Default::default()
                };
                self.publish_legacy_layout_pass(
                    document,
                    pass,
                    std::mem::take(&mut feedback.embedded),
                    container_sizes,
                );
            }
            LayoutPublication::CurrentScreen {
                context,
                documents,
                retain_paint,
            } => self.finish_screen_capture(context, documents, retain_paint, pass, feedback)?,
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
        feedback: ScreenLayoutFeedback,
        sampled_animation: bool,
    ) {
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "screen_style_publication",
                documents = feedback.documents.len(),
                lazy_pseudo_owners = feedback.documents
                    .values()
                    .flatten()
                    .map(|document| document.lazy_pseudo_owners.len())
                    .sum::<usize>(),
            );
        }
        // A detached scroller can be reinserted with its previous offset.
        // Drop positions only after the DOM has retired the node itself.
        state
            .scroll_positions
            .borrow_mut()
            .retain(|&node, _| self.dom_host().node(node).is_some());
        crate::observer_runtime::did_publish_realtime_resize_observer_layout(self, |document| {
            feedback.documents.contains_key(&document)
        });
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
            for (document, coverage) in feedback.documents {
                if let Some(member) = layout.latest_layout.member(document) {
                    self.accept_image_layout(document, &member.tree);
                }
                if let Some(coverage) = coverage {
                    self.style_engine.publish_screen_styles(document, coverage);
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
        if sampled_animation {
            self.document_layout_state
                .borrow_mut()
                .mark_visual_state_dirty();
            self.note_realtime_animation_sample();
        }
    }

    fn did_complete_screen_layout(&self, state: &RealtimeLayoutState) {
        state.has_complete_publication.set(true);
        self.did_publish_realtime_font_layout();
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn attach_screen_paint_consumer(&self, session: &RendererScreencastPaintSession) {
        if let Some(state) = &self.realtime_layout_state
            && state
                .screen_paint_consumers
                .attach(session, &self.document_layout_state)
            && session.has_frame_subscribers()
        {
            self.refresh_rendering_opportunity();
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn screencast_sample_is_current(&self, sample: Instant) -> bool {
        let _time = self.common.animation_clock.enter_script_time(sample);
        self.realtime_screen_layout_is_current()
    }

    pub(crate) fn frame_paint_request(
        &self,
        frame: DomHandle,
        paint: moli_layout::EmbeddedFramePaintRequest,
    ) -> moli_layout::EmbeddedFramePaintRequest {
        if self.child_current_document_is_initial_empty(frame) {
            paint.for_initial_empty_document()
        } else {
            paint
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
        // A capture that solves layout itself could not scroll back first.
        if self.is_waiting_to_restore_scroll_position() {
            self.ensure_current_screen_layout(reason)?;
        }
        let document = self.document_handle();
        if viewport != self.layout_viewport_for_document(document) {
            return Ok(None);
        }
        if let Some(session) = session {
            self.attach_screen_paint_consumer(session);
        } else if !self
            .document_layout_state
            .borrow()
            .latest_layout
            .main
            .has_pending_measurement()
        {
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
            if !has_frames && !full_paint && !self.realtime_main_layout_is_current() {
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
        for (root, scenes) in geometry {
            if let Some(document) = self.layout_document_for_source(root) {
                self.append_screen_svg_geometry(document, root, scenes)?;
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
        frame_paint: Option<moli_layout::EmbeddedFramePaintRequest>,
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
        // Reuse the document and viewport style inputs across deferred SVG solves.
        let svg_reads = std::cell::OnceCell::new();
        let solve_svg =
            |root,
             viewport,
             node,
             style: &moli_layout::ResolvedLayoutStyle,
             size,
             options: moli_layout::InlineSvgSolveOptions<'_, DomHandle>| {
                let document = self.layout_document_for_source(root)?;
                let reads = svg_reads.get_or_init(|| {
                    RefCell::new(crate::layout_renderer::layout_style_read_scope(
                        self, document, viewport, None,
                    ))
                });
                let mut services = layouts.slot(document)?.layout_services().borrow_mut();
                self.with_layout_font_declarations(document, &mut services, |services| {
                    crate::layout_renderer::solve_svg_layout(
                        self, reads, node, style, size, options, services?,
                    )
                })
            };
        let inline_svg =
            |node, input: &std::sync::Arc<moli_layout::SvgLayoutResult<DomHandle>>, size| {
                let collect_geometry = tree.pending_svg_viewport(node).is_some();
                let (image, objects) =
                    crate::layout_renderer::project_svg_paint(input, size, collect_geometry)
                        .map_or_else(
                            || (None, Vec::new()),
                            |(image, objects)| (Some(image), objects),
                        );
                if collect_geometry {
                    paint_geometry
                        .borrow_mut()
                        .entry(tree.source_root())
                        .or_default()
                        .push(moli_layout::SvgLayoutUpdate {
                            root: node,
                            objects,
                            result: Some(input.clone()),
                        });
                }
                image
            };
        retained.paint(
            tree,
            capture,
            frame_paint,
            &css_image,
            &replaced_image,
            &solve_svg,
            &inline_svg,
            &mut |frame, paint| {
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
                        .then_some((layouts.work(document)?, child.tree.as_ref()))
                };
                let (work, child_tree) =
                    placement().ok_or(LayoutError::PaintProjectionNotRequested)?;
                let paint = self.frame_paint_request(frame.source, paint);
                self.paint_retained_document(
                    layouts,
                    work,
                    child_tree,
                    paint.capture(),
                    Some(paint),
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
        let is_main = document == self.document_handle();
        let retires_main = layout.latest_layout.retire_owner(document, owner);
        if let Some(slot) = layout.document_layout_mut(document, self.document_handle()) {
            slot.svg_viewports = None;
        }
        if is_main && !layout.has_reusable_layout() {
            self.dom_host().track_layout_changes(None);
        }
        if let Some(state) = &self.realtime_layout_state {
            state
                .intrinsic_sizes
                .borrow_mut()
                .retain(|_, entry| entry.document != document);
            if retires_main {
                state.clear_publication();
            } else {
                state.dirty_scroll_documents.borrow_mut().remove(&document);
                #[cfg(test)]
                state.working_set_metrics.borrow_mut().remove(&document);
            }
        }
    }

    /// Dirty the actual effect targets, including the previous target of
    /// a retargeted or cancelled effect. A command can change the sample
    /// without advancing the clock. Detached targets have no screen boxes,
    /// and removal itself has already invalidated the old parent.
    pub(crate) fn invalidate_sampled_animations(
        &self,
        targets: impl IntoIterator<Item = DomHandle>,
    ) -> bool {
        if self.realtime_layout_state.is_none() {
            // Lazy geometry stays frozen until a screen publication.
            self.invalidate_layout_projection();
            return false;
        }
        let main = self.document_handle();
        let host = self.dom_host();
        let mut changed = false;
        {
            let mut layout = self.document_layout_state.borrow_mut();
            for node in targets {
                if !host.is_connected(node) {
                    continue;
                }
                let Some(document) = host.owner_document_handle(node) else {
                    continue;
                };
                if document == main {
                    host.note_tracked_inline_style_target(node);
                }
                // A frame without an existing working set will sample the
                // current effects on its first layout.
                if let Some(slot) = layout.document_layout_mut(document, main) {
                    slot.animation_revision = slot.animation_revision.saturating_add(1);
                }
                changed = true;
            }
        }
        if changed {
            self.invalidate_layout_projection();
        }
        changed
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

    pub(super) fn note_realtime_element_layout_input_change(
        &self,
        document: DomHandle,
        element: DomHandle,
    ) {
        if self.realtime_layout_state.is_some()
            && (document == self.document_handle()
                || self
                    .child_browsing_context_host_for_document_handle(document)
                    .is_some())
        {
            self.dom_host().note_tracked_resource_target(element);
            self.document_layout_state
                .borrow_mut()
                .invalidate_document_resources(document, self.document_handle());
            self.request_realtime_rendering_opportunity();
        }
    }

    pub(super) fn note_selection_paint_change(&self) {
        self.dom_host().track_layout_changes(None);
        #[cfg(feature = "devtools")]
        if let Some(state) = &self.realtime_layout_state {
            let mut layout = self.document_layout_state.borrow_mut();
            layout.invalidate_screen_paint_inputs();
            layout.mark_visual_state_dirty();
            drop(layout);
            if state.has_screen_paint_consumers() {
                self.request_realtime_rendering_opportunity();
            }
        }
    }

    /// Ordinary scrolling refreshes the projection. Embedded CSS scroll
    /// offsets are also inputs to the SVG's retained paint snapshot.
    pub(crate) fn note_realtime_scroll_change(&self, target: Option<DomHandle>) {
        if let Some(state) = &self.realtime_layout_state {
            if let Some(target) = target {
                let document = self.layout_document_for_source(target);
                let embedded = document.is_some_and(|document| {
                    self.with_latest_layout_tree_for_document(document, |tree| {
                        tree.contains_embedded_svg_css_source(target)
                    }) == Some(true)
                });
                if embedded {
                    self.dom_host().note_embedded_layout_scroll_change(target);
                } else {
                    self.dom_host().note_tracked_scroll_target(target);
                    state.dirty_scroll_documents.borrow_mut().extend(document);
                }
            }
            self.invalidate_layout_projection();
            self.request_realtime_rendering_opportunity();
        } else if self.layout_policy == moli_page_types::LayoutPolicy::Lazy {
            let mut layout = self.document_layout_state.borrow_mut();
            if let Some(document) = target.and_then(|node| self.layout_document_for_source(node)) {
                if let Some(slot) = layout.document_layout_mut(document, self.document_handle()) {
                    slot.svg_viewports = None;
                }
            } else {
                layout.clear_svg_viewports();
            }
        }
    }

    pub(crate) fn retained_box_tree_updates(
        &self,
        document: DomHandle,
        root: DomHandle,
        targets: Vec<(DomHandle, LayoutTargetChange)>,
        resolve: impl FnOnce(
            HashSet<DomHandle>,
        ) -> Option<indexmap::IndexMap<DomHandle, StyleInvalidationScope>>,
    ) -> Option<(
        Vec<LayoutSourceChange<DomHandle>>,
        impl Fn(DomHandle) -> Option<LayoutSourceUpdate> + '_,
    )> {
        let host = self.dom_host();
        drop(host.tracked_layout_updates(document, root)?);
        let mut changes: indexmap::IndexMap<_, _> = targets
            .into_iter()
            .map(|(target, change)| {
                (
                    target,
                    match change {
                        LayoutTargetChange::Scroll => LayoutSourceChange::Scroll(target),
                        LayoutTargetChange::ElementStyle => {
                            LayoutSourceChange::ElementStyle(target)
                        }
                        LayoutTargetChange::Node => LayoutSourceChange::Node(target),
                        LayoutTargetChange::Subtree => LayoutSourceChange::Subtree(target),
                    },
                )
            })
            .collect();
        // A seek or cancellation at the same clock time only resamples
        // tracked edits. An advancing clock also affects other running effects.
        let sample = self.document_animation_sample(document, self.animation_layout_sample());
        let (clock_changed, targets_changed) = self
            .document_layout_state
            .try_borrow()
            .ok()
            .and_then(|layout| {
                let old = layout.latest_layout.member(document)?.revisions?;
                let slot = layout.document_layout(document, self.document_handle())?;
                Some((
                    old.animation_sample != sample,
                    old.animation_revision != slot.animation_revision,
                ))
            })
            // Capture may already own the layout slot.
            .unwrap_or((true, true));
        let mut samples = HashSet::new();
        if clock_changed && sample.is_some() {
            samples = self.animation_service().ticking_targets();
            samples.retain(|&node| {
                host.is_connected(node) && host.owner_document_handle(node) == Some(document)
            });
        }
        if clock_changed || targets_changed {
            // A paused or retired effect may be absent from ticking_targets.
            samples.extend(changes.iter().filter_map(|(&node, change)| {
                (!matches!(change, LayoutSourceChange::Scroll(_)) && host.element(node).is_some())
                    .then_some(node)
            }));
        }
        let targets = resolve(samples)?;
        host.merge_layout_style_updates(
            document,
            targets.into_iter().map(|(target, scope)| {
                let (change, update) = match scope {
                    StyleInvalidationScope::Element => (
                        LayoutSourceChange::ElementStyle(target),
                        LayoutUpdateScope::Node,
                    ),
                    StyleInvalidationScope::Subtree => (
                        LayoutSourceChange::Subtree(target),
                        LayoutUpdateScope::Subtree,
                    ),
                };
                // Preserve native edits and stronger earlier observations.
                // A style-only update can still be skipped if it reverted.
                let current = changes.entry(target).or_insert(change);
                if matches!(current, LayoutSourceChange::Scroll(_))
                    || scope == StyleInvalidationScope::Subtree
                {
                    *current = change;
                }
                (target, update)
            }),
        );
        let updates = host.tracked_layout_updates(document, root)?;
        Some((changes.into_values().collect(), move |node| {
            updates.get(&node).map(|scope| match scope {
                LayoutUpdateScope::Descendants => LayoutSourceUpdate::Descendants,
                LayoutUpdateScope::Node => LayoutSourceUpdate::Node,
                LayoutUpdateScope::Subtree => LayoutSourceUpdate::Subtree,
            })
        }))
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

    fn animation_layout_sample(&self) -> Option<Instant> {
        self.animation_service()
            .has_ticking_target(|node| self.dom_host().is_connected(node))
            .then(|| self.animation_time())
    }

    fn document_animation_sample(
        &self,
        document: DomHandle,
        sample: Option<Instant>,
    ) -> Option<Instant> {
        sample.filter(|_| {
            self.child_browsing_contexts.is_empty()
                || self.animation_service().has_ticking_target(|node| {
                    let host = self.dom_host();
                    host.is_connected(node) && host.owner_document_handle(node) == Some(document)
                })
        })
    }

    pub(crate) fn ensure_observable_document_layout(
        &self,
        document: DomHandle,
    ) -> Result<(), LayoutError> {
        if self.layout_policy.is_realtime() {
            self.ensure_document_screen_layout(document, LayoutFlushReason::SynchronousGeometry)
        } else {
            self.ensure_observable_layout()
        }
    }

    pub(crate) fn has_published_realtime_screen_layout(&self) -> bool {
        self.realtime_layout_state.as_ref().is_some_and(|state| {
            state.has_complete_publication.get()
                || self
                    .document_layout_state
                    .borrow()
                    .latest_layout
                    .main()
                    .is_some()
        })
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
