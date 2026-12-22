//! A video keeps a Blob snapshot, not an eagerly materialized download.
//! Report the actual windows read, including noncontiguous seeks for moov.
use std::io;

use anyhow::{Context, Result};
use bytes::Bytes;
use moli_file_api::BlobData;
use url::Url;

use super::{MediaElementResourceFetchStart, MediaLoadSequenceId, PageScriptHost};
use crate::document_runtime::DomHandle;
use crate::network::{
    NetworkEventSubscription,
    context::{DocumentResourceLoader, SubresourceRequestEnvironment},
};
use crate::types::{
    SubresourceNetworkRecord, SubresourceRequestInitiatorType, SubresourceResourceType,
    SubresourceResponseBody,
};

// Read ahead across several AVIO callbacks, keeping just one window per decoder.
const WINDOW: usize = 256 * 1024;

pub(super) struct BlobPreview {
    data: BlobData,
    mime: String,
    url: Url,
    frame_id: Option<String>,
    document_url: Url,
    observers: NetworkEventSubscription,
    start: usize,
    bytes: Bytes,
}

impl BlobPreview {
    pub(super) fn resolve(
        host: &mut PageScriptHost,
        media: DomHandle,
        url: &Url,
        loader: &DocumentResourceLoader,
        environment: &SubresourceRequestEnvironment,
    ) -> Result<Option<Self>> {
        let observers = loader
            .request_client()
            .page_network_policy()
            .network_event_subscription();
        // Standalone reports support waits on the original, complete response.
        if observers.retain_local_media_response_bodies {
            return Ok(None);
        }
        let (data, mime) = crate::blob::object_url_data_for_node(host, media, url.as_str())
            .context("media Blob URL is unavailable")?;
        if data.len() <= WINDOW {
            return Ok(None);
        }
        // Sniff contiguous bytes without copying. For a composite or disk
        // source, avoid starting a blocking read on the renderer to sniff it.
        let mp4 = match data.as_bytes() {
            Some(bytes) => matches!(bytes.get(4..8), Some(b"ftyp" | b"moov")),
            None => {
                let essence = mime.split(';').next().unwrap_or_default().trim();
                essence.eq_ignore_ascii_case("video/mp4")
                    || essence.eq_ignore_ascii_case("application/mp4")
            }
        };
        Ok(mp4.then(|| Self {
            data,
            mime,
            url: url.clone(),
            frame_id: environment.frame_id.clone(),
            document_url: environment.document_url.clone(),
            observers,
            start: 0,
            bytes: Bytes::new(),
        }))
    }

    pub(super) fn start(
        mut self,
        _scope: &mut v8::PinScope<'_, '_>,
        host: &mut PageScriptHost,
        _media: DomHandle,
        _sequence: MediaLoadSequenceId,
        _loader: &DocumentResourceLoader,
    ) -> Result<MediaElementResourceFetchStart> {
        // Preserve the synchronous local observation for in-memory inputs.
        // The worker can reuse this window even after revokeObjectURL.
        if self.data.as_bytes().is_some() {
            host.record_subresource_network(self.load_window(0)?);
        }
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        if host.manages_video(_media) {
            let len = self.data.len();
            let output = _loader.network_output();
            anyhow::ensure!(
                host.start_buffered_video(_scope, _media, _sequence, None, len, || {
                    moli_video::VideoInput::from_ranges(len, move |range| {
                        if range.start < self.start || range.end > self.start + self.bytes.len() {
                            let record = self.load_window(range.start)?;
                            output.publish(
                                crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(
                                    Box::new(record),
                                ),
                            );
                        }
                        Ok(self
                            .bytes
                            .slice(range.start - self.start..range.end - self.start))
                    })
                }),
                "video resource owner changed before decoding"
            );
            return Ok(MediaElementResourceFetchStart::Pending);
        }
        // Without a decoder, local media only needs an initial nonempty load.
        if self.bytes.is_empty() {
            host.record_subresource_network(self.load_window(0)?);
        }
        Ok(MediaElementResourceFetchStart::Local { successful: true })
    }

