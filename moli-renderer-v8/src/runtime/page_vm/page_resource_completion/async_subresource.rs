use anyhow::Result;

use crate::{
    page_resource_completion::{
        PageResourceCompletionOutputEffect, PageResourceCompletionTurnAction,
        RendererPageResourceCompletionOwner,
    },
    runtime::RendererOwnerResourceActivitySource,
    types::{AsyncSubresourceFetchEvent, AsyncSubresourceFetchEventTarget},
};

use super::super::PageVm;

impl PageVm {
    /// Historical output belongs to the producing Document even after
    /// replacement. Journal admission publishes its weak Page sources and
    /// fixes the observation order without entering a JavaScript realm.
    pub(super) fn apply_resource_output(
        &self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        wake: crate::network::interception_output::InterceptionOutputWake,
    ) -> PageResourceCompletionTurnAction {
        wake.deliver();
        let current = self.current_page_resource_completion_owner(owner);
        let capture = PageResourceCompletionOutputEffect::CaptureRequired;
        if current == Some(owner) {
            PageResourceCompletionTurnAction::applied(source, owner, capture)
        } else {
            PageResourceCompletionTurnAction::discarded_stale(source, owner, current, capture)
        }
    }

    pub(super) fn apply_async_subresource_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        event: AsyncSubresourceFetchEvent,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            // Observed records are producer-captured historical Network facts;
            // they remain observable after Document replacement but never
            // acquire authority over the replacement Document's request state.
            let output_effect = if matches!(
                event.target(),
                AsyncSubresourceFetchEventTarget::ObservedNetworkRecord
            ) {
                let _ = self
                    .vm_mut()
                    .complete_async_subresource_fetch_event_body(event)?;
                PageResourceCompletionOutputEffect::CaptureRequired
            } else {
                PageResourceCompletionOutputEffect::None
            };
            return Ok(PageResourceCompletionTurnAction::discarded_stale(
                source,
                owner,
                current_owner,
                output_effect,
            ));
        }

        let activity = self
            .vm_mut()
            .complete_async_subresource_fetch_event_body(event)?;
        let output_effect = PageResourceCompletionOutputEffect::CaptureRequired;
        Ok(match activity {
            crate::script_vm::AsyncSubresourceFetchBodyActivity::NoWindowRealmEntered => {
                PageResourceCompletionTurnAction::applied(source, owner, output_effect)
            }
            crate::script_vm::AsyncSubresourceFetchBodyActivity::WindowRealmEntered => {
                PageResourceCompletionTurnAction::applied_after_page_code(
                    source,
                    owner,
                    output_effect,
                )
            }
        })
    }
}
