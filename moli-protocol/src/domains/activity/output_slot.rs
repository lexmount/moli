use crate::conn::CdpConnection;

use super::contextual_projection::ProtocolOutputProjectionContext;
use super::output_payloads::{ProtocolOutputPayload, ProtocolOutputPayloads};

/// Closed set of protocol output families.
///
/// Each family has one finite projection.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::domains) enum ProtocolOutputSlot {
    WebMcp,
    PendingSubresourceContinueEvents,
    #[cfg(test)]
    TopLevelLocationNavigation,
    FileChooser,
    #[cfg(test)]
    Download,
    #[cfg(test)]
    JavascriptDialog,
    WindowOpen,
    #[cfg(test)]
    Popup,
    SharedWorkerTargetLifecycle,
    ServiceWorkerTargetLifecycle,
    DedicatedWorkerTargetLifecycle,
    Audits,
    Console,
    Log,
    RendererNetworkLive,
    NetworkBacklog,
    SubresourceFetchInterception,
    RuntimeBindingCalls,
    DomMutations,
    RuntimeInspectorMessages,
    MainDocumentCommit,
    DocumentTitleChanged,
    DocumentLifecycle,
    RuntimeObservable,
    ChildFrameActivity,
    SameDocumentNavigation,
}

impl ProtocolOutputSlot {
    /// Consumes only already-frozen facts and finite owner-state changes.
    /// Domain owners receive any work required after observation.
    pub(in crate::domains::activity) fn project_finite(
        self,
        conn: &mut CdpConnection,
        context: &mut ProtocolOutputProjectionContext<'_>,
        payloads: &mut ProtocolOutputPayloads,
    ) {
        match self {
            Self::SharedWorkerTargetLifecycle
            | Self::ServiceWorkerTargetLifecycle
            | Self::DedicatedWorkerTargetLifecycle => {
                if let Some(projection) =
                    crate::domains::target::WorkerTargetOutputProjection::take(payloads)
                {
                    projection.project(conn, context.command, context.renderer_source);
                }
            }
            Self::FileChooser => {
                crate::domains::input::file_chooser::project_file_choosers(conn, context, payloads)
            }
            #[cfg(test)]
            Self::Download => crate::domains::input::project_downloads(conn, context, payloads),
            Self::WebMcp => crate::domains::web_mcp::project_web_mcp(context, payloads),
            Self::PendingSubresourceContinueEvents => {
                crate::domains::network::project_subresource_continuations(conn, context, payloads);
            }
            Self::NetworkBacklog => {
                crate::domains::network::project_network_backlog(conn, context, payloads)
            }
            Self::RendererNetworkLive => {
                crate::domains::network::project_renderer_network_live(conn, context, payloads)
            }
            Self::SubresourceFetchInterception => {
                crate::domains::network::project_subresource_fetch_interception(
                    conn, context, payloads,
                )
            }
            Self::RuntimeInspectorMessages => {
                crate::domains::runtime::project_runtime_inspector_messages(
                    conn, context, payloads,
                );
            }
            Self::RuntimeBindingCalls => {
                crate::domains::runtime::project_runtime_binding_calls(conn, context, payloads)
            }
            Self::Audits => {
                crate::domains::observable_output::project_audits(conn, context, payloads)
            }
            Self::Console => {
                crate::domains::observable_output::project_console(conn, context, payloads)
            }
            Self::Log => crate::domains::observable_output::project_log(conn, context, payloads),
            Self::RuntimeObservable => {
                crate::domains::observable_output::project_runtime_observable(
                    conn, context, payloads,
                )
            }
            Self::DomMutations => {
                crate::domains::dom::project_dom_mutations(conn, context, payloads)
            }
            Self::MainDocumentCommit => {
                crate::domains::page::project_main_document_commit(conn, context, payloads)
            }
            #[cfg(test)]
            Self::Popup => crate::domains::page::project_popup_creation(conn, context, payloads),
            #[cfg(test)]
            Self::JavascriptDialog | Self::TopLevelLocationNavigation => {
                crate::domains::page::project_page_output_finite(self, conn, context, payloads)
            }
            Self::DocumentLifecycle
            | Self::DocumentTitleChanged
            | Self::WindowOpen
            | Self::ChildFrameActivity
            | Self::SameDocumentNavigation => {
                crate::domains::page::project_page_output_finite(self, conn, context, payloads);
            }
        }
    }
}

/// Assembly capability for a domain to append one closed projection family
/// and its move-only, compiler-known payload aggregate.
pub(in crate::domains) trait ProtocolOutputSink {
    fn push_produced_slot(&mut self, slot: ProtocolOutputSlot);

    fn push_prepared_payload(&mut self, payload: ProtocolOutputPayload);
}
