use std::sync::Arc;

use super::upgrade_eligibility::UpgradeDefinition;
use crate::document_runtime::DomHandle;
use moli_dom::native::DomStringValue;

pub(super) enum CustomElementReaction {
    /// The definition selected before earlier reactions can move the element.
    Upgrade(UpgradeDefinition),
    Connected,
    Disconnected,
    ConnectedMove,
    Adopted {
        old_document: DomHandle,
        new_document: DomHandle,
    },
    AttributeChanged {
        name: String,
        namespace: Option<String>,
        old_value: Option<Arc<DomStringValue>>,
        new_value: Option<Arc<DomStringValue>>,
    },
    FormAssociated {
        form: Option<DomHandle>,
    },
    FormDisabled {
        disabled: bool,
    },
    FormReset,
    #[allow(dead_code)]
    FormStateRestore {
        value: String,
        mode: FormStateRestoreMode,
    },
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FormStateRestoreMode {
    Restore,
    Autocomplete,
}

impl FormStateRestoreMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Restore => "restore",
            Self::Autocomplete => "autocomplete",
        }
    }
}
