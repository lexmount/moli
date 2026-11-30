use moli_core::page::{
    RendererDocumentLifecycleIdentity, RendererDocumentSourcedSameDocumentNavigation,
    RendererPendingSameDocumentNavigation,
};

use crate::conn::TargetPageResidenceIdentity;
#[cfg(test)]
use moli_core::page::RendererDocumentSourcedTopLevelLocationNavigation;

/// A committed same-Document navigation from an exact Page residence and
/// native Document. A `document.open()` lifecycle restart keeps that
/// Document's token and its committed navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PagePreparedSameDocumentNavigation {
    owner: TargetPageResidenceIdentity,
    navigation: RendererDocumentSourcedSameDocumentNavigation,
}

impl PagePreparedSameDocumentNavigation {
    pub(super) fn new(
        owner: TargetPageResidenceIdentity,
        navigation: RendererDocumentSourcedSameDocumentNavigation,
    ) -> Self {
        Self { owner, navigation }
    }

    pub(super) fn owner(&self) -> &TargetPageResidenceIdentity {
        &self.owner
    }

    pub(super) fn source_document(&self) -> RendererDocumentLifecycleIdentity {
        self.navigation.source_document()
    }

    pub(super) fn into_navigation(self) -> RendererPendingSameDocumentNavigation {
        self.navigation.into_navigation()
    }
}

/// A renderer-requested top-level navigation bound to the exact target-local
/// Page residence that produced the prepared action.
///
/// Keeping the source Document and Page residence distinct is intentional: the
/// request survives `document.open()` in the same Page, but must not navigate a
/// target after that Page has been retired or replaced.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PagePreparedTopLevelLocationNavigation {
    owner: TargetPageResidenceIdentity,
    navigation: RendererDocumentSourcedTopLevelLocationNavigation,
}

#[cfg(test)]
impl PagePreparedTopLevelLocationNavigation {
    pub(super) fn new(
        owner: TargetPageResidenceIdentity,
        navigation: RendererDocumentSourcedTopLevelLocationNavigation,
    ) -> Self {
        Self { owner, navigation }
    }

    pub(super) fn into_parts(
        self,
    ) -> (
        TargetPageResidenceIdentity,
        RendererDocumentSourcedTopLevelLocationNavigation,
    ) {
        (self.owner, self.navigation)
    }
}
