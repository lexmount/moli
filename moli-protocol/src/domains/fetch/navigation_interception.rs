use std::collections::HashMap;

use crate::automation::{DevToolsNetworkResourceType, FrontendProtocol};
use crate::conn::{
    CdpConnection, CommandOwnerScope, DocumentNavigationToken, FetchRequestStage,
    NavigationDispatchState, NavigationResponseStageOverride, PausedDocumentTransfer,
    PendingFetchAuthNavigation, PendingFetchNavigation, PendingSubresourceFetchOwnerKind,
    PendingSubresourceFetchRequestStage, TargetFetchSubresourceInterceptionSnapshot,
};
use crate::domains::command_output::CommandOutputPlan;

type NavigationHopIds = HashMap<Option<String>, (String, Option<String>)>;

/// Every Fetch handler advances its own hop identity, including unmatched
/// hops. The transport's navigation identity is independent of these IDs.
pub(super) fn navigation_hop_ids(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    default_session_id: Option<&str>,
    snapshot: &TargetFetchSubresourceInterceptionSnapshot,
    network_id: &str,
    first_id: &str,
    redirected: bool,
) -> Option<NavigationHopIds> {
    let mut ids = HashMap::new();
    for (index, session_id) in snapshot
        .fetch_session_ids(default_session_id)
        .into_iter()
        .enumerate()
    {
        let id = if index == 0 {
            first_id.to_owned()
        } else {
            conn.allocate_pending_subresource_fetch_request_ids_for_owner(owner)?
                .0
        };
        let previous = conn
            .runtime_session_owner_slot_mut_for_owner(owner)
            .and_then(|slot| {
                slot.replace_navigation_fetch_request_id(
                    network_id.to_owned(),
                    session_id.clone(),
                    id.clone(),
                )
            });
        ids.insert(session_id, (id, previous.filter(|_| redirected)));
    }
    Some(ids)
}

pub(crate) fn prepare_navigation_request_pause(
    conn: &mut CdpConnection,
    pending: &mut PendingFetchNavigation,
) -> bool {
    let owner = pending.navigation.owner();
    let Some(snapshot) = conn.target_fetch_subresource_interception_snapshot_for_owner(owner)
    else {
        return false;
    };
    let redirected = !pending.navigation.redirect_chain.is_empty();
    let Some(ids) = navigation_hop_ids(
        conn,
        owner,
        None,
        &snapshot,
        &pending.navigation.loader_id,
        &pending.fetch_request_id,
        redirected,
    ) else {
        return false;
    };
    let blocked = snapshot.matching_network_intercepts(
        crate::conn::FetchRequestStage::Request,
        DevToolsNetworkResourceType::Document,
        &pending.navigation.requested_url,
    );
    let mut stages = Vec::new();
    for stage in snapshot.matching_request_stage_pause_sessions(
        None,
        DevToolsNetworkResourceType::Document,
        &pending.navigation.requested_url,
    ) {
        let (id, previous) = if stage.owner_kind == PendingSubresourceFetchOwnerKind::Fetch {
            ids.get(&stage.session_id)
                .cloned()
                .unwrap_or_else(|| (pending.fetch_request_id.clone(), None))
        } else {
            let Some((id, _)) =
                conn.allocate_pending_subresource_fetch_request_ids_for_owner(owner)
            else {
                return false;
            };
            (id, None)
        };
        stages.push(PendingSubresourceFetchRequestStage {
            session_id: stage.session_id,
            owner_kind: stage.owner_kind,
            request_id: id,
            redirected_request_id: previous,
            blocked_intercepts: blocked.clone(),
        });
    }
    if stages.is_empty() {
        return false;
    }
    let stage = stages.remove(0);
    pending.fetch_request_id = stage.request_id;
    pending.interception_session_id = stage.session_id;
    pending.redirected_request_id = stage.redirected_request_id;
    pending.remaining_request_stages = stages;
    true
}

pub(super) fn advance_navigation_request_stage(
    conn: &CdpConnection,
    pending: &mut PendingFetchNavigation,
) -> bool {
    let Some(snapshot) =
        conn.target_fetch_subresource_interception_snapshot_for_owner(pending.navigation.owner())
    else {
        return false;
    };
    let active_sessions = snapshot.fetch_session_ids(None);
    pending
        .remaining_request_stages
        .retain(|stage| match stage.owner_kind {
            PendingSubresourceFetchOwnerKind::Fetch => active_sessions.contains(&stage.session_id),
            PendingSubresourceFetchOwnerKind::NetworkOrBidi => {
                stage.blocked_intercepts.iter().any(|id| {
                    snapshot.network_intercept_is_registered(id, stage.session_id.as_deref())
                })
            }
        });
    if pending.remaining_request_stages.is_empty() {
        return false;
    }
    let stage = pending.remaining_request_stages.remove(0);
    pending.fetch_request_id = stage.request_id;
    pending.interception_session_id = stage.session_id;
    pending.redirected_request_id = stage.redirected_request_id;
    true
}

