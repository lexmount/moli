use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use moli_layout::{
    LayoutCssImageReference, LayoutError, LayoutFlushReason, LayoutFrameCoverage,
    LayoutPassMetrics, LayoutPassRequest, LayoutPassResult, LayoutTreeRetentionMetrics,
    LayoutViewport, MeasuredLayoutPass, RetainedLayoutWorld, ScrollProjectionRefresh,
};
use smallvec::SmallVec;
use style::servo::restyle_damage::ServoRestyleDamage;

use super::super::{
    OwnerDispatchScope, layout::ActiveLayoutPass, layout_snapshot::LatestLayoutTreeCache,
};
use super::{PageScriptHost, RealtimeLayoutState, ScreenLayoutContext};
use crate::{
    document_runtime::DomHandle,
    layout_renderer::{
        DocumentLayout, DocumentLayoutInputs, DocumentLayoutPublication, DocumentLayoutRevisions,
        LayoutPassFeedback, ScreenLayoutEnvironment, build_screen_document_layout,
        measure_screen_document_layout, screen_targets_allow_layout_reuse,
    },
    style_engine::StyloStyleEnvironment,
};

const MAX_FRAME_DEPTH: usize = 32;

type ScreenPassWork = (
    Option<Box<RetainedLayoutWorld<DomHandle>>>,
    Option<MeasuredLayoutPass<DomHandle>>,
);

fn screen_pass_request(
    viewport: LayoutViewport,
    reason: LayoutFlushReason,
    retain_paint: bool,
) -> LayoutPassRequest {
    let visible = viewport.css_width > 0 && viewport.css_height > 0;
    LayoutPassRequest::new(viewport, reason)
        .with_frame_coverage(LayoutFrameCoverage::AllLayoutBoxes)
        .with_scroll_projection(true)
        .with_published_paint(cfg!(feature = "devtools") && visible)
        .with_screen_paint(retain_paint && visible)
}

struct ScreenDocument {
    document: DomHandle,
    frame: Option<DomHandle>,
    viewport: LayoutViewport,
    depth: usize,
}

#[derive(Default)]
struct ScreenUpdate {
    fragments: Option<(
        DocumentLayoutInputs,
        Box<moli_layout::ScreenLayoutUpdate<DomHandle>>,
    )>,
    inputs: SmallVec<[DocumentLayoutInputs; 4]>,
    documents: HashMap<DomHandle, DocumentLayoutPublication>,
    // Full traversals can retire every unvisited member. Scoped reads only
    // retire members that lost a placement or root on the updated path.
    visible: Option<HashSet<DomHandle>>,
    retired: HashSet<DomHandle>,
    images: Vec<LayoutCssImageReference<DomHandle>>,
    metrics: Option<LayoutPassMetrics>,
    frame_placements_changed: bool,
}

impl PageScriptHost {
    pub(super) fn screen_layout_context(
        &self,
        state: &RealtimeLayoutState,
        animation_sample: Option<Instant>,
    ) -> Result<ScreenLayoutContext, LayoutError> {
        let revision = state.non_dom_revision.get().ok_or_else(|| {
            LayoutError::source_contract("screen layout", "source revision exhausted")
        })?;
        let document = self.document_handle();
        Ok(ScreenLayoutContext {
            document,
            viewport: self.layout_viewport_for_document(document),
            environment: ScreenLayoutEnvironment {
                revision,
                media: StyloStyleEnvironment::from_emulated_media(self.emulated_media()),
                scrollbars_hidden: self.scrollbars_hidden,
            },
            source_dom_version: self.dom_host().dom_version(),
            animation_revision: state.animation_revision.get(),
            animation_sample,
        })
    }

    fn screen_document_inputs(
        &self,
        document: DomHandle,
        frame: Option<DomHandle>,
        context: ScreenLayoutContext,
    ) -> DocumentLayoutInputs {
        let scope = frame.map_or(OwnerDispatchScope::Top, OwnerDispatchScope::Child);
        DocumentLayoutInputs {
            document,
            frame,
            root: self
                .dom_host()
                .dom()
                .document_element_handle_for_document(document),
            target: self.current_window_document_task_target_for_dispatch_scope(scope),
            revisions: DocumentLayoutRevisions {
                dom: self.dom_host().document_layout_version(document),
                stylesheets: self
                    .style_engine
                    .source_set_generation_for_document(document),
                resources: self
                    .document_layout_state
                    .borrow()
                    .layout_resource_revision(document, self.document_handle()),
                environment: context.environment,
                animation_revision: context.animation_revision,
                animation_sample: context.animation_sample,
            },
        }
    }

