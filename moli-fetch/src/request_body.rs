use std::{borrow::Cow, sync::Arc};

use bytes::Bytes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadSource {
    Bytes,
    ContainsBlob,
}

/// Immutable upload shared by transport, interception and request observations.
/// The serializer may supply a distinct text projection (e.g. multipart forms
/// with file contents omitted). Otherwise decode only when a reader needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestBody {
    bytes: Bytes,
    source: UploadSource,
    text: Option<Arc<str>>,
}

impl RequestBody {
    pub fn new(bytes: Bytes, source: UploadSource) -> Self {
        Self {
            bytes,
            source,
            text: None,
        }
    }

    pub fn buffered(bytes: Bytes, has_blob: bool) -> Self {
        Self::new(
            bytes,
            if has_blob {
                UploadSource::ContainsBlob
            } else {
                UploadSource::Bytes
            },
        )
    }

    pub fn with_text(mut self, text: Option<Arc<str>>) -> Self {
        self.text = text;
        self
    }

    pub fn has_blob_upload(&self) -> bool {
        self.source == UploadSource::ContainsBlob
    }

    pub fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    pub fn into_bytes(self) -> Bytes {
        self.bytes
    }

    pub fn text(&self) -> Cow<'_, str> {
        self.text
            .as_deref()
            .map_or_else(|| String::from_utf8_lossy(&self.bytes), Cow::Borrowed)
    }

    pub fn retained_bytes(&self) -> usize {
        self.len()
            .saturating_add(self.text.as_ref().map_or(0, |s| s.len()))
    }
}

impl From<Bytes> for RequestBody {
    fn from(bytes: Bytes) -> Self {
        Self::new(bytes, UploadSource::Bytes)
    }
}

impl From<&'static str> for RequestBody {
    fn from(text: &'static str) -> Self {
        Self::from(Bytes::from_static(text.as_bytes()))
    }
}

impl From<String> for RequestBody {
    fn from(text: String) -> Self {
        Self::from(Bytes::from(text))
    }
}

impl std::ops::Deref for RequestBody {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}
