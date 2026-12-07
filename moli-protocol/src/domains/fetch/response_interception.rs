use std::collections::VecDeque;

use crate::automation::{
    DevToolsContinueInterceptedRequestCommand, DevToolsNetworkInterceptId, FrontendProtocol,
};
use crate::conn::{
    CdpConnection, CommandOwnerScope, FetchResponseDecision, FetchResponseHandler,
    FetchResponseStageRegistration, PendingSubresourceFetchOwnerKind,
    TargetFetchResponseStageSession, TargetFetchSubresourceInterceptionSnapshot,
};

pub(super) fn capture_response_decision(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    session_id: Option<&str>,
    command: &DevToolsContinueInterceptedRequestCommand,
    request_intercepts: impl FnOnce(
        &TargetFetchSubresourceInterceptionSnapshot,
    ) -> Vec<DevToolsNetworkInterceptId>,
) -> Option<FetchResponseDecision> {
    let registration = if command.context.protocol == FrontendProtocol::Cdp {
        capture_fetch_handler(conn, owner, session_id.map(str::to_owned))?
    } else {
        if !command.intercept_response {
            return None;
        }
        let snapshot = conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?;
        let mut intercepts = request_intercepts(&snapshot);
        intercepts.retain(|id| snapshot.network_intercept_is_registered(id, session_id));
        if intercepts.is_empty() {
            return None;
        }
        FetchResponseStageRegistration::NetworkOrBidi {
            session_id: session_id.map(str::to_owned),
            intercepts,
        }
    };
    Some(FetchResponseDecision {
        handler: FetchResponseHandler {
            registration,
            request_id: command.request_id.as_str().to_owned(),
        },
        intercept_response: command.intercept_response,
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

fn capture_response_handler(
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
pub(crate) fn response_stage_handlers(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    snapshot: &TargetFetchSubresourceInterceptionSnapshot,
    decisions: &[FetchResponseDecision],
    configured: Vec<TargetFetchResponseStageSession>,
    mut allocate_id: impl FnMut(&mut CdpConnection, &TargetFetchResponseStageSession) -> Option<String>,
) -> VecDeque<FetchResponseHandler> {
    let decisions: Vec<_> = decisions
        .iter()
        .filter_map(|decision| {
            Some((
                registered_response_handler(snapshot, &decision.handler.registration)?,
                decision,
            ))
        })
        .collect();
    let requested = decisions
        .iter()
        .filter(|(_, decision)| decision.intercept_response)
        .map(|(handler, _)| handler.clone());
    let mut handlers: Vec<TargetFetchResponseStageSession> = Vec::new();
    for handler in requested.chain(configured) {
        if let Some(current) = handlers
            .iter_mut()
            .find(|current| same_handler(current, &handler))
        {
            for intercept in handler.blocked_intercepts {
                if !current.blocked_intercepts.contains(&intercept) {
                    current.blocked_intercepts.push(intercept);
                }
            }
        } else {
            handlers.push(handler);
        }
    }
    handlers
        .into_iter()
        .filter_map(|handler| {
            let request_id = match decisions
                .iter()
                .find(|(prior, _)| same_handler(prior, &handler))
            {
                Some((_, decision)) => decision.handler.request_id.clone(),
                None => allocate_id(conn, &handler)?,
            };
            let registration = capture_response_handler(conn, owner, handler)?;
            registered_response_handler(snapshot, &registration)?;
            Some(FetchResponseHandler {
                registration,
                request_id,
            })
        })
        .collect()
}

fn same_handler(
    left: &TargetFetchResponseStageSession,
    right: &TargetFetchResponseStageSession,
) -> bool {
    left.session_id == right.session_id && left.owner_kind == right.owner_kind
}

pub(crate) fn next_response_handler(
    snapshot: &TargetFetchSubresourceInterceptionSnapshot,
    handlers: &mut VecDeque<FetchResponseHandler>,
) -> Option<(TargetFetchResponseStageSession, String)> {
    while let Some(stage) = handlers.pop_front() {
        if let Some(handler) = registered_response_handler(snapshot, &stage.registration) {
            return Some((handler, stage.request_id));
        }
    }
    None
}
