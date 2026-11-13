use moli_fetch::{Response, ResponseHead, StreamingRawResponse};

use crate::{network::ResourceInterceptionBody, types::SubresourceResponseBody};

/// A single transport hop is available at headers. Its consumer chooses
/// whether to capture the body or retire it on redirect/replacement.
pub(super) struct LoadedResponse {
    pub(super) response_filter: Option<crate::types::AsyncSubresourceFetchResponseFilter>,
    pub(super) body_is_null: Option<bool>,
    pub(super) source: moli_fetch::RedirectSource,
    pub(super) head: ResponseHead,
    pub(super) body: ResourceInterceptionBody,
}

impl LoadedResponse {
    pub(super) fn from_response(response: Response) -> Self {
        Self {
            response_filter: None,
            body_is_null: None,
            source: moli_fetch::RedirectSource::Network,
            head: response.head(),
            body: ResourceInterceptionBody::from_complete(
                SubresourceResponseBody::from_fetch_response(&response),
            ),
        }
    }

    pub(super) fn from_stream(
        response: StreamingRawResponse,
        disk_pool: Option<moli_disk_pool::DiskPool>,
    ) -> Self {
        Self {
            response_filter: None,
            body_is_null: None,
            source: moli_fetch::RedirectSource::Network,
            head: response.head(),
            body: ResourceInterceptionBody::new(response, disk_pool),
        }
    }

    pub(super) async fn materialize(&self) -> Result<(Response, SubresourceResponseBody), String> {
        let body = self
            .body
            .capture(usize::MAX)
            .await
            .map_err(|error| format!("{error:#}"))?;
        let bytes = body
            .materialize_bytes()
            .map_err(|error| error.to_string())?;
        let response = Response::from_head_and_lossy_body_bytes(self.head.clone(), bytes);
        Ok((response, body))
    }
}

impl Drop for LoadedResponse {
    fn drop(&mut self) {
        // Retire a transport still held by a reader. A completed capture
        // can outlive this hop when the body was forwarded to a client.
        self.body.cancel_unfinished();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn releasing_a_finished_hop_keeps_the_forwarded_body_readable() {
        let (chunks, body_chunks) = tokio::sync::mpsc::channel(1);
        let (finished, completion) = tokio::sync::oneshot::channel();
        let raw = StreamingRawResponse::new(
            "https://capture.test/body".parse().unwrap(),
            200,
            Vec::new(),
            None,
            Vec::new(),
            false,
            Vec::new(),
            body_chunks,
            moli_fetch::FetchCancelHandle::new(),
            completion,
        );
        let loaded = LoadedResponse::from_stream(raw, None);
        let forwarded = loaded.body.clone();
        chunks.try_send(b"forwarded body".to_vec()).unwrap();
        drop(chunks);
        finished.send(Ok(())).unwrap();
        loaded.body.capture(usize::MAX).await.unwrap();
        drop(loaded);

        let (bytes, eof) = forwarded.read_chunk(0, 64 * 1024).await.unwrap();
        assert_eq!(bytes, b"forwarded body");
        assert!(eof);
    }
}
