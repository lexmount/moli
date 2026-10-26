//! Completion boundary for migrated tasks in the shared Networking source.
//!
//! Text-track loads, Worker host-bridge records and
//! resource terminals submit their typed completion here. A shared FIFO does
//! not imply a shared checkpoint policy: each family first produces its own
//! exact-owner action, then maps that post-execution fact to task completion.

use anyhow::Result;

use crate::page_task_queue::PageNetworkingTurnAction;

use super::{IntoPageTaskCompletion, PageVm};

impl PageVm {
    pub(super) async fn finish_selected_page_networking_task(
        &mut self,
        action: PageNetworkingTurnAction,
        loader: &crate::network::ResourceRequestClient,
    ) -> Result<()> {
        match action {
            PageNetworkingTurnAction::WebTransport(action) => {
                self.finish_selected_page_task_completion(
                    action.into_page_task_completion(),
                    loader,
                )
                .await?;
            }
            PageNetworkingTurnAction::WebRtc(action) => {
                self.finish_selected_page_task_completion(
                    action.into_page_task_completion(),
                    loader,
                )
                .await?;
            }
            PageNetworkingTurnAction::ResourceCompletion(action) => {
                self.finish_selected_page_resource_completion_task(action)
                    .await?;
            }
            PageNetworkingTurnAction::StyleElementEvent(action) => {
                self.finish_selected_page_connected_style_event_task(action, loader)
                    .await?;
            }
            PageNetworkingTurnAction::TextTrackLoad(action) => {
                self.finish_selected_page_task_completion(
                    action.into_page_task_completion(),
                    loader,
                )
                .await?;
            }
            PageNetworkingTurnAction::WorkerHostBridge(action) => {
                self.finish_selected_page_task_completion(
                    action.into_page_task_completion(),
                    loader,
                )
                .await?;
            }
            PageNetworkingTurnAction::MainParserContinuation(_) => {}
        }
        Ok(())
    }
}
