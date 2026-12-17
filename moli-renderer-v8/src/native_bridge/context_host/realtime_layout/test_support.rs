use std::collections::HashSet;

use style::servo::restyle_damage::ServoRestyleDamage;

use super::PageScriptHost;
use crate::{
    document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner,
    layout_renderer::NativeLayoutWorkingSetMetrics,
};

impl PageScriptHost {
    #[cfg(feature = "devtools")]
    pub(crate) fn reject_fragment_update_for_test(&self) {
        self.realtime_layout_state
            .as_ref()
            .unwrap()
            .reject_fragment_update
            .set(true);
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn fragment_updates_for_test(&self) -> usize {
        self.realtime_layout_state
            .as_ref()
            .unwrap()
            .fragment_updates
            .get()
    }

    pub(crate) fn published_offset_size_for_test(
        &self,
        source: DomHandle,
    ) -> moli_layout::LayoutQueryAnswer<DomHandle> {
        self.answer_layout_query_for_document(
            self.document_handle(),
            &moli_layout::LayoutQuery::OffsetSize { source },
            super::super::LayoutQueryMode::Published,
        )
        .unwrap()
    }

    pub(crate) fn accept_numeric_layout_for_test(&self) {
        self.ensure_layout_current(moli_layout::LayoutFlushReason::SynchronousGeometry)
            .unwrap();
    }

    pub(crate) fn numeric_image_delta_for_test(&self) -> (usize, usize) {
        let layout = self.document_layout_state.borrow();
        let changes = layout.latest_layout.main.measured_image_changes();
        assert!(!changes.complete, "expected a retained layout");
        (changes.attached.len(), changes.detached.len())
    }

    pub(crate) fn realtime_main_numeric_solves_for_test(&self) -> usize {
        self.realtime_layout_state
            .as_ref()
            .expect("realtime layout")
            .main_numeric_solves
            .get()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn has_screencast_paint_for_test(&self) -> bool {
        self.document_layout_state
            .borrow()
            .has_retained_paint_for_test()
    }

    pub(crate) fn realtime_layout_allocated_for_test(&self) -> bool {
        self.realtime_layout_state.is_some()
    }

    pub(crate) fn last_realtime_layout_documents_for_test(&self) -> HashSet<DomHandle> {
        self.realtime_layout_state
            .as_ref()
            .map_or_else(HashSet::new, |state| {
                state.last_solved_documents.borrow().clone()
            })
    }

    pub(crate) fn last_checked_screen_documents_for_test(&self) -> Vec<DomHandle> {
        self.realtime_layout_state
            .as_ref()
            .map_or_else(Vec::new, |state| {
                state.last_checked_documents.borrow().clone()
            })
    }

    pub(crate) fn realtime_layout_input_snapshot_for_test(&self) -> Option<String> {
        let state = self.realtime_layout_state.as_ref()?;
        let context = self.screen_layout_context(state, self.animation_layout_sample());
        let inputs = context
            .as_ref()
            .map(|context| self.screen_capture_inputs(*context));
        let layout = self.document_layout_state.borrow();
        let mut published = layout
            .latest_layout
            .members()
            .map(|(document, member)| {
                (
                    document,
                    member.frame,
                    member.owner,
                    member.tree.source_root(),
                    member.tree.viewport,
                    member.revisions,
                )
            })
            .collect::<Vec<_>>();
        published.sort_by_key(|(document, ..)| document.index_u32());
        Some(format!(
            "inputs={inputs:?}; complete={}; published={published:?}",
            state.has_complete_publication.get(),
        ))
    }

    pub(crate) fn realtime_layout_working_set_metrics_for_test(
        &self,
        document: DomHandle,
    ) -> Option<NativeLayoutWorkingSetMetrics> {
        let state = self.realtime_layout_state.as_ref()?;
        if !self
            .document_layout_state
            .borrow()
            .latest_layout
            .work(document)
            .is_some_and(|work| work.can_reuse_layout())
        {
            return None;
        }
        state.working_set_metrics.borrow().get(&document).copied()
    }

    pub(crate) fn realtime_layout_working_set_frames_for_test(&self) -> HashSet<DomHandle> {
        let state = self.document_layout_state.borrow();
        state
            .latest_layout
            .members()
            .filter(|(document, _)| state.latest_layout.work(*document).is_some())
            .filter_map(|(_, member)| member.frame)
            .collect()
    }

    pub(crate) fn realtime_layout_working_set_count_for_test(&self) -> usize {
        let state = self.document_layout_state.borrow();
        state
            .latest_layout
            .members()
            .filter(|(document, _)| state.latest_layout.work(*document).is_some())
            .count()
    }

    pub(crate) fn realtime_layout_has_working_set_for_test(
        &self,
        owner: FrameDocumentTaskOwner,
        frame: DomHandle,
        document: DomHandle,
        root: DomHandle,
    ) -> bool {
        let state = self.document_layout_state.borrow();
        state.latest_layout.member(document).is_some_and(|member| {
            member.owner == Some(owner)
                && member.frame == Some(frame)
                && member.tree.source_root() == root
                && state.latest_layout.work(document).is_some()
        })
    }

    pub(crate) fn retire_realtime_layout_working_set_for_test(
        &self,
        owner: FrameDocumentTaskOwner,
    ) {
        self.document_layout_state
            .borrow_mut()
            .latest_layout
            .retire_work_for_test(owner);
    }

    pub(crate) fn clear_realtime_layout_working_sets_for_test(&self) {
        self.clear_realtime_layout_working_sets();
    }

    pub(crate) fn observed_screen_style_damage_for_test(&self) -> ServoRestyleDamage {
        self.style_engine
            .observed_screen_damage_for_test(self.document_handle())
    }

    pub(crate) fn screen_style_damage_for_node_for_test(
        &self,
        handle: DomHandle,
    ) -> Option<ServoRestyleDamage> {
        self.style_engine
            .screen_style_damage_for_node_for_test(self.document_handle(), handle)
    }

    pub(crate) fn element_style_resolutions_for_test(&self) -> u64 {
        self.style_engine
            .element_style_resolution_count_for_document_for_test(self.document_handle())
    }
}
