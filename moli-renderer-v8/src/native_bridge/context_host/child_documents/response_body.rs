use super::{super::PageScriptHost, PendingFrameOwnerResourceTiming};
use crate::{
    document_runtime::DomHandle,
    frame_owner_model::FrameDocumentOwner,
    live_document_parser::DocumentParserSession,
    navigation_document::NavigationDocumentContent,
    network::{ResourceInterceptionBody, navigation::NavigationResourceLoader},
    page_task_queue::{RendererPageChildDocumentLifecycleTarget, RendererPageChildFrameTaskSender},
    protocol_types::{ChildFrameDocumentNetworkPhase as Phase, ChildFrameDocumentNetworkSnapshot},
    types::{ChildDocumentBodyStream, ChildDocumentLoadNetworkAttribution},
};
use tokio::sync::oneshot;

const READ_SIZE: usize = 64 * 1024;

pub(super) fn can_stream(head: &moli_fetch::ResponseHead) -> bool {
    (200..300).contains(&head.status)
        && matches!(
            moli_web_mime::extract_response_mime_essence(&head.headers).as_deref(),
            Some("text/html" | "text/plain")
        )
}

/// A declared text/plain response may still sniff as a binary document. Retain
/// the prefix in the shared body capture until the navigation MIME is settled.
pub(super) async fn read_prefix(
    head: &moli_fetch::ResponseHead,
    body: ResourceInterceptionBody,
) -> Result<(Vec<u8>, Option<ResourceInterceptionBody>), String> {
    if can_stream(head) {
        let cancel = body.cancellation_handle();
        let mut sniffer =
            moli_web_mime::NavigationMimeSniffer::new(head.final_url.scheme(), &head.headers);
        let mut prefix = Vec::new();
        while !cancel.response_completion_is_committed() {
            let (bytes, eof) = body
                .read_chunk(prefix.len(), READ_SIZE)
                .await
                .map_err(|error| error.to_string())?;
            sniffer.push(&bytes);
            prefix.extend_from_slice(&bytes);
            if eof {
                return Ok((prefix, None));
            }
            if let Some(mime) = sniffer.mime_type() {
                if matches!(mime, "text/html" | "text/plain")
                    && !cancel.response_completion_is_committed()
                {
                    return Ok((prefix, Some(body)));
                }
                break;
            }
        }
    }
    let captured = body
        .capture(usize::MAX)
        .await
        .map_err(|error| error.to_string())?;
    let bytes = captured
        .try_bytes()
        .map_err(|error| error.to_string())?
        .into_owned();
    Ok((bytes, None))
}

type BodyRead = Result<(Vec<u8>, bool), String>;

/// Owned by the exact parser's Document. Read only when the previous input
/// has drained. A blocked script therefore cannot queue unbounded Page tasks.
pub(super) struct PendingChildDocumentBody {
    stream: ChildDocumentBodyStream,
    decoder: moli_encoding::DocumentStreamingDecoder,
    loader: NavigationResourceLoader,
    attribution: ChildDocumentLoadNetworkAttribution,
    network: ChildFrameDocumentNetworkSnapshot,
    timing: Option<PendingFrameOwnerResourceTiming>,
    read: Option<oneshot::Receiver<BodyRead>>,
}

impl PendingChildDocumentBody {
    pub(super) fn start(
        loaded: &mut crate::types::LoadedChildDocument,
        pending: &mut super::PendingChildDocumentNavigation,
        attribution: &ChildDocumentLoadNetworkAttribution,
    ) -> Option<Box<Self>> {
        let mut stream = *loaded.body_stream.take()?;
        let network = loaded
            .document_network
            .as_ref()
            .expect("streaming navigation headers");
        let mut decoder = crate::document_response_decoder::new_document_response_decoder(
            &network.response_headers,
            loaded.content_type.as_deref(),
            &loaded.final_url,
            stream.fallback.as_deref(),
        );
        let text = decoder.push(&std::mem::take(&mut stream.prefix)).concat();
        loaded.content = NavigationDocumentContent::Text(text);
        loaded.character_set = decoder.document_encoding_name().to_owned();
        Some(Box::new(Self {
            stream,
            decoder,
            loader: pending.resource_loader.clone(),
            attribution: attribution.clone(),
            network: network.clone(),
            timing: pending.frame_owner_resource_timing.take(),
            read: None,
        }))
    }

