#[cfg(feature = "devtools")]
use moli_layout::LayoutTransform2D;
use moli_layout::{
    FrozenLayoutTree, LayoutError, LayoutPoint, LayoutTreeRetentionMetrics, ScrollProjectionRefresh,
};
use std::collections::{HashMap, HashSet};
#[cfg(feature = "devtools")]
use std::rc::Rc;

use crate::{
    document_runtime::DomHandle,
    frame_owner_model::FrameDocumentTaskOwner,
    layout_renderer::{DocumentLayout, PublishedDocumentLayout, SvgGeometry},
};

#[cfg(feature = "devtools")]
use super::{PageScriptHost, WindowDocumentTaskTarget};

/// Viewport transforms from the same publication as the frozen tree. The
/// Document handle is an index into the sample. The exact Window/Document
/// owner must still match before its transform can be used.
#[cfg(feature = "devtools")]
pub(crate) struct PublishedFrameGeometry {
    root_owner: Option<WindowDocumentTaskTarget>,
    frames: HashMap<DomHandle, (WindowDocumentTaskTarget, LayoutTransform2D)>,
}

#[cfg(feature = "devtools")]
impl PublishedFrameGeometry {
    pub(super) fn new(root_owner: Option<WindowDocumentTaskTarget>) -> Self {
        Self {
            root_owner,
            frames: HashMap::new(),
        }
    }

    pub(super) fn insert(
        &mut self,
        document: DomHandle,
        owner: WindowDocumentTaskTarget,
        root_to_viewport: LayoutTransform2D,
    ) {
        self.frames.insert(document, (owner, root_to_viewport));
    }

    pub(crate) fn root_to_viewport(
        &self,
        host: &PageScriptHost,
        document: DomHandle,
    ) -> Option<LayoutTransform2D> {
        let root_owner = self.root_owner?;
        if host.input_document_for_owner(root_owner) != Some(host.document_handle()) {
            return None;
        }
        let (owner, transform) = *self.frames.get(&document)?;
        if host.input_document_for_owner(owner) != Some(document) {
            return None;
        }
        Some(transform)
    }
}

/// The screen coordinator holds one layout slot for each Document. A slot can
/// provide fonts and text services before it has a published result.
#[derive(Default)]
pub(super) struct LatestLayoutTreeCache {
    pub(super) main: DocumentLayout,
    pub(super) embedded: HashMap<DomHandle, DocumentLayout>,
    document: Option<DomHandle>,
    #[cfg(feature = "devtools")]
    frame_geometry: Option<Rc<PublishedFrameGeometry>>,
}

impl LatestLayoutTreeCache {
    pub(super) fn member(&self, document: DomHandle) -> Option<&PublishedDocumentLayout> {
        if self.document == Some(document) {
            self.main.published.as_ref()
        } else {
            self.embedded.get(&document)?.published.as_ref()
        }
    }

    fn member_mut(&mut self, document: DomHandle) -> Option<&mut PublishedDocumentLayout> {
        if self.document == Some(document) {
            self.main.published.as_mut()
        } else {
            self.embedded.get_mut(&document)?.published.as_mut()
        }
    }

    pub(super) fn get(&self, document: DomHandle) -> Option<&FrozenLayoutTree<DomHandle>> {
        self.member(document).map(|member| member.tree.as_ref())
    }

    pub(super) fn main_mut(&mut self) -> Option<&mut PublishedDocumentLayout> {
        self.main.published.as_mut()
    }

    pub(super) fn main(&self) -> Option<&PublishedDocumentLayout> {
        self.main.published.as_ref()
    }

    pub(super) fn members(&self) -> impl Iterator<Item = (DomHandle, &PublishedDocumentLayout)> {
        self.document
            .zip(self.main.published.as_ref())
            .into_iter()
            .chain(
                self.embedded
                    .iter()
                    .filter_map(|(&document, slot)| Some((document, slot.published.as_ref()?))),
            )
    }

    fn members_mut(&mut self) -> impl Iterator<Item = (DomHandle, &mut PublishedDocumentLayout)> {
        self.document
            .zip(self.main.published.as_mut())
            .into_iter()
            .chain(
                self.embedded
                    .iter_mut()
                    .filter_map(|(&document, slot)| Some((document, slot.published.as_mut()?))),
            )
    }

    fn retention_metrics(&self) -> LayoutTreeRetentionMetrics {
        self.members().fold(
            LayoutTreeRetentionMetrics::default(),
            |total, (_, member)| total.combined(member.retention),
        )
    }

    pub(super) fn append_svg_geometry(
        &mut self,
        document: DomHandle,
        root: DomHandle,
        scenes: SvgGeometry,
    ) -> Result<(), LayoutError> {
        let mut retention = self.retention_metrics();
        let member = self
            .member_mut(document)
            .ok_or(LayoutError::NoLayoutSnapshot)?;
        member
            .tree
            .append_svg_geometry_with_metrics(root, scenes, &mut retention)?;
        member.retention = member.tree.retention_metrics();
        Ok(())
    }

