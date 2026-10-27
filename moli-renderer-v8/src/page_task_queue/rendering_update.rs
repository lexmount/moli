use crate::{
    frame_owner_model::DocumentIdentity,
    native_bridge::{OwnerDispatchScope, WindowDocumentTaskTarget},
    runtime::PageOwnerTurnOutcome,
};

use super::{
    PageWindowDocumentTaskTargetEffect, PageWindowDocumentTaskTurnAction,
    RendererPageWindowDocumentTask, RendererPageWindowDocumentTaskOwner,
};
mod source;
#[cfg(test)]
use super::{RendererOwnerWakeSender, RendererOwnerWakeSource};
pub(crate) use source::RendererPageRenderingUpdateSender;
pub(super) use source::{RendererPageRenderingUpdateRoute, RendererPageRenderingUpdateSource};

slotmap::new_key_type! {
    pub(crate) struct RendererPageRenderingUpdateEventId;
}

/// PageVm-local key for one pending Document rendering-update payload.
///
/// V8 objects and mutable coalescing state remain in the `PageScriptHost` that
/// accepted the update. The stable Page source carries only this key and the
/// immutable Document target, so a replacement PageVm cannot consume a
/// naturally reused local id.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum RendererPageRenderingUpdateTaskId {
    Event(RendererPageRenderingUpdateEventId),
    Frame(u64),
}

#[cfg(test)]
impl RendererPageRenderingUpdateTaskId {
    pub(crate) fn from_raw(raw: u64) -> Self {
        Self::Event(slotmap::KeyData::from_ffi(raw).into())
    }
}

/// Only platform changes use a separate task. All rendering phases share
/// the frame admission, including on pages without a presentation clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RendererPageRenderingUpdateTaskKind {
    DocumentScrollEvents,
    /// One coalesced CSS animation/transition rescan for the owning Document.
    /// Queued from style invalidation so class/style/attribute changes that
    /// start or finish an animation or transition are observed.
    AnimationTransitionScan,
    PostParseAutofocus,
    EnvironmentChange,
    FrameLifecycle,
}

/// Keep the same binding from admission through dispatch. Document events
/// can outlive a parser generation, including after a task has been claimed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RenderingUpdateTarget {
    Document {
        identity: DocumentIdentity,
        scope: OwnerDispatchScope,
    },
    Generation(WindowDocumentTaskTarget),
}

impl RenderingUpdateTarget {
    #[cfg(test)]
    pub(crate) fn document_for_test(id: u64) -> Self {
        Self::Document {
            identity: DocumentIdentity::for_test(id),
            scope: OwnerDispatchScope::Top,
        }
    }

    pub(crate) fn dispatch_scope(self) -> OwnerDispatchScope {
        match self {
            Self::Document { scope, .. } => scope,
            Self::Generation(target) => target.dispatch_scope(),
        }
    }

    pub(crate) fn generation(self) -> Option<WindowDocumentTaskTarget> {
        match self {
            Self::Generation(target) => Some(target),
            Self::Document { .. } => None,
        }
    }
}

pub(crate) type RendererPageRenderingUpdateOwner =
    RendererPageWindowDocumentTaskOwner<RenderingUpdateTarget>;
pub(crate) type RendererPageRenderingUpdateTask = RendererPageWindowDocumentTask<
    RendererPageRenderingUpdateTaskId,
    RendererPageRenderingUpdateTaskKind,
    RenderingUpdateTarget,
>;
pub(crate) type RendererPageRenderingUpdateHead = RendererPageRenderingUpdateTask;

pub(crate) type PageRenderingUpdateTargetEffect =
    PageWindowDocumentTaskTargetEffect<RenderingUpdateTarget>;
pub(crate) type PageRenderingUpdateTurnAction = PageWindowDocumentTaskTurnAction<
    RendererPageRenderingUpdateTaskId,
    RendererPageRenderingUpdateTaskKind,
    PageRenderingUpdateTargetEffect,
    RenderingUpdateTarget,
