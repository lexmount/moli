//! The position that a reloaded or traversed main Document scrolls back to,
//! as Blink's `Document::ApplyScrollRestorationLogic` does.
use super::super::OwnerDispatchScope;
use super::PageScriptHost;

#[derive(Clone, Copy)]
pub(super) struct WaitingScrollPosition {
    position: (f64, f64),
    phase: RestorationPhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RestorationPhase {
    /// While the Document loads, a page that is too short can still grow.
    Loading,
    /// Reached before the end of loading, which scrolls back once more if a
    /// script or a fragment scrolled away.
    ReachedWhileLoading,
    /// The next layout scrolls as far as the page allows.
    Loaded,
}

impl PageScriptHost {
    pub(crate) fn wait_to_restore_scroll_position(&self, position: (f64, f64)) {
        if let Some(state) = &self.realtime_layout_state
            && position != (0., 0.)
        {
            state
                .waiting_scroll_position
                .set(Some(WaitingScrollPosition {
                    position,
                    phase: RestorationPhase::Loading,
                }));
        }
    }

    fn scroll_position_for_next_layout(&self) -> Option<WaitingScrollPosition> {
        self.realtime_layout_state
            .as_ref()?
            .waiting_scroll_position
            .get()
            .filter(|waiting| waiting.phase != RestorationPhase::ReachedWhileLoading)
    }

    pub(super) fn is_waiting_to_restore_scroll_position(&self) -> bool {
        self.scroll_position_for_next_layout().is_some()
    }

    /// A scroll by the user and `scrollRestoration = "manual"` end the wait. A
    /// scroll by a script does not, as in Blink.
    pub(crate) fn stop_waiting_to_restore_scroll_position(&self) {
        if let Some(state) = &self.realtime_layout_state {
            state.waiting_scroll_position.set(None);
        }
    }

    /// Called at the end of loading. The next layout restores the position.
    pub(crate) fn finish_waiting_to_restore_scroll_position(&self) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        let Some(waiting) = state.waiting_scroll_position.get() else {
            return;
        };
        let is_still_there = waiting.phase == RestorationPhase::ReachedWhileLoading
            && self.scroll_position(self.document_handle()) == waiting.position;
        if is_still_there {
            state.waiting_scroll_position.set(None);
            return;
        }

        state
            .waiting_scroll_position
            .set(Some(WaitingScrollPosition {
                phase: RestorationPhase::Loaded,
                ..waiting
            }));
        self.request_realtime_rendering_opportunity();
    }

    /// The main Document's position for its history entry. A Document that
    /// leaves before it scrolled back does not overwrite the entry.
    pub(crate) fn scroll_position_to_retain(&self) -> (f64, f64) {
        self.scroll_position_for_next_layout().map_or_else(
            || self.scroll_position(self.document_handle()),
            |waiting| waiting.position,
        )
    }

    /// Returns whether the published layout needs a new scroll projection.
    pub(super) fn restore_waiting_scroll_position(&self) -> bool {
        let Some(state) = &self.realtime_layout_state else {
            return false;
        };
        let Some(waiting) = self.scroll_position_for_next_layout() else {
            return false;
        };
        let document = self.document_handle();
        let Some(root) = self
            .dom_host()
            .dom()
            .document_element_handle_for_document(document)
        else {
            return false;
        };
        let Some(viewport) = self
            .with_latest_layout_tree_for_document(document, |tree| {
                tree.scroll_input_for_source(root)
            })
            .flatten()
        else {
            return false;
        };

        let reachable = viewport.clamp_offset(waiting.position);
        let is_loading = waiting.phase == RestorationPhase::Loading;
        if is_loading && reachable != waiting.position {
            return false;
        }

        state
            .waiting_scroll_position
            .set(is_loading.then_some(WaitingScrollPosition {
                phase: RestorationPhase::ReachedWhileLoading,
                ..waiting
            }));
        if !self.set_realtime_scroll_position(state, document, reachable) {
            return false;
        }

        self.note_realtime_scroll_change(Some(root));
        if let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(OwnerDispatchScope::Top)
        {
            self.queue_document_scroll_events_for_target(target);
        }
        true
    }
}
