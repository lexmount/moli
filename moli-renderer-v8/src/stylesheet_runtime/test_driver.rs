use super::*;

impl DocumentRuntime {
    /// Apply one stylesheet Networking task from the standalone runtime's
    /// production-route fixture.
    ///
    /// This helper does not create a second completion transport. The async
    /// producer has already published the exact typed task into the same
    /// `RendererPageNetworkingSource` used by PageVm.
    pub(in crate::document_runtime) fn apply_next_stylesheet_networking_task_for_test(
        &mut self,
    ) -> bool {
        let task = self
            .stylesheet_lifecycle
            .task_test_residence
            .as_mut()
            .and_then(|residence| residence.pop_networking_task());
        let Some(task) = task else {
            return false;
        };
        // This standalone fixture has no Page-level exact-owner arbiter, so
        // completions are applied with current-owner authority. PageVm tests
        // cover stale task handling through the production owner boundary.
        match task.into_completion() {
            crate::page_task_queue::RendererPageStylesheetCompletion::Blocking(completion) => {
                self.apply_blocking_stylesheet_completion(completion);
            }
            crate::page_task_queue::RendererPageStylesheetCompletion::ReusedLink(load) => {
                self.apply_reused_stylesheet_link_completion(load);
            }
            crate::page_task_queue::RendererPageStylesheetCompletion::Connected(completion) => {
                self.apply_connected_style_load_completion(completion);
            }
            crate::page_task_queue::RendererPageStylesheetCompletion::LinkedImport(completion) => {
                self.apply_linked_stylesheet_import_graph_completion(
                    completion,
                    StylesheetImportCompletionAuthority::CurrentDocument,
                );
            }
            crate::page_task_queue::RendererPageStylesheetCompletion::LiveImport(completion) => {
                self.apply_live_stylesheet_import_load_completion(
                    completion,
                    StylesheetImportCompletionAuthority::CurrentDocument,
                );
            }
        }
        true
    }

    pub(in crate::document_runtime) fn apply_ready_stylesheet_networking_tasks_for_test(
        &mut self,
    ) -> bool {
        let mut applied = false;
        while self.apply_next_stylesheet_networking_task_for_test() {
            applied = true;
        }
        applied
    }

    /// Publish the fetch graph's outcome in the standalone stylesheet fixture.
    pub(in crate::document_runtime) fn settle_ready_stylesheet_imports_for_test(&mut self) {
        for ready in self.take_ready_style_import_graphs() {
            let (source, roots, graph) = ready.into_parts();
            assert!(
                roots.is_empty(),
                "standalone import graphs have no live CSSOM roots"
            );
            let successful = graph.successful();
            self.complete_ready_style_import_graph(source, successful, graph);
        }
    }

    pub(in crate::document_runtime) async fn wait_for_stylesheet_networking_task_for_test(
        &mut self,
    ) -> bool {
        let Some(residence) = self.stylesheet_lifecycle.task_test_residence.as_mut() else {
            return false;
        };
        residence.wait_for_networking_task().await
    }

    pub(in crate::document_runtime) fn pop_connected_style_event_for_test(
        &mut self,
    ) -> Option<ReadyConnectedStyleLoad> {
        self.stylesheet_lifecycle
            .task_test_residence
            .as_mut()?
            .pop_connected_style_event()
            .map(crate::page_task_queue::RendererPageConnectedStyleEventTask::into_ready)
    }

    pub(in crate::document_runtime) fn has_connected_style_event_for_test(&mut self) -> bool {
        let Some(residence) = self.stylesheet_lifecycle.task_test_residence.as_mut() else {
            return false;
        };
        residence.has_connected_style_event()
    }
}
