use super::item::RendererOutputResolutionError;
use super::*;
use crate::runtime::{
    PageId, RendererDocumentLifecycleEvent, RendererDocumentLifecycleEventKind,
    RendererDocumentToken, RendererFrameToken, RendererLifecycleEpoch,
    RendererLifecycleStartReason, RendererRuntimeInspectorMessage,
    RendererRuntimeInspectorMessageBatch,
};
use moli_page_types::{DevToolsSessionKey, RendererDevToolsAgentToken};
use serde_json::json;

fn lifecycle_event(sequence: u64) -> RendererDocumentLifecycleEvent {
    let page_id = PageId::new_for_testing(7);
    RendererDocumentLifecycleEvent {
        frame: RendererFrameToken { page_id },
        document: RendererDocumentToken::new_for_testing(page_id, 3),
        epoch: RendererLifecycleEpoch(2),
        sequence,
        timestamp_micros: sequence,
        kind: RendererDocumentLifecycleEventKind::Started {
            reason: RendererLifecycleStartReason::InitialDocument,
        },
    }
}

fn lifecycle_record(sequence: u64) -> PendingRendererOutputRecord {
    PendingRendererOutputRecord::observation(
        None,
        RendererProtocolObservation::DocumentLifecycle(lifecycle_event(sequence)),
    )
}

#[test]
fn default_context_record_requires_an_origin_bound_at_context_creation() {
    let unresolved_message = RendererRuntimeInspectorMessage::from_v8_inspector_message(json!({
        "method": "Runtime.executionContextCreated",
        "params": {
            "context": {
                "id": 41,
                "uniqueId": "realm-41",
                "origin": "",
                "name": "",
                "auxData": {
                    "isDefault": true,
                    "type": "default"
                }
            }
        }
    }));
    let unresolved_record = PendingRendererOutputRecord::observation(
        None,
        RendererProtocolObservation::RuntimeInspector(RendererRuntimeInspectorMessageBatch::new(
            RendererDevToolsAgentToken::allocate(),
            DevToolsSessionKey::Primary,
            vec![unresolved_message],
        )),
    );

    let error = unresolved_record
        .resolve()
        .expect_err("an unresolved origin must not enter a publication");
    assert_eq!(error, RendererOutputResolutionError::RuntimeInspector);

    let resolved_message = RendererRuntimeInspectorMessage::from_v8_inspector_message(json!({
        "method": "Runtime.executionContextCreated",
        "params": {
            "context": {
                "id": 41,
                "uniqueId": "realm-41",
                "origin": "https://example.test",
                "name": "",
                "auxData": {
                    "isDefault": true,
                    "type": "default"
                }
            }
        }
    }));
    let resolved_record = PendingRendererOutputRecord::observation(
        None,
        RendererProtocolObservation::RuntimeInspector(RendererRuntimeInspectorMessageBatch::new(
            RendererDevToolsAgentToken::allocate(),
            DevToolsSessionKey::Primary,
            vec![resolved_message],
        )),
    );
    assert!(
        resolved_record.resolve().is_ok(),
        "a creation-time origin must cross into the resolved publication type"
    );
}

