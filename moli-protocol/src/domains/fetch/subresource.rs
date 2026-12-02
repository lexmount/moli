use moli_protocol_cdp_defs::LocalCdpEvent;
use std::collections::HashMap;

use serde_json::{Value, json};
use url::Url;

use super::helpers::pending_subresource_response_stage_request_paused_event;
use crate::automation::{
    AutomationEvent, DevToolsFrameId, DevToolsNetworkInterceptId, DevToolsNetworkResourceType,
    DevToolsRequestId, DevToolsTargetId, NetworkRequestEvent,
};
use crate::conn::{
    BackgroundProtocolEvent, CdpConnection, CommandOwnerScope, DEFAULT_LOADER_ID,
    FetchRequestStage, PendingSubresourceFetchOwnerKind, PendingSubresourceFetchRequest,
    PendingSubresourceFetchRequestStage, PendingSubresourceFetchRequestStageChain,
    PendingSubresourceFetchResponseRequest, monotonic_timestamp_seconds,
};
use crate::domains::{command_output::CommandOutputPlan, network};
use moli_core::page::SubresourceRequestInitiatorType;
use moli_core::runtime::DetachedParserScriptFetchContinuation;

use super::subresource_continuation::{
    PreparedSubresourceAutoContinue, SubresourceResponseInterception,
};

fn subresource_request_paused_payload(
    request_id: &str,
    pending: &PendingSubresourceFetchRequest,
    url: &Url,
    method: &str,
    request_headers: &[(String, String)],
    request_body: Option<&str>,
    request_cookie_report: Option<&moli_cookie_jar::StoredCookieQueryReport>,
) -> Value {
    let mut payload = json!({
        "requestId": request_id,
        "frameId": pending.frame_id,
        "request": {
            "url": url.as_str(),
            "method": method,
            "headers": network::request_headers_as_json_object(
                request_headers,
                request_cookie_report,
            ),
            "hasPostData": request_body.is_some(),
        },
        "resourceType": pending.resource_type.as_cdp_fetch_interception_type(),
        "networkId": pending.network_request_id,
    });
    if let Some(request_body) = request_body {
        payload["request"]["postData"] = json!(request_body);
    }
    payload
}

struct PendingSubresourceFetchPauseSource {
    info: moli_core::page::PendingSubresourceFetchInfo,
    detached_parser_script_fetch_continuation: Option<DetachedParserScriptFetchContinuation>,
    /// A child frame navigation keeps Chromium's document identity: its
    /// Network request id is the loader id of the Document it creates.
    child_document: Option<moli_core::page::ChildDocumentFetchRequest>,
    native_network: bool,
    observe_network: bool,
    request_initiator_type: SubresourceRequestInitiatorType,
    redirect: Option<moli_page_types::NavigationRedirect>,
}

pub(crate) fn subresource_fetch_pause_prepared_outputs_for_renderer_record(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    source_document: moli_core::RendererDocumentLifecycleIdentity,
    info: moli_core::page::PendingSubresourceFetchInfo,
    network_pause: Option<moli_core::network::ResourceInterceptionPause>,
    child_document: Option<moli_core::page::ChildDocumentFetchRequest>,
    redirect: Option<moli_core::page::NavigationRedirect>,
    page_source: Option<(
        crate::conn::TargetPageResidenceIdentity,
        crate::conn::RendererPageResidenceIdentity,
    )>,
) -> network::NetworkPreparedOutputs {
    let Some(source) = conn.target_root_document_output_identity_for_owner(owner, source_document)
    else {
        return network::NetworkPreparedOutputs::default();
    };
    let Some((page_owner, renderer_page)) = page_source else {
        return network::NetworkPreparedOutputs::default();
    };
    if source.attachment().page_owner() != &page_owner {
        return network::NetworkPreparedOutputs::default();
    }
    let Ok(mut command_target) = conn.capture_document_output_command_target(
        owner,
        &page_owner,
        renderer_page,
        source_document,
    ) else {
        return network::NetworkPreparedOutputs::default();
    };
    let native_network = network_pause.is_some();
    let observe_network = !network_pause
        .as_ref()
        .is_some_and(|pause| pause.observes_worker_network());
    let request_initiator_type = network_pause
        .as_ref()
        .map_or(SubresourceRequestInitiatorType::Script, |pause| {
            pause.request_initiator_type()
        });
    let network_redirect = network_pause
        .as_ref()
        .and_then(|pause| pause.request_redirect().cloned())
        .map(Into::into);
    let redirect = redirect.or(network_redirect);
    if let Some(pause) = network_pause {
        command_target = command_target.with_network_pause(pause);
    }
    prepare_subresource_fetch_pause_sources(
        conn,
        owner,
        None,
        None,
        Some(crate::conn::PendingSubresourceFetchResidence::Document {
            page_owner,
            command_target,
        }),
        vec![PendingSubresourceFetchPauseSource {
            info,
            detached_parser_script_fetch_continuation: None,
            child_document,
            native_network,
            observe_network,
            request_initiator_type,
            redirect,
        }],
    )
}

