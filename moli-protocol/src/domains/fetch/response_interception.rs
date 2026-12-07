use crate::automation::{DevToolsNetworkInterceptId, FrontendProtocol};
use crate::conn::{
    CdpConnection, CommandOwnerScope, FetchResponseStageRegistration,
    PendingSubresourceFetchOwnerKind, TargetFetchResponseStageSession,
    TargetFetchSubresourceInterceptionSnapshot,
};

pub(super) fn capture_request_response_override(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    session_id: Option<&str>,
    protocol: FrontendProtocol,
    request_intercepts: impl FnOnce(
        &TargetFetchSubresourceInterceptionSnapshot,
    ) -> Vec<DevToolsNetworkInterceptId>,
) -> Option<FetchResponseStageRegistration> {
    if protocol == FrontendProtocol::Cdp {
        return capture_fetch_handler(conn, owner, session_id.map(str::to_owned));
    }
    let snapshot = conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?;
    let mut intercepts = request_intercepts(&snapshot);
    intercepts.retain(|id| snapshot.network_intercept_is_registered(id, session_id));
    (!intercepts.is_empty()).then_some(FetchResponseStageRegistration::NetworkOrBidi {
        session_id: session_id.map(str::to_owned),
        intercepts,
    })
}

fn capture_fetch_handler(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    session_id: Option<String>,
) -> Option<FetchResponseStageRegistration> {
    let lifetime =
        conn.fetch_command_wait_lifetime_for_target_session(owner, session_id.as_deref())?;
    Some(FetchResponseStageRegistration::Fetch {
        session_id,
        lifetime,
    })
}

pub(super) fn capture_response_handler(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    handler: TargetFetchResponseStageSession,
) -> Option<FetchResponseStageRegistration> {
    match handler.owner_kind {
        PendingSubresourceFetchOwnerKind::Fetch => {
            capture_fetch_handler(conn, owner, handler.session_id)
        }
        PendingSubresourceFetchOwnerKind::NetworkOrBidi => {
            Some(FetchResponseStageRegistration::NetworkOrBidi {
                session_id: handler.session_id,
                intercepts: handler.blocked_intercepts,
            })
        }
    }
}

pub(super) fn registered_response_handler(
    snapshot: &TargetFetchSubresourceInterceptionSnapshot,
    registration: &FetchResponseStageRegistration,
) -> Option<TargetFetchResponseStageSession> {
    match registration {
        FetchResponseStageRegistration::Fetch {
            session_id,
            lifetime,
        } if lifetime.is_active() => Some(TargetFetchResponseStageSession {
            session_id: session_id.clone(),
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            blocked_intercepts: Vec::new(),
        }),
        FetchResponseStageRegistration::NetworkOrBidi {
            session_id,
            intercepts,
        } => {
            let blocked_intercepts: Vec<_> = intercepts
                .iter()
                .filter(|id| snapshot.network_intercept_is_registered(id, session_id.as_deref()))
                .cloned()
                .collect();
            (!blocked_intercepts.is_empty()).then_some(TargetFetchResponseStageSession {
                session_id: session_id.clone(),
                owner_kind: PendingSubresourceFetchOwnerKind::NetworkOrBidi,
                blocked_intercepts,
            })
        }
        _ => None,
    }
}

/// A request's explicit decisions are applied in request-handler order. Merge
/// configured matches after them so the same registration sees one response.
pub(crate) fn response_stage_handlers<'a>(
    snapshot: &TargetFetchSubresourceInterceptionSnapshot,
    requested: impl IntoIterator<Item = (&'a FetchResponseStageRegistration, Option<&'a str>)>,
    configured: Vec<TargetFetchResponseStageSession>,
) -> Vec<(TargetFetchResponseStageSession, Option<&'a str>)> {
    let requested = requested.into_iter().filter_map(|(stage, request_id)| {
        Some((registered_response_handler(snapshot, stage)?, request_id))
    });
    let mut handlers: Vec<(TargetFetchResponseStageSession, Option<&str>)> = Vec::new();
    for (handler, request_id) in
        requested.chain(configured.into_iter().map(|handler| (handler, None)))
    {
        if let Some((current, _)) = handlers.iter_mut().find(|(current, _)| {
            current.session_id == handler.session_id && current.owner_kind == handler.owner_kind
        }) {
            for intercept in handler.blocked_intercepts {
                if !current.blocked_intercepts.contains(&intercept) {
                    current.blocked_intercepts.push(intercept);
                }
            }
        } else {
            handlers.push((handler, request_id));
        }
    }
    handlers
}
