use std::collections::HashSet;

use style::servo::restyle_damage::ServoRestyleDamage;

use super::PageScriptHost;
use crate::{
    document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner,
    layout_renderer::NativeLayoutWorkingSetMetrics, native_bridge::WindowDocumentOwner,
};

impl PageScriptHost {
    #[cfg(feature = "devtools")]
    pub(crate) fn has_screencast_paint_for_test(&self) -> bool {
        self.document_layout_state
            .borrow()
            .has_retained_paint_for_test()
    }

    pub(crate) fn realtime_layout_allocated_for_test(&self) -> bool {
        self.realtime_layout_state.is_some()
    }

    pub(crate) fn realtime_layout_input_snapshot_for_test(&self) -> Option<String> {
        let state = self.realtime_layout_state.as_ref()?;
        Some(format!(
            "inputs={:?}; published={:?}",
            self.screen_layout_inputs(state),
            state.published.borrow(),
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
            .retained_layouts()
            .entries_for_test()
            .any(|(_, candidate, reusable)| candidate == document && reusable)
        {
            return None;
        }
        state.working_set_metrics.borrow().get(&document).copied()
    }

    pub(crate) fn realtime_layout_working_set_frames_for_test(&self) -> HashSet<DomHandle> {
        self.document_layout_state
            .borrow()
            .retained_layouts()
            .entries_for_test()
            .filter_map(|(frame, _, _)| frame)
            .collect()
    }

    pub(crate) fn realtime_layout_working_set_count_for_test(&self) -> usize {
        self.document_layout_state
            .borrow()
            .retained_layouts()
            .entries_for_test()
            .count()
    }

    pub(crate) fn realtime_layout_has_working_set_for_test(
        &self,
        owner: FrameDocumentTaskOwner,
        frame: DomHandle,
        document: DomHandle,
        root: DomHandle,
    ) -> bool {
        self.document_layout_state
            .borrow()
            .retained_layouts()
            .get(owner, Some(frame), document, root)
            .is_some()
    }

    pub(crate) fn retire_realtime_layout_working_set_for_test(
        &self,
        owner: FrameDocumentTaskOwner,
    ) {
        self.retire_realtime_layout_working_set_owner(WindowDocumentOwner::Frame(owner));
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
