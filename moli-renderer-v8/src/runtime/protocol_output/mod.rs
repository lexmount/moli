mod fence;
mod identity;
mod item;
#[cfg(feature = "devtools")]
mod native_response;
mod response_authority;
mod transport;
mod transport_memory;
mod turn_journal;

pub(crate) use response_authority::{
    RendererCommandResponseAuthority, RendererCommandResponseLease,
};

pub use fence::RendererOutputFence;
pub use identity::{
    RendererOutputCursor, RendererOutputFenceLeaseId, RendererOutputResidenceIdentity,
    RendererOutputStreamCloseReason, RendererOutputStreamControl, RendererOutputStreamEpoch,
    RendererOutputStreamIdentity,
};
pub(crate) use item::PendingRendererOutputRecord;
pub use item::{
    RendererDocumentTitleChanged, RendererOutputItem, RendererOutputRecord, RendererOwnerAction,
    RendererProtocolObservation,
};
#[cfg(feature = "devtools")]
pub(crate) use native_response::NestedNativeInspectorRequest;
#[cfg(feature = "devtools")]
pub use native_response::{
    RendererCdpCall, RendererNativeCommandAdmission, RendererNativeCommandReadyResponse,
    RendererNativeCommandResponseGuard, RendererNativeCommandTerminal, RendererNativeOperation,
    RendererNativeOperationStep, RendererNativeProtocolError, RendererNativeProtocolNotification,
    RendererNativeProtocolResponse, RendererNativeProtocolStateUpdate,
};
pub use transport::{
    RendererOutputTransportDiagnostics, RendererOutputTransportMessage,
    RendererOutputTransportReceiver, RendererOutputTransportSendError,
    RendererOutputTransportSender, renderer_output_transport_channel,
};
#[cfg(all(test, feature = "devtools"))]
pub(in crate::runtime) use transport::{
    RendererOutputTransportTestLimits, renderer_output_transport_channel_with_test_limits,
};
pub(crate) use turn_journal::RendererTurnOutputJournal;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RendererOutputPublicationAdmission {
    Observation,
    EssentialOwnerProgress,
    #[cfg(feature = "devtools")]
    EssentialTerminalResponse,
}

/// Move-owned output frozen at one renderer owner-turn settlement boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct RendererOutputPublication {
    cursor: RendererOutputCursor,
    admission: RendererOutputPublicationAdmission,
    records: Vec<RendererOutputRecord>,
}

impl RendererOutputPublication {
    pub(crate) fn new(cursor: RendererOutputCursor, records: Vec<RendererOutputRecord>) -> Self {
        assert!(
            !records.is_empty(),
            "renderer output publications must be non-empty"
        );
        let admission = if records.iter().any(RendererOutputRecord::is_owner_action) {
            RendererOutputPublicationAdmission::EssentialOwnerProgress
        } else {
            RendererOutputPublicationAdmission::Observation
        };
        Self {
            cursor,
            admission,
            records,
        }
    }

    #[cfg(feature = "devtools")]
    /// Protects the one terminal response owned by a DevTools session from
    /// ordinary observation backpressure. The response remains a protocol
    /// observation semantically, but command completion depends on admitting
    /// it, so transport must draw from its essential reserve.
    pub(crate) fn with_terminal_response_admission(mut self) -> Self {
        self.admission = RendererOutputPublicationAdmission::EssentialTerminalResponse;
        self
    }

    pub(crate) fn requires_essential_transport_admission(&self) -> bool {
        self.admission != RendererOutputPublicationAdmission::Observation
    }

    pub fn cursor(&self) -> RendererOutputCursor {
        self.cursor
    }

    pub fn records(&self) -> &[RendererOutputRecord] {
        &self.records
    }

    pub(crate) fn reports_page_crash(&self) -> bool {
        self.records.iter().any(|record| {
            matches!(
                record.item(),
                RendererOutputItem::OwnerAction(RendererOwnerAction::PageCrashed)
            )
        })
    }

    pub fn into_records(self) -> Vec<RendererOutputRecord> {
        self.records
    }

    pub(crate) fn transport_charge_bytes(&self) -> usize {
        let records = self.records.iter().fold(0usize, |total, record| {
            total.saturating_add(record.transport_charge_bytes())
        });
        std::mem::size_of::<Self>()
            .saturating_add(records)
            .max(4 * 1024)
    }

    #[doc(hidden)]
    pub fn new_for_test(cursor: RendererOutputCursor, records: Vec<RendererOutputRecord>) -> Self {
        Self::new(cursor, records)
    }

    pub(crate) fn publish_to(
        self,
        sender: &RendererOutputTransportSender,
    ) -> Result<(), RendererOutputTransportSendError> {
        sender.send(self.into())
    }
}

#[cfg(test)]
mod tests;
