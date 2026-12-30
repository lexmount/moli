use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use moli_layout::{
    DocumentLayoutServices, FrozenLayoutTree, LayoutPseudo, LayoutQuery, LayoutQueryAnswer,
    LayoutSize, LayoutTransform2D, LayoutViewport, MeasuredLayoutPass, RetainedLayoutWorld,
};

use super::{LayoutPassFeedback, ScreenLayoutFeedback};
use crate::{
    document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner,
    native_bridge::WindowDocumentTaskTarget, style_engine::StyloStyleEnvironment,
    window_document_identity::WindowDocumentOwner,
};

#[derive(Default)]
pub(crate) struct DocumentLayout {
    // Text shaping can consult published geometry while using these services.
    pub(crate) services: OnceCell<Rc<RefCell<DocumentLayoutServices>>>,
    pub(crate) published: Option<PublishedDocumentLayout>,
    work: Option<DocumentLayoutWork>,
    pub(crate) resource_revision: u64,
    pub(crate) animation_revision: u64,
    /// Measurements from the current inputs for Lazy SVG DOM queries.
    pub(crate) svg_viewports: Option<Box<SvgViewportSample>>,
}

enum DocumentLayoutWork {
    Retained(Box<RetainedLayoutWorld<DomHandle>>),
    Measured(Box<MeasuredDocumentLayout>),
}

impl DocumentLayout {
    pub(crate) fn layout_services(&self) -> &Rc<RefCell<DocumentLayoutServices>> {
        self.services.get_or_init(Rc::default)
    }

    pub(crate) fn publish(&mut self, publication: DocumentLayoutPublication) {
        self.published = Some(publication.geometry);
        self.work = publication.work.map(DocumentLayoutWork::Retained);
    }

    pub(crate) fn clear_publication(&mut self) {
        self.published = None;
        self.clear_work();
    }

    pub(crate) fn clear_work(&mut self) {
        drop(self.take_measurement());
        self.work = None;
    }

    pub(crate) fn is_owned_by(&self, owner: FrameDocumentTaskOwner) -> bool {
        self.published
            .as_ref()
            .is_some_and(|member| member.owner == Some(owner))
            || self
                .pending_measurement()
                .is_some_and(|current| current.input.owner() == Some(owner))
    }

    pub(crate) fn retained_work(&self) -> Option<&RetainedLayoutWorld<DomHandle>> {
        match &self.work {
            Some(DocumentLayoutWork::Retained(work)) => Some(work),
            _ => None,
        }
    }

    pub(crate) fn publication_with_work_mut(
        &mut self,
    ) -> Option<(
        &mut PublishedDocumentLayout,
        Option<&mut RetainedLayoutWorld<DomHandle>>,
    )> {
        let publication = self.published.as_mut()?;
        let work = match &mut self.work {
            Some(DocumentLayoutWork::Retained(work)) => Some(work.as_mut()),
            _ => None,
        };
        Some((publication, work))
    }

    pub(crate) fn take_work(
        &mut self,
        frame: Option<DomHandle>,
        owner: FrameDocumentTaskOwner,
        root: DomHandle,
    ) -> Option<Box<RetainedLayoutWorld<DomHandle>>> {
        let geometry = self.published.as_ref()?;
        if geometry.frame != frame
            || geometry.owner != Some(owner)
            || geometry.tree.source_root() != root
        {
            return None;
        }
        match self
            .work
            .take_if(|work| matches!(work, DocumentLayoutWork::Retained(_)))
        {
            Some(DocumentLayoutWork::Retained(work)) => Some(work),
            _ => None,
        }
    }

    pub(crate) fn take_work_for_measurement(
        &mut self,
        input: DocumentLayoutInputs,
    ) -> (
        Option<DocumentLayoutRevisions>,
        Option<Box<RetainedLayoutWorld<DomHandle>>>,
    ) {
        if let Some(current) = self.take_measurement() {
            if !current.belongs_to(input) {
                return (None, None);
            }
            return (
                Some(current.input.revisions),
                current.measured.into_retained_layout(),
            );
        }
        let revisions = self.published.as_ref().and_then(|member| member.revisions);
        let work = input
            .owner()
            .zip(input.root)
            .and_then(|(owner, root)| self.take_work(input.frame, owner, root));
        (revisions, work)
    }

