use std::sync::Arc;

use parking_lot::Mutex;

use crate::context_bootstrap::RuntimeMessageSourceSecurity;

/// The retiring Document's unload boundary, after pagehide and visibilitychange.
#[derive(Clone, Debug)]
pub(crate) struct DocumentUnloadTiming {
    origin: RuntimeMessageSourceSecurity,
    timestamp: f64,
}

impl DocumentUnloadTiming {
    pub(crate) fn now(origin: RuntimeMessageSourceSecurity) -> Self {
        Self {
            origin,
            timestamp: moli_time::unix_epoch_millis(),
        }
    }

    pub(crate) fn for_origin(&self, origin: &RuntimeMessageSourceSecurity) -> Option<(f64, f64)> {
        let same_origin = match (self.origin.serialized_origin(), origin.serialized_origin()) {
            (Some("null"), Some("null")) => matches!(
                (self.origin.opaque_origin(), origin.opaque_origin()),
                (Some(left), Some(right)) if left == right
            ),
            (Some(left), Some(right)) => left == right,
            _ => false,
        };
        // Moli skips unload dispatch, so the two Navigation Timing marks coincide.
        same_origin.then_some((self.timestamp, self.timestamp))
    }
}

#[derive(Default)]
struct DocumentUnloadRecords {
    own: Option<DocumentUnloadTiming>,
    previous: Option<DocumentUnloadTiming>,
}

#[derive(Clone, Default)]
pub(super) struct DocumentUnloadTimings(Arc<Mutex<DocumentUnloadRecords>>);

impl DocumentUnloadTimings {
    pub(super) fn record(&self, timing: DocumentUnloadTiming) {
        self.0.lock().own.get_or_insert(timing);
    }

    pub(super) fn own(&self) -> Option<DocumentUnloadTiming> {
        self.0.lock().own.clone()
    }

    pub(super) fn set_previous(&self, timing: Option<DocumentUnloadTiming>) {
        self.0.lock().previous = timing;
    }

    pub(super) fn previous(&self) -> Option<DocumentUnloadTiming> {
        self.0.lock().previous.clone()
    }
}
