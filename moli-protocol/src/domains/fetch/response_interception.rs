use std::collections::VecDeque;

use crate::automation::{
    DevToolsContinueInterceptedRequestCommand, DevToolsNetworkInterceptId, FrontendProtocol,
};
use crate::conn::{
    CdpConnection, CommandOwnerScope, FetchResponseDecision, FetchResponseHandler,
    FetchResponseStageRegistration, TargetFetchSubresourceInterceptionSnapshot,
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
        FetchResponseStageRegistration::Fetch {
            session_id: session_id.map(str::to_owned),
            lifetime: conn.fetch_command_wait_lifetime_for_target_session(owner, session_id)?,
        }
    } else {
        command.intercept_response?;
        let snapshot = conn.target_fetch_subresource_interception_snapshot_for_owner(owner)?;
        let mut registration = FetchResponseStageRegistration::NetworkOrBidi {
            session_id: session_id.map(str::to_owned),
            intercepts: request_intercepts(&snapshot),
        };
        if !registration.retain_active(&snapshot) {
            return None;
        }
        registration
    };
    Some(FetchResponseDecision {
        handler: FetchResponseHandler {
            registration,
            request_id: command.request_id.as_str().to_owned(),
        },
        intercept_response: command.intercept_response,
    })
}

/// An explicit decision takes its place in request-handler order. Merge configured
/// matches after those decisions and preserve the ID of the same registration.
pub(super) fn response_stage_handlers(
    conn: &mut CdpConnection,
    snapshot: &TargetFetchSubresourceInterceptionSnapshot,
    decisions: &[FetchResponseDecision],
    configured: Vec<FetchResponseStageRegistration>,
    mut allocate_id: impl FnMut(&mut CdpConnection, &FetchResponseStageRegistration) -> Option<String>,
) -> VecDeque<FetchResponseHandler> {
    let requested = decisions
        .iter()
        .filter(|decision| decision.intercept_response == Some(true))
        .map(|decision| decision.handler.registration.clone());
    let mut handlers: VecDeque<FetchResponseHandler> = VecDeque::new();
    for mut registration in requested.chain(configured) {
        if !registration.retain_active(snapshot) {
            continue;
        }
        let decision = decisions.iter().find(|decision| {
            same_handler(&decision.handler.registration, &registration)
                && decision
                    .handler
                    .registration
                    .clone()
                    .retain_active(snapshot)
        });
        if decision.is_some_and(|decision| decision.intercept_response == Some(false)) {
            continue;
        }
        if let Some(handler) = handlers
            .iter_mut()
            .find(|handler| same_handler(&handler.registration, &registration))
        {
            if let (
                FetchResponseStageRegistration::NetworkOrBidi { intercepts, .. },
                FetchResponseStageRegistration::NetworkOrBidi {
                    intercepts: extra, ..
                },
            ) = (&mut handler.registration, registration)
            {
                for id in extra {
                    if !intercepts.contains(&id) {
                        intercepts.push(id);
                    }
                }
            }
        } else if let Some(request_id) = decision
            .map(|decision| decision.handler.request_id.clone())
            .or_else(|| allocate_id(conn, &registration))
        {
            handlers.push_back(FetchResponseHandler {
                registration,
                request_id,
            });
        }
    }
    handlers
}

fn same_handler(
    left: &FetchResponseStageRegistration,
    right: &FetchResponseStageRegistration,
) -> bool {
    left.session_id() == right.session_id() && left.owner_kind() == right.owner_kind()
}
