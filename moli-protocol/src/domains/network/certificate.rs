use base64::{Engine as _, engine::general_purpose::STANDARD};
use moli_fetch::{NetworkObservationJournal, TlsConnectionInfo};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use url::{Origin, Url};

use super::{CdpConnection, Cmd, CommandOutputPlan};

// Keep the last observed document connection with the target whose Network
// domain observed it. Every new document response replaces the previous one.
#[derive(Clone, Debug, Default)]
pub(crate) struct DocumentCertificate(Arc<Mutex<Option<Observation>>>);

#[derive(Debug)]
struct Observation {
    origin: Origin,
    tls: Arc<TlsConnectionInfo>,
}

impl DocumentCertificate {
    pub(super) fn observe(&self, url: &Url, journal: &NetworkObservationJournal, hop: usize) {
        let tls = journal
            .response_observation_for_redirect_hop(hop)
            .and_then(|response| response.tls());
        *self.0.lock() = tls.map(|tls| Observation {
            origin: url.origin(),
            tls: tls.clone(),
        });
    }

    fn lookup(&self, origin: &Origin) -> Option<Arc<TlsConnectionInfo>> {
        self.0
            .lock()
            .as_ref()
            .filter(|entry| &entry.origin == origin)
            .map(|entry| entry.tls.clone())
    }
}

#[derive(Deserialize)]
struct GetCertificateParams {
    origin: String,
}

pub(super) fn get_certificate(conn: &CdpConnection, cmd: &Cmd<'_>) -> CommandOutputPlan {
    let Ok(Some(params)) = cmd.get_params::<GetCertificateParams>() else {
        return CommandOutputPlan::error(-32602, "InvalidParams");
    };
    let Ok(url) = Url::parse(&params.origin) else {
        return CommandOutputPlan::error(-32602, "Invalid origin");
    };
    let chain = conn
        .runtime_session_owner_slot(cmd.session_id)
        .and_then(|slot| slot.document_certificate.lookup(&url.origin()))
        .map(|tls| {
            tls.chain
                .iter()
                .map(|der| STANDARD.encode(der))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    CommandOutputPlan::result(json!({"tableNames": chain}))
}
