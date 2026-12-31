use std::sync::Arc;

use anyhow::Result;
use parking_lot::Mutex;
use tokio::sync::oneshot;

/// One accepted auxiliary navigation's canonical response. The browser's load
/// owns the producer; the opener's local projection consumes the same bytes
/// without issuing a second request or bypassing Fetch interception.
#[derive(Clone, Debug)]
pub struct RendererAuxiliaryDocumentResponse(Arc<AuxiliaryDocumentResponseProducer>);

#[derive(Debug)]
struct AuxiliaryDocumentResponseProducer {
    sender: Mutex<Option<oneshot::Sender<Result<AuxiliaryDocument>>>>,
}

#[derive(Debug)]
pub(crate) struct AuxiliaryDocument {
    pub(crate) response: moli_fetch::RawResponse,
    pub(crate) unreachable_url: Option<url::Url>,
}

pub(crate) type AuxiliaryDocumentResponseReceiver = oneshot::Receiver<Result<AuxiliaryDocument>>;

impl RendererAuxiliaryDocumentResponse {
    pub(crate) fn channel() -> (Self, AuxiliaryDocumentResponseReceiver) {
        let (sender, receiver) = oneshot::channel();
        (
            Self(Arc::new(AuxiliaryDocumentResponseProducer {
                sender: Mutex::new(Some(sender)),
            })),
            receiver,
        )
    }

    /// Completion is single-use across clones carried through interception
    /// and redirects. Dropping the last producer also cancels the consumer.
    pub fn complete(&self, response: Result<moli_fetch::RawResponse>) {
        self.complete_document(response, None);
    }

    /// A generated error page retains the address which failed after redirects.
    pub fn complete_document(
        &self,
        response: Result<moli_fetch::RawResponse>,
        unreachable_url: Option<url::Url>,
    ) {
        if let Some(sender) = self.0.sender.lock().take() {
            let _ = sender.send(response.map(|response| AuxiliaryDocument {
                response,
                unreachable_url,
            }));
        }
    }
}

impl PartialEq for RendererAuxiliaryDocumentResponse {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RendererAuxiliaryDocumentResponse {}