    pub(super) fn screen_capture_inputs(
        &self,
        context: ScreenLayoutContext,
    ) -> Vec<DocumentLayoutInputs> {
        let mut documents = vec![self.screen_document_inputs(context.document, None, context)];
        documents.extend(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .filter_map(|frame| {
                    let document = self.screen_child_document(frame)?;
                    Some(self.screen_document_inputs(document, Some(frame), context))
                }),
        );
        documents
    }

    fn screen_child_document(&self, frame: DomHandle) -> Option<DomHandle> {
        self.child_browsing_context_host_is_active(frame)
            .then(|| self.child_browsing_context_document_handle(frame))
            .flatten()
    }

    fn screen_source_matches(
        &self,
        state: &RealtimeLayoutState,
        context: ScreenLayoutContext,
        inputs: &[DocumentLayoutInputs],
    ) -> bool {
        matches!(self.screen_layout_context(state, context.animation_sample), Ok(current) if current == context)
            && inputs.iter().all(|input| {
                input
                    .frame
                    .is_none_or(|frame| self.screen_child_document(frame) == Some(input.document))
                    && self.screen_document_inputs(input.document, input.frame, context) == *input
            })
    }

    pub(in crate::native_bridge::context_host) fn ensure_current_screen_layout(
        &self,
        reason: LayoutFlushReason,
    ) -> Result<(), LayoutError> {
        self.update_screen_layout(reason, None)
    }

    pub(in crate::native_bridge::context_host) fn ensure_layout_current(
        &self,
        reason: LayoutFlushReason,
    ) -> Result<(), LayoutError> {
        let _active = ActiveLayoutPass::enter(&self.layout_pass_active)?;
        let state = self
            .realtime_layout_state
            .as_ref()
            .expect("Realtime layout state");
        let context = self.screen_layout_context(state, self.animation_layout_sample())?;
        let document = context.document;
        let input = self.screen_document_inputs(document, None, context);
        let (Some(root), Some(_)) = (input.root, input.owner()) else {
            return Ok(());
        };
        if self
            .prepare_screen_document_update(input, context.viewport, false, true)
            .is_none()
        {
            return Ok(());
        }
        let mut feedback = LayoutPassFeedback::new(self, true);
        let (retained, _) = {
            let mut layout = self.document_layout_state.borrow_mut();
            self.take_screen_layout_work(&mut layout.latest_layout.main, input, None, &mut feedback)
        };
        // A later paint can use the accepted numeric result after projection.
        let request =
            screen_pass_request(context.viewport, reason, true).with_retained_layout_world();
        let measured = self.with_font_services(document, |services| {
            measure_screen_document_layout(self, root, services, request, &mut feedback, retained)
        })?;
        if !self.screen_source_matches(state, context, &[input]) {
            return Err(screen_source_changed());
        }
        #[cfg(test)]
        state
            .main_numeric_solves
            .set(state.main_numeric_solves.get() + 1);
        self.image_resources
            .accept_numeric_layout(document, &measured);
        let mut feedback = feedback.commit();
        if let Some(coverage) = feedback.documents.get_mut(&document).and_then(Option::take) {
            self.style_engine.publish_screen_styles(document, coverage);
        }
        let mut layout = self.document_layout_state.borrow_mut();
        layout
            .latest_layout
            .main
            .store_measurement(input, context.viewport, measured, feedback);
        self.dom_host().track_layout_changes(Some(document));
        state.has_complete_publication.set(false);
        Ok(())
    }

    fn take_screen_layout_work(
        &self,
        slot: &mut DocumentLayout,
        input: DocumentLayoutInputs,
        resume_viewport: Option<LayoutViewport>,
        feedback: &mut LayoutPassFeedback<'_>,
    ) -> ScreenPassWork {
        if let Some(viewport) = resume_viewport
            && let Some(measured) = slot.take_measurement_for_publication(input, viewport, feedback)
        {
            return (None, Some(measured));
        }
        let (previous, mut work) = slot.take_work_for_measurement(input);
        if let Some(work) = &mut work
            && !previous.is_some_and(|old| {
                old.environment == input.revisions.environment
                    && old.stylesheets == input.revisions.stylesheets
                    && (old.resources == input.revisions.resources
                        || self
                            .dom_host()
                            .tracked_layout_targets(input.document)
                            .is_some())
            })
        {
            work.clear_inline_svg_layouts();
        }
        (work, None)
    }

