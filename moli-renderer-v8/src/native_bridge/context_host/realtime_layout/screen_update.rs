use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use moli_layout::{
    FrozenEmbeddedFrame, LayoutError, LayoutFlushReason, LayoutFrameCoverage, LayoutPassRequest,
    LayoutTreeRetentionMetrics, LayoutViewport,
};

use super::super::layout::ActiveLayoutPass;
use super::{DocumentLayoutInputs, PageScriptHost, RealtimeLayoutState, ScreenLayoutInputs};
use crate::{
    document_runtime::DomHandle,
    layout_renderer::{LayoutPassFeedback, PublishedDocumentLayout, build_screen_document_layout},
    native_bridge::WindowDocumentOwner,
};

struct ScreenDocument<'a> {
    input: &'a DocumentLayoutInputs,
    viewport: LayoutViewport,
    depth: usize,
    parent_updated: bool,
}

impl PageScriptHost {
    pub(super) fn update_screen_documents(
        &self,
        state: &RealtimeLayoutState,
        inputs: ScreenLayoutInputs,
        source_dom_version: u64,
        retain_paint: bool,
        reason: LayoutFlushReason,
        requested: Option<DomHandle>,
    ) -> Result<(), LayoutError> {
        let _active = ActiveLayoutPass::enter(&self.layout_pass_active)?;
        let start = Instant::now();
        let prior = state.published.borrow();
        let mut frame_placements_changed = prior.as_ref().is_none_or(|prior| {
            prior.documents.len() != inputs.documents.len()
                || prior
                    .documents
                    .iter()
                    .zip(&inputs.documents)
                    .any(|(old, new)| {
                        old.document != new.document
                            || old.frame != new.frame
                            || old.root != new.root
                            || old.target != new.target
                    })
        });
        let compatible_environment = prior.as_ref().is_some_and(|prior| {
            prior.non_dom == inputs.non_dom
                && prior.environment == inputs.environment
                && prior.scrollbars_hidden == inputs.scrollbars_hidden
        });
        let scope = requested
            .filter(|_| {
                compatible_environment
                    && prior
                        .as_ref()
                        .is_some_and(|prior| prior.viewport == inputs.viewport)
            })
            .and_then(|document| self.layout_scope(document, &inputs));
        drop(prior);
        let by_frame: HashMap<_, _> = inputs
            .documents
            .iter()
            .filter_map(|input| Some((input.frame?, input)))
            .collect();
        let main = self.document_handle();
        let mut pending = vec![ScreenDocument {
            input: &inputs.documents[0],
            viewport: inputs.viewport,
            depth: 0,
            parent_updated: false,
        }];
        let mut visible = HashSet::new();
        let mut updated = HashMap::new();
        let mut feedback = LayoutPassFeedback::screen_update(self);
        let mut new_images = Vec::new();
        let mut retention = LayoutTreeRetentionMetrics::default();
        let mut metrics = None;
        let mut retained_embedded_boxes = 0;
        let mut complete = true;

        while let Some(ScreenDocument {
            input,
            viewport,
            depth,
            parent_updated,
        }) = pending.pop()
        {
            let Some(root) = input.root else {
                continue;
            };
            let document = input.document;
            if depth >= 32 || !visible.insert(document) {
                return Err(LayoutError::source_contract(
                    "embedded frame coverage",
                    "required Document exceeds the frame depth or repeats a visible Document",
                ));
            }
            let owner = input.target.and_then(|target| match target.owner() {
                WindowDocumentOwner::Frame(owner) => Some(owner),
                WindowDocumentOwner::LightweightPopup(_) => None,
            });
            let requires_paint = viewport.css_width > 0 && viewport.css_height > 0;
            let reusable = compatible_environment
                && owner.is_some()
                && input.revisions.permits_reuse()
                && !self.style_engine.has_screen_style_invalidation(document);
            let selected = scope.as_ref().is_none_or(|scope| scope.contains(&document));
            {
                let layout = self.document_layout_state.borrow();
                if let Some(member) = layout.latest_layout.member(document).filter(|member| {
                    member.owner == owner
                        && member.frame == input.frame
                        && member.tree.source_root() == root
                        && member.tree.viewport == viewport
                        && member.tree.has_scroll_projection()
                }) {
                    let current = reusable
                        && member.revisions == Some(input.revisions)
                        && (!retain_paint
                            || !requires_paint
                            || member
                                .work
                                .as_ref()
                                .is_some_and(|work| work.has_full_paint()));
                    if current || !selected {
                        complete &= current;
                        retention = retention.combined(member.retention);
                        if input.frame.is_some() {
                            retained_embedded_boxes += member.retention.box_count;
                        }
                        queue_children(
                            &mut pending,
                            member.tree.embedded_frames(),
                            &by_frame,
                            depth,
                            false,
                        );
                        continue;
                    }
                }
            }
            if !selected && !parent_updated {
                visible.remove(&document);
                complete = false;
                continue;
            }

            let request = LayoutPassRequest::new(viewport, reason)
                .with_frame_coverage(LayoutFrameCoverage::AllLayoutBoxes)
                .with_scroll_projection(true)
                .with_published_paint(cfg!(feature = "devtools") && requires_paint)
                .with_screen_paint(retain_paint && requires_paint);
            let request = if owner.is_some() {
                request.with_retained_layout_world()
            } else {
                request
            };
            let mut pass = {
                let mut layout = self.document_layout_state.borrow_mut();
                frame_placements_changed |= layout
                    .latest_layout
                    .get(document)
                    .is_some_and(|tree| tree.embedded_frames().next().is_some());
                let work = owner.and_then(|owner| {
                    layout
                        .latest_layout
                        .take_document_work(document, input.frame, owner, root)
                });
                layout.with_services_for_document(document, main, |services, _| {
                    build_screen_document_layout(self, root, services, request, &mut feedback, work)
                })?
            };
            metrics.get_or_insert(pass.metrics);
            if input.frame.is_some() {
                retained_embedded_boxes += pass.metrics.retained_box_count;
            }
            new_images.extend(pass.take_css_image_references());
            let work = pass.take_retained_layout();
            let member = PublishedDocumentLayout::new(
                input.frame,
                owner,
                pass.into_tree(),
                work,
                Some(input.revisions),
            );
            frame_placements_changed |= member.tree.embedded_frames().next().is_some();
            retention = retention.combined(member.retention);
            queue_children(
                &mut pending,
                member.tree.embedded_frames(),
                &by_frame,
                depth,
                true,
            );
            updated.insert(document, member);
        }

        if self.dom_host().dom_version() != source_dom_version
            || self.screen_layout_inputs(state)? != inputs
        {
            return Err(LayoutError::source_contract(
                "screen layout",
                "source inputs or Document owners changed during layout",
            ));
        }
        retention.validate()?;
        if !complete && updated.is_empty() {
            if state.scroll_projection_dirty.get() {
                self.refresh_published_scroll_projection()?;
                state.scroll_projection_dirty.set(false);
            }
            return Ok(());
        }
        let image_references = if state.css_images_need_preparation.get() {
            let mut pending = state
                .css_images
                .borrow()
                .iter()
                .filter(|image| {
                    self.layout_document_for_source(image.source)
                        .is_some_and(|document| {
                            visible.contains(&document) && !updated.contains_key(&document)
                        })
                })
                .cloned()
                .collect::<Vec<_>>();
            pending.append(&mut new_images);
            pending
        } else {
            new_images
        };
        {
            let mut layout = self.document_layout_state.borrow_mut();
            if state.scroll_projection_dirty.get() {
                frame_placements_changed |= layout.latest_layout.refresh_reused_scroll_projection(
                    &visible,
                    &updated,
                    |source| crate::layout_renderer::native_scroll_offset(self.dom_host(), source),
                )?;
            }
            layout.latest_layout.apply_updates(main, updated, &visible);
            if !retain_paint {
                layout.discard_full_screen_paint();
            }
        }
        let feedback = feedback.commit();
        if let Some(metrics) = &mut metrics {
            metrics.elapsed = start.elapsed();
            metrics.retained_embedded_box_count = retained_embedded_boxes;
            self.record_layout_pass(*metrics);
        }
        self.finish_layout_geometry_publication(
            main,
            inputs.viewport,
            metrics,
            frame_placements_changed,
        );
        state
            .css_images_need_preparation
            .set(!image_references.is_empty());
        *state.css_images.borrow_mut() = image_references.into();
        self.did_publish_screen_layout(state, inputs, feedback, complete);
        Ok(())
    }

    fn layout_scope(
        &self,
        mut document: DomHandle,
        inputs: &ScreenLayoutInputs,
    ) -> Option<HashSet<DomHandle>> {
        let mut scope = HashSet::new();
        for _ in 0..32 {
            if !scope.insert(document) {
                break;
            }
            if document == self.document_handle() {
                return Some(scope);
            }
            let frame = inputs
                .documents
                .iter()
                .find(|input| input.document == document)?
                .frame?;
            document = self.dom_host().owner_document_handle(frame)?;
        }
        None
    }
}

fn queue_children<'a, 'b>(
    pending: &mut Vec<ScreenDocument<'a>>,
    placements: impl DoubleEndedIterator<Item = &'b FrozenEmbeddedFrame<DomHandle>>,
    by_frame: &HashMap<DomHandle, &'a DocumentLayoutInputs>,
    depth: usize,
    parent_updated: bool,
) {
    pending.extend(placements.rev().filter_map(|frame| {
        Some(ScreenDocument {
            input: *by_frame.get(&frame.source)?,
            viewport: frame.viewport,
            depth: depth + 1,
            parent_updated,
        })
    }));
}