pub(crate) fn detached_parser_script_fetch_pause_prepared_outputs_for_renderer_record(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    source_document: moli_core::RendererDocumentLifecycleIdentity,
    info: moli_core::page::PendingSubresourceFetchInfo,
    continuation: DetachedParserScriptFetchContinuation,
) -> network::NetworkPreparedOutputs {
    if !conn
        .runtime_session_owner_slot_for_owner(owner)
        .is_some_and(|slot| slot.accepts_parser_script_fetch_source(source_document))
    {
        return network::NetworkPreparedOutputs::default();
    }
    prepare_subresource_fetch_pause_sources(
        conn,
        owner,
        None,
        None,
        None,
        vec![PendingSubresourceFetchPauseSource {
            info,
            detached_parser_script_fetch_continuation: Some(continuation),
            child_document: None,
            native_network: false,
            observe_network: true,
            request_initiator_type: SubresourceRequestInitiatorType::Parser,
            redirect: None,
        }],
    )
}

fn prepare_subresource_fetch_pause_sources(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    frame_id: Option<&str>,
    document_url: Option<&Url>,
    residence: Option<crate::conn::PendingSubresourceFetchResidence>,
    sources: Vec<PendingSubresourceFetchPauseSource>,
) -> network::NetworkPreparedOutputs {
    let mut outputs = Vec::new();
    let mut automatic = Vec::new();
    let session_id = owner.session_id();
    let residence = residence.or_else(|| {
        conn.target_page_residence_identity_for_owner(owner)
            .map(crate::conn::PendingSubresourceFetchResidence::Page)
    });
    let Some((fetch_snapshot, frame_id)) = (|| {
        let target_frame_id = if conn.owner_has_worker_resource_target(owner) {
            String::new()
        } else {
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
                .map(|(target_id, _, _, _)| target_id)?
        };
        let frame_id = frame_id.unwrap_or(&target_frame_id);
        Some((
            conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?,
            frame_id.to_owned(),
        ))
    })() else {
        return network::NetworkPreparedOutputs::from_subresource_fetch_pauses_and_continuations(
            outputs, automatic,
        );
    };
    let loader_id = conn
        .current_document_loader_id_for_owner(owner)
        .unwrap_or_else(|| DEFAULT_LOADER_ID.to_owned());
    for source in sources {
        let PendingSubresourceFetchPauseSource {
            info,
            detached_parser_script_fetch_continuation,
            child_document,
            native_network,
            observe_network,
            request_initiator_type,
            redirect,
        } = source;
        let redirect = redirect.or_else(|| {
            child_document
                .as_ref()
                .and_then(|document| document.redirect.clone())
        });
        let per_hop_fetch = child_document.is_some()
            || info.resource_type == moli_core::page::SubresourceResourceType::Fetch;
        let Some((request_id, network_request_id)) =
            conn.allocate_pending_subresource_fetch_request_ids_for_owner(owner)
        else {
            return network::NetworkPreparedOutputs::from_subresource_fetch_pauses_and_continuations(outputs, automatic);
        };
        let network_request_id = if native_network {
            info.network_request_handle
                .map(|handle| conn.native_network_request_id(handle))
                .unwrap_or(network_request_id)
        } else {
            network_request_id
        };
        let (network_request_id, request_loader_id) = match &child_document {
            Some(document) => (document.loader_id.clone(), document.loader_id.clone()),
            None => {
                let network_request_id = if per_hop_fetch {
                    info.network_request_handle
                        .and_then(|handle| {
                            conn.runtime_session_owner_slot_mut_for_owner(owner)?
                                .record_subresource_request_id_for_handle_if_absent(
                                    handle,
                                    network_request_id.clone(),
                                );
                            conn.network_request_id_for_subresource_handle_for_owner(owner, handle)
                        })
                        .unwrap_or(network_request_id)
                } else {
                    network_request_id
                };
                (network_request_id, loader_id.clone())
            }
        };
        let document_url = document_url
            .cloned()
            .unwrap_or_else(|| info.document_url.clone());
        let frame_id = info.frame_id.as_deref().unwrap_or(&frame_id).to_owned();
        let resource_type = info.resource_type.into();
        let request_stage_pause_sessions = fetch_snapshot.matching_request_stage_pause_sessions(
            session_id,
            resource_type,
            &info.url,
        );
        // Each Fetch handler owns an interception id for every HTTP hop,
        // including hops that do not match that handler's URL patterns.
        let mut child_fetch_ids = HashMap::new();
        if per_hop_fetch {
            let Some(ids) = super::navigation_interception::navigation_hop_ids(
                conn,
                owner,
                &fetch_snapshot,
                &network_request_id,
                &request_id,
                redirect.is_some(),
            ) else {
                return network::NetworkPreparedOutputs::from_subresource_fetch_pauses_and_continuations(outputs, automatic);
            };
            child_fetch_ids = ids;
        }
        if request_stage_pause_sessions.is_empty() {
            if per_hop_fetch || native_network {
                let network_output =
                    network::TargetSubresourceFetchPauseNetworkOutput::from_pending_fetch_info(
                        network_request_id.clone(),
                        frame_id.clone(),
                        request_loader_id.clone(),
                        monotonic_timestamp_seconds(),
                        document_url.clone(),
                        &info,
                    )
                    .with_fetch_request_id(request_id.clone())
                    .with_network_observation(observe_network)
                    .with_request_initiator_type(request_initiator_type)
                    .with_child_document(child_document.clone())
                    .with_redirect(redirect.clone());
                outputs.push(network::TargetSubresourceFetchPauseOutput::network_only(
                    network_output,
                ));
            }
            if let Some(continuation) = detached_parser_script_fetch_continuation {
                // This handle owns the exact parser request. Hand it back
                // to the owner without dispatching during fact preparation.
                let workflow =
                    crate::conn::PreparedCommandWorkflow::new(move |context| async move {
                        continuation.continue_request(Default::default());
                        context.complete(CommandOutputPlan::default())
                    });
                crate::conn::PendingProtocolSchedulerWork::publish_workflow(conn, workflow, None);
                continue;
            }
            let Some(residence) = residence.clone() else {
                continue;
            };
            let pending = PendingSubresourceFetchRequest {
                residence,
                owner_session_id: None,
                action_session_id: None,
                owner_kind: PendingSubresourceFetchOwnerKind::NetworkOrBidi,
                internal_id: info.internal_id,
                network_request_id: network_request_id.clone(),
                network_request_handle: info.network_request_handle,
                frame_id: frame_id.clone(),
                document_url: document_url.clone(),
                resource_type: info.resource_type,
                websocket_socket_id: info.websocket_socket_id,
                request_stage_chain: None,
            };
            if fetch_snapshot.matching_request_stage(resource_type, &info.url)
                == Some(FetchRequestStage::Response)
            {
                let handle_auth_requests = fetch_snapshot.matches_auth_required(&info.url);
                let owner_kind = fetch_snapshot
                    .response_stage_owner_kind(resource_type, &info.url)
                    .unwrap_or(PendingSubresourceFetchOwnerKind::NetworkOrBidi);
                let response_stage_blocked_intercepts = fetch_snapshot.matching_network_intercepts(
                    FetchRequestStage::Response,
                    resource_type,
                    &info.url,
                );
                let fetch_owner_session_id = fetch_snapshot
                    .event_session_id(session_id)
                    .map(str::to_owned);
                let response_stage_owner_session_id =
                    if owner_kind == PendingSubresourceFetchOwnerKind::Fetch {
                        fetch_owner_session_id.as_deref()
                    } else {
                        session_id
                    };
                let mut pending = PendingSubresourceFetchRequest {
                    owner_kind,
                    ..pending
                };
                pending.action_session_id = fetch_owner_session_id.clone();
                let action_owner = response_stage_owner_session_id
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| owner.clone());
                automatic.extend(PreparedSubresourceAutoContinue::prepare(
                    conn,
                    &action_owner,
                    Some(request_id),
                    pending,
                    handle_auth_requests,
                    SubresourceResponseInterception::Matched(response_stage_blocked_intercepts),
                ));
                continue;
            }
            if fetch_snapshot.has_response_stage_candidate(resource_type) {
                let handle_auth_requests = fetch_snapshot.matches_auth_required(&info.url);
                let owner_kind = fetch_snapshot
                    .response_stage_candidate_owner_kind(resource_type)
                    .unwrap_or(PendingSubresourceFetchOwnerKind::NetworkOrBidi);
                let fetch_owner_session_id = fetch_snapshot
                    .event_session_id(session_id)
                    .map(str::to_owned);
                let response_stage_owner_session_id =
                    if owner_kind == PendingSubresourceFetchOwnerKind::Fetch {
                        fetch_owner_session_id.as_deref()
                    } else {
                        session_id
                    };
                let mut pending = PendingSubresourceFetchRequest {
                    owner_kind,
                    ..pending
                };
                pending.action_session_id = fetch_owner_session_id.clone();
                let action_owner = response_stage_owner_session_id
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| owner.clone());
                automatic.extend(PreparedSubresourceAutoContinue::prepare(
                    conn,
                    &action_owner,
                    Some(request_id),
                    pending,
                    handle_auth_requests,
                    SubresourceResponseInterception::Candidate,
                ));
                continue;
            }
            let handle_auth_requests = fetch_snapshot.matches_auth_required(&info.url);
            let owner_kind = fetch_snapshot
                .auth_required_owner_kind(&info.url)
                .unwrap_or(PendingSubresourceFetchOwnerKind::NetworkOrBidi);
            let pending = PendingSubresourceFetchRequest {
                owner_kind,
                websocket_socket_id: None,
                ..pending
            };
            automatic.extend(PreparedSubresourceAutoContinue::prepare(
                conn,
                owner,
                handle_auth_requests.then_some(request_id),
                pending,
                handle_auth_requests,
                SubresourceResponseInterception::None,
            ));
            continue;
        }
        let first_pause_session = request_stage_pause_sessions
            .first()
            .expect("request-stage pause session should be present")
            .clone();
        let (request_id, redirected_request_id) = if let Some(ids) = child_fetch_ids
            .get(&first_pause_session.session_id)
            .filter(|_| first_pause_session.owner_kind == PendingSubresourceFetchOwnerKind::Fetch)
        {
            ids.clone()
        } else if child_fetch_ids.is_empty() {
            (request_id, None)
        } else {
            // A BiDi interceptor must not reuse a Fetch handler's hidden id.
            let Some((id, _)) =
                conn.allocate_pending_subresource_fetch_request_ids_for_owner(owner)
            else {
                return network::NetworkPreparedOutputs::from_subresource_fetch_pauses_and_continuations(outputs, automatic);
            };
            (id, None)
        };
        let residence = match detached_parser_script_fetch_continuation {
            Some(continuation) => {
                crate::conn::PendingSubresourceFetchResidence::DetachedParserScript(continuation)
            }
            None => {
                let Some(residence) = residence.clone() else {
                    continue;
                };
                residence
            }
        };
        let pending = PendingSubresourceFetchRequest {
            residence,
            owner_session_id: None,
            action_session_id: None,
            owner_kind: first_pause_session.owner_kind,
            internal_id: info.internal_id,
            network_request_id,
            network_request_handle: info.network_request_handle,
            frame_id: frame_id.clone(),
            document_url,
            resource_type: info.resource_type,
            websocket_socket_id: info.websocket_socket_id,
            request_stage_chain: None,
        };
        let blocked_intercepts = fetch_snapshot.matching_network_intercepts(
            FetchRequestStage::Request,
            resource_type,
            &info.url,
        );
        let mut remaining_sessions = Vec::new();
        for session in request_stage_pause_sessions.into_iter().skip(1) {
            let (next_request_id, redirected_request_id) = if let Some(ids) = child_fetch_ids
                .get(&session.session_id)
                .filter(|_| session.owner_kind == PendingSubresourceFetchOwnerKind::Fetch)
            {
                ids.clone()
            } else {
                let Some((id, _)) =
                    conn.allocate_pending_subresource_fetch_request_ids_for_owner(owner)
                else {
                    return network::NetworkPreparedOutputs::from_subresource_fetch_pauses_and_continuations(outputs, automatic);
                };
                (id, None)
            };
            remaining_sessions.push(PendingSubresourceFetchRequestStage {
                session_id: session.session_id,
                owner_kind: session.owner_kind,
                request_id: next_request_id,
                redirected_request_id,
                blocked_intercepts: blocked_intercepts.clone(),
            });
        }
        let mut pending = pending;
        if !remaining_sessions.is_empty() {
            pending.request_stage_chain =
                Some(Box::new(PendingSubresourceFetchRequestStageChain {
                    header_override: None,
                    url: info.url.clone(),
                    method: info.method.clone(),
                    headers: info.request_headers.clone(),
                    body: info.request_body.clone(),
                    body_override: None,
                    request_cookie_report: info.request_cookie_report.clone(),
                    remaining_sessions,
                }));
        }
        let network_output =
            network::TargetSubresourceFetchPauseNetworkOutput::from_pending_fetch_info(
                pending.network_request_id.clone(),
                pending.frame_id.clone(),
                request_loader_id,
                monotonic_timestamp_seconds(),
                pending.document_url.clone(),
                &info,
            )
            .with_blocked_intercepts(blocked_intercepts)
            .with_network_observation(observe_network)
            .with_request_initiator_type(request_initiator_type)
            .with_fetch_request_id(request_id.clone())
            .with_child_document(child_document)
            .with_redirect(redirect);
        let mut payload = subresource_request_paused_payload(
            &request_id,
            &pending,
            &info.url,
            &info.method,
            &info.request_headers.to_byte_strings(),
            info.request_body.as_deref(),
            info.request_cookie_report.as_ref(),
        );
        if let Some(previous) = redirected_request_id {
            payload["redirectedRequestId"] = json!(previous);
        }
        outputs.push(network::TargetSubresourceFetchPauseOutput::new(
            network_output,
            first_pause_session.session_id,
            request_id,
            pending,
            payload,
        ));
    }
    network::NetworkPreparedOutputs::from_subresource_fetch_pauses_and_continuations(
        outputs, automatic,
    )
}

