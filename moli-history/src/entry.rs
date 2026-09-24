use std::{cell::RefCell, rc::Rc};

use moli_session_history::{NavigationHistoryDocumentId, NavigationHistoryEntryKey};
use moli_structured_clone::SerializedScriptValue;

pub type HistoryEntryRef = Rc<RefCell<HistoryEntry>>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrollRestoration {
    #[default]
    Auto,
    Manual,
}

impl ScrollRestoration {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
        }
    }
}

/// A lossless CSS pixel position. Navigation snapshots compare by value, so
/// preserve the exact floating point bits, including fractional offsets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScrollOffset(u64, u64);

impl ScrollOffset {
    pub fn new(x: f64, y: f64) -> Self {
        Self(x.to_bits(), y.to_bits())
    }

    pub fn coordinates(self) -> (f64, f64) {
        (f64::from_bits(self.0), f64::from_bits(self.1))
    }
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub url: String,
    /// Origin inherited by an about:blank or about:srcdoc Document.
    pub inherited_origin: Option<String>,
    pub document_origin: String,
    pub id: String,
    pub key: NavigationHistoryEntryKey,
    pub document: NavigationHistoryDocumentId,
    pub index: u32,
    pub referrer_policy: Option<String>,
    pub history_state: Option<SerializedScriptValue>,
    pub navigation_state: Option<SerializedScriptValue>,
    pub scroll_restoration: ScrollRestoration,
    pub scroll_offset: Option<ScrollOffset>,
}

impl HistoryEntry {
    pub fn into_ref(self) -> HistoryEntryRef {
        Rc::new(RefCell::new(self))
    }
}
