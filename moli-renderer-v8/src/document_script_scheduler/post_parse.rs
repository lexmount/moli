use std::collections::HashSet;

use crate::{
    frame_owner_model::DocumentLoadDelayTokenId,
    parser_script::main_document::MainParserClassicSource,
    planning::{
        PreparedScript, PreparedScriptSourceLoadOutcome, prepared_script_with_loaded_source,
    },
    stylesheet_blocking::DocumentBlockingStylesheetSignature,
    types::{ScriptKind, ScriptMode, ScriptSourceKind, SharedNavigationResponseResult},
};

#[derive(Debug)]
pub(crate) enum ParserDeferredClassicReady {
    Execute {
        script: Box<PreparedScript>,
        source_network_result: Option<SharedNavigationResponseResult>,
        load_delay_token: DocumentLoadDelayTokenId,
    },
    SourceFailure {
        script: Box<PreparedScript>,
        error: String,
        source_network_result: Option<SharedNavigationResponseResult>,
        load_delay_token: DocumentLoadDelayTokenId,
    },
}

impl ParserDeferredClassicReady {
    #[cfg(test)]
    pub(super) fn script(&self) -> &PreparedScript {
        match self {
            Self::Execute { script, .. } | Self::SourceFailure { script, .. } => script,
        }
    }
}

#[derive(Debug)]
enum ParserDeferredClassicSourceState {
    NotClassic,
    Pending,
    Preloaded(MainParserClassicSource),
    Ready(Option<SharedNavigationResponseResult>),
    Failed {
        error: String,
        network_result: Option<SharedNavigationResponseResult>,
    },
}

#[derive(Debug)]
pub(crate) struct ResolvedDeferPhaseScript {
    script: PreparedScript,
    classic_source_state: ParserDeferredClassicSourceState,
    blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
    load_delay_token: DocumentLoadDelayTokenId,
}

impl ResolvedDeferPhaseScript {
    pub(crate) fn from_script(
        script: PreparedScript,
        preload: Option<MainParserClassicSource>,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
        load_delay_token: DocumentLoadDelayTokenId,
    ) -> Self {
        let classic_source_state = if script.kind != ScriptKind::Classic {
            ParserDeferredClassicSourceState::NotClassic
        } else if should_directly_own_external_defer_like_source(&script) {
            preload.map_or(
                ParserDeferredClassicSourceState::Pending,
                ParserDeferredClassicSourceState::Preloaded,
            )
        } else {
            ParserDeferredClassicSourceState::Ready(None)
        };
        Self {
            script,
            classic_source_state,
            blocking_signatures_before,
            load_delay_token,
        }
    }

    #[cfg(test)]
    pub(super) fn source_network_result(
        &self,
    ) -> Option<&std::result::Result<crate::types::NavigationResponse, String>> {
        match &self.classic_source_state {
            ParserDeferredClassicSourceState::Preloaded(source) => {
                source.get()?.network_result.as_deref()
            }
            ParserDeferredClassicSourceState::Ready(network_result)
            | ParserDeferredClassicSourceState::Failed { network_result, .. } => {
                network_result.as_deref()
            }
            ParserDeferredClassicSourceState::NotClassic
            | ParserDeferredClassicSourceState::Pending => None,
        }
    }

    pub(crate) fn blocking_signatures_before(
        &self,
    ) -> &HashSet<DocumentBlockingStylesheetSignature> {
        &self.blocking_signatures_before
    }

    pub(super) fn needs_classic_fetch(&self) -> bool {
        matches!(
            self.classic_source_state,
            ParserDeferredClassicSourceState::Pending
        )
    }

    pub(super) fn apply_classic_source_load_outcome(
        &mut self,
        outcome: PreparedScriptSourceLoadOutcome,
    ) -> bool {
        if !self.needs_classic_fetch() {
            return false;
        }
        self.set_classic_source(outcome);
        true
    }

    fn set_classic_source(&mut self, outcome: PreparedScriptSourceLoadOutcome) {
        let PreparedScriptSourceLoadOutcome {
            response_provenance: _,
            source_result,
            source_bytes,
            network_result,
            muted_errors,
            fetch_timing,
            ..
        } = outcome;
        self.script.source_fetch_timing = fetch_timing.clone();
        match source_result {
            Ok(source) => {
                self.script = prepared_script_with_loaded_source(
                    self.script.clone(),
                    source,
                    source_bytes,
                    muted_errors,
                    fetch_timing,
                );
                self.classic_source_state = ParserDeferredClassicSourceState::Ready(network_result);
            }
            Err(error) => {
                self.classic_source_state = ParserDeferredClassicSourceState::Failed {
                    error,
                    network_result,
                };
            }
        }
    }

    pub(super) fn classic_source_is_terminal(&self) -> bool {
        match &self.classic_source_state {
            ParserDeferredClassicSourceState::Preloaded(source) => source.get().is_some(),
            ParserDeferredClassicSourceState::Ready(_)
            | ParserDeferredClassicSourceState::Failed { .. } => true,
            ParserDeferredClassicSourceState::NotClassic
            | ParserDeferredClassicSourceState::Pending => false,
        }
    }

    pub(super) fn into_classic_ready(mut self) -> Option<ParserDeferredClassicReady> {
        // Keep a shared preload in the queue until this element gets its turn.
        if let ParserDeferredClassicSourceState::Preloaded(source) = &self.classic_source_state {
            self.set_classic_source(source.get()?.as_ref().clone());
        }
        let Self {
            script,
            classic_source_state,
            blocking_signatures_before: _,
            load_delay_token,
        } = self;
        match classic_source_state {
            ParserDeferredClassicSourceState::Ready(source_network_result) => {
                Some(ParserDeferredClassicReady::Execute {
                    script: Box::new(script),
                    source_network_result,
                    load_delay_token,
                })
            }
            ParserDeferredClassicSourceState::Failed {
                error,
                network_result,
            } => Some(ParserDeferredClassicReady::SourceFailure {
                script: Box::new(script),
                error,
                source_network_result: network_result,
                load_delay_token,
            }),
            ParserDeferredClassicSourceState::NotClassic
            | ParserDeferredClassicSourceState::Preloaded(_)
            | ParserDeferredClassicSourceState::Pending => None,
        }
    }

    pub(super) fn load_delay_token(&self) -> DocumentLoadDelayTokenId {
        self.load_delay_token
    }
}

impl std::ops::Deref for ResolvedDeferPhaseScript {
    type Target = PreparedScript;

    fn deref(&self) -> &Self::Target {
        &self.script
    }
}

fn should_directly_own_external_defer_like_source(script: &PreparedScript) -> bool {
    script.source_kind == ScriptSourceKind::External
        && matches!(script.source, crate::parser::ScriptSource::External)
        && matches!(
            (script.kind, script.mode),
            (ScriptKind::Classic, ScriptMode::Defer)
        )
}