    pub(in crate::native_bridge::context_host) fn take_screen_capture_layout(
        &self,
        request: LayoutPassRequest,
        feedback: &mut LayoutPassFeedback<'_>,
    ) -> Result<ScreenPassWork, LayoutError> {
        let state = self
            .realtime_layout_state
            .as_ref()
            .expect("Realtime layout state");
        let context = self.screen_layout_context(state, self.animation_layout_sample())?;
        let input = self.screen_document_inputs(context.document, None, context);
        let can_resume = request.retains_layout_world()
            && !self
                .style_engine
                .has_screen_style_invalidation(input.document);
        let mut layout = self.document_layout_state.borrow_mut();
        Ok(self.take_screen_layout_work(
            &mut layout.latest_layout.main,
            input,
            can_resume.then_some(request.viewport),
            feedback,
        ))
    }

    /// Return the original style dirtiness if this Document needs a pass.
    fn prepare_screen_document_update(
        &self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
        retain_paint: bool,
        numeric_only: bool,
    ) -> Option<bool> {
        let document = input.document;
        let style_dirty = self.style_engine.has_screen_style_invalidation(document);
        let may_reuse_publication = if numeric_only {
            let layout = self.document_layout_state.borrow();
            if !style_dirty
                && layout
                    .latest_layout
                    .main
                    .measurement_matches(input, viewport)
            {
                return None;
            }
            // Read tracked damage directly when a DOM edit has changed the revision.
            layout.latest_layout.main().is_some_and(|member| {
                member
                    .revisions
                    .is_some_and(|old| old.dom == input.revisions.dom)
            })
        } else {
            true
        };
        if style_dirty {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(document);
        }
        if may_reuse_publication
            && self.reuse_screen_document(input, viewport, retain_paint, style_dirty)
        {
            return None;
        }
        if !style_dirty {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(document);
        }
        Some(style_dirty)
    }

    pub(super) fn ensure_document_screen_layout(
        &self,
        document: DomHandle,
        reason: LayoutFlushReason,
    ) -> Result<(), LayoutError> {
        if self.layout_pass_active.get() {
            return Err(LayoutError::ReentrantLayoutPass);
        }
        let Some(path) = self.screen_document_path(document) else {
            return Ok(());
        };
        // With no subframes, the root read also satisfies the page barrier.
        let path = (!self.child_browsing_contexts.is_empty()).then_some(path);
        self.update_screen_layout(reason, path)
    }

    fn screen_document_path(&self, mut document: DomHandle) -> Option<SmallVec<[DomHandle; 4]>> {
        let mut path = SmallVec::new();
        // Resolve the whole owner chain so traversal can distinguish a hidden
        // ancestor from a visible path exceeding the layout depth limit.
        while document != self.document_handle() {
            let frame = self.layout_frame_for_document(document)?;
            if !self.child_browsing_context_host_is_active(frame) || path.contains(&frame) {
                return None;
            }
            path.push(frame);
            document = self.dom_host().owner_document_handle(frame)?;
        }
        Some(path)
    }

