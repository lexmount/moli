use std::collections::HashSet;

use moli_layout::RetainedLayoutWorld;
use style::servo::restyle_damage::ServoRestyleDamage;

use super::PageScriptHost;
use crate::{document_runtime::DomHandle, layout_renderer::NativeLayoutWorkingSetMetrics};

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
        if !self.has_retained_layout_for_test() {
            return None;
        }
        state.working_set_metrics.borrow().get(&document).copied()
    }

    pub(crate) fn realtime_layout_working_set_frames_for_test(&self) -> Option<HashSet<DomHandle>> {
        fn collect_frames(world: &RetainedLayoutWorld<DomHandle>, frames: &mut HashSet<DomHandle>) {
            for (frame, child) in world.embedded_layouts() {
                assert!(frames.insert(frame), "duplicate retained frame {frame:?}");
                collect_frames(child, frames);
            }
        }

        self.realtime_layout_state.as_ref()?;
        let state = self.document_layout_state.borrow();
        let mut frames = HashSet::new();
        collect_frames(state.retained_layout_for_test()?, &mut frames);
        Some(frames)
    }

    pub(crate) fn realtime_layout_working_set_count_for_test(&self) -> usize {
        self.realtime_layout_working_set_frames_for_test()
            .map_or(0, |frames| 1 + frames.len())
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