    pub(crate) fn store_measurement(
        &mut self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
        measured: MeasuredLayoutPass<DomHandle>,
        feedback: ScreenLayoutFeedback,
    ) {
        self.work = Some(DocumentLayoutWork::Measured(Box::new(
            MeasuredDocumentLayout {
                input,
                viewport,
                measured,
                feedback,
            },
        )));
    }

    #[cfg(test)]
    pub(crate) fn measured_image_changes(&self) -> &moli_layout::ImageBoxChanges<DomHandle> {
        self.pending_measurement()
            .expect("pending numeric layout")
            .measured
            .image_box_changes()
    }

    pub(crate) fn has_pending_measurement(&self) -> bool {
        self.pending_measurement().is_some()
    }

    pub(crate) fn measurement_matches(
        &self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
    ) -> bool {
        input.revisions.permits_reuse()
            && self
                .pending_measurement()
                .is_some_and(|current| current.input == input && current.viewport == viewport)
    }

    pub(crate) fn answer_numeric_query(
        &self,
        document: DomHandle,
        query: &LayoutQuery<DomHandle>,
    ) -> Option<LayoutQueryAnswer<DomHandle>> {
        self.pending_measurement()
            .filter(|current| current.input.document == document)?
            .measured
            .answer_numeric_query(query)
    }

    /// Whether a measurement that is not published yet has a box. `None` if
    /// the published layout is the newest one.
    pub(crate) fn has_measured_box(
        &self,
        document: DomHandle,
        source: DomHandle,
        pseudo: Option<LayoutPseudo>,
    ) -> Option<bool> {
        let measured = self.unpublished_measurement(document)?;

        Some(match pseudo {
            Some(pseudo) => measured.has_pseudo_box(source, pseudo),
            None => measured.has_principal_box(source),
        })
    }

    pub(crate) fn unpublished_measurement(
        &self,
        document: DomHandle,
    ) -> Option<&MeasuredLayoutPass<DomHandle>> {
        self.pending_measurement()
            .filter(|current| current.input.document == document)
            .map(|current| &current.measured)
    }

