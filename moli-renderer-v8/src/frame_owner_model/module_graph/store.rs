use crate::frame_owner_model::{FrameDocumentOwner, FrameRealmId};
use crate::module_runtime::ModuleEntryId;
use std::collections::BTreeMap;

use crate::frame_owner_model::LocalWindowId;

use super::document::ChildDocumentModulatorEntry;

#[derive(Debug, Default)]
pub(crate) struct ChildDocumentModulatorStore {
    pub(super) documents: BTreeMap<LocalWindowId, ChildDocumentModulatorEntry>,
}

impl ChildDocumentModulatorStore {
    pub(crate) fn compiled_module_for_import(
        &self,
        owner: FrameDocumentOwner,
        realm_id: FrameRealmId,
        key: &crate::module_runtime::ModuleMapKey,
    ) -> Option<&crate::module_runtime::ModuleRecordEntry> {
        let modules = &self
            .current_document_modulator_entry(owner, realm_id)?
            .document_modulator;
        let entry = modules.entry_id(key)?;
        if modules.entry(entry).state() != crate::module_runtime::ModuleMapEntryState::Evaluated {
            return None;
        }
        modules.compiled_record(entry)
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