pub(super) fn capture_navigation_response_stage_override(
    conn: &CdpConnection,
    pending: &PendingFetchNavigation,
    session_id: Option<&str>,
    protocol: FrontendProtocol,
) -> Option<NavigationResponseStageOverride> {
    let owner = pending.navigation.owner();
    if protocol == FrontendProtocol::Cdp {
        let lifetime = conn.fetch_command_wait_lifetime_for_target_session(owner, session_id)?;
        return Some(NavigationResponseStageOverride::Fetch {
            session_id: session_id.map(str::to_owned),
            lifetime,
        });
    }
    let snapshot = conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?;
    let mut intercepts = snapshot.matching_network_intercepts(
        FetchRequestStage::Request,
        DevToolsNetworkResourceType::Document,
        &pending.navigation.requested_url,
    );
    intercepts.retain(|id| snapshot.network_intercept_is_registered(id, session_id));
    (!intercepts.is_empty()).then_some(NavigationResponseStageOverride::NetworkOrBidi {
        session_id: session_id.map(str::to_owned),
        intercepts,
    })
}

pub(super) fn resume_navigation_request(
    conn: &mut CdpConnection,
    mut pending: PendingFetchNavigation,
) -> Option<CommandOutputPlan> {
    let token = pending.document_navigation_token.as_ref()?;
    if !conn.accepts_pending_document_navigation_for_owner(pending.navigation.owner(), token) {
        return None;
    }
    let mut plan = CommandOutputPlan::default();
    if advance_navigation_request_stage(conn, &mut pending) {
        let event = super::request_paused_background_event(
            pending.interception_session_id.as_deref(),
            &pending,
        );
        let owner = pending.navigation.owner().clone();
        conn.register_pending_fetch_navigation_request_for_owner(&owner, pending)?;
        plan.push_background_event(event);
    } else {
        conn.resume_fetch_navigation_in_background(pending, None, None);
    }
    Some(plan)
}

pub(crate) enum PausedNavigation {
    Request(Box<PendingFetchNavigation>),
    Auth(Box<PendingFetchAuthNavigation>),
    Response(Box<PausedDocumentTransfer>),
}

impl PausedNavigation {
    pub(super) fn resumable_source(
        &mut self,
    ) -> Option<(&DocumentNavigationToken, &mut NavigationDispatchState)> {
        let (token, state) = match self {
            Self::Request(pending) => (
                pending.document_navigation_token.as_ref(),
                &mut pending.navigation,
            ),
            Self::Auth(pending) => (
                pending.document_navigation_token.as_ref(),
                &mut pending.navigation,
            ),
            Self::Response(transfer) if transfer.can_resume_original_response() => {
                transfer.navigation_parts_mut()
            }
            Self::Response(_) => return None,
        };
        Some((token?, state))
    }

    pub(super) fn into_navigation(
        self,
    ) -> (Option<DocumentNavigationToken>, NavigationDispatchState) {
        match self {
            Self::Request(pending) => (pending.document_navigation_token, pending.navigation),
            Self::Auth(pending) => (pending.document_navigation_token, pending.navigation),
            Self::Response(transfer) => (*transfer).into_navigation(),
        }
    }

    pub(crate) fn resume(self, conn: &mut CdpConnection) -> Option<CommandOutputPlan> {
        match self {
            Self::Request(pending) => resume_navigation_request(conn, *pending),
            Self::Auth(mut pending) => {
                let token = pending.document_navigation_token.as_ref()?.clone();
                let state = pending.navigation.clone();
                if !conn.accepts_pending_document_navigation_for_owner(state.owner(), &token) {
                    return None;
                }
                if let Some(event) =
                    super::auth::forward_navigation_auth_challenge(conn, &mut pending)
                {
                    let mut plan = CommandOutputPlan::default();
                    plan.push_background_event(event);
                    return Some(plan);
                }
                let (response, events) =
                    super::document_navigation::prepare_auth_challenge_response(conn, *pending);
                if let super::PreparedFetchNavigationResponse::Transferred(plan) = response {
                    return Some(plan);
                }
                conn.resume_fetch_navigation_response_in_background(token, state, response, events);
                Some(CommandOutputPlan::default())
            }
            Self::Response(transfer) => {
                let transfer = *transfer;
                let token = transfer.navigation_token()?.clone();
                let state = transfer.navigation().clone();
                if !conn.accepts_pending_document_navigation_for_owner(state.owner(), &token) {
                    return None;
                }
                let transfer = if let Some(sender) =
                    conn.background_navigation_completion_sender_for_owner(state.owner())
                {
                    match transfer.into_pending_streaming_document_response_navigation() {
                        Ok(pending) => {
                            super::commands::continue_streaming_document_response_in_background(
                                conn,
                                sender,
                                pending,
                                None,
                                Vec::new(),
                            );
                            return Some(CommandOutputPlan::default());
                        }
                        Err(transfer) => *transfer,
                    }
                } else {
                    transfer
                };
                let response = transfer.prepare_response(conn, None, Vec::new()).ok()?;
                conn.resume_fetch_navigation_response_in_background(
                    token,
                    state,
                    response,
                    Vec::new(),
                );
                Some(CommandOutputPlan::default())
            }
        }
    }
}
