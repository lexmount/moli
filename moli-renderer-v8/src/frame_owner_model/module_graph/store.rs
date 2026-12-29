use crate::frame_owner_model::{FrameDocumentOwner, FrameRealmId};
use crate::module_runtime::{DynamicModuleEvaluationTarget, ModuleEntryId, ModuleMapKey};
use std::collections::BTreeMap;

use crate::frame_owner_model::LocalWindowId;

use super::document::ChildDocumentModulatorEntry;

#[derive(Debug, Default)]
pub(crate) struct ChildDocumentModulatorStore {
    pub(super) documents: BTreeMap<LocalWindowId, ChildDocumentModulatorEntry>,
}

impl ChildDocumentModulatorStore {
    pub(crate) fn evaluated_target(
        &self,
        owner: FrameDocumentOwner,
        realm_id: FrameRealmId,
        key: &ModuleMapKey,
    ) -> Option<DynamicModuleEvaluationTarget> {
        self.current_document_modulator_entry(owner, realm_id)?
            .document_modulator
            .evaluated_target(key)
    }

    pub(crate) fn fail_interrupted_module_evaluation(
        &mut self,
        owner: FrameDocumentOwner,
        realm_id: FrameRealmId,
        root_entry: ModuleEntryId,
        error: crate::module_runtime::ModuleLoadError,
    ) {
        if let Some(entry) = self.current_document_modulator_entry_mut(owner, realm_id) {
            entry
                .document_modulator
                .fail_interrupted_evaluation(root_entry, error);
        }
    }

    pub(crate) fn mark_module_graph_evaluated(
        &mut self,
        owner: FrameDocumentOwner,
        realm_id: FrameRealmId,
        root_entry: ModuleEntryId,
    ) -> bool {
        let Some(document_modulator_entry) =
            self.current_document_modulator_entry_mut(owner, realm_id)
        else {
            return false;
        };
        document_modulator_entry
            .document_modulator
            .mark_evaluated(root_entry);
        true
    }
}
