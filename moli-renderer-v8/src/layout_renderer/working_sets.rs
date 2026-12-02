use std::collections::HashMap;

use moli_layout::RetainedLayoutWorld;

use crate::{document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner};

struct RetainedDocumentLayout {
    owner: FrameDocumentTaskOwner,
    frame: Option<DomHandle>,
    document: DomHandle,
    root: DomHandle,
    world: Box<RetainedLayoutWorld<DomHandle>>,
}

impl RetainedDocumentLayout {
    fn matches(
        &self,
        owner: FrameDocumentTaskOwner,
        frame: Option<DomHandle>,
        document: DomHandle,
        root: DomHandle,
    ) -> bool {
        self.owner == owner && self.frame == frame && self.document == document && self.root == root
    }
}

/// Each published Document owns only its own working world. Keep the main
/// slot outside the map so a page without embedded Documents needs no table.
#[derive(Default)]
pub(crate) struct RetainedDocumentLayouts {
    main: Option<RetainedDocumentLayout>,
    embedded: HashMap<FrameDocumentTaskOwner, RetainedDocumentLayout>,
}

impl RetainedDocumentLayouts {
    pub(crate) fn insert(
        &mut self,
        owner: FrameDocumentTaskOwner,
        frame: Option<DomHandle>,
        document: DomHandle,
        root: DomHandle,
        world: Box<RetainedLayoutWorld<DomHandle>>,
    ) {
        let entry = RetainedDocumentLayout {
            owner,
            frame,
            document,
            root,
            world,
        };
        if frame.is_some() {
            self.embedded.insert(owner, entry);
        } else {
            self.main = Some(entry);
        }
    }

    pub(crate) fn take(
        &mut self,
        owner: FrameDocumentTaskOwner,
        frame: Option<DomHandle>,
        document: DomHandle,
        root: DomHandle,
    ) -> Option<Box<RetainedLayoutWorld<DomHandle>>> {
        let entry = if frame.is_some() {
            self.embedded.remove(&owner)
        } else {
            self.main.take()
        }?;
        entry
            .matches(owner, frame, document, root)
            .then_some(entry.world)
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn get(
        &self,
        owner: FrameDocumentTaskOwner,
        frame: Option<DomHandle>,
        document: DomHandle,
        root: DomHandle,
    ) -> Option<&RetainedLayoutWorld<DomHandle>> {
        let entry = if frame.is_some() {
            self.embedded.get(&owner)
        } else {
            self.main.as_ref()
        }?;
        entry
            .matches(owner, frame, document, root)
            .then_some(&entry.world)
    }

    pub(crate) fn retire(&mut self, owner: FrameDocumentTaskOwner) -> Option<DomHandle> {
        self.main
            .take_if(|entry| entry.owner == owner)
            .or_else(|| self.embedded.remove(&owner))
            .map(|entry| entry.document)
    }

    pub(crate) fn main(&self) -> Option<&RetainedLayoutWorld<DomHandle>> {
        self.main.as_ref().map(|entry| entry.world.as_ref())
    }

    pub(crate) fn main_mut(&mut self) -> Option<&mut RetainedLayoutWorld<DomHandle>> {
        self.main.as_mut().map(|entry| entry.world.as_mut())
    }

    fn entries(&self) -> impl Iterator<Item = &RetainedDocumentLayout> {
        self.main.iter().chain(self.embedded.values())
    }

    pub(crate) fn has_reusable_work(&self) -> bool {
        self.entries().any(|entry| entry.world.can_reuse_layout())
    }

    pub(crate) fn clear_inline_svg_images(&mut self) {
        for entry in self.main.iter_mut().chain(self.embedded.values_mut()) {
            entry.world.clear_inline_svg_images();
        }
    }

    pub(crate) fn discard_paint(&mut self) {
        let keep_work = |entry: &mut RetainedDocumentLayout| {
            if !entry.world.can_reuse_layout() {
                return false;
            }
            entry.world.discard_paint();
            true
        };
        drop(self.main.take_if(|entry| !keep_work(entry)));
        self.embedded.retain(|_, entry| keep_work(entry));
    }

    pub(crate) fn discard_full_paint(&mut self) {
        if self.entries().any(|entry| entry.world.has_full_paint()) {
            self.discard_paint();
        }
    }

    #[cfg(test)]
    pub(crate) fn entries_for_test(
        &self,
    ) -> impl Iterator<Item = (Option<DomHandle>, DomHandle, bool)> {
        self.entries()
            .map(|entry| (entry.frame, entry.document, entry.world.can_reuse_layout()))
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
