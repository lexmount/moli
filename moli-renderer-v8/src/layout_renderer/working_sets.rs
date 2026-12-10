use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use moli_layout::{
    DocumentLayoutServices, FrozenLayoutTree, LayoutSize, LayoutTransform2D, LayoutViewport,
    RetainedLayoutWorld,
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
    pub(crate) resource_revision: u64,
    /// Measurements from the current inputs for Lazy SVG DOM queries.
    pub(crate) svg_viewports: Option<Box<SvgViewportSample>>,
}

impl DocumentLayout {
    pub(crate) fn layout_services(&self) -> &Rc<RefCell<DocumentLayoutServices>> {
        self.services.get_or_init(Rc::default)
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
    pub(crate) work: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    pub(crate) revisions: Option<DocumentLayoutRevisions>,
    pub(crate) scoped_offset_size: Cell<Option<ScopedOffsetSize>>,
    pub(crate) retention: moli_layout::LayoutTreeRetentionMetrics,
}

#[derive(Clone, Copy)]
pub(crate) struct ScopedOffsetSize {
    pub(crate) source: DomHandle,
    pub(crate) revisions: DocumentLayoutRevisions,
    pub(crate) style_inputs: u64,
    pub(crate) size: LayoutSize,
}

impl PublishedDocumentLayout {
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
            frame,
            owner,
            tree: Box::new(tree),
            work,
            revisions,
            scoped_offset_size: Cell::new(None),
            retention,
        }
    }

    pub(crate) fn take_work(
        &mut self,
        frame: Option<DomHandle>,
        owner: FrameDocumentTaskOwner,
        root: DomHandle,
    ) -> Option<Box<RetainedLayoutWorld<DomHandle>>> {
        if self.frame != frame || self.owner != Some(owner) || self.tree.source_root() != root {
            return None;
        }
        self.work.take()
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

    pub(crate) fn same_external_inputs(self, other: Self) -> bool {
        self.environment == other.environment
            && self.stylesheets == other.stylesheets
            && self.resources == other.resources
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
