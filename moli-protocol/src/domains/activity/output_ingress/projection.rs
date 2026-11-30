use moli_core::{RendererOutputItem, RendererOutputRecord};
use serde_json::json;

use super::prepared_outputs::PreparedProtocolOutputs;
use crate::conn::{CdpConnection, CommandOwnerScope, CommandWorkflowContext};
use crate::domains::activity::{
    PreparedPublicationOutputProjection,
    publication_route::{
        RendererPublicationOwner, RendererPublicationProjection, RendererPublicationRoute,
    },
};

pub(crate) struct RendererOutputProjection;

impl RendererOutputProjection {
    pub(crate) fn project(
        conn: &mut CdpConnection,
        publication: moli_core::RendererOutputPublication,
        owner: RendererPublicationOwner,
        context: &mut CommandWorkflowContext,
    ) {
        let cursor = publication.cursor();
        if conn.scheduler_activity_trace_enabled() {
            conn.record_scheduler_activity_trace(json!({
                "kind": "concrete_renderer_output_ingress",
                "streamEpoch": cursor.stream().epoch().get(),
                "streamSequence": cursor.sequence(),
                "recordCount": publication.records().len(),
                "routeCurrent": owner.resolve(conn).is_some(),
            }));
        }
        for record in publication.into_records() {
            if let Some(projection) =
                Self::prepare_record(conn, owner.clone(), cursor, record, context)
            {
                projection.project(conn, context, Some(cursor));
            }
        }
        Self::finish(conn, owner);
    }

    pub(crate) fn prepare_record(
        conn: &mut CdpConnection,
        publication_owner: RendererPublicationOwner,
        cursor: moli_core::RendererOutputCursor,
        record: RendererOutputRecord,
        context: &mut CommandWorkflowContext,
    ) -> Option<PreparedPublicationOutputProjection> {
        let page_source = match &publication_owner {
            RendererPublicationOwner::PageTarget {
                page_owner,
                renderer_page,
                ..
            } => Some((page_owner.clone(), *renderer_page)),
            _ => None,
        };
        let route = publication_owner.resolve(conn);
        let (owner, projection) = match route {
            Some(RendererPublicationRoute::AttachedSession {
                session_id,
                projection,
            }) => (
                Some(CommandOwnerScope::for_session(&session_id)),
                projection,
            ),
            Some(RendererPublicationRoute::UnattachedOwner {
                owner_route,
                projection,
            }) => (Some(CommandOwnerScope::for_route(owner_route)), projection),
            None => (
                page_source
                    .as_ref()
                    .map(|(page, _)| CommandOwnerScope::for_page_residence(page)),
                RendererPublicationProjection::RetiringNetworkAndResponses,
            ),
        };
        Self::prepare_record_for_route(
            conn,
            owner,
            projection,
            cursor,
            record,
            context,
            page_source,
        )
    }

    pub(super) fn prepare_record_for_route(
        conn: &mut CdpConnection,
        owner: Option<CommandOwnerScope>,
        projection: RendererPublicationProjection,
        cursor: moli_core::RendererOutputCursor,
        record: RendererOutputRecord,
        context: &mut CommandWorkflowContext,
        page_source: Option<(
            crate::conn::TargetPageResidenceIdentity,
            crate::conn::RendererPageResidenceIdentity,
        )>,
    ) -> Option<PreparedPublicationOutputProjection> {
        let (cause, mut item) = record.into_parts();
        if !projection.admit_record(&mut item) {
            return None;
        }
        if let RendererOutputItem::NativeTerminal(terminal) = item {
            let terminal_owner = (projection == RendererPublicationProjection::CurrentOwner)
                .then_some(owner.as_ref())
                .flatten();
            context.context_mut().protocol_events_mut().extend(
                crate::domains::native::project_terminal_for_owner(conn, terminal_owner, terminal),
            );
            return None;
        }
        let owner = owner?;
        let (owner, outputs) = match item {
            RendererOutputItem::OwnerAction(action) => {
                let owner =
                    super::renderer::renderer_owner_action_owner(conn, &owner, cause.as_ref());
                let action = super::renderer::admit_browser_owner_action(
                    conn,
                    &owner,
                    page_source.as_ref().map(|(page, _)| page),
                    action,
                    context.context_mut(),
                    cursor,
                )?;
                let outputs = PreparedProtocolOutputs::from_renderer_owner_action(
                    conn,
                    &owner,
                    action,
                    page_source,
                );
                (owner, outputs)
            }
            RendererOutputItem::Observation(observation) => {
                // Native commit admission establishes the source identity
                // even when a command barrier still holds its notifications.
                // Fetch actions from the new parser must already be routable.
                if let moli_core::RendererProtocolObservation::MainDocumentCommit {
                    source_document,
                    commit,
                } = &observation
                    && conn.observe_prepared_renderer_document_commit_for_owner(
                        &owner,
                        commit,
                        *source_document,
                    ) == Some(false)
                {
                    return None;
                }
                if let moli_core::RendererProtocolObservation::DocumentLifecycle(event) =
                    &observation
                    && matches!(
                        event.kind,
                        moli_core::page::RendererDocumentLifecycleEventKind::Started { .. }
                    )
                    && let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(&owner)
                {
                    slot.observe_renderer_output_document_start(
                        moli_core::RendererDocumentLifecycleIdentity {
                            frame: event.frame,
                            document: event.document,
                            epoch: event.epoch,
                        },
                    );
                }
                let outputs = if let moli_core::RendererProtocolObservation::Network {
                    source_document,
                    item,
                } = &observation
                {
                    PreparedProtocolOutputs::from_renderer_network_observation(
                        conn,
                        &owner,
                        crate::conn::RendererPageResidenceIdentity::from_residence(
                            cursor.stream().residence(),
                        ),
                        *source_document,
                        item,
                    )?
                } else {
                    PreparedProtocolOutputs::from_renderer_observation(
                        conn,
                        &owner,
                        cursor.stream().residence(),
                        &observation,
                    )
                };
                (owner, outputs)
            }
            RendererOutputItem::NativeTerminal(_) => {
                unreachable!("the original Native terminal was consumed")
            }
        };
        Some(
            conn.with_runtime_command_output_barriers(move |conn, barriers| {
                barriers.prepare_publication_projection(
                    conn,
                    owner,
                    cause.as_ref(),
                    Some(cursor),
                    outputs,
                )
            }),
        )
    }

    pub(crate) fn finish(conn: &mut CdpConnection, publication_owner: RendererPublicationOwner) {
        if !matches!(
            &publication_owner,
            RendererPublicationOwner::PageTarget { .. }
        ) {
            return;
        }
        let owner = match publication_owner.resolve(conn) {
            Some(RendererPublicationRoute::AttachedSession { session_id, .. }) => {
                CommandOwnerScope::for_session(&session_id)
            }
            Some(RendererPublicationRoute::UnattachedOwner { owner_route, .. }) => {
                CommandOwnerScope::for_route(owner_route)
            }
            None => return,
        };
        if let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(&owner) {
            slot.finish_retiring_document_output_projection();
        }
    }
}
