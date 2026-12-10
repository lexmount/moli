use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use moli_layout::{
    DocumentLayoutServices, FrozenLayoutTree, LayoutSize, LayoutTransform2D, LayoutViewport,
    MeasuredLayoutPass, RetainedLayoutWorld,
};

use crate::{
    document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner,
    style_engine::StyloStyleEnvironment,
};

#[derive(Default)]
pub(crate) struct DocumentLayout {
    // Text shaping can consult published geometry while using these services.
    pub(crate) services: OnceCell<Rc<RefCell<DocumentLayoutServices>>>,
    pub(crate) published: Option<PublishedDocumentLayout>,
    pub(crate) work: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    pub(crate) current: Option<Box<CurrentDocumentLayout>>,
    pub(crate) resource_revision: u64,
    /// Measurements from the current inputs for Lazy SVG DOM queries.
    pub(crate) svg_viewports: Option<Box<SvgViewportSample>>,
}

impl DocumentLayout {
    pub(crate) fn layout_services(&self) -> &Rc<RefCell<DocumentLayoutServices>> {
        self.services.get_or_init(Rc::default)
    }

    pub(crate) fn publish(&mut self, publication: DocumentLayoutPublication) {
        self.published = Some(publication.geometry);
        self.work = publication.work;
        self.current = None;
    }

    pub(crate) fn clear_publication(&mut self) {
        self.published = None;
        self.work = None;
        self.current = None;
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
        self.work.take()
    }
}

pub(crate) struct CurrentDocumentLayout {
    pub(crate) document: DomHandle,
    pub(crate) root: DomHandle,
    pub(crate) owner: FrameDocumentTaskOwner,
    pub(crate) viewport: LayoutViewport,
    pub(crate) revisions: DocumentLayoutRevisions,
    pub(crate) measured: MeasuredLayoutPass<DomHandle>,
    pub(crate) feedback: super::ScreenLayoutFeedback,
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
}

impl DocumentLayoutRevisions {
    pub(crate) fn permits_reuse(self) -> bool {
        [self.dom, self.stylesheets, self.resources]
            .into_iter()
            .all(|revision| revision != u64::MAX)
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeLayoutWorkingSetMetrics {
    pub(crate) box_count: usize,
    pub(crate) retained_box_count: usize,
    pub(crate) retained_inline_layout_hits: usize,
}

#[cfg(test)]
impl NativeLayoutWorkingSetMetrics {
    pub(crate) fn from_pass(pass: &moli_layout::LayoutPassResult<DomHandle>) -> Self {
        Self {
            box_count: pass.metrics.box_count,
            retained_box_count: pass.metrics.retained_box_count,
            retained_inline_layout_hits: pass.retained_inline_layout_hits(),
        }
    }
}
