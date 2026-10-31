use super::{CdpConnection, CdpSessionRoute, CommandOwnerScope};

/// Navigation requested by an already-accepted auxiliary browsing-context
/// action.
///
/// Creating or resolving the target is part of the renderer output that
/// precedes the causing Runtime response. Loading the requested URL is not.
/// Blink's `LocalDOMWindow::open()` resolves the target, invokes `Navigate()`,
/// and returns the Window without waiting for the network load or Document
/// commit. Moli's navigation helper can itself become asynchronous, so
/// protocol projection must hand that work to the owner scheduler instead of
/// awaiting it while the opener's output cursor is being projected. Keeping
/// the exact target identity in this move-only action preserves that boundary.
/// An initial-document action takes the Target's current pending input when
/// it runs. A navigation of an existing document carries its own request.
#[derive(Debug)]
pub(crate) struct PopupTargetNavigationOwnerAction {
    browser_context_id: String,
    target_id: String,
    target_host: super::PageTargetHostIdentity,
    url: Option<String>,
    kind: PopupTargetNavigationKind,
    document_response: Option<moli_core::page::RendererAuxiliaryDocumentResponse>,
    initial_document_environment: Option<moli_core::page::RendererCapturedDocumentEnvironment>,
    navigation_initiator: Option<moli_core::page::RendererNavigationInitiator>,
    blob_resource: Option<moli_core::page::RendererBlobUrlResource>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PopupTargetNavigationKind {
    InitialDocument,
    InitialDocumentAfterDebuggerResume,
    NamedTargetReuse { replace_current: bool },
    WindowReference(moli_core::page::RendererAuxiliaryNavigationKind),
}

impl PopupTargetNavigationOwnerAction {
    pub(crate) fn capture(
        conn: &CdpConnection,
        browser_context_id: &str,
        target_id: &str,
        url: Option<String>,
        kind: PopupTargetNavigationKind,
    ) -> Option<Self> {
        let route = conn.target_session_route_for_target_id(target_id)?;
        if route.browser_context_id() != Some(browser_context_id) {
            return None;
        }
        let owner = CommandOwnerScope::for_route(route);
        Some(Self {
            browser_context_id: browser_context_id.to_owned(),
            target_id: target_id.to_owned(),
            target_host: conn.page_target_host_identity_for_owner(&owner)?,
            url,
            kind,
            document_response: None,
            initial_document_environment: None,
            navigation_initiator: None,
            blob_resource: None,
        })
    }

    pub(crate) fn with_document_response(
        mut self,
        response: Option<moli_core::page::RendererAuxiliaryDocumentResponse>,
    ) -> Self {
        self.document_response = response;
        self
    }

    pub(crate) fn with_initial_document_environment(
        mut self,
        environment: Option<moli_core::page::RendererCapturedDocumentEnvironment>,
    ) -> Self {
        self.initial_document_environment = environment;
        self
    }

    pub(crate) fn browser_context_id(&self) -> &str {
        &self.browser_context_id
    }

    pub(crate) fn with_blob_resource(
        mut self,
        resource: Option<moli_core::page::RendererBlobUrlResource>,
    ) -> Self {
        self.blob_resource = resource;
        self
    }

    pub(crate) fn with_navigation_initiator(
        mut self,
        initiator: Option<moli_core::page::RendererNavigationInitiator>,
    ) -> Self {
        self.navigation_initiator = initiator;
        self
    }

    pub(crate) fn target_id(&self) -> &str {
        &self.target_id
    }

    pub(crate) fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub(crate) fn kind(&self) -> PopupTargetNavigationKind {
        self.kind
    }

    pub(crate) fn replaces_pending_load(&self) -> bool {
        matches!(
            self.kind,
            PopupTargetNavigationKind::NamedTargetReuse { .. }
                | PopupTargetNavigationKind::WindowReference(_)
        )
    }

    pub(crate) fn is_command_followup(&self) -> bool {
        self.kind != PopupTargetNavigationKind::InitialDocumentAfterDebuggerResume
    }

    pub(crate) fn into_parts(
        self,
        conn: &CdpConnection,
    ) -> Option<(
        CommandOwnerScope,
        String,
        String,
        Option<String>,
        PopupTargetNavigationKind,
        Option<moli_core::page::RendererAuxiliaryDocumentResponse>,
        Option<moli_core::page::RendererCapturedDocumentEnvironment>,
        Option<moli_core::page::RendererNavigationInitiator>,
        Option<moli_core::page::RendererBlobUrlResource>,
    )> {
        let owner = CommandOwnerScope::for_route(CdpSessionRoute::PageTarget {
            browser_context_id: self.browser_context_id.clone(),
            target_id: self.target_id.clone(),
            session_key: moli_page_types::DevToolsSessionKey::Primary,
        });
        if conn.page_target_host_identity_for_owner(&owner) != Some(self.target_host) {
            return None;
        }
        Some((
            owner,
            self.browser_context_id,
            self.target_id,
            self.url,
            self.kind,
            self.document_response,
            self.initial_document_environment,
            self.navigation_initiator,
            self.blob_resource,
        ))
    }
}
