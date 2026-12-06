use super::*;
use crate::{
    page_task_queue::{RendererOwnerWakeSender, RendererPageNetworkingSource},
    runtime::{
        RendererCommandTurnOutputRecorder, RendererDocumentLifecycleEvent,
        RendererDocumentLifecycleEventKind, RendererDocumentLifecycleIdentity,
        RendererDocumentLifecycleMilestone, RendererDocumentToken, RendererFrameToken,
        RendererJavaScriptDialogId, RendererJavaScriptDialogSource, RendererLifecycleEpoch,
        RendererLifecycleStartReason, RendererOutputItem, RendererOutputStreamIdentity,
        RendererPageToken, RendererPendingJavaScriptDialog, RendererProtocolObservation,
    },
    types::{
        ScriptNetworkOutputItem, SubresourceBodyFinished, SubresourceNetworkRequestHandle,
        SubresourceResponseBody, SubresourceResponseStarted,
    },
};

#[test]
fn completed_network_facts_precede_dependent_lifecycle_before_output_wake_runs() {
    for success in [true, false] {
        let page_id = crate::PageId::new_for_testing(7);
        let source_document = RendererDocumentLifecycleIdentity {
            frame: RendererFrameToken { page_id },
            document: RendererDocumentToken::new_for_testing(page_id, 1),
            epoch: RendererLifecycleEpoch(1),
        };
        let journal = RendererTurnOutputJournal::new(
            RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
        );
        let (wake_tx, _wake_rx) = tokio::sync::mpsc::unbounded_channel();
        let queue = RendererPageNetworkingSource::new_owner_attached(
            Default::default(),
            RendererOwnerWakeSender::new(wake_tx, RendererPageToken::new_for_testing(page_id)),
        );
        let output = InterceptionOutput::new(
            journal.clone(),
            RendererResourceCompletionSender::for_page_resource_test(
                queue.sender(),
                source_document.document,
            ),
        );
        let recorder = RendererCommandTurnOutputRecorder::default();
        let start =
            RendererProtocolObservation::DocumentLifecycle(RendererDocumentLifecycleEvent {
                frame: source_document.frame,
                document: source_document.document,
                epoch: source_document.epoch,
                sequence: 0,
                timestamp_micros: 0,
                kind: RendererDocumentLifecycleEventKind::Started {
                    reason: RendererLifecycleStartReason::InitialDocument,
                },
            });
        recorder.push_observation(None, start.clone());
        let action = RendererOwnerAction::JavaScriptDialog(RendererPendingJavaScriptDialog::new(
            RendererJavaScriptDialogId::new(1),
            source_document,
            RendererJavaScriptDialogSource::RootFrame,
            "https://example.test/".into(),
            "confirm".into(),
            "pending owner action".into(),
            String::new(),
            None,
        ));
        assert!(output.publish(action.clone()));
        let handle = SubresourceNetworkRequestHandle::new(1);
        let mut facts = Vec::new();
        if success {
            facts.push(ScriptNetworkOutputItem::SubresourceResponseStarted(
                Box::new(SubresourceResponseStarted::new(
                    handle,
                    Vec::new(),
                    url::Url::parse("https://example.test/script.js").unwrap(),
                    200,
                    Vec::new(),
                    Vec::new(),
                )),
            ));
        }
        facts.push(ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
            if success {
                SubresourceBodyFinished::ready(
                    handle,
                    SubresourceResponseBody::from_bytes(b"window.loaded = true".to_vec()),
                )
            } else {
                SubresourceBodyFinished::failed(handle, "net::ERR_FAILED".into())
            },
        )));
        let mut expected = vec![RendererOutputItem::Observation(start)];
        for item in facts {
            assert!(output.publish_network(source_document, item.clone()));
            expected.push(RendererOutputItem::Observation(
                RendererProtocolObservation::Network {
                    source_document,
                    item,
                },
            ));
        }
        assert!(
            journal.settle().is_none(),
            "background facts must not overtake an earlier command recorder prefix"
        );

        // Source completion can unblock an already selected parser turn. Its
        // DCL must follow these facts even if the output wake is still queued.
        journal.append_records(recorder.drain_records());
        output.drain_network_facts();
        let dcl = RendererProtocolObservation::DocumentLifecycle(RendererDocumentLifecycleEvent {
            frame: source_document.frame,
            document: source_document.document,
            epoch: source_document.epoch,
            sequence: 1,
            timestamp_micros: 1,
            kind: RendererDocumentLifecycleEventKind::Milestone(
                RendererDocumentLifecycleMilestone::DomContentLoaded,
            ),
        });
        recorder.push_observation(None, dcl.clone());
        journal.append_records(recorder.drain_records());
        expected.push(RendererOutputItem::Observation(dcl));
        let publication = journal.settle().expect("completed script and DCL output");
        assert_eq!(
            publication
                .records()
                .iter()
                .map(|record| record.item().clone())
                .collect::<Vec<_>>(),
            expected,
            "dependent lifecycle must not overtake native Network facts; success={success}"
        );
        output.drain();
        let deferred = journal.settle().expect("selected networking owner action");
        assert_eq!(deferred.records().len(), 1);
        assert_eq!(
            deferred.records()[0].item(),
            &RendererOutputItem::OwnerAction(action),
            "source handoff must leave owner actions for their networking task"
        );
        output.drain();
        assert!(journal.settle().is_none(), "the wake must not repeat facts");
    }
}