    fn load_window(&mut self, start: usize) -> io::Result<SubresourceNetworkRecord> {
        let total = self.data.len();
        if start >= total {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let end = start.saturating_add(WINDOW).min(total);
        let part = self.data.slice(start..end);
        let bytes = match part.memory_bytes() {
            Some(bytes) => bytes,
            None => Bytes::from(part.read_blocking()?),
        };
        if bytes.len() != end - start {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.start = start;
        self.bytes = bytes;
        let len = self.bytes.len();
        // A cached response must never pin the complete backing Blob.
        let body =
            if self.observers.enabled() && len <= self.observers.inspector_response_body_limit() {
                SubresourceResponseBody::from_bytes(self.bytes.to_vec())
            } else {
                SubresourceResponseBody::uncaptured(len)
            };
        let last = end - 1;
        let request = moli_fetch::RequestHeaders::from_utf8(vec![(
            "Range".to_owned(),
            format!("bytes={start}-{last}"),
        )]);
        let headers = vec![
            ("Content-Length".to_owned(), len.to_string().into_bytes()),
            (
                "Content-Range".to_owned(),
                format!("bytes {start}-{last}/{total}").into_bytes(),
            ),
            ("Accept-Ranges".to_owned(), b"bytes".to_vec()),
            ("Content-Type".to_owned(), self.mime.as_bytes().to_vec()),
        ];
        Ok(SubresourceNetworkRecord::success_with_body(
            self.frame_id.clone(),
            self.document_url.clone(),
            self.url.clone(),
            "GET".to_owned(),
            request,
            None,
            SubresourceResourceType::Video,
            None,
            vec![],
            self.url.clone(),
            206,
            headers,
            body,
            vec![],
        )
        .with_request_initiator_type(SubresourceRequestInitiatorType::Other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SubresourceNetworkOutcome;
    use moli_file_api::{BlobReadCompletion, BlobSource};
    use parking_lot::Mutex;
    use std::{ops::Range, sync::Arc};

    #[derive(Debug, Default)]
    struct Source(Mutex<Vec<Range<usize>>>);

    impl BlobSource for Source {
        fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
            self.0.lock().push(range.clone());
            complete(Ok(vec![17; range.len()]));
        }
    }

    #[test]
    fn lazy_blob_ranges_read_only_the_requested_window_and_preserve_the_tail() {
        let source = Arc::new(Source::default());
        let total = WINDOW * 80 + 17;
        let mut preview = BlobPreview {
            data: BlobData::from_source(source.clone(), total),
            mime: "video/mp4".into(),
            url: Url::parse("blob:https://media.test/vid").unwrap(),
            frame_id: None,
            document_url: Url::parse("https://media.test/").unwrap(),
            observers: NetworkEventSubscription::default(),
            start: 0,
            bytes: Bytes::new(),
        };
        preview.observers.set_enabled(true);
        preview.observers.set_response_body_limit(17);
        let first = preview.load_window(0).unwrap();
        let SubresourceNetworkOutcome::Success { response_body, .. } = first.outcome() else {
            panic!("missing initial response")
        };
        assert_eq!(response_body.len(), WINDOW);
        assert!(!response_body.is_captured());
        let start = total - 17;
        let last = total - 1;
        let tail = preview.load_window(start).unwrap();
        let SubresourceNetworkOutcome::Success {
            response_body,
            status,
            response_headers,
            ..
        } = tail.outcome()
        else {
            panic!("missing tail response")
        };
        assert_eq!(*status, 206);
        assert_eq!(
            tail.request_headers()[0],
            (
                "Range".to_owned(),
                format!("bytes={start}-{last}").into_bytes()
            )
        );
        assert_eq!(
            moli_web_mime::response_header_value(response_headers, "content-range").unwrap(),
            format!("bytes {start}-{last}/{total}")
        );
        assert_eq!(&*response_body.bytes(), &[17; 17]);
        assert!(preview.load_window(total).is_err());
        assert_eq!(*source.0.lock(), [0..WINDOW, start..total]);
    }
}