    fn update_screen_layout(
        &self,
        reason: LayoutFlushReason,
        mut path: Option<SmallVec<[DomHandle; 4]>>,
    ) -> Result<(), LayoutError> {
        let _active = ActiveLayoutPass::enter(&self.layout_pass_active)?;
        let _animation_time = self
            .common
            .animation_clock
            .enter_script_time(self.animation_time());
        let state = self
            .realtime_layout_state
            .as_ref()
            .expect("Realtime policy installs its document state");
        let context = self.screen_layout_context(state, self.animation_layout_sample())?;
        let main = self.screen_document_inputs(context.document, None, context);
        if main.root.is_none() {
            if !self.screen_source_matches(state, context, &[main]) {
                return Err(screen_source_changed());
            }
            if self
                .document_layout_state
                .borrow()
                .latest_layout
                .main()
                .is_some()
                || !state.has_complete_publication.get()
            {
                self.clear_layout_rect_cache();
                self.document_layout_state
                    .borrow_mut()
                    .clear_latest_layout();
                self.dom_host().track_layout_changes(None);
                state.clear_publication();
                self.did_complete_screen_layout(state);
            }
            return Ok(());
        }
        let start = Instant::now();
        let retain_paint = state.has_screen_paint_consumers();
        let mut update = ScreenUpdate {
            visible: path.is_none().then(HashSet::new),
            ..ScreenUpdate::default()
        };
        let mut feedback = LayoutPassFeedback::new(self, true);
        let mut retained_embedded_boxes = 0;
        let mut pending = SmallVec::<[ScreenDocument; 4]>::new();
        pending.push(ScreenDocument {
            document: context.document,
            frame: None,
            viewport: context.viewport,
            depth: 0,
        });
        while let Some(ScreenDocument {
            document,
            frame,
            viewport,
            depth,
        }) = pending.pop()
        {
            let input = if frame.is_none() {
                main
            } else {
                self.screen_document_inputs(document, frame, context)
            };
            update.inputs.push(input);
            let Some(root) = input.root else {
                if update.visible.is_none() {
                    let layout = self.document_layout_state.borrow();
                    self.retire_screen_subtree(
                        &layout.latest_layout,
                        document,
                        &mut update.retired,
                    );
                }
                continue;
            };
            if depth >= MAX_FRAME_DEPTH
                || update
                    .visible
                    .as_mut()
                    .is_some_and(|visible| !visible.insert(document))
            {
                return Err(LayoutError::source_contract(
                    "embedded frame coverage",
                    "required Document exceeds the frame depth or repeats a visible Document",
                ));
            }
            let update_style =
                self.prepare_screen_document_update(input, viewport, retain_paint, false);
            if let Some(style_dirty) = update_style {
                let request = screen_pass_request(viewport, reason, retain_paint);
                let (work, measured) = {
                    let mut layout = self.document_layout_state.borrow_mut();
                    layout
                        .document_layout_mut(document, context.document)
                        .map_or((None, None), |slot| {
                            self.take_screen_layout_work(
                                slot,
                                input,
                                (!style_dirty).then_some(viewport),
                                &mut feedback,
                            )
                        })
                };
                let request = if input.owner().is_some() {
                    request.with_retained_layout_world()
                } else {
                    request
                };
                #[cfg(test)]
                let resumed_layout = measured.is_some();
                let mut pass = self.with_font_services(document, |services| {
                    build_screen_document_layout(
                        self,
                        root,
                        services,
                        request,
                        &mut feedback,
                        work,
                        measured,
                    )
                })?;
                #[cfg(test)]
                if frame.is_none() && !resumed_layout {
                    state
                        .main_numeric_solves
                        .set(state.main_numeric_solves.get() + 1);
                }
                update.metrics.get_or_insert(pass.metrics());
                if frame.is_some() {
                    retained_embedded_boxes += pass.metrics().retained_box_count;
                }
                update.images.extend(pass.take_css_image_references());
                let mut pass = match pass.into_update() {
                    Ok(pass) => pass,
                    Err(patch) => {
                        // Only the main Document without embedded placements
                        // can defer ownership transfer until publication.
                        debug_assert!(frame.is_none());
                        // Resolving styles in this pass can start or reverse a
                        // transition. The patch already reflects this sample.
                        // Leave the original inputs intact for source validation.
                        let mut input = input;
                        input.revisions.animation_sample = self.animation_layout_sample();
                        update.fragments = Some((input, patch));
                        continue;
                    }
                };
                let work = pass.take_retained_layout();
                let publication = DocumentLayoutPublication::new(
                    frame,
                    input.owner(),
                    pass.into_tree(),
                    work,
                    Some(input.revisions),
                );
                let member = &publication.geometry;
                let layout = self.document_layout_state.borrow();
                let old = layout.latest_layout.get(document);
                update.frame_placements_changed |= old.is_none()
                    || old.is_some_and(|old| old.embedded_frames().next().is_some())
                    || member.tree.embedded_frames().next().is_some();
                if update.visible.is_none()
                    && let Some(old) = old
                    && old.embedded_frames().next().is_some()
                {
                    let placed: HashSet<_> = member
                        .tree
                        .embedded_frames()
                        .map(|placement| placement.source)
                        .collect();
                    for lost in old
                        .embedded_frames()
                        .filter(|old| !placed.contains(&old.source))
                    {
                        if self.dom_host().owner_document_handle(lost.source) == Some(document)
                            && let Some(child) =
                                self.child_browsing_context_document_handle(lost.source)
                        {
                            self.retire_screen_subtree(
                                &layout.latest_layout,
                                child,
                                &mut update.retired,
                            );
                        }
                    }
                }
                update.documents.insert(document, publication);
            }
            let layout = self.document_layout_state.borrow();
            let member = update
                .documents
                .get(&document)
                .map(|publication| &publication.geometry)
                .or_else(|| layout.latest_layout.member(document))
                .expect("visited Document has a layout");
            if update_style.is_none() && frame.is_some() {
                retained_embedded_boxes += member.retention.box_count;
            }
            let child = |placement: &moli_layout::FrozenEmbeddedFrame<DomHandle>| {
                Some(ScreenDocument {
                    document: self.screen_child_document(placement.source)?,
                    frame: Some(placement.source),
                    viewport: placement.viewport,
                    depth: depth + 1,
                })
            };
            if let Some(path) = &mut path {
                if let Some(frame) = path.pop()
                    && let Some(placement) = member
                        .tree
                        .embedded_frames()
                        .find(|placement| placement.source == frame)
                {
                    pending.extend(child(placement));
                }
            } else {
                pending.extend(member.tree.embedded_frames().rev().filter_map(child));
            }
        }

        if let Some(metrics) = &mut update.metrics {
            metrics.elapsed = start.elapsed();
            metrics.retained_embedded_box_count = retained_embedded_boxes;
        }
        #[cfg(test)]
        {
            *state.last_checked_documents.borrow_mut() =
                update.inputs.iter().map(|input| input.document).collect();
        }
        let metrics = update.metrics;
        self.publish_screen_update(state, context, update, feedback, retain_paint)?;
        if let Some(metrics) = metrics {
            self.record_layout_pass(metrics);
        }
        Ok(())
    }