#[test]
fn journal_preserves_append_order_and_only_sequences_non_empty_publications() {
    let page_id = PageId::new_for_testing(7);
    let journal = RendererTurnOutputJournal::new(
        RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
    );

    assert!(journal.settle().is_none());
    journal.append(lifecycle_record(11));
    journal.append(lifecycle_record(12));
    let first = journal.settle().expect("non-empty turn should publish");
    assert_eq!(first.cursor().sequence(), 1);
    let sequences = first
        .records()
        .iter()
        .map(|record| match record.item() {
            RendererOutputItem::Observation(RendererProtocolObservation::DocumentLifecycle(
                event,
            )) => event.sequence,
            item => panic!("unexpected test output: {item:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(sequences, vec![11, 12]);

    assert!(journal.settle().is_none());
    journal.append(lifecycle_record(13));
    assert_eq!(
        journal
            .settle()
            .expect("second non-empty turn should publish")
            .cursor()
            .sequence(),
        2
    );
}

#[test]
fn reserved_auxiliary_transport_publishes_modal_prefix_once_before_adoption() {
    for reserve_first in [false, true] {
        let page_id = PageId::new_for_testing(7);
        let journal = RendererTurnOutputJournal::new(
            RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
        );
        let (transport, mut receiver) = renderer_output_transport_channel();
        journal.append(lifecycle_record(11));
        if reserve_first {
            journal.reserve_transport_for_initial_context(transport.clone());
        }
        assert!(
            receiver.try_recv().is_err(),
            "ordinary creator facts wait for context adoption"
        );
        assert!(journal.publish_pending_before_modal_wait().is_none());
        assert!(journal.last_published_cursor().is_none());
        let dialog = crate::runtime::RendererPendingJavaScriptDialog::new(
            crate::runtime::RendererJavaScriptDialogId::new(1),
            crate::runtime::RendererDocumentLifecycleIdentity {
                frame: RendererFrameToken { page_id },
                document: RendererDocumentToken::new_for_testing(page_id, 3),
                epoch: RendererLifecycleEpoch(2),
            },
            crate::runtime::RendererJavaScriptDialogSource::RootFrame,
            "about:blank".into(),
            "confirm".into(),
            "modal prefix".into(),
            String::new(),
            None,
        );
        journal.append(PendingRendererOutputRecord::owner_action(
            None,
            RendererOwnerAction::JavaScriptDialog(dialog),
        ));
        let first = journal.publish_pending().unwrap();
        if !reserve_first {
            journal.reserve_transport_for_initial_context(transport.clone());
        }
        assert!(matches!(
            receiver.try_recv().unwrap(),
            RendererOutputTransportMessage::StreamControl(
                RendererOutputStreamControl::Opened { .. }
            )
        ));
        let RendererOutputTransportMessage::Publication(prefix) = receiver.try_recv().unwrap()
        else {
            panic!("modal prefix");
        };
        assert_eq!(prefix.cursor(), first);
        assert_eq!(prefix.records().len(), 2);
        assert!(matches!(
            prefix.records()[1].item(),
            RendererOutputItem::OwnerAction(RendererOwnerAction::JavaScriptDialog(_))
        ));
        journal.append(lifecycle_record(12));
        let tail = journal
            .take_unpublished_records_for_initial_context_adoption()
            .unwrap();
        journal.bind_transport(transport);
        journal.append(lifecycle_record(99));
        journal.append_records(tail);
        let second = journal.publish_pending().unwrap();
        assert_eq!(second.sequence(), first.sequence() + 1);
        let RendererOutputTransportMessage::Publication(after_adoption) =
            receiver.try_recv().unwrap()
        else {
            panic!("adoption tail");
        };
        assert_eq!(after_adoption.cursor(), second);
        let sequences = after_adoption
            .records()
            .iter()
            .map(|record| match record.item() {
                RendererOutputItem::Observation(
                    RendererProtocolObservation::DocumentLifecycle(event),
                ) => event.sequence,
                item => panic!("unexpected tail: {item:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(sequences, [99, 12]);
        assert!(
            receiver.try_recv().is_err(),
            "adoption cannot replay the modal prefix or Opened"
        );
    }
}

#[test]
fn pending_resolution_releases_journal_before_later_producer_append() {
    let journal = RendererTurnOutputJournal::new(
        RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(8)),
    );
    journal.append(lifecycle_record(1));
    let pending = journal
        .take_pending_for_resolution()
        .expect("first record should reserve a publication sequence");

    journal.append(lifecycle_record(2));
    assert_eq!(pending.finish().cursor().sequence(), 1);
    assert_eq!(
        journal
            .settle()
            .expect("reentrant producer output must remain in the journal")
            .cursor()
            .sequence(),
        2
    );
}

#[test]
fn retirement_publishes_the_final_batch_before_its_frozen_close_boundary() {
    let page_id = PageId::new_for_testing(9);
    let (transport, mut receiver) = super::renderer_output_transport_channel();
    let journal = RendererTurnOutputJournal::new_with_transport(
        RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
        transport,
    );
    let stream = journal.stream();
    journal.append(lifecycle_record(1));
    journal.retire(RendererOutputStreamCloseReason::ResidenceRetired);

    assert_eq!(
        receiver.try_recv().expect("stream open"),
        RendererOutputTransportMessage::StreamControl(RendererOutputStreamControl::Opened {
            stream
        })
    );
    let RendererOutputTransportMessage::Publication(publication) =
        receiver.try_recv().expect("final publication")
    else {
        panic!("retirement must publish its final concrete batch before closing");
    };
    assert_eq!(publication.cursor().sequence(), 1);
    assert_eq!(
        receiver.try_recv().expect("stream close"),
        RendererOutputTransportMessage::StreamControl(RendererOutputStreamControl::Closed {
            stream,
            last_published_sequence: std::num::NonZeroU64::new(publication.cursor().sequence()),
            reason: RendererOutputStreamCloseReason::ResidenceRetired,
        })
    );
    assert!(receiver.try_recv().is_err());
}

#[test]
fn pending_network_captures_are_resolved_only_when_protocol_consumes_the_record() {
    use crate::network::NetworkEventSubscription;
    use crate::runtime::RendererDocumentLifecycleJournalHandle;
    use moli_page_types::{
        ScriptNetworkOutputItem, SubresourceNetworkRecord, SubresourceResourceType,
    };

    let observers = NetworkEventSubscription::default();
    observers.set_inspector_capture_limits(8192, 8192);
    let source =
        RendererDocumentLifecycleJournalHandle::new_initial(PageId::new_for_testing(1)).identity();
    let record = |id| {
        let url: url::Url = format!("https://test.test/{id}").parse().unwrap();
        let response = SubresourceNetworkRecord::success(
            None,
            "about:blank".parse().unwrap(),
            url.clone(),
            "GET".to_owned(),
            Default::default(),
            None,
            SubresourceResourceType::Script,
            None,
            vec![],
            url,
            200,
            vec![],
            "x".repeat(8192),
            vec![],
        );
        let mut history = ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(response));
        let record = PendingRendererOutputRecord::network(None, source, &mut history, &observers)
            .resolve()
            .unwrap();
        assert!(
            !history
                .observation_response_body_mut()
                .unwrap()
                .is_captured()
        );
        assert!(record.transport_charge_bytes() < 8192);
        record
    };
    let first = record(1);
    let second = record(2);
    for (record, available) in [(first, false), (second, true)] {
        let (
            _,
            RendererOutputItem::Observation(RendererProtocolObservation::Network {
                mut item, ..
            }),
        ) = record.into_parts()
        else {
            panic!("expected network observation")
        };
        let body = item.observation_response_body_mut().unwrap();
        assert_eq!(body.len(), 8192);
        assert_eq!(body.is_captured(), available);
    }
}

#[test]
fn page_only_source_is_published_at_journal_admission_and_respects_revocation() {
    use crate::network::NetworkEventSubscription;
    use crate::runtime::RendererDocumentLifecycleJournalHandle;
    use moli_page_types::{
        ScriptNetworkOutputItem, SubresourceBodyFinished, SubresourceNetworkRequestHandle,
        SubresourceResponseBody,
    };

    let observers = NetworkEventSubscription::default();
    observers.set_page_resource_budget(3);
    let page = PageId::new_for_testing(7);
    let source = RendererDocumentLifecycleJournalHandle::new_initial(page).identity();
    let journal = RendererTurnOutputJournal::new(
        RendererOutputStreamIdentity::new_page_for_protocol_test(page),
    );
    let stage = |id| {
        let mut history = ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
            SubresourceBodyFinished::ready(
                SubresourceNetworkRequestHandle::new(id),
                SubresourceResponseBody::from_bytes(b"abc".to_vec()),
            ),
        ));
        let record = PendingRendererOutputRecord::network(None, source, &mut history, &observers);
        let marker = history.observation_response_body_mut().unwrap().clone();
        assert!(marker.materialize_page_resource().is_err());
        (record, marker)
    };
    let (aborted, cancelled) = stage(1);
    drop(aborted);
    assert!(cancelled.materialize_page_resource().is_err());
    let (evicted, first) = stage(2);
    let (accepted, second) = stage(3);
    journal.append_records([evicted, accepted]);
    assert!(first.materialize_page_resource().is_err());
    assert_eq!(second.materialize_page_resource().unwrap(), b"abc");
    assert!(second.materialize_bytes().is_err());
    drop(journal.settle());
    assert_eq!(second.materialize_page_resource().unwrap(), b"abc");

    let (queued, disabled) = stage(4);
    observers.set_page_resource_budget(0);
    journal.append(queued);
    assert!(disabled.materialize_page_resource().is_err());
}

#[test]
fn only_protocol_page_reports_release_uploads_after_staging() {
    use crate::network::NetworkEventSubscription;
    use crate::runtime::RendererDocumentLifecycleJournalHandle;
    use moli_page_types::{
        ScriptNetworkOutputItem, SubresourceNetworkRecord, SubresourceResourceType,
    };

    let source =
        RendererDocumentLifecycleJournalHandle::new_initial(PageId::new_for_testing(1)).identity();
    for enabled in [None, Some(false), Some(true)] {
        let observers = NetworkEventSubscription::default();
        if let Some(network) = enabled {
            observers.set_inspector_capture_limits(0, 0);
            observers.set_enabled(network);
        }
        let bytes = bytes::Bytes::from(vec![0, 255, 128]);
        let failed = SubresourceNetworkRecord::failure(
            None,
            "about:blank".parse().unwrap(),
            "https://test.test/upload".parse().unwrap(),
            "POST".into(),
            Default::default(),
            Some(moli_fetch::RequestBody::buffered(bytes.clone(), true)),
            SubresourceResourceType::Fetch,
            "offline".into(),
        );
        let mut history = ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(failed));
        let record = PendingRendererOutputRecord::network(None, source, &mut history, &observers)
            .resolve()
            .unwrap();
        let ScriptNetworkOutputItem::SubresourceNetworkRecord(report) = history else {
            unreachable!()
        };
        assert_eq!(report.request_body().is_some(), enabled.is_none());
        assert_eq!(report.method(), "POST");
        let RendererOutputItem::Observation(RendererProtocolObservation::Network {
            item: ScriptNetworkOutputItem::SubresourceNetworkRecord(event),
            ..
        }) = record.item()
        else {
            panic!("expected network record")
        };
        assert_eq!(event.request_body_bytes(), Some(&bytes));
        assert!(event.request_body().unwrap().has_blob_upload());
        drop(record);
        assert_eq!(bytes.is_unique(), enabled.is_some());
    }
}
