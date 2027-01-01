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
        if let Some(text) = self.text.as_deref() {
            return Cow::Borrowed(text);
        }
        // Validate UTF-8 in bulk without stripping a leading BOM. Keep the
        // same replacement boundaries for malformed or binary uploads.
        encoding_rs::UTF_8
            .decode_without_bom_handling_and_without_replacement(&self.bytes)
            .unwrap_or_else(|| String::from_utf8_lossy(&self.bytes))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_borrows_valid_utf8_and_preserves_lossy_replacements() {
        for bytes in [
            b"".as_slice(),
            b"\xef\xbb\xbfhello",
            "送信 \0 ☕🙂".as_bytes(),
            b"\xff\xfeX\0",
            b"a\xffz",
            b"ab\xe1\x9a",
            b"\xed\xa0\x80",
            b"\xf4\x94\xa0\x80",
        ] {
            let body = RequestBody::from(Bytes::from_static(bytes));
            let text = body.text();
            assert_eq!(text, String::from_utf8_lossy(bytes));
            assert_eq!(
                matches!(text, Cow::Borrowed(_)),
                str::from_utf8(bytes).is_ok()
            );
        }
    }

    #[test]
    fn explicit_text_takes_precedence_over_upload_bytes() {
        for text in ["", "multipart preview"] {
            let bytes = Bytes::from_static(b"file contents");
            let body = RequestBody::buffered(bytes.clone(), true).with_text(Some(text.into()));
            assert!(matches!(body.text(), Cow::Borrowed(value) if value == text));
            assert_eq!(body.bytes(), &bytes);
        }
    }
}
