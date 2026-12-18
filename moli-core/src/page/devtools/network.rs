use crate::page::CompletedPageCommand;
use crate::page::Page;
use crate::page::PendingPageCommand;
use crate::page::RendererNetworkResourceLoadPreparation;
use crate::page::RendererPageCommand;
use crate::page::RendererPageReply;
use crate::page::RendererResourceOutcome;
use crate::page::RendererResourceRequest;
use crate::{RendererDevToolsPageCommand, RendererDevToolsPageReply};
use anyhow::Result;
use url::Url;

impl Page {
    pub fn start_prepare_network_resource_load(
        &self,
        frame_id: String,
        url: Url,
        disable_cache: bool,
        include_credentials: bool,
    ) -> Result<PendingPageCommand> {
        self.start_page_command(RendererPageCommand::DevTools(
            RendererDevToolsPageCommand::PrepareNetworkResourceLoad {
                frame_id,
                url,
                disable_cache,
                include_credentials,
            },
        ))
    }

    pub fn finish_prepare_network_resource_load(
        &mut self,
        completion: CompletedPageCommand,
    ) -> Result<RendererNetworkResourceLoadPreparation> {
        let reply = self.finish_page_command(completion);
        expect_page_reply!(
            reply,
            "prepare DevTools network resource load",
            "a network resource load preparation",
            RendererPageReply::DevTools(RendererDevToolsPageReply::NetworkResourceLoadPreparation(preparation)) => Ok(preparation),
        )
    }
}

impl Page {
    /// Read or search the original resource on its renderer owner.
    pub fn start_resource_read(
        &self,
        request: RendererResourceRequest,
    ) -> Result<PendingPageCommand> {
        self.start_page_command(RendererPageCommand::DevTools(
            RendererDevToolsPageCommand::ReadResource(Box::new(request)),
        ))
    }

    pub fn finish_resource_read(
        &mut self,
        completion: CompletedPageCommand,
    ) -> Result<RendererResourceOutcome> {
        let reply = self.finish_page_command(completion);
        expect_page_reply!(
            reply,
            "resource read",
            "a resource read outcome",
            RendererPageReply::DevTools(RendererDevToolsPageReply::ResourceOutcome(outcome)) => Ok(outcome),
        )
    }
}
