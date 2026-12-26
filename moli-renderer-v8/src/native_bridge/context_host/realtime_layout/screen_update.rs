use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use anyhow::{Context as _, anyhow, bail, ensure};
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

enum ScreenReuse {
    Current,
    Paint,
    Projection,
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
            animation_sample,
        })
    }

    fn screen_document_inputs(
        &self,
        document: DomHandle,
        frame: Option<DomHandle>,
        context: ScreenLayoutContext,
    ) -> DocumentLayoutInputs {
        let sample = self.document_animation_sample(document, context.animation_sample);
        self.screen_document_inputs_at(document, frame, context, sample)
    }

    fn screen_document_inputs_at(
        &self,
        document: DomHandle,
        frame: Option<DomHandle>,
        context: ScreenLayoutContext,
        animation_sample: Option<Instant>,
    ) -> DocumentLayoutInputs {
        let scope = frame.map_or(OwnerDispatchScope::Top, OwnerDispatchScope::Child);
        let layout = self.document_layout_state.borrow();
        let slot = layout.document_layout(document, context.document);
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
                resources: slot.map_or(0, |slot| slot.resource_revision),
                environment: context.environment,
                animation_revision: slot.map_or(0, |slot| slot.animation_revision),
                animation_sample,
            },
        }
    }

    fn screen_capture_documents(
        &self,
        main: DomHandle,
    ) -> impl Iterator<Item = (DomHandle, Option<DomHandle>)> + '_ {
        std::iter::once((main, None)).chain(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .filter_map(|frame| Some((self.screen_child_document(frame)?, Some(frame)))),
        )
    }

    pub(super) fn screen_capture_inputs(
        &self,
        context: ScreenLayoutContext,
    ) -> Vec<DocumentLayoutInputs> {
        self.screen_capture_documents(context.document)
            .map(|(document, frame)| self.screen_document_inputs(document, frame, context))
            .collect()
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
        // Style resolution can start or cancel transitions during this pass.
        // Keep the captured sample for each document and recheck its live revisions.
        matches!(self.screen_layout_context(state, context.animation_sample), Ok(current) if current == context)
            && inputs.iter().all(|input| {
                input
                    .frame
                    .is_none_or(|frame| self.screen_child_document(frame) == Some(input.document))
                    && self.screen_document_inputs_at(
                        input.document,
                        input.frame,
                        context,
                        input.revisions.animation_sample,
                    ) == *input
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
        let request_started = moli_trace::cpu_profile_enabled().then(Instant::now);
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
            .prepare_screen_document_update(input, context.viewport, false, true)?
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
        let mut measured = self.with_font_services(document, |services| {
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
        if let Some(started) = request_started {
            measured.defer_publication(started);
            tracing::info!(target: "moli_cpu_profile", stage = "screen_measured", ?document,
                measurement = measured.measurement_id(), work_us = started.elapsed().as_micros());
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
    ) -> Result<Option<bool>, LayoutError> {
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
                return Ok(None);
            }
            // A style attribute edit also advances the DOM revision. Give
            // it the same style validation as a full geometry query before
            // resorting to numeric layout. Edits inside an inline SVG can
            // also reuse the outer layout after checking their scope.
            (style_dirty
                && self
                    .dom_host()
                    .tracked_layout_changes_allow_projection(document))
                || layout.latest_layout.main().is_some_and(|member| {
                    member.tree.has_svg_viewports()
                        || member
                            .revisions
                            .is_some_and(|old| old.dom == input.revisions.dom)
                })
        } else {
            true
        };
        if style_dirty {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(document);
        }
        let reuse = if may_reuse_publication {
            self.reuse_screen_document(input, viewport, retain_paint, style_dirty)
        } else {
            Err(anyhow!("measurement_inputs"))
        };
        if moli_trace::cpu_profile_enabled()
            && (style_dirty || !matches!(reuse, Ok(ScreenReuse::Current)))
        {
            let action = match &reuse {
                Ok(ScreenReuse::Current) => "current",
                Ok(ScreenReuse::Paint) => "paint",
                Ok(ScreenReuse::Projection) => "projection",
                Err(_) => "layout",
            };
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "screen_layout_reuse",
                document = document.index_u32(),
                action,
                reason = reuse.as_ref().err().map(ToString::to_string).unwrap_or_default(),
                style_dirty,
                numeric_only,
            );
        }
        if let Ok(action) = reuse {
            if matches!(action, ScreenReuse::Projection) {
                self.clamp_screen_scroll_positions(document);
                #[cfg(feature = "devtools")]
                self.refresh_projected_wheel_targets(document, input.root)?;
            }
            return Ok(None);
        }
        if !style_dirty {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(document);
        }
        Ok(Some(style_dirty))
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
        let start = Instant::now();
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
        let profile = moli_trace::cpu_profile_enabled();
        let mut deferred = None;
        let mut measurement = 0;
        let mut child_work = std::time::Duration::ZERO;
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
                self.prepare_screen_document_update(input, viewport, retain_paint, false)?;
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
                if frame.is_none() {
                    deferred = measured
                        .as_ref()
                        .and_then(MeasuredLayoutPass::deferred_interval);
                }
                let document_start = profile.then(Instant::now);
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
                if let Some(t) = document_start {
                    let elapsed = t.elapsed();
                    if frame.is_none() {
                        measurement = pass.measurement_id();
                    } else {
                        child_work += elapsed;
                    }
                    tracing::info!(target: "moli_cpu_profile", stage = "screen_document",
                        ?document, depth, measurement = pass.measurement_id(),
                        revision = self.layout_snapshot_cache_publishes.get().saturating_add(1),
                        resumed = frame.is_none() && deferred.is_some(),
                        work_us = elapsed.as_micros());
                }
                update.metrics.get_or_insert(pass.metrics());
                if frame.is_some() {
                    retained_embedded_boxes += pass.metrics().retained_box_count;
                }
                update.images.extend(pass.take_css_image_references());
                // Style resolution may start or cancel the last animation in
                // this document. Both publication paths reflect the resulting
                // sample. Keep the original inputs for source validation.
                let mut input = input;
                input.revisions.animation_sample =
                    self.document_animation_sample(document, self.animation_layout_sample());
                match pass.into_update() {
                    Err(patch) => {
                        // Frame membership is stable. Traverse it below using
                        // the new owner sizes and each child's own dirty input.
                        debug_assert!(frame.is_none());
                        update.frame_placements_changed |= patch.frame_placements_changed();
                        update.fragments = Some((input, patch));
                    }
                    Ok(mut pass) => {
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
                                if self.dom_host().owner_document_handle(lost.source)
                                    == Some(document)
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
                }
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
            let patch = update.fragments.as_ref().filter(|_| frame.is_none());
            let child = |placement: &moli_layout::FrozenEmbeddedFrame<DomHandle>| {
                Some(ScreenDocument {
                    document: self.screen_child_document(placement.source)?,
                    frame: Some(placement.source),
                    viewport: patch.map_or(placement.viewport, |(_, edit)| {
                        edit.frame_viewport(placement)
                    }),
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
        let publication = profile.then(Instant::now);
        self.publish_screen_update(state, context, update, feedback, retain_paint)?;
        if let Some(publish) = publication
            && metrics.is_some()
        {
            let now = Instant::now();
            let wall = now.duration_since(deferred.map_or(start, |(request, _)| request));
            let wait = deferred.map_or(std::time::Duration::ZERO, |(_, end)| {
                start.saturating_duration_since(end)
            });
            tracing::info!(target: "moli_cpu_profile", stage = "screen_publication",
                document = ?context.document, measurement,
                revision = self.layout_snapshot_cache_publishes.get(),
                wall_us = wall.as_micros(), work_us = wall.saturating_sub(wait).as_micros(),
                wait_us = wait.as_micros(), screen_update_us = now.duration_since(start).as_micros(),
                child_work_us = child_work.as_micros(), commit_us = now.duration_since(publish).as_micros());
        }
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
        // A full capture also needs the same documents in the same order.
        // publish_screen_update validates their individual inputs.
        if pass.viewport != context.viewport
            || !self
                .screen_capture_documents(context.document)
                .eq(documents.iter().map(|input| (input.document, input.frame)))
        {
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
        let validating = moli_trace::cpu_profile_enabled().then(Instant::now);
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
            let mut retention = LayoutTreeRetentionMetrics::default();
            for publication in update.documents.values() {
                let member = &publication.geometry;
                retention = retention.combined(member.retention);
                sampled_animation |= member
                    .revisions
                    .is_some_and(|revisions| revisions.animation_sample.is_some());
            }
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
            if validating.is_some() {
                tracing::info!(target: "moli_cpu_profile", stage = "screen_retention",
                    document = ?context.document,
                    revision = self.layout_snapshot_cache_publishes.get().saturating_add(1),
                    boxes = retention.box_count, fragments = retention.fragment_count,
                    estimated_geometry_bytes = retention.estimated_geometry_bytes);
            }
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
        let validated = validating.map(|_| Instant::now());
        let mut scroll_changed = false;
        let mut published = SmallVec::<[DomHandle; 4]>::new();
        {
            let mut layout = self.document_layout_state.borrow_mut();
            for document in scrolled {
                if let Some(member) = layout.latest_layout.member_mut(document) {
                    scroll_changed |= member
                        .tree
                        .refresh_scroll_projection(|source| self.layout_scroll_offset(source))?
                        == ScrollProjectionRefresh::Changed;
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
                published.extend(update.documents.keys().copied());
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
            let committed = validated.map(|_| Instant::now());
            for document in published {
                self.clamp_screen_scroll_positions(document);
            }
            let clamped = committed.map(|_| Instant::now());
            // Removing a rootless or hidden Document can also remove existing
            // cross-frame geometry, even when the parent did not need solving.
            self.finish_layout_geometry_publication(
                context.document,
                context.viewport,
                update.metrics,
                update.frame_placements_changed || retired_geometry || scroll_changed,
            );
            if let (Some(t), Some(v), Some(c), Some(s)) =
                (validating, validated, committed, clamped)
            {
                tracing::info!(target: "moli_cpu_profile", stage = "screen_commit",
                    document = ?context.document, revision = self.layout_snapshot_cache_publishes.get(),
                    validate_us = v.duration_since(t).as_micros(),
                    apply_us = c.duration_since(v).as_micros(),
                    clamp_us = s.duration_since(c).as_micros(),
                    frame_publication_us = s.elapsed().as_micros());
            }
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
    ) -> anyhow::Result<ScreenReuse> {
        ensure!(input.revisions.permits_reuse(), "untracked_inputs");
        let document = input.document;
        let (old, can_project, has_svg) = {
            let layout = self.document_layout_state.borrow();
            if layout
                .latest_layout
                .slot(document)
                .is_some_and(DocumentLayout::has_pending_measurement)
            {
                bail!("pending_measurement");
            }
            let member = layout
                .latest_layout
                .member(document)
                .context("no_publication")?;
            ensure!(input.matches_member(member, viewport), "viewport_or_owner");
            if retain_paint
                && viewport.css_width != 0
                && viewport.css_height != 0
                && !layout
                    .latest_layout
                    .work(document)
                    .is_some_and(|work| work.has_full_paint())
            {
                bail!("missing_paint");
            }
            let old = member.revisions.context("missing_revisions")?;
            let can_project = document == self.document_handle() && layout.has_reusable_layout();
            (old, can_project, member.tree.has_svg_viewports())
        };
        let clock_changed = old.animation_sample != input.revisions.animation_sample;
        let resample =
            clock_changed || old.animation_revision != input.revisions.animation_revision;
        if !style_dirty && old == input.revisions {
            return Ok(ScreenReuse::Current);
        }
        let host = self.dom_host();
        if can_project
            && has_svg
            && old.dom != input.revisions.dom
            && (DocumentLayoutRevisions {
                dom: input.revisions.dom,
                ..old
            }) == input.revisions
            && self.refresh_inline_svg_contents(input, viewport).is_some()
        {
            self.style_engine.consume_screen_style_work(document);
            host.track_layout_changes(Some(document));
            self.clear_layout_rect_cache();
            return Ok(ScreenReuse::Projection);
        }
        let tracked_changes = can_project && host.tracked_layout_changes_allow_projection(document);
        if old != input.revisions {
            ensure!(can_project && (style_dirty || resample), "document_inputs");
            ensure!(
                old.environment == input.revisions.environment,
                "environment"
            );
            ensure!(
                old.stylesheets == input.revisions.stylesheets,
                "stylesheets"
            );
            ensure!(old.resources == input.revisions.resources, "resources");
            ensure!(
                old.dom == input.revisions.dom || (style_dirty && tracked_changes),
                "dom_changes"
            );
            ensure!(
                tracked_changes
                    || (resample
                        && host
                            .tracked_layout_targets(document)
                            .is_some_and(|targets| targets.is_empty())),
                "untracked_changes"
            );
        }
        let action =
            self.refresh_screen_document_styles(document, can_project, resample, clock_changed)?;
        // Resolving a changed style can itself start or finish a transition.
        let animation_sample =
            self.document_animation_sample(document, self.animation_layout_sample());
        if let Some(member) = self
            .document_layout_state
            .borrow_mut()
            .latest_layout
            .member_mut(document)
        {
            member.revisions = Some(DocumentLayoutRevisions {
                animation_sample,
                ..input.revisions
            });
        }
        self.style_engine.consume_screen_style_work(document);
        if tracked_changes {
            self.dom_host().track_layout_changes(Some(document));
        }
        if resample {
            // A paint-only animation sample can change pixels without a DOM
            // edit or a new projection. Publish it to screen consumers too.
            if matches!(action, ScreenReuse::Paint) {
                self.document_layout_state
                    .borrow_mut()
                    .mark_visual_state_dirty();
            }
            self.note_realtime_animation_sample();
        }
        Ok(action)
    }

    fn refresh_inline_svg_contents(
        &self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
    ) -> Option<()> {
        let root = input.root?;
        let host = self.dom_host();
        let mut targets = host.tracked_layout_targets(input.document)?;
        let &(first, _) = targets.first()?;
        if !std::iter::successors(host.flat_tree_parent(first), |&n| host.flat_tree_parent(n))
            .any(|n| host.svg_element(n).is_some())
        {
            return None;
        }
        // A text node added and replaced between two reads can already be
        // detached. Its parent's child list was tracked independently.
        targets.retain(|&(node, change)| {
            change != super::LayoutTargetChange::Subtree
                || !host.node(node).is_some_and(|n| n.is_text())
                || host.is_connected(node)
        });
        let (source, changes) = {
            let layout = self.document_layout_state.borrow();
            let work = layout.latest_layout.work(input.document)?;
            crate::layout_renderer::inline_svg_update_source(self, root, viewport, targets, work)?
        };
        let mut layout = self.document_layout_state.borrow_mut();
        let (member, work) = layout.latest_layout.main.publication_with_work_mut()?;
        if !work?.refresh_inline_svg_contents(&mut member.tree, &source, &changes) {
            return None;
        }
        member.revisions = Some(input.revisions);
        member.retention = member.tree.retention_metrics();
        layout.mark_visual_state_dirty();
        Some(())
    }

    fn refresh_screen_document_styles(
        &self,
        document: DomHandle,
        can_project: bool,
        resample: bool,
        clock_changed: bool,
    ) -> anyhow::Result<ScreenReuse> {
        let supported_damage = if can_project {
            ServoRestyleDamage::RECALCULATE_OVERFLOW
        } else {
            ServoRestyleDamage::empty()
        };
        let host = self.dom_host();
        let restyles = self
            .style_engine
            .screen_restyle_targets(host, document, supported_damage)
            .context("restyle_scope")?;
        let svg_roots = if restyles.targets.is_empty() {
            Vec::new()
        } else {
            screen_targets_allow_layout_reuse(
                self,
                document,
                restyles.targets,
                restyles.after,
                supported_damage,
            )?
        };
        if !can_project {
            return Ok(ScreenReuse::Current);
        }
        let mut targets =
            self.style_engine
                .screen_projection_targets(host, document, supported_damage)?;
        targets.extend(svg_roots);
        if resample {
            // A final tick can retire an effect, and a hover change can
            // cancel a transition while resolving styles. In the latter
            // case only the cascade may still have the affected target.
            let changes = host
                .tracked_layout_targets(document)
                .context("untracked_sample")?;
            // Commands at the current sample already identified their
            // targets. Only advancing time requires looking at other effects.
            if clock_changed {
                targets.extend(
                    self.animation_service()
                        .ticking_targets()
                        .into_iter()
                        .filter(|&node| host.is_connected(node)),
                );
            }
            targets.extend(changes.into_iter().filter_map(|(node, change)| {
                (change != super::LayoutTargetChange::Scroll).then_some(node)
            }));
        }
        if targets.is_empty() {
            ensure!(!resample, "missing_sample");
            return Ok(ScreenReuse::Current);
        }
        let reprojected = crate::layout_renderer::with_screen_styles(self, document, |resolver| {
            let mut styles =
                Vec::<moli_layout::ScreenStyleUpdate<DomHandle>>::with_capacity(targets.len());
            let mut visited = HashSet::new();
            let mut svg_updates = HashMap::<_, usize>::new();
            while let Some(mut node) = targets.pop() {
                if resample && !visited.insert(node) {
                    continue;
                }
                let changed = node;
                let svg = host.svg_element(node).is_some();
                if svg {
                    // Only the viewport has a CSS box. Preserve the actual
                    // changed branches for the retained SVG solver.
                    while let Some(parent) = host.parent_node(node)
                        && host.svg_element(parent).is_some()
                    {
                        node = parent;
                    }
                    if let Some(&index) = svg_updates.get(&node) {
                        styles[index].add_svg_change(changed);
                        continue;
                    }
                }
                if resample
                    && (!host.is_connected(node)
                        || host.owner_document_handle(node) != Some(document)
                        || (self.style_engine.screen_uses_lazy_pseudo(document, node)
                            && !host.is_html_element_named(node, "details")))
                {
                    bail!("unsupported_sample");
                }
                if svg && self.skip_hidden_screen_svg(document, node, resolver)? {
                    continue;
                }
                let next = resolver
                    .element_styles(node)
                    .context("style_resolution")?
                    .context("missing_style")?;
                let mut update = moli_layout::ScreenStyleUpdate::new(node, next);
                if svg {
                    svg_updates.insert(node, styles.len());
                    update.add_svg_change(changed);
                } else if resample {
                    self.extend_sampled_children(document, &mut update, &mut targets)?;
                }
                styles.push(update);
            }
            self.document_layout_state
                .borrow_mut()
                .refresh_screen_styles(styles, resolver, |source| self.layout_scroll_offset(source))
        })?;
        if reprojected {
            self.clear_layout_rect_cache();
            Ok(ScreenReuse::Projection)
        } else {
            Ok(ScreenReuse::Paint)
        }
    }

    fn skip_hidden_screen_svg(
        &self,
        document: DomHandle,
        root: DomHandle,
        resolver: &mut dyn moli_layout::LayoutStyleResolver<DomHandle>,
    ) -> anyhow::Result<bool> {
        {
            let layout = self.document_layout_state.borrow();
            let work = layout
                .latest_layout
                .work(document)
                .context("missing_work")?;
            if work.published_style(root).is_some() {
                return Ok(false);
            }
            ensure!(!work.has_svg_consumers(root), "svg_dependencies");
        }
        // Only skip a missing viewport if it is still hidden. A newly
        // displayed SVG needs a CSS box and a measured viewport.
        let host = self.dom_host();
        let mut current = Some(root);
        while let Some(node) = current
            && node != document
        {
            let styles = resolver
                .element_styles(node)
                .context("style_resolution")?
                .context("missing_style")?;
            if styles.primary().display() == moli_layout::LayoutDisplay::None {
                return Ok(true);
            }
            current = host.parent_node(node);
        }
        bail!("unmapped_svg")
    }

    fn extend_sampled_children(
        &self,
        document: DomHandle,
        update: &mut moli_layout::ScreenStyleUpdate<DomHandle>,
        targets: &mut Vec<DomHandle>,
    ) -> anyhow::Result<()> {
        // Ticking effects can change inherited values without any
        // selector invalidation. Follow Stylo's child restyle hint
        // for the sampled values, including explicit inheritance.
        use style::computed_value_flags::ComputedValueFlags;
        use style::invalidation::element::restyle_hints::RestyleHint;
        let host = self.dom_host();
        let layout = self.document_layout_state.borrow();
        let work = layout
            .latest_layout
            .work(document)
            .context("missing_work")?;
        let hint = work.sample_primary(update, crate::style_engine::published_style_difference)?;
        if !hint.is_empty() {
            let only_reset = RestyleHint::RECASCADE_SELF_IF_INHERIT_RESET_STYLE.contains(hint);
            let inherits = |child: &DomHandle| {
                host.node(*child).is_some_and(|n| n.is_element())
                    && (!only_reset
                        || work.published_style(*child).is_none_or(|style| {
                            style
                                .flags
                                .contains(ComputedValueFlags::INHERITS_RESET_STYLE)
                        }))
            };
            // A sample changes values on the already published tree. Follow
            // the builder's inheritance edges through hosts and slots. A
            // distribution change still needs the ordinary DOM update.
            let node = update.source();
            if host.has_shadow_roots()
                && (host.shadow_root_handle(node).is_some()
                    || host.is_html_element_named(node, "slot"))
            {
                targets.extend(
                    crate::dom_presentation::flat_children(host, document, node)
                        .into_iter()
                        .filter(inherits),
                );
            } else {
                targets.extend(host.child_handles(node).filter(inherits));
            }
        }
        Ok(())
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