    pub(super) fn clear_inline_svg_geometry(&mut self) {
        for (_, member) in self.members_mut() {
            if member.tree.has_svg_viewports() {
                member.tree.clear_inline_svg_geometry();
                member.retention = member.tree.retention_metrics();
            }
            if let Some(work) = &mut member.work {
                work.clear_inline_svg_images();
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn frame_geometry(&self) -> Option<&Rc<PublishedFrameGeometry>> {
        self.frame_geometry.as_ref()
    }

    #[cfg(feature = "devtools")]
    pub(super) fn set_frame_geometry(&mut self, geometry: PublishedFrameGeometry) {
        self.frame_geometry = Some(Rc::new(geometry));
    }

    pub(super) fn publish(
        &mut self,
        document: DomHandle,
        main: PublishedDocumentLayout,
        embedded: HashMap<DomHandle, PublishedDocumentLayout>,
    ) {
        self.clear();
        self.document = Some(document);
        self.main.published = Some(main);
        for (document, publication) in embedded {
            self.embedded.entry(document).or_default().published = Some(publication);
        }
    }

    pub(super) fn apply_updates(
        &mut self,
        document: DomHandle,
        mut updated: HashMap<DomHandle, PublishedDocumentLayout>,
        visible: &HashSet<DomHandle>,
    ) {
        let main = updated.remove(&document);
        if self.document != Some(document) {
            self.publish(
                document,
                main.expect("initial screen layout builds its main Document"),
                updated,
            );
            return;
        }
        if let Some(main) = main {
            self.main.published = Some(main);
        }
        for (&document, slot) in &mut self.embedded {
            if !visible.contains(&document) {
                slot.published = None;
            }
        }
        for (document, publication) in updated {
            self.embedded.entry(document).or_default().published = Some(publication);
        }
    }

    pub(super) fn replace_projection(&mut self, tree: FrozenLayoutTree<DomHandle>) {
        let member = self.main_mut().expect("projection needs published layout");
        member.retention = tree.retention_metrics();
        *member.tree = tree;
    }

    pub(super) fn refresh_scroll_projection(
        &mut self,
        document: DomHandle,
        offset: impl Fn(DomHandle) -> LayoutPoint,
        #[cfg(feature = "devtools")] frame_geometry: impl FnOnce(&Self) -> PublishedFrameGeometry,
    ) -> Result<ScrollProjectionRefresh, LayoutError> {
        if self.document != Some(document)
            || !self
                .members()
                .all(|(_, member)| member.tree.has_scroll_projection())
        {
            return Ok(ScrollProjectionRefresh::Unavailable);
        }
        let mut changed = false;
        for (_, member) in self.members_mut() {
            changed |=
                member.tree.refresh_scroll_projection(&offset)? == ScrollProjectionRefresh::Changed;
        }
        #[cfg(feature = "devtools")]
        if changed {
            self.set_frame_geometry(frame_geometry(self));
        }
        Ok(if changed {
            ScrollProjectionRefresh::Changed
        } else {
            ScrollProjectionRefresh::Unchanged
        })
    }

    pub(super) fn refresh_reused_scroll_projection(
        &mut self,
        visible: &HashSet<DomHandle>,
        updated: &HashMap<DomHandle, PublishedDocumentLayout>,
        offset: impl Fn(DomHandle) -> LayoutPoint,
    ) -> Result<bool, LayoutError> {
        let mut changed = false;
        for (document, member) in self.members_mut() {
            if visible.contains(&document) && !updated.contains_key(&document) {
                changed |= member.tree.refresh_scroll_projection(&offset)?
                    == ScrollProjectionRefresh::Changed;
            }
        }
        Ok(changed)
    }

    pub(super) fn take_document_work(
        &mut self,
        document: DomHandle,
        frame: Option<DomHandle>,
        owner: FrameDocumentTaskOwner,
        root: DomHandle,
    ) -> Option<Box<moli_layout::RetainedLayoutWorld<DomHandle>>> {
        self.member_mut(document)?.take_work(frame, owner, root)
    }

    pub(super) fn clear_work(&mut self) {
        for (_, member) in self.members_mut() {
            member.work = None;
        }
    }

    #[cfg(test)]
    pub(super) fn retire_work_for_test(&mut self, owner: FrameDocumentTaskOwner) {
        if let Some((_, member)) = self
            .members_mut()
            .find(|(_, member)| member.owner == Some(owner))
        {
            member.work = None;
        }
    }

    pub(super) fn retire_owner(&mut self, document: DomHandle, owner: FrameDocumentTaskOwner) {
        if self.document == Some(document)
            && self
                .main()
                .is_some_and(|member| member.owner == Some(owner))
        {
            self.clear();
        } else if let Some(slot) = self.embedded.get_mut(&document)
            && slot
                .published
                .as_ref()
                .is_some_and(|member| member.owner == Some(owner))
        {
            slot.published = None;
        }
    }

    pub(super) fn discard_paint(&mut self) {
        for (_, member) in self.members_mut() {
            if let Some(work) = &mut member.work {
                if work.can_reuse_layout() {
                    work.discard_paint();
                } else {
                    member.work = None;
                }
            }
        }
    }

    pub(super) fn discard_full_paint(&mut self) {
        if self.members().any(|(_, member)| {
            member
                .work
                .as_ref()
                .is_some_and(|work| work.has_full_paint())
        }) {
            self.discard_paint();
        }
    }

    pub(super) fn clear(&mut self) {
        self.document = None;
        self.main.published = None;
        for slot in self.embedded.values_mut() {
            slot.published = None;
        }
        #[cfg(feature = "devtools")]
        {
            self.frame_geometry = None;
        }
    }

    #[cfg(test)]
    pub(super) fn observability(&self) -> Option<(DomHandle, LayoutTreeRetentionMetrics)> {
        Some((self.document?, self.retention_metrics()))
    }
}