    fn retire_screen_subtree(
        &self,
        layout: &LatestLayoutTreeCache,
        document: DomHandle,
        retired: &mut HashSet<DomHandle>,
    ) {
        if let Some(tree) = layout.get(document)
            && retired.insert(document)
        {
            for placement in tree.embedded_frames() {
                if let Some(child) = self.child_browsing_context_document_handle(placement.source) {
                    self.retire_screen_subtree(layout, child, retired);
                }
            }
        }
    }

    pub(super) fn finish_screen_capture(
        &self,
        context: ScreenLayoutContext,
        documents: Vec<DocumentLayoutInputs>,
        retain_paint: bool,
        mut pass: LayoutPassResult<DomHandle>,
        mut feedback: LayoutPassFeedback<'_>,
    ) -> Result<(), LayoutError> {
        let state = self.realtime_layout_state.as_ref().ok_or_else(|| {
            LayoutError::source_contract("screen layout", "layout policy changed during pass")
        })?;
        if pass.viewport != context.viewport || self.screen_capture_inputs(context) != documents {
            return Err(screen_source_changed());
        }
        let main = documents[0];
        let mut update = ScreenUpdate {
            inputs: documents.into_iter().collect(),
            documents: std::mem::take(&mut feedback.embedded),
            images: pass.take_css_image_references(),
            metrics: Some(pass.metrics),
            frame_placements_changed: true,
            ..ScreenUpdate::default()
        };
        for input in &update.inputs {
            if let Some(member) = update.documents.get_mut(&input.document) {
                member.geometry.revisions = Some(input.revisions);
            }
        }
        let work = pass.take_retained_layout();
        update.documents.insert(
            main.document,
            DocumentLayoutPublication::new(
                None,
                main.owner(),
                pass.into_tree(),
                work,
                Some(main.revisions),
            ),
        );
        update.visible = Some(update.documents.keys().copied().collect());
        self.publish_screen_update(
            state,
            context,
            update,
            feedback,
            retain_paint && state.has_screen_paint_consumers(),
        )
    }

