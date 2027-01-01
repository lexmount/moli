//! Browser navigation policy shared by owners of main and child documents.
//!
//! Classify the final response head before choosing how to consume its body.
//! Fetch pauses may change status and disposition while retaining the MIME
//! selected by the loader. Neither the body carrier nor a protocol participates
//! in this decision.

mod generated;

pub use generated::{NETWORK_ERROR_PAGE_URL, error_document};
use moli_fetch::{RawResponse, ResponseBody, ResponseHead, StreamingRawResponse};
use moli_web_mime::{DocumentMime, document_mime, response_headers_indicate_attachment_download};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrameTarget {
    Main,
    Child,
}

/// Only main-frame HTTP error documents need a byte of lookahead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NavigationPlan {
    Ready(NavigationOutcome),
    CheckHttpBody { status: u16 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentSource {
    Response,
    Image,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetainReason {
    NoContent,
    UnsupportedViewer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadAction {
    Transfer,
    Cancel,
}

/// Classification precedes download permissions and transfer completion.
/// Invalid downloads produce an error without ever starting a transfer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NavigationOutcome {
    Commit(DocumentSource),
    Retain(RetainReason),
    Download(DownloadAction),
    ErrorPage(NavigationError),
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

impl NavigationPlan {
    pub fn for_main(head: &mut ResponseHead) -> Self {
        let outcome = NavigationOutcome::classify(head, FrameTarget::Main);
        if outcome == NavigationOutcome::Commit(DocumentSource::Response)
            && is_http_error_status(head.status)
        {
            Self::CheckHttpBody {
                status: head.status,
            }
        } else {
            Self::Ready(outcome)
        }
    }

    pub fn captured(head: &mut ResponseHead, length: usize) -> NavigationAction<DocumentInput> {
        Self::for_main(head)
            .resolve(length != 0)
            .prepare(&head.final_url)
    }

    fn resolve(self, has_body: bool) -> NavigationOutcome {
        match self {
            Self::Ready(outcome) => outcome,
            Self::CheckHttpBody { status } if !has_body => {
                NavigationOutcome::ErrorPage(NavigationError::EmptyHttpResponse(status))
            }
            Self::CheckHttpBody { .. } => NavigationOutcome::Commit(DocumentSource::Response),
        }
    }

    /// A popup can receive either transport. Do not consume a stream just to
    /// learn that the navigation will retain its current document.
    pub async fn response_body(
        self,
        body: ResponseBody,
    ) -> anyhow::Result<(NavigationOutcome, ResponseBody)> {
        match (self, body) {
            (Self::Ready(outcome), body) => Ok((outcome, body)),
            (plan, ResponseBody::StreamingBytes(mut stream)) => {
                let outcome = plan.streaming(&mut stream).await?;
                Ok((outcome, ResponseBody::StreamingBytes(stream)))
            }
            (plan, body) => {
                let bytes = body.into_materialized_bytes().await?;
                Ok((
                    plan.resolve(!bytes.is_empty()),
                    ResponseBody::materialized_bytes(bytes),
                ))
            }
        }
    }

    pub async fn streaming(
        self,
        response: &mut StreamingRawResponse,
    ) -> anyhow::Result<NavigationOutcome> {
        if let Self::Ready(outcome) = self {
            return Ok(outcome);
        }
        match response.has_body_or_finish().await {
            Ok(has_body) => Ok(self.resolve(has_body)),
            // A truncated HTTP error with no bytes uses the empty HTTP error
            // document. Cancellation still leaves the incumbent in place.
            Err(error) if moli_fetch::is_response_body_truncated(&error) => Ok(self.resolve(false)),
            Err(error) if moli_fetch::is_fetch_cancelled(&error) => Err(error),
            Err(error) => Ok(NavigationOutcome::ErrorPage(NavigationError::Network(
                moli_fetch::response_body_error_text(&error, &response.headers).to_owned(),
            ))),
        }
    }
}

impl NavigationOutcome {
    /// Children keep HTTP error responses as documents, even without a body.
    pub fn for_child(head: &mut ResponseHead) -> Self {
        Self::classify(head, FrameTarget::Child)
    }

    fn classify(head: &mut ResponseHead, target: FrameTarget) -> Self {
        let format = head
            .select_document_mime()
            .map_or(DocumentMime::Source, |mime| document_mime(&mime.essence()));
        let status = head.status;
        if response_headers_indicate_attachment_download(&head.headers) {
            return Self::for_download(status);
        }
        // Source and frame are independent. Data images have a top-level
        // wrapper, while SVG is source in every frame and URL scheme.
        if !is_no_content_status(status)
            && target == FrameTarget::Main
            && head.final_url.scheme() == "data"
            && format.is_binary_image()
        {
            return Self::Commit(DocumentSource::Image);
        }
        if matches!(
            format,
            DocumentMime::Binary | DocumentMime::UnsupportedImage
        ) {
            return Self::for_download(status);
        }
        if is_no_content_status(status) {
            return Self::Retain(RetainReason::NoContent);
        }
        match target {
            FrameTarget::Main
                if matches!(
                    format,
                    DocumentMime::Image | DocumentMime::Media | DocumentMime::Pdf
                ) =>
            {
                Self::for_download(status)
            }
            FrameTarget::Child if !format.supports_inline_document() => {
                Self::Retain(RetainReason::UnsupportedViewer)
            }
            _ => Self::Commit(DocumentSource::Response),
        }
    }

    fn for_download(status: u16) -> Self {
        if is_http_error_status(status) {
            Self::ErrorPage(NavigationError::InvalidDownload)
        } else if is_no_content_status(status) {
            Self::Download(DownloadAction::Cancel)
        } else {
            Self::Download(DownloadAction::Transfer)
        }
    }

    /// Resolve browser-generated document input once, independent of the
    /// original body's transport. Only Response consumes the original bytes.
    pub fn prepare(self, url: &Url) -> NavigationAction<DocumentInput> {
        match self {
            Self::Commit(DocumentSource::Response) => {
                NavigationAction::Document(DocumentInput::Response)
            }
            Self::Commit(DocumentSource::Image) => {
                NavigationAction::Document(DocumentInput::Generated {
                    response: Box::new(generated::image_document(url)),
                    error: None,
                })
            }
            Self::ErrorPage(error) => {
                NavigationAction::Document(DocumentInput::error_page(url, error))
            }
            Self::Retain(reason) => NavigationAction::Retain(reason),
            Self::Download(action) => NavigationAction::Download(action),
        }
    }
}

/// Frame owners attach a renderer reservation only to a document.
pub enum NavigationAction<D> {
    Document(D),
    Retain(RetainReason),
    Download(DownloadAction),
}

impl<D> NavigationAction<D> {
    pub fn map_document<T>(self, f: impl FnOnce(D) -> T) -> NavigationAction<T> {
        match self {
            Self::Document(document) => NavigationAction::Document(f(document)),
            Self::Retain(reason) => NavigationAction::Retain(reason),
            Self::Download(action) => NavigationAction::Download(action),
        }
    }
}

pub enum DocumentInput {
    Response,
    Generated {
        response: Box<RawResponse>,
        error: Option<NavigationError>,
    },
}

impl DocumentInput {
    pub fn error_page(url: &Url, error: NavigationError) -> Self {
        Self::Generated {
            response: Box::new(error_document(url, &error)),
            error: Some(error),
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
    NavigationOutcome::for_download(status) == NavigationOutcome::Download(DownloadAction::Transfer)
}

#[cfg(test)]
mod tests;
