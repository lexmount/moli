use std::{collections::HashSet, sync::Arc};

use crate::DocumentBlockingStylesheetSignature;
use crate::frame_owner_model::FrameDocumentTaskOwner;
use crate::live_document_parser::ParserResumePermit;
use crate::page_resource_completion::{DocumentResource, DocumentResourceCompletion};
use crate::parser_script::context::{
    ParserClassicScriptDocumentOwnerState, ParserClassicScriptExecutionGateState,
    ParserClassicScriptSourceLoadOutcomeState, ParserClassicScriptSourceLoadStartState,
    ParserClassicScriptSourceLoadState, ParserClassicScriptSourceResultState,
};
use crate::parser_script::item::ParserClassicScriptRunnerItem;
use crate::planning::PreparedScriptSourceLoadOutcome;

pub(crate) type MainParserClassicSource = DocumentResource<Arc<PreparedScriptSourceLoadOutcome>>;
pub(crate) type MainParserClassicSourceCompletion =
    DocumentResourceCompletion<Arc<PreparedScriptSourceLoadOutcome>>;

impl MainParserClassicSource {
    /// Download completion publishes only a task. The document may read the
    /// result once its owner has accepted that task on the Networking queue.
    pub(crate) fn observe(
        owner: FrameDocumentTaskOwner,
        sender: crate::page_task_queue::RendererResourceCompletionSender,
        load: &crate::planning::SharedScriptSourceLoad,
    ) -> Self {
        let (source, complete) = Self::pending(owner);
        load.on_complete(move |outcome| {
            let _ = sender.send_main_parser_classic_source(complete(outcome.clone()));
        });
        source
    }
}

pub(crate) type PendingMainParserScript =
    ParserClassicScriptRunnerItem<PendingParsingBlockingClassicScriptContext>;

#[derive(Debug, Clone)]
pub(crate) struct PendingParsingBlockingClassicScriptContext {
    owner: FrameDocumentTaskOwner,
    pub(crate) blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
    pub(crate) source_load: Option<PendingParserBlockingSourceLoad>,
    resume_permit: Option<ParserResumePermit>,
}

#[derive(Debug, Clone)]
pub(crate) enum PendingParserBlockingSourceLoad {
    ReusablePreload(MainParserClassicSource),
    ParserDiscovered(MainParserClassicSource),
}

impl PendingParserBlockingSourceLoad {
    pub(crate) fn source(&self) -> &MainParserClassicSource {
        match self {
            Self::ReusablePreload(source) | Self::ParserDiscovered(source) => source,
        }
    }
}

impl PendingParsingBlockingClassicScriptContext {
    pub(crate) fn new(
        owner: FrameDocumentTaskOwner,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
        source_load: Option<PendingParserBlockingSourceLoad>,
    ) -> Self {
        Self {
            owner,
            blocking_signatures_before,
            source_load,
            resume_permit: None,
        }
    }

    pub(crate) fn install_resume_permit(&mut self, permit: ParserResumePermit) {
        assert!(
            self.resume_permit.replace(permit).is_none(),
            "one parser-blocking script context can own only one parser resume permit"
        );
    }

    pub(crate) fn resume_permit(&self) -> Option<ParserResumePermit> {
        self.resume_permit
    }
}

impl ParserClassicScriptDocumentOwnerState for PendingParsingBlockingClassicScriptContext {
    fn parser_classic_document_task_owner(&self) -> FrameDocumentTaskOwner {
        self.owner
    }
}

impl ParserClassicScriptExecutionGateState for PendingParsingBlockingClassicScriptContext {
    type ExecutionGateState = HashSet<DocumentBlockingStylesheetSignature>;

    fn parser_classic_execution_gate_state(&self) -> Self::ExecutionGateState {
        self.blocking_signatures_before.clone()
    }
}

impl ParserClassicScriptSourceLoadState for PendingParsingBlockingClassicScriptContext {
    fn clear_parser_classic_source_load_state(&mut self) {
        self.source_load = None;
    }
}

impl ParserClassicScriptSourceResultState for PendingParsingBlockingClassicScriptContext {
    fn parser_classic_source_load_outcome_state(
        &self,
    ) -> ParserClassicScriptSourceLoadOutcomeState {
        let Some(source_load) = self.source_load.as_ref() else {
            return ParserClassicScriptSourceLoadOutcomeState::NoSourceLoad;
        };
        let Some(outcome) = source_load.source().get() else {
            return ParserClassicScriptSourceLoadOutcomeState::Waiting;
        };
        ParserClassicScriptSourceLoadOutcomeState::Ready(outcome.as_ref().clone())
    }
}

impl ParserClassicScriptSourceLoadStartState for PendingParsingBlockingClassicScriptContext {
    type SourceLoadState = PendingParserBlockingSourceLoad;

    fn install_parser_classic_source_load_state(&mut self, state: Self::SourceLoadState) {
        self.source_load = Some(state);
    }
}