    fn publish_screen_update(
        &self,
        state: &RealtimeLayoutState,
        context: ScreenLayoutContext,
        mut update: ScreenUpdate,
        feedback: LayoutPassFeedback<'_>,
        retain_paint: bool,
    ) -> Result<(), LayoutError> {
        let complete = update.visible.is_some();
        let is_retired = |document| {
            update.visible.as_ref().map_or_else(
                || update.retired.contains(&document),
                |visible| !visible.contains(&document),
            )
        };
        let replaced = |document| {
            update.documents.contains_key(&document)
                || (document == context.document && update.fragments.is_some())
        };
        let dirty = state.dirty_scroll_documents.borrow();
        let scrolled: SmallVec<[DomHandle; 4]> = update
            .inputs
            .iter()
            .filter(|input| {
                input.root.is_some() && dirty.contains(&input.document) && !replaced(input.document)
            })
            .map(|input| input.document)
            .collect();
        drop(dirty);
        let changes_geometry = update.fragments.is_some()
            || !update.documents.is_empty()
            || !update.retired.is_empty()
            || (complete
                && self
                    .document_layout_state
                    .borrow()
                    .latest_layout
                    .members()
                    .any(|(document, _)| is_retired(document)));
        if !changes_geometry && scrolled.is_empty() {
            if complete {
                state.dirty_scroll_documents.borrow_mut().clear();
                if !state.has_complete_publication.get() {
                    self.did_complete_screen_layout(state);
                }
            }
            return Ok(());
        }
        if !self.screen_source_matches(state, context, &update.inputs) {
            return Err(screen_source_changed());
        }
        let mut retired_geometry = false;
        let mut sampled_animation = context.animation_sample.is_some();
        if changes_geometry {
            let layout = self.document_layout_state.borrow();
            // The retention budget covers every retained tree, including
            // Documents whose inputs a scoped read does not inspect.
            let mut retention = update
                .documents
                .values()
                .fold(LayoutTreeRetentionMetrics::default(), |total, member| {
                    total.combined(member.geometry.retention)
                });
            for (document, member) in layout.latest_layout.members() {
                if is_retired(document) {
                    retired_geometry = true;
                } else if !replaced(document) {
                    retention = retention.combined(member.retention);
                    continue;
                }
                sampled_animation |= member
                    .revisions
                    .is_some_and(|revisions| revisions.animation_sample.is_some());
            }
            if let Some((input, patch)) = &update.fragments {
                sampled_animation |= input.revisions.animation_sample.is_some();
                let current = layout
                    .latest_layout
                    .get(context.document)
                    .ok_or_else(screen_source_changed)?;
                retention = retention.combined(
                    patch
                        .retention_metrics(current)
                        .ok_or_else(screen_source_changed)?,
                );
            }
            retention.validate()?;
            #[cfg(all(test, feature = "devtools"))]
            if update.fragments.is_some() && state.reject_fragment_update.replace(false) {
                return Err(screen_source_changed());
            }
            if state.css_images_need_preparation.get() {
                let mut pending = state
                    .css_images
                    .borrow()
                    .iter()
                    .filter(|image| {
                        self.layout_document_for_source(image.source)
                            .is_some_and(|document| !is_retired(document) && !replaced(document))
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                pending.append(&mut update.images);
                update.images = pending;
            }
        }
        let mut scroll_changed = false;
        {
            let mut layout = self.document_layout_state.borrow_mut();
            for document in scrolled {
                if let Some(member) = layout.latest_layout.member_mut(document) {
                    scroll_changed |= member.tree.refresh_scroll_projection(|source| {
                        crate::layout_renderer::native_scroll_offset(self.dom_host(), source)
                    })? == ScrollProjectionRefresh::Changed;
                }
            }
            if let Some((input, patch)) = update.fragments {
                let current = layout
                    .latest_layout
                    .member_mut(context.document)
                    .ok_or_else(screen_source_changed)?;
                let mut pass = patch
                    .commit(&mut current.tree)
                    .ok_or_else(screen_source_changed)?;
                #[cfg(all(test, feature = "devtools"))]
                state.fragment_updates.set(state.fragment_updates.get() + 1);
                let work = pass.take_retained_layout();
                update.documents.insert(
                    context.document,
                    DocumentLayoutPublication::new(
                        None,
                        input.owner(),
                        pass.into_tree(),
                        work,
                        Some(input.revisions),
                    ),
                );
            }
            if changes_geometry {
                layout.latest_layout.apply_updates(
                    context.document,
                    update.documents,
                    update.visible.as_ref(),
                    &update.retired,
                );
                if !retain_paint {
                    layout.discard_full_screen_paint();
                }
            }
        }
        if complete {
            state.dirty_scroll_documents.borrow_mut().clear();
        } else {
            let mut dirty = state.dirty_scroll_documents.borrow_mut();
            for input in &update.inputs {
                dirty.remove(&input.document);
            }
            for document in &update.retired {
                dirty.remove(document);
            }
        }
        if changes_geometry {
            // Removing a rootless or hidden Document can also remove existing
            // cross-frame geometry, even when the parent did not need solving.
            self.finish_layout_geometry_publication(
                context.document,
                context.viewport,
                update.metrics,
                update.frame_placements_changed || retired_geometry || scroll_changed,
            );
            state
                .css_images_need_preparation
                .set(!update.images.is_empty());
            *state.css_images.borrow_mut() = update.images.into();
            for &document in &update.retired {
                self.image_resources
                    .accept_layout(document, std::iter::empty(), |_| false);
            }
            self.did_publish_screen_layout(state, feedback.commit(), sampled_animation);
            state.has_complete_publication.set(false);
        } else {
            #[cfg(feature = "devtools")]
            if scroll_changed {
                self.publish_scroll_frame_geometry();
            }
        }
        if complete && !state.has_complete_publication.get() {
            self.did_complete_screen_layout(state);
        }
        Ok(())
    }

    fn reuse_screen_document(
        &self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
        retain_paint: bool,
        style_dirty: bool,
    ) -> bool {
        if !input.revisions.permits_reuse() {
            return false;
        }
        let document = input.document;
        let (old, can_project) = {
            let layout = self.document_layout_state.borrow();
            if layout
                .latest_layout
                .slot(document)
                .is_some_and(DocumentLayout::has_pending_measurement)
            {
                return false;
            }
            let Some(member) = layout
                .latest_layout
                .member(document)
                .filter(|member| input.matches_member(member, viewport))
                .filter(|_| {
                    !retain_paint
                        || viewport.css_width == 0
                        || viewport.css_height == 0
                        || layout
                            .latest_layout
                            .work(document)
                            .is_some_and(|work| work.has_full_paint())
                })
            else {
                return false;
            };
            let Some(old) = member.revisions else {
                return false;
            };
            let can_project = (style_dirty
                || old.animation_sample.is_some()
                || old.animation_revision != input.revisions.animation_revision)
                && document == self.document_handle()
                && self.child_browsing_contexts.is_empty()
                && layout.has_reusable_layout();
            (old, can_project)
        };
        let resample = old.animation_revision != input.revisions.animation_revision
            || (old
                .animation_sample
                .is_some_and(|time| time != self.animation_time())
                && old.animation_sample != input.revisions.animation_sample);
        let host = self.dom_host();
        let projectable_update = can_project
            && old.environment == input.revisions.environment
            && old.stylesheets == input.revisions.stylesheets
            && old.resources == input.revisions.resources
            && (style_dirty || old.dom == input.revisions.dom)
            && (host.tracked_layout_changes_allow_projection(document)
                || (resample
                    && old.dom == input.revisions.dom
                    && host
                        .tracked_layout_targets(document)
                        .is_some_and(|targets| targets.is_empty())));
        if old != input.revisions && !projectable_update {
            return false;
        }
        if style_dirty || resample {
            let first_sample =
                old.animation_sample.is_none() && input.revisions.animation_sample.is_some();
            if !self.screen_styles_allow_document_reuse(
                document,
                can_project,
                first_sample,
                resample,
            ) {
                return false;
            }
            if let Some(member) = self
                .document_layout_state
                .borrow_mut()
                .latest_layout
                .member_mut(document)
            {
                // Resolving a changed style can itself start a transition.
                member.revisions = Some(DocumentLayoutRevisions {
                    animation_sample: self.animation_layout_sample(),
                    ..input.revisions
                });
            }
            self.style_engine.consume_screen_style_work(document);
            if projectable_update {
                self.dom_host().track_layout_changes(Some(document));
            }
        }
        true
    }

    /// A time tick has no cascade damage. Compare against the actual last
    /// sample, including descendants that inherit animated values. The last
    /// tick can retire an effect before ticking_targets() sees it.
    fn collect_animation_styles(
        &self,
        document: DomHandle,
        updates: &mut crate::style_engine::ScreenProjectionStyleUpdates,
    ) -> bool {
        let host = self.dom_host();
        let Some(changes) = host.tracked_layout_targets(document) else {
            return false;
        };
        let mut pending = self.animation_service().ticking_targets();
        pending.extend(changes.into_iter().filter_map(|(node, change)| {
            (change != super::LayoutTargetChange::Scroll).then_some(node)
        }));
        if pending.is_empty() {
            return false;
        }
        let mut stack: Vec<_> = pending.into_iter().collect();
        stack.extend(updates.styles.drain(..).map(|(node, _)| node));
        let mut visited = HashSet::new();
        let mut observation = crate::layout_renderer::layout_style_read_scope(
            self,
            document,
            self.layout_viewport_for_document(document),
            None,
        );
        while let Some(node) = stack.pop() {
            if !visited.insert(node) {
                continue;
            }
            if host.containing_shadow_root(node).is_some()
                || host.shadow_root_handle(node).is_some()
                || host.assigned_slot_for_node(node).is_some()
                || host.svg_element(node).is_some()
            {
                return false;
            }
            let Some(previous) = self
                .document_layout_state
                .borrow()
                .latest_layout
                .work(document)
                .and_then(|work| work.published_style(node))
                .cloned()
            else {
                return false;
            };
            let Some((sample, None, None)) = observation.read(node).into_element_computed_values()
            else {
                return false;
            };
            let Some((damage, hint)) = crate::style_engine::sampled_repaint(&previous, &sample)
            else {
                return false;
            };
            if !hint.is_empty() {
                // A background transition affects only children explicitly
                // inheriting reset properties. Color can flow down the tree.
                let reset_only = style::invalidation::element::restyle_hints::RestyleHint::RECASCADE_SELF_IF_INHERIT_RESET_STYLE.contains(hint);
                observation.with_resolution_pass(document, |pass| {
                    stack.extend(host.child_handles(node).filter(|&child| {
                        host.node(child).is_some_and(|n| n.is_element())
                            && (!reset_only || pass.may_inherit_reset_style(child))
                    }));
                });
            }
            updates.damage |= damage;
            updates.styles.push((node, sample));
        }
        true
    }

    fn screen_styles_allow_document_reuse(
        &self,
        document: DomHandle,
        can_project: bool,
        first_sample: bool,
        resample: bool,
    ) -> bool {
        let supported_damage = if can_project {
            ServoRestyleDamage::RECALCULATE_OVERFLOW
        } else {
            ServoRestyleDamage::empty()
        };
        let Some(restyles) =
            self.style_engine
                .screen_restyle_targets(self.dom_host(), document, supported_damage)
        else {
            return false;
        };
        if !restyles.targets.is_empty()
            && !screen_targets_allow_layout_reuse(
                self,
                document,
                restyles.targets,
                restyles.after,
                supported_damage,
            )
        {
            return false;
        }
        if !can_project {
            return true;
        }

        let Some(mut updates) = self
            .style_engine
            .screen_projection_style_updates(document, supported_damage)
        else {
            return false;
        };
        if first_sample {
            let mut uncovered = self.animation_service().ticking_targets();
            for (node, _) in &updates.styles {
                uncovered.remove(node);
            }
            if !uncovered.is_empty() {
                return false;
            }
        }
        if resample {
            if !self.collect_animation_styles(document, &mut updates) {
                return false;
            }
        } else if updates.styles.is_empty() {
            return true;
        } else {
            // Stylo damage describes the after-change cascade. Paint the same
            // sampled values as a fresh pass, including inherited transitions.
            let mut observation = crate::layout_renderer::layout_style_read_scope(
                self,
                document,
                self.layout_viewport_for_document(document),
                None,
            );
            for (node, style) in &mut updates.styles {
                if !crate::native_bridge::animation::css::animation_style_may_apply(self, *node) {
                    continue;
                }
                let Some(sample) = observation.read(*node).computed_values() else {
                    return false;
                };
                if !style::servo_arc::Arc::ptr_eq(style, &sample) {
                    let damage = ServoRestyleDamage::compute_style_difference::<
                        moli_selector::StyloElement<'_>,
                    >(style, &sample)
                    .damage;
                    if !supported_damage.contains(damage) {
                        return false;
                    }
                    updates.damage |= damage;
                    *style = sample;
                }
            }
        }
        if ServoRestyleDamage::REPAINT.contains(updates.damage) {
            return crate::layout_renderer::with_screen_styles(self, document, |resolver| {
                self.document_layout_state
                    .borrow_mut()
                    .update_repaint_styles(updates.styles, resolver)
            });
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

    pub(crate) fn realtime_main_layout_is_current(&self) -> bool {
        let Some(state) = &self.realtime_layout_state else {
            return false;
        };
        let Ok(context) = self.screen_layout_context(state, self.animation_layout_sample()) else {
            return false;
        };
        let input = self.screen_document_inputs(context.document, None, context);
        if input.root.is_none() {
            return state.has_complete_publication.get()
                && self
                    .document_layout_state
                    .borrow()
                    .latest_layout
                    .main()
                    .is_none();
        }
        self.screen_document_is_current(input, context.viewport)
    }

    fn screen_document_is_current(
        &self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
    ) -> bool {
        input.revisions.permits_reuse()
            && !self
                .style_engine
                .has_screen_style_invalidation(input.document)
            && self
                .document_layout_state
                .borrow()
                .latest_layout
                .slot(input.document)
                .is_some_and(|slot| {
                    !slot.has_pending_measurement()
                        && slot.published.as_ref().is_some_and(|member| {
                            input.matches_member(member, viewport)
                                && member.revisions == Some(input.revisions)
                        })
                })
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn realtime_screen_layout_is_current(&self) -> bool {
        if !self.realtime_main_layout_is_current() {
            return false;
        }
        let state = self.realtime_layout_state.as_ref().unwrap();
        let context = self
            .screen_layout_context(state, self.animation_layout_sample())
            .unwrap();
        let layout = self.document_layout_state.borrow();
        let mut frames = Vec::new();
        if let Some(main) = layout.latest_layout.main() {
            frames.extend(main.tree.embedded_frames().copied());
        }
        while let Some(frame) = frames.pop() {
            let Some(document) = self.screen_child_document(frame.source) else {
                continue;
            };
            let input = self.screen_document_inputs(document, Some(frame.source), context);
            if input.root.is_some() {
                if !self.screen_document_is_current(input, frame.viewport) {
                    return false;
                }
                let tree = layout.latest_layout.get(document).unwrap();
                frames.extend(tree.embedded_frames().copied());
            }
        }
        true
    }
}

fn screen_source_changed() -> LayoutError {
    LayoutError::source_contract(
        "screen layout",
        "source inputs or Document owners changed during layout",
    )
}
