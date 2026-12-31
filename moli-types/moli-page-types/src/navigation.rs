//! Browser navigation policy shared by owners of main and child documents.
//!
//! Classify the final response head before choosing how to consume its body.
//! Fetch pauses may change status and disposition while retaining the MIME
//! selected by the loader. Neither the body carrier nor a protocol participates
//! in this decision.

mod generated;

pub use generated::{NETWORK_ERROR_PAGE_URL, error_document, image_document};
use moli_fetch::NetworkResponseMetadata;
use moli_web_mime::{
    DocumentMime, document_mime, response_document_content_type,
    response_headers_indicate_attachment_download,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationTarget {
    MainFrame,
    ChildFrame,
    DataUrl,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentAction {
    Parse,
    /// Only an empty HTTP error body needs a browser-owned error document.
    CheckHttpBody(u16),
    /// The parser consumes a generated image element, never the image bytes.
    WrapImage,
    /// A child with no viewer cannot hand the bytes to a raw document owner.
    Ignore,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadAction {
    Transfer,
    Cancel,
}

/// A navigation's response classification precedes download permissions and
/// transfer completion. An invalid download has no transfer at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationDecision {
    Document(DocumentAction),
    Download(DownloadAction),
    NoContent,
    InvalidDownload,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NavigationError {
    Aborted,
    InvalidDownload,
    EmptyHttpResponse(u16),
    Network(String),
}

impl NavigationError {
    pub fn error_text(&self) -> &str {
        match self {
            Self::Aborted => moli_fetch::NET_ERR_ABORTED_ERROR_TEXT,
            Self::InvalidDownload => moli_fetch::NET_ERR_INVALID_RESPONSE_ERROR_TEXT,
            Self::EmptyHttpResponse(_) => "net::ERR_HTTP_RESPONSE_CODE_FAILURE",
            Self::Network(text) => text,
        }
    }
}

/// Only the final response facts needed for a navigation. No body ownership,
/// stream state, CDP session or renderer state is retained here.
#[derive(Debug, Clone)]
pub struct NavigationResponseHead {
    status: u16,
    attachment: bool,
    mime: Option<String>,
}

impl NavigationResponseHead {
    pub fn new(status: u16, headers: &[(String, Vec<u8>)]) -> Self {
        Self::from_parts(status, headers, response_document_content_type(headers))
    }

    pub fn from_network(
        status: u16,
        headers: &[(String, Vec<u8>)],
        metadata: &NetworkResponseMetadata,
    ) -> Self {
        Self::from_parts(status, headers, metadata.document_mime(headers))
    }

    fn from_parts(status: u16, headers: &[(String, Vec<u8>)], mime: Option<String>) -> Self {
        Self {
            status,
            attachment: response_headers_indicate_attachment_download(headers),
            mime,
        }
    }

    pub fn into_mime(self) -> Option<String> {
        self.mime
    }

    fn mime(&self) -> Option<&str> {
        self.mime.as_deref()
    }

    pub fn decide(&self, target: NavigationTarget) -> NavigationDecision {
        use NavigationDecision::{Document, NoContent};
        let format = self.mime().map_or(DocumentMime::Source, document_mime);
        let empty = is_no_content_status(self.status);
        if !self.attachment && target == NavigationTarget::DataUrl && format.is_binary_image() {
            return Document(DocumentAction::WrapImage);
        }
        let download = self.attachment
            || match format {
                DocumentMime::Binary | DocumentMime::UnsupportedImage => true,
                DocumentMime::Image | DocumentMime::Media | DocumentMime::Pdf => {
                    target != NavigationTarget::ChildFrame && !empty
                }
                DocumentMime::Source | DocumentMime::Other => false,
            };
        if download {
            return NavigationDecision::for_download(self.status);
        }
        if empty {
            return NoContent;
        }
        if target == NavigationTarget::ChildFrame && !format.supports_inline_document() {
            return Document(DocumentAction::Ignore);
        }
        if target == NavigationTarget::MainFrame && is_http_error_status(self.status) {
            return Document(DocumentAction::CheckHttpBody(self.status));
        }
        Document(DocumentAction::Parse)
    }
}

impl NavigationDecision {
    fn for_download(status: u16) -> Self {
        if is_http_error_status(status) {
            Self::InvalidDownload
        } else if is_no_content_status(status) {
            Self::Download(DownloadAction::Cancel)
        } else {
            Self::Download(DownloadAction::Transfer)
        }
    }

    pub fn needs_renderer(self) -> bool {
        matches!(
            self,
            Self::Document(
                DocumentAction::Parse
                    | DocumentAction::CheckHttpBody(_)
                    | DocumentAction::WrapImage
            ) | Self::InvalidDownload
        )
    }

    pub fn is_download(self) -> bool {
        matches!(self, Self::Download(_) | Self::InvalidDownload)
    }

    pub fn needs_body_check(self) -> bool {
        matches!(self, Self::Document(DocumentAction::CheckHttpBody(_)))
    }

    pub fn document_error(self, empty: bool) -> Option<NavigationError> {
        match self {
            Self::InvalidDownload => Some(NavigationError::InvalidDownload),
            Self::Document(DocumentAction::CheckHttpBody(status)) if empty => {
                Some(NavigationError::EmptyHttpResponse(status))
            }
            _ => None,
        }
    }

    pub fn loading_failure(self) -> Option<NavigationError> {
        match self {
            Self::Document(_) => None,
            Self::Download(_) | Self::NoContent => Some(NavigationError::Aborted),
            Self::InvalidDownload => Some(NavigationError::InvalidDownload),
        }
    }
}

pub fn is_no_content_status(status: u16) -> bool {
    matches!(status, 204 | 205)
}

fn is_http_error_status(status: u16) -> bool {
    (400..600).contains(&status)
}

/// Explicit download commands may skip document navigation entirely.
pub fn download_body_allowed(status: u16) -> bool {
    NavigationDecision::for_download(status)
        == NavigationDecision::Download(DownloadAction::Transfer)
}

#[cfg(test)]
mod tests;
