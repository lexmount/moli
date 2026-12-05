use std::rc::Rc;
use std::time::Instant;

use moli_layout::{DocumentLayoutServices, FrozenLayoutTree, RetainedLayoutWorld};
use moli_selector::QueryContainerSizes;

use crate::{
    document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner,
    style_engine::StyloStyleEnvironment,
};

#[derive(Default)]
pub(crate) struct DocumentLayout {
    pub(crate) services: Option<DocumentLayoutServices>,
    pub(crate) published: Option<PublishedDocumentLayout>,
    pub(crate) resource_revision: u64,
}

pub(crate) struct PublishedDocumentLayout {
    pub(crate) frame: Option<DomHandle>,
    pub(crate) owner: Option<FrameDocumentTaskOwner>,
    pub(crate) tree: Box<FrozenLayoutTree<DomHandle>>,
    pub(crate) work: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    pub(crate) revisions: Option<DocumentLayoutRevisions>,
    pub(crate) retention: moli_layout::LayoutTreeRetentionMetrics,
    pub(crate) frozen_container_sizes: Option<Rc<QueryContainerSizes>>,
}

impl PublishedDocumentLayout {
    pub(crate) fn new(
        frame: Option<DomHandle>,
        owner: Option<FrameDocumentTaskOwner>,
        tree: FrozenLayoutTree<DomHandle>,
        work: Option<Box<RetainedLayoutWorld<DomHandle>>>,
        revisions: Option<DocumentLayoutRevisions>,
    ) -> Self {
        let retention = tree.retention_metrics();
        Self {
            frame,
            owner,
            tree: Box::new(tree),
            work,
            revisions,
            retention,
            frozen_container_sizes: None,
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

    pub(crate) fn clear_inline_svg_geometry(&mut self) {
        if self.tree.has_svg_viewports() {
            self.tree.clear_inline_svg_geometry();
            self.retention = self.tree.retention_metrics();
        }
        if let Some(work) = &mut self.work {
            work.clear_inline_svg_images();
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
    pub(crate) animation_sample: Option<Instant>,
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