>;

pub(crate) type PageRenderingUpdateTurnOutcome =
    PageOwnerTurnOutcome<PageRenderingUpdateTurnAction>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PageId,
        frame_owner_model::{
            DocumentId, FrameDocumentTaskOwner, FrameSchedulerLaneId, LocalWindowId,
        },
        native_bridge::{OwnerDispatchScope, WindowDocumentOwner},
        runtime::{RendererDocumentToken, RendererPageToken},
    };

    fn root_document() -> RendererDocumentToken {
        RendererDocumentToken::new_for_testing(PageId::new_for_testing(71), 3)
    }

    fn generation(document_id: u64) -> RenderingUpdateTarget {
        RenderingUpdateTarget::Generation(WindowDocumentTaskTarget::new(
            WindowDocumentOwner::Frame(FrameDocumentTaskOwner::new(
                FrameSchedulerLaneId(9),
                LocalWindowId(10),
                DocumentId(document_id),
            )),
            OwnerDispatchScope::Top,
        ))
    }

    #[test]
    fn rendering_source_is_fifo_and_coalesces_its_ready_edge() {
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
        let owner_wake = RendererOwnerWakeSender::new(
            wake_tx,
            RendererPageToken::new_for_testing(PageId::new_for_testing(71)),
        );
        let mut source = RendererPageRenderingUpdateSource::new(
            owner_wake,
            RendererOwnerWakeSource::RenderingUpdateTask,
        );
        let sender = RendererPageRenderingUpdateSender::new(source.route(), root_document());

        sender
            .send(
                RenderingUpdateTarget::document_for_test(11),
                RendererPageRenderingUpdateTaskId::from_raw(1),
                RendererPageRenderingUpdateTaskKind::EnvironmentChange,
            )
            .expect("first rendering task should enqueue");
        sender
            .send(
                generation(12),
                RendererPageRenderingUpdateTaskId::from_raw(2),
                RendererPageRenderingUpdateTaskKind::AnimationTransitionScan,
            )
            .expect("second environment task should enqueue");

        assert!(matches!(
            wake_rx.try_recv(),
            Ok(crate::page_task_queue::RendererOwnerWake::Page {
                source: crate::page_task_queue::RendererOwnerWakeSource::RenderingUpdateTask,
                ..
            })
        ));
        assert!(
            wake_rx.try_recv().is_err(),
            "a nonempty source must not publish a duplicate readiness edge"
        );

        let (_, first) = source.pop_front().expect("first task should remain queued");
        let (_, second) = source
            .pop_front()
            .expect("second task should remain queued");
        assert_eq!(
            first.task_id(),
            RendererPageRenderingUpdateTaskId::from_raw(1)
        );
        assert_eq!(
            second.task_id(),
            RendererPageRenderingUpdateTaskId::from_raw(2)
        );
        assert_eq!(
            second.kind(),
            RendererPageRenderingUpdateTaskKind::AnimationTransitionScan
        );
    }

    #[test]
    fn retired_rendering_source_rejects_without_a_fallback_route() {
        let (wake_tx, _wake_rx) = tokio::sync::mpsc::unbounded_channel();
        let owner_wake = RendererOwnerWakeSender::new(
            wake_tx,
            RendererPageToken::new_for_testing(PageId::new_for_testing(72)),
        );
        let source = RendererPageRenderingUpdateSource::new(
            owner_wake,
            RendererOwnerWakeSource::RenderingUpdateTask,
        );
        let sender = RendererPageRenderingUpdateSender::new(source.route(), root_document());
        drop(source);

        assert!(
            sender
                .send(
                    RenderingUpdateTarget::document_for_test(13),
                    RendererPageRenderingUpdateTaskId::from_raw(3),
                    RendererPageRenderingUpdateTaskKind::EnvironmentChange,
                )
                .is_err()
        );
    }
}