    pub(crate) fn take_measurement_for_publication(
        &mut self,
        input: DocumentLayoutInputs,
        viewport: LayoutViewport,
        feedback: &mut LayoutPassFeedback<'_>,
    ) -> Option<MeasuredLayoutPass<DomHandle>> {
        if !self.measurement_matches(input, viewport) {
            return None;
        }
        let current = self.take_measurement()?;
        feedback.resume(current.feedback);
        Some(current.measured)
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn invalidate_paint_inputs(&mut self) {
        // A pending pass sampled paint inputs during inline preparation.
        if self.has_pending_measurement() {
            self.clear_work();
        }
        self.discard_retained_paint();
    }

    pub(crate) fn discard_retained_paint(&mut self) {
        if let Some(DocumentLayoutWork::Retained(work)) = &mut self.work {
            if work.can_reuse_layout() {
                work.discard_paint();
            } else {
                self.clear_work();
            }
        }
    }

    fn pending_measurement(&self) -> Option<&MeasuredDocumentLayout> {
        match &self.work {
            Some(DocumentLayoutWork::Measured(measurement)) => Some(measurement),
            _ => None,
        }
    }

    fn take_measurement(&mut self) -> Option<Box<MeasuredDocumentLayout>> {
        match self.work.take() {
            Some(DocumentLayoutWork::Measured(measurement)) => {
                if let Some(published) = &mut self.published {
                    // The measurement may have consumed style damage for newer geometry.
                    published.revisions = None;
                }
                Some(measurement)
            }
            work => {
                self.work = work;
                None
            }
        }
    }
}

struct MeasuredDocumentLayout {
    input: DocumentLayoutInputs,
    viewport: LayoutViewport,
    measured: MeasuredLayoutPass<DomHandle>,
    feedback: ScreenLayoutFeedback,
}

impl MeasuredDocumentLayout {
    fn belongs_to(&self, input: DocumentLayoutInputs) -> bool {
        self.input.document == input.document
            && self.input.frame == input.frame
            && self.input.root == input.root
            && self.input.target == input.target
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DocumentLayoutInputs {
    pub(crate) document: DomHandle,
    pub(crate) frame: Option<DomHandle>,
    pub(crate) root: Option<DomHandle>,
    pub(crate) target: Option<WindowDocumentTaskTarget>,
    pub(crate) revisions: DocumentLayoutRevisions,
}

impl DocumentLayoutInputs {
    pub(crate) fn owner(self) -> Option<FrameDocumentTaskOwner> {
        match self.target?.owner() {
            WindowDocumentOwner::Frame(owner) => Some(owner),
            WindowDocumentOwner::LightweightPopup(_) => None,
        }
    }

    pub(crate) fn matches_member(
        self,
        member: &PublishedDocumentLayout,
        viewport: LayoutViewport,
    ) -> bool {
        self.owner()
            .is_some_and(|owner| member.owner == Some(owner))
            && member.frame == self.frame
            && self.root == Some(member.tree.source_root())
            && member.tree.viewport == viewport
            && member.tree.has_scroll_projection()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SvgViewportSampleKey {
    pub(crate) document: DomHandle,
    pub(crate) viewport: LayoutViewport,
    pub(crate) environment: StyloStyleEnvironment,
    pub(crate) dom: u64,
    pub(crate) style_inputs: u64,
    pub(crate) stylesheets: u64,
    pub(crate) visual: u64,
    pub(crate) resources: u64,
}

pub(crate) struct SvgViewportSample {
    pub(crate) key: SvgViewportSampleKey,
    pub(crate) coordinates: HashMap<DomHandle, (LayoutSize, LayoutTransform2D)>,
}

pub(crate) struct PublishedDocumentLayout {
    pub(crate) frame: Option<DomHandle>,
    pub(crate) owner: Option<FrameDocumentTaskOwner>,
    pub(crate) tree: Box<FrozenLayoutTree<DomHandle>>,
    pub(crate) revisions: Option<DocumentLayoutRevisions>,
    pub(crate) retention: moli_layout::LayoutTreeRetentionMetrics,
    pub(crate) frozen_container_sizes: Option<Rc<moli_selector::QueryContainerSizes>>,
}

/// A pending publication transfers the snapshot and its matching work to a Document slot.
pub(crate) struct DocumentLayoutPublication {
    pub(crate) geometry: PublishedDocumentLayout,
    work: Option<Box<RetainedLayoutWorld<DomHandle>>>,
}

impl DocumentLayoutPublication {
    pub(crate) fn new(
        frame: Option<DomHandle>,
        owner: Option<FrameDocumentTaskOwner>,
        tree: FrozenLayoutTree<DomHandle>,
        mut work: Option<Box<RetainedLayoutWorld<DomHandle>>>,
        revisions: Option<DocumentLayoutRevisions>,
    ) -> Self {
        let retention = tree.retention_metrics();
        if let Some(work) = &mut work {
            work.prune_inline_svg_layouts(&tree);
        }
        Self {
            geometry: PublishedDocumentLayout {
                frame,
                owner,
                tree: Box::new(tree),
                revisions,
                retention,
                frozen_container_sizes: None,
            },
            work,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ScreenLayoutEnvironment {
    pub(crate) revision: u64,
    pub(crate) media: StyloStyleEnvironment,
    pub(crate) scrollbars_hidden: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DocumentLayoutRevisions {
    pub(crate) dom: u64,
    pub(crate) stylesheets: u64,
    pub(crate) resources: u64,
    pub(crate) environment: ScreenLayoutEnvironment,
    pub(crate) animation_revision: u64,
    pub(crate) animation_sample: Option<std::time::Instant>,
}

impl DocumentLayoutRevisions {
    pub(crate) fn permits_reuse(self) -> bool {
        [
            self.dom,
            self.stylesheets,
            self.resources,
            self.animation_revision,
        ]
        .into_iter()
        .all(|revision| revision != u64::MAX)
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeLayoutWorkingSetMetrics {
    pub(crate) box_count: usize,
    pub(crate) retained_box_count: usize,
    pub(crate) retained_numeric_layout_hits: usize,
    pub(crate) retained_inline_layout_hits: usize,
}

#[cfg(test)]
impl NativeLayoutWorkingSetMetrics {
    pub(crate) fn from_pass(pass: &moli_layout::ScreenLayoutPass<DomHandle>) -> Self {
        Self {
            box_count: pass.metrics().box_count,
            retained_box_count: pass.metrics().retained_box_count,
            retained_numeric_layout_hits: pass.metrics().retained_numeric_layout_hits,
            retained_inline_layout_hits: pass.retained_inline_layout_hits(),
        }
    }
}
