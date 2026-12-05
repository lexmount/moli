use anyhow::Result;

use crate::{
    page_resource_completion::{
        PageResourceCompletionOutputEffect, PageResourceCompletionTurnAction,
        RendererPageResourceCompletionOwner,
    },
    runtime::RendererOwnerResourceActivitySource,
    types::{
        ChildDynamicImportFetchCompletion, ChildModuleDependencyFetchCompletion,
        ChildModulepreloadFetchCompletion, ChildParserModuleRootFetchCompletion,
    },
};

use super::super::PageVm;

/// Proof that the Page lane executor compared a child-module terminal against
/// the complete current `{root Document, child, task owner, realm}` target.
pub(crate) struct AuthorizedCurrentChildModuleFetchCompletion<T>(T);

impl<T> AuthorizedCurrentChildModuleFetchCompletion<T> {
    fn new(completion: T) -> Self {
        Self(completion)
    }

    pub(crate) fn into_completion(self) -> T {
        self.0
    }
}

impl PageVm {
    pub(super) fn apply_child_parser_module_root_fetch_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        mut completion: ChildParserModuleRootFetchCompletion,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return Ok(self.discard_stale_child_module_terminal(source, owner, current_owner));
        }

        if let Some(entry) = completion.take_performance_entry() {
            self.vm_mut()
                .record_child_module_performance_entry(completion.target(), entry);
        }
        let _followup = self
            .vm_mut()
            .apply_current_child_parser_module_root_fetch_completion(
                AuthorizedCurrentChildModuleFetchCompletion::new(completion),
            );
        Ok(PageResourceCompletionTurnAction::applied(
            source,
            owner,
            PageResourceCompletionOutputEffect::CaptureRequired,
        ))
    }

    pub(super) fn apply_child_module_dependency_fetch_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        mut completion: ChildModuleDependencyFetchCompletion,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return Ok(self.discard_stale_child_module_terminal(source, owner, current_owner));
        }

        if let Some(entry) = completion.take_performance_entry() {
            self.vm_mut()
                .record_child_module_performance_entry(completion.target(), entry);
        }
        let _followup = self
            .vm_mut()
            .apply_current_child_module_dependency_fetch_completion(
                AuthorizedCurrentChildModuleFetchCompletion::new(completion),
            );
        Ok(PageResourceCompletionTurnAction::applied(
            source,
            owner,
            PageResourceCompletionOutputEffect::CaptureRequired,
        ))
    }

    pub(super) fn apply_child_dynamic_import_fetch_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        completion: ChildDynamicImportFetchCompletion,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return Ok(self.discard_stale_child_module_terminal(source, owner, current_owner));
        }

        if let Some(entry) = completion
            .fetch_context()
            .and_then(|context| context.take_performance_entry())
        {
            self.vm_mut()
                .record_child_module_performance_entry(completion.target(), entry);
        }
        let _followup = self
            .vm_mut()
            .apply_current_child_dynamic_import_fetch_completion(
                AuthorizedCurrentChildModuleFetchCompletion::new(completion),
            )?;
        Ok(PageResourceCompletionTurnAction::applied(
            source,
            owner,
            PageResourceCompletionOutputEffect::CaptureRequired,
        ))
    }

    pub(super) fn apply_child_modulepreload_fetch_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        completion: ChildModulepreloadFetchCompletion,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return Ok(self.discard_stale_child_module_terminal(source, owner, current_owner));
        }

        if let Some(entry) = completion
            .fetch_context()
            .and_then(|context| context.take_performance_entry())
        {
            self.vm_mut()
                .record_child_module_performance_entry(completion.target(), entry);
        }
        let _followup = self
            .vm_mut()
            .apply_current_child_modulepreload_fetch_completion(
                AuthorizedCurrentChildModuleFetchCompletion::new(completion),
            );
        Ok(PageResourceCompletionTurnAction::applied(
            source,
            owner,
            PageResourceCompletionOutputEffect::CaptureRequired,
        ))
    }

    fn discard_stale_child_module_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        current_owner: Option<RendererPageResourceCompletionOwner>,
    ) -> PageResourceCompletionTurnAction {
        PageResourceCompletionTurnAction::discarded_stale(
            source,
            owner,
            current_owner,
            PageResourceCompletionOutputEffect::None,
        )
    }
}