pub(crate) fn emit_subresource_fetch_pause_outputs(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    network_session_ids: &[Option<String>],
    outputs: Vec<network::TargetSubresourceFetchPauseOutput>,
) {
    for output in outputs {
        let network_session_ids = if output.network_output().observes_network() {
            network_session_ids
        } else {
            &[]
        };
        let network_request_id = output.network_output().network_request_id().to_owned();
        // Detached parser-script completions use the same native handle as
        // their pause, just like renderer-owned subresource completions.
        if let Some(handle) = output.network_output().request_handle()
            && let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(owner)
        {
            slot.record_subresource_request_id_for_handle_if_absent(
                handle,
                network_request_id.clone(),
            );
        }
        if output.network_output().child_document().is_some()
            && output.network_output().redirect().is_none()
        {
            // This output represents the first HTTP hop, before any handler
            // in its interception chain. ID allocation already reserves the
            // announcement entry, so its presence cannot deduplicate starts.
            let network = output.network_output();
            crate::domains::page::emit_navigation_started_for_session_owner(
                conn,
                out,
                owner,
                network.frame_id(),
                network.loader_id(),
                network.request_url().as_str(),
                crate::domains::page::NavigationStartInitiator::RendererChildFrame,
            );
        }
        if (output.network_output().child_document().is_some()
            || output.network_output().resource_type()
                == moli_core::page::SubresourceResourceType::Fetch)
            && let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(owner)
        {
            slot.record_fetch_pause_announced_request_id(network_request_id.clone());
        }
        if !network_session_ids.is_empty() {
            // A request is already observable at the Fetch pause. Its body
            // must be readable before the intercepted transport is resumed.
            network::record_subresource_request_body(
                conn,
                owner,
                &network_request_id,
                output.network_output().request_body_bytes(),
                network_session_ids,
            );
        }
        let network_events = network_session_ids
            .iter()
            .flat_map(|session_id| {
                network::fetch_subresource_initial_request_network_events(
                    session_id.as_deref(),
                    output.network_output(),
                )
            })
            .collect::<Vec<_>>();
        if !network_events.is_empty()
            && output.network_output().redirect().is_some()
            && let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(owner)
        {
            slot.record_subresource_announced_redirects(&network_request_id, 1);
        }
        let Some(fetch) = output.into_fetch_event_parts() else {
            // Response-only and URL-nonmatching native interceptions still
            // publish this initial Network event. Their terminal record must
            // not synthesize another start for the same physical request.
            if !network_events.is_empty()
                && let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(owner)
            {
                slot.record_fetch_pause_announced_request_id(network_request_id);
            }
            out.extend(network_events);
            continue;
        };
        let event_session_id = fetch.session_id;
        let request_id = fetch.request_id;
        let mut pending = fetch.pending;
        let payload = fetch.payload;
        let pending_owner_session_id = event_session_id
            .as_deref()
            .filter(|session_id| conn.session_route(Some(session_id)).is_some())
            .or(owner.session_id());
        let pending_owner = pending_owner_session_id
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| owner.clone());
        pending.action_session_id = event_session_id.clone();
        let blocked_intercepts = blocked_intercepts_from_fetch_payload(&payload);
        let fetch_event = subresource_request_paused_event(
            event_session_id.as_deref(),
            &request_id,
            &pending,
            payload,
            blocked_intercepts,
        );
        if !conn.register_pending_subresource_fetch_request_for_owner(
            &pending_owner,
            request_id,
            pending,
        ) {
            return;
        }
        if let Some(runtime_slot) = conn.runtime_session_owner_slot_mut_for_owner(&pending_owner) {
            // Chromium publishes Network.requestWillBeSent before the Fetch pause.
            // The renderer's later transport start belongs to the same lifecycle
            // and must not publish a second initial Network event.
            runtime_slot.record_fetch_pause_announced_request_id(network_request_id);
        }
        out.extend(network_events);
        out.push(fetch_event);
    }
}