    pub(super) fn request_input(
        &mut self,
        sender: RendererPageChildFrameTaskSender,
        target: RendererPageChildDocumentLifecycleTarget,
    ) {
        let (tx, rx) = oneshot::channel();
        assert!(self.read.replace(rx).is_none());
        let body = self.stream.body.clone();
        let offset = self.network.encoded_data_length;
        self.loader.spawn_resource_task(async move {
            let result = body
                .read_chunk(offset, READ_SIZE)
                .await
                .map_err(|error| error.to_string());
            if tx.send(result).is_ok() {
                let _ = sender.send_parser_lifecycle(target);
            }
        });
    }

    fn finish(
        mut self,
        host: &mut PageScriptHost,
        error: Option<String>,
    ) -> Option<(
        PendingFrameOwnerResourceTiming,
        ChildFrameDocumentNetworkSnapshot,
    )> {
        self.network.phase = if let Some(error) = error {
            Phase::BodyFailed(error)
        } else {
            self.network.response_body = Some(
                self.stream
                    .body
                    .captured_response_body(self.network.encoded_data_length),
            );
            self.network.resource_timing_response = Some(Box::new(self.loader.response_timing()));
            Phase::BodyFinished
        };
        host.record_child_document_network_activity(&self.attribution, self.network.clone());
        self.timing.map(|timing| (timing, self.network))
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn clear_child_document_parser(
        &mut self,
        owner: FrameDocumentOwner,
    ) {
        self.child_document_parsers.clear(owner);
        if let Some(body) = self.child_document_parsers.bodies.remove(&owner) {
            body.finish(
                self,
                Some(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()),
            );
        }
    }

    pub(super) fn receive_child_document_input(
        &mut self,
        handle: DomHandle,
        owner: FrameDocumentOwner,
        document: DomHandle,
        parser: &mut DocumentParserSession,
    ) {
        let Some(body) = self.child_document_parsers.bodies.get_mut(&owner) else {
            return;
        };
        let result = if let Some(mut read) = body.read.take() {
            read.try_recv().expect("networking task follows its read")
        } else if parser.input_is_empty()
            && let Some(terminal) = body
                .stream
                .body
                .try_finish_at(body.network.encoded_data_length)
        {
            terminal
                .map(|()| (Vec::new(), true))
                .map_err(|error| error.to_string())
        } else {
            return;
        };
        let (bytes, eof, error) = match result {
            Ok((bytes, eof)) => (bytes, eof, None),
            Err(error) => (Vec::new(), true, Some(error)),
        };
        body.network.encoded_data_length += bytes.len();
        let mut text = body.decoder.push(&bytes).concat();
        if eof && let Some(tail) = body.decoder.finish() {
            text.push_str(&tail);
        }
        let encoding = body.decoder.document_encoding_name();
        if let Some(snapshot) = self
            .child_browsing_contexts
            .get_mut(&handle)
            .and_then(|entry| entry.cached_snapshot_mut())
        {
            if let NavigationDocumentContent::Text(source) = &mut snapshot.content {
                source.push_str(&text);
            }
            if snapshot.character_set != encoding {
                snapshot.character_set = encoding.to_owned();
                self.dom_host_mut()
                    .set_document_character_set_for_handle(document, encoding);
            }
        }
        if !text.is_empty() {
            parser.queue_arrived_chunk(text);
        }
        if eof {
            let body = self
                .child_document_parsers
                .bodies
                .remove(&owner)
                .expect("active read");
            if let Some((timing, network)) = body.finish(self, error)
                && let Some(owner) = self.current_child_document_task_owner(handle)
                && let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
            {
                entry.bind_completed_frame_owner_resource_timing(Some(
                    timing.complete(owner, network),
                ));
            }
            parser.declare_eof();
        }
    }
}
