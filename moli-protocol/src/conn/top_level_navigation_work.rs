use moli_core::page::{
    RendererDocumentSourcedTopLevelLocationNavigation, RendererPendingTopLevelHistoryTraversal,
};

use super::TargetPageResidenceIdentity;

/// One renderer-requested top-level navigation projected from a concrete
/// renderer output record.
///
/// The renderer freezes and moves the request at its producing turn boundary.
/// Protocol only projects that immutable record into scheduler work; it never
/// rescans mutable Page state. The captured Page residence identifies the
/// target and rejects execution after the Page is replaced or retired.
///
/// The source Document remains inside `navigation` as causal metadata. A
/// same-Page `document.open()` replacement therefore does not manufacture a
/// new request, while replacement of the Page residence makes the action
/// stale.
#[derive(Debug, PartialEq)]
pub(crate) struct TopLevelNavigationOwnerAction {
    page_owner: TargetPageResidenceIdentity,
    navigation: TopLevelNavigationRequest,
}

#[derive(Debug, PartialEq)]
pub(crate) enum TopLevelNavigationRequest {
    Location(RendererDocumentSourcedTopLevelLocationNavigation),
    History(RendererPendingTopLevelHistoryTraversal),
}

impl TopLevelNavigationOwnerAction {
    /// Wraps a navigation that has already been claimed while its exact
    /// protocol route is installed.
    ///
    /// Preparing renderer output moves the navigation out of the Page before
    /// the output slot is drained. Draining must therefore publish this
    /// concrete action rather than execute the navigation inline or rescan the
    /// current Page.
    pub(crate) fn from_prepared(
        page_owner: TargetPageResidenceIdentity,
        navigation: RendererDocumentSourcedTopLevelLocationNavigation,
    ) -> Self {
        Self {
            page_owner,
            navigation: TopLevelNavigationRequest::Location(navigation),
        }
    }

    pub(crate) fn history(
        page_owner: TargetPageResidenceIdentity,
        traversal: RendererPendingTopLevelHistoryTraversal,
    ) -> Self {
        Self {
            page_owner,
            navigation: TopLevelNavigationRequest::History(traversal),
        }
    }

    pub(crate) fn page_owner(&self) -> &TargetPageResidenceIdentity {
        &self.page_owner
    }

    pub(crate) fn history_traversal(&self) -> Option<RendererPendingTopLevelHistoryTraversal> {
        match &self.navigation {
            TopLevelNavigationRequest::History(traversal) => Some(*traversal),
            TopLevelNavigationRequest::Location(_) => None,
        }
    }

    pub(crate) fn target_id(&self) -> Option<&str> {
        self.page_owner.target_id()
    }

    pub(crate) fn source_document(&self) -> Option<moli_core::RendererDocumentLifecycleIdentity> {
        match &self.navigation {
            TopLevelNavigationRequest::Location(navigation) => Some(navigation.source_document()),
            TopLevelNavigationRequest::History(_) => None,
        }
    }

    pub(crate) fn url(&self) -> Option<&str> {
        match &self.navigation {
            TopLevelNavigationRequest::Location(navigation) => Some(navigation.url()),
            TopLevelNavigationRequest::History(_) => None,
        }
    }

    pub(crate) fn into_parts(self) -> (TargetPageResidenceIdentity, TopLevelNavigationRequest) {
        (self.page_owner, self.navigation)
    }
}