fn subresource_request_paused_event(
    session_id: Option<&str>,
    request_id: &str,
    pending: &PendingSubresourceFetchRequest,
    payload: Value,
    blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
) -> BackgroundProtocolEvent {
    let event_payload = payload;
    let network_event = NetworkRequestEvent {
        target_id: DevToolsTargetId::from(pending.frame_id.as_str()),
        frame_id: Some(DevToolsFrameId::from(pending.frame_id.as_str())),
        request_id: DevToolsRequestId::from(request_id),
        loader_id: None,
        url: event_payload
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        document_url: Some(pending.document_url.as_str().to_owned()),
        method: event_payload
            .pointer("/request/method")
            .and_then(Value::as_str)
            .map(str::to_owned),
        request_headers: request_headers_from_fetch_payload(&event_payload),
        request_body: event_payload
            .pointer("/request/postData")
            .and_then(Value::as_str)
            .map(str::to_owned),
        request_initiator_type: None,
        bidi_request_initiator_type: None,
        redirect_response: None,
        redirect_has_extra_info: false,
        request_cookie_report: None,
        resource_type: Some(DevToolsNetworkResourceType::from_fetch_interception_type(
            pending.resource_type,
        )),
        timestamp: None,
        wall_time: None,
        status: None,
        status_text: None,
        response_headers: Vec::new(),
        response_mime_type: None,
        response_protocol: None,
        encoded_data_length: None,
        from_cache: false,
        has_extra_info: false,
        error_text: None,
        loading_failed_canceled: false,
        blocked_intercepts,
        fetch_request_id: None,
        network_id: Some(DevToolsRequestId::from(pending.network_request_id.as_str())),
        auth_challenge: None,
    };
    let mut payload = network::fetch_request_paused_params(&network_event);
    // This linkage belongs to Fetch's interception ids, rather than the
    // shared Network request id used by the protocol-neutral event.
    if let Some(redirected_request_id) = event_payload.get("redirectedRequestId") {
        payload["redirectedRequestId"] = redirected_request_id.clone();
    }
    BackgroundProtocolEvent::immediate_automation_event(
        LocalCdpEvent::FetchRequestPaused,
        payload,
        session_id,
        AutomationEvent::RequestPaused(network_event),
    )
}

fn request_headers_from_fetch_payload(payload: &Value) -> Vec<(String, String)> {
    payload
        .pointer("/request/headers")
        .and_then(Value::as_object)
        .map(|headers| {
            headers
                .iter()
                .filter_map(|(name, value)| {
                    value.as_str().map(|value| (name.clone(), value.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn blocked_intercepts_from_fetch_payload(payload: &Value) -> Vec<DevToolsNetworkInterceptId> {
    payload
        .get("__moliBlockedInterceptors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(DevToolsNetworkInterceptId::from)
        .collect()
}

pub(super) fn next_chained_subresource_request_pause_event(
    conn: &mut CdpConnection,
    mut pending: PendingSubresourceFetchRequest,
) -> Option<BackgroundProtocolEvent> {
    let chain = pending.request_stage_pause_state()?;
    let url = chain.url.clone();
    let method = chain.method.clone();
    let headers = chain.headers.clone();
    let body = chain.body.clone();
    let request_cookie_report = chain.request_cookie_report.clone();
    let previous_owner_session_id = pending.owner_session_id.clone();
    let next = pending.pop_next_request_stage_pause()?;
    let next_session_has_route = next
        .session_id
        .as_deref()
        .is_some_and(|session_id| conn.session_route(Some(session_id)).is_some());
    pending.owner_session_id = if next_session_has_route {
        next.session_id.clone()
    } else {
        previous_owner_session_id.clone()
    };
    pending.action_session_id = next.session_id.clone();
    pending.owner_kind = next.owner_kind;
    let mut payload = subresource_request_paused_payload(
        &next.request_id,
        &pending,
        &url,
        &method,
        &headers.to_byte_strings(),
        body.as_deref(),
        request_cookie_report.as_ref(),
    );
    if let Some(previous) = &next.redirected_request_id {
        payload["redirectedRequestId"] = json!(previous);
    }
    let event = subresource_request_paused_event(
        next.session_id.as_deref(),
        &next.request_id,
        &pending,
        payload,
        next.blocked_intercepts.clone(),
    );
    let pending_owner_session_id = next
        .session_id
        .as_deref()
        .filter(|_| next_session_has_route)
        .or(previous_owner_session_id.as_deref());
    if !conn.register_pending_subresource_fetch_request_for_session_owner(
        pending_owner_session_id,
        next.request_id,
        pending,
    ) {
        return None;
    }
    Some(event)
}

pub(super) fn next_chained_subresource_response_pause_event(
    conn: &mut CdpConnection,
    mut pending: PendingSubresourceFetchResponseRequest,
) -> Option<BackgroundProtocolEvent> {
    let previous_owner_session_id = pending.owner_session_id.clone();
    let next = pending.pop_next_response_stage_pause()?;
    let next_session_has_route = next
        .session_id
        .as_deref()
        .is_some_and(|session_id| conn.session_route(Some(session_id)).is_some());
    pending.owner_session_id = if next_session_has_route {
        next.session_id.clone()
    } else {
        previous_owner_session_id.clone()
    };
    pending.action_session_id = next.session_id.clone();
    pending.owner_kind = next.owner_kind;
    let event = pending_subresource_response_stage_request_paused_event(
        next.session_id.as_deref(),
        &next.request_id,
        &pending,
        &next.blocked_intercepts,
    );
    let pending_owner_session_id = next
        .session_id
        .as_deref()
        .filter(|_| next_session_has_route)
        .or(previous_owner_session_id.as_deref());
    if !conn.register_pending_subresource_fetch_response_request_for_session_owner(
        pending_owner_session_id,
        next.request_id,
        pending,
    ) {
        return None;
    }
    Some(event)
}

pub(crate) fn worker_fetch_pause_prepared_outputs(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    browser_context_id: String,
    target_id: String,
    info: moli_core::page::PendingSubresourceFetchInfo,
    pause: moli_core::network::ResourceInterceptionPause,
) -> network::NetworkPreparedOutputs {
    let redirect = pause.request_redirect().cloned().map(Into::into);
    let initiator = pause.request_initiator_type();
    prepare_subresource_fetch_pause_sources(
        conn,
        owner,
        Some(""),
        None,
        Some(crate::conn::PendingSubresourceFetchResidence::Worker {
            browser_context_id,
            target_id,
            pause,
            body: None,
        }),
        vec![PendingSubresourceFetchPauseSource {
            info,
            detached_parser_script_fetch_continuation: None,
            child_document: None,
            native_network: true,
            observe_network: false,
            request_initiator_type: initiator,
            redirect,
        }],
    )
}

#[cfg(test)]
mod tests {
    use moli_core::page::{PendingSubresourceFetchInfo, SubresourceResourceType};
    use serde_json::json;
    use url::Url;

    use crate::automation::{AutomationEvent, DevToolsNetworkResourceType};
    use crate::conn::{
        BackgroundProtocolEvent, BrowserContext, CdpConnection, CommandOwnerScope, PageTargetHost,
        PendingSubresourceFetchOwnerKind, PendingSubresourceFetchRequest,
    };
    use crate::domains::network::{
        TargetSubresourceFetchPauseNetworkOutput, TargetSubresourceFetchPauseOutput,
    };

    fn split_events(
        events: Vec<BackgroundProtocolEvent>,
    ) -> (Vec<serde_json::Value>, Vec<Option<AutomationEvent>>) {
        events
            .into_iter()
            .map(BackgroundProtocolEvent::into_parts)
            .unzip()
    }

    fn pending_fetch_info(url: &str) -> PendingSubresourceFetchInfo {
        PendingSubresourceFetchInfo {
            internal_id: 7,
            network_request_handle: None,
            frame_id: Some("FRAME-1".to_owned()),
            document_url: Url::parse("https://example.test/page").unwrap(),
            url: Url::parse(url).unwrap(),
            websocket_socket_id: None,
            method: "GET".to_owned(),
            request_headers: Vec::new().into(),
            request_body: None,
            request_body_bytes: None,
            resource_type: SubresourceResourceType::Fetch,
            request_cookie_report: None,
        }
    }

    fn fetch_pause_output(
        page_owner: crate::conn::TargetPageResidenceIdentity,
        cdp_request_id: &str,
        network_request_id: &str,
        url: &str,
    ) -> TargetSubresourceFetchPauseOutput {
        fetch_pause_output_with_cookie_report(
            page_owner,
            cdp_request_id,
            network_request_id,
            url,
            None,
        )
    }

    fn fetch_pause_output_with_cookie_report(
        page_owner: crate::conn::TargetPageResidenceIdentity,
        cdp_request_id: &str,
        network_request_id: &str,
        url: &str,
        request_cookie_report: Option<moli_cookie_jar::StoredCookieQueryReport>,
    ) -> TargetSubresourceFetchPauseOutput {
        let mut info = pending_fetch_info(url);
        info.request_cookie_report = request_cookie_report;
        let pending = PendingSubresourceFetchRequest {
            residence: crate::conn::PendingSubresourceFetchResidence::Page(page_owner),
            owner_session_id: None,
            action_session_id: None,
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            internal_id: info.internal_id,
            network_request_id: network_request_id.to_owned(),
            network_request_handle: info.network_request_handle,
            frame_id: "FRAME-1".to_owned(),
            document_url: info.document_url.clone(),
            resource_type: info.resource_type,
            websocket_socket_id: None,
            request_stage_chain: None,
        };
        let network_output = TargetSubresourceFetchPauseNetworkOutput::from_pending_fetch_info(
            network_request_id.to_owned(),
            "FRAME-1".to_owned(),
            "LOADER-1".to_owned(),
            12.0,
            info.document_url.clone(),
            &info,
        );
        let payload = json!({
            "requestId": cdp_request_id,
            "frameId": "FRAME-1",
            "request": {
                "url": url,
                "method": "GET",
                "headers": {},
                "hasPostData": false,
            },
            "resourceType": "XHR",
            "networkId": network_request_id,
        });
        TargetSubresourceFetchPauseOutput::new(
            network_output,
            Some("FETCH-SID".to_owned()),
            cdp_request_id.to_owned(),
            pending,
            payload,
        )
    }

    #[test]
    fn prepared_subresource_fetch_pause_pairs_emit_network_then_fetch_per_item() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new_with_page_for_test("BID-1", "TID-active");
        browser_context
            .active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        conn.install_browser_context_fixture_for_test(browser_context);
        let page_owner = conn
            .target_page_residence_identity_for_session(None)
            .expect("active test target should expose a Page residence identity");
        let owner = CommandOwnerScope::capture(&conn, None);

        let mut events = Vec::new();
        super::emit_subresource_fetch_pause_outputs(
            &mut conn,
            &mut events,
            &owner,
            &[Some("NETWORK-SID".to_owned())],
            vec![
                fetch_pause_output(
                    page_owner.clone(),
                    "FETCH-1",
                    "REQ-1",
                    "https://example.test/one",
                ),
                fetch_pause_output(page_owner, "FETCH-2", "REQ-2", "https://example.test/two"),
            ],
        );
        super::emit_subresource_fetch_pause_outputs(
            &mut conn,
            &mut events,
            &owner,
            &[Some("NETWORK-SID".to_owned())],
            Vec::new(),
        );

        let (out, sidecars) = split_events(events);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0]["method"], json!("Network.requestWillBeSent"));
        assert_eq!(out[0]["sessionId"], json!("NETWORK-SID"));
        assert_eq!(out[0]["params"]["requestId"], json!("REQ-1"));
        assert_eq!(out[1]["method"], json!("Fetch.requestPaused"));
        assert_eq!(out[1]["sessionId"], json!("FETCH-SID"));
        assert_eq!(out[1]["params"]["requestId"], json!("FETCH-1"));
        assert_eq!(out[1]["params"]["networkId"], json!("REQ-1"));
        assert_eq!(out[2]["method"], json!("Network.requestWillBeSent"));
        assert_eq!(out[2]["params"]["requestId"], json!("REQ-2"));
        assert_eq!(out[3]["method"], json!("Fetch.requestPaused"));
        assert_eq!(out[3]["params"]["requestId"], json!("FETCH-2"));
        assert_eq!(out[3]["params"]["networkId"], json!("REQ-2"));
        assert!(matches!(
            sidecars[0].as_ref(),
            Some(AutomationEvent::NetworkBeforeRequestSent(event))
                if event.request_id.as_str() == "REQ-1"
                && event.resource_type == Some(DevToolsNetworkResourceType::Fetch)
        ));
        assert!(matches!(
            sidecars[1].as_ref(),
            Some(AutomationEvent::RequestPaused(event))
                if event.request_id.as_str() == "FETCH-1"
                    && event.resource_type == Some(DevToolsNetworkResourceType::Xhr)
                    && event.url == "https://example.test/one"
        ));

        let bc = conn.browser_context.as_ref().unwrap();
        assert!(
            bc.active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-1")
        );
        assert!(
            bc.active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-2")
        );
    }

    #[test]
    fn fetch_pause_does_not_synthesize_cookie_extra_info() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new_with_page_for_test("BID-1", "TID-active");
        browser_context
            .active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        conn.install_browser_context_fixture_for_test(browser_context);
        let page_owner = conn
            .target_page_residence_identity_for_session(None)
            .expect("active test target should expose a Page residence identity");
        let owner = CommandOwnerScope::capture(&conn, None);
        let mut events = Vec::new();

        super::emit_subresource_fetch_pause_outputs(
            &mut conn,
            &mut events,
            &owner,
            &[Some("NETWORK-SID".to_owned())],
            vec![fetch_pause_output_with_cookie_report(
                page_owner,
                "FETCH-1",
                "REQ-1",
                "https://example.test/one",
                Some(moli_cookie_jar::StoredCookieQueryReport::default()),
            )],
        );

        let (out, sidecars) = split_events(events);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["method"], json!("Network.requestWillBeSent"));
        assert_eq!(out[1]["method"], json!("Fetch.requestPaused"));
        assert!(
            out.iter()
                .all(|event| event["method"] != json!("Network.requestWillBeSentExtraInfo")),
            "request ExtraInfo belongs to the network transport observation"
        );
        assert!(matches!(
            sidecars[0].as_ref(),
            Some(AutomationEvent::NetworkBeforeRequestSent(event))
                if event.request_cookie_report.is_some()
        ));
    }

    #[test]
    fn prepared_subresource_fetch_pause_does_not_emit_after_page_replacement() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new_with_page_for_test("BID-1", "TID-active");
        browser_context
            .active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        conn.install_browser_context_fixture_for_test(browser_context);
        let page_owner = conn
            .target_page_residence_identity_for_session(None)
            .expect("active test target should expose a Page residence identity");
        conn.browser_context
            .as_mut()
            .expect("browser context should remain installed")
            .active_page_target_mut()
            .runtime_slot
            .replace_page_attachment_id_for_test();
        let owner = CommandOwnerScope::capture(&conn, None);

        let mut events = Vec::new();
        super::emit_subresource_fetch_pause_outputs(
            &mut conn,
            &mut events,
            &owner,
            &[Some("NETWORK-SID".to_owned())],
            vec![fetch_pause_output(
                page_owner,
                "FETCH-1",
                "REQ-1",
                "https://example.test/one",
            )],
        );

        assert!(
            events.is_empty(),
            "a stale prepared pause must not emit Network or Fetch events that have no command state"
        );
        assert!(
            !conn
                .browser_context
                .as_ref()
                .expect("browser context should remain installed")
                .active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-1"),
            "a stale prepared pause must not install pending command state"
        );
    }

    #[test]
    fn prepared_subresource_fetch_pause_can_emit_for_background_owner() {
        let mut conn = CdpConnection::default();
        let mut bc = BrowserContext::new_with_page_for_test("BID-1", "TID-active");
        let target = PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "https://example.test/background".to_owned(),
        );
        bc.insert_page_target_host(target);
        conn.install_browser_context_fixture_for_test(bc);
        conn.runtime_session_owner_slot_mut(Some("SID-background"))
            .expect("background test target runtime slot")
            .set_page_attachment_id_for_test(1);
        let page_owner = conn
            .target_page_residence_identity_for_session(Some("SID-background"))
            .expect("background test target should expose a Page residence identity");
        let mut events = Vec::new();
        super::emit_subresource_fetch_pause_outputs(
            &mut conn,
            &mut events,
            &CommandOwnerScope::for_session("SID-background"),
            &[Some("NETWORK-SID".to_owned())],
            vec![fetch_pause_output(
                page_owner,
                "FETCH-1",
                "REQ-1",
                "https://example.test/one",
            )],
        );

        let (out, sidecars) = split_events(events);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["method"], json!("Network.requestWillBeSent"));
        assert_eq!(out[0]["sessionId"], json!("NETWORK-SID"));
        assert_eq!(out[1]["method"], json!("Fetch.requestPaused"));
        assert_eq!(out[1]["sessionId"], json!("FETCH-SID"));
        assert!(matches!(
            sidecars[1].as_ref(),
            Some(AutomationEvent::RequestPaused(event))
                if event.request_id.as_str() == "FETCH-1"
        ));

        let bc = conn.browser_context.as_ref().unwrap();
        assert!(
            bc.background_target("TID-background")
                .expect("background target must exist")
                .fetch_owner
                .pending_state()
                .has_pending_subresource_fetch_for_test("FETCH-1")
        );
        assert!(
            !bc.active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-1"),
            "background owner emission must not register the pause on the active target"
        );
    }
}
