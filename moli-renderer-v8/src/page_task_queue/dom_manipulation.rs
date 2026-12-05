use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use moli_owner_queue::{OwnerReadyTaskRoute, OwnerReadyTaskSource};

use crate::{
    document_runtime::DomHandle,
    frame_owner_model::FrameDocumentTaskOwner,
    native_bridge::{
        ImageDecodeRequestId, WindowDocumentTaskTarget, WindowExecutionContextIdentity,
    },
    planning::PreparedScriptSourceLoadOutcome,
    resource_ready::{ReadyPageTask, RendererPageTaskReadyMetadata},
    runtime::PageOwnerTurnOutcome,
};

use super::{
    RendererOwnerWakeSender, RendererOwnerWakeSource, RendererPageMainDocumentTaskOwner,
    RendererPageTaskReadySignal, RendererPageWindowDocumentTaskOwner,
    broadcast_channel_delivery::{
        RendererPageBroadcastChannelDeliveryOwner, RendererPageBroadcastChannelDeliverySender,
        RendererPageBroadcastChannelDeliveryTask,
    },
    element_toggle_event::{
        RendererPageElementToggleEventOwner, RendererPageElementToggleEventSender,
        RendererPageElementToggleEventTask,
    },
    file_entry_file_callback::{
        RendererPageFileEntryFileCallbackOwner, RendererPageFileEntryFileCallbackSender,
        RendererPageFileEntryFileCallbackTask,
    },
    form_navigation::{
        RendererPageFormNavigationOwner, RendererPageFormNavigationSender,
        RendererPageFormNavigationTask,
    },
    hash_change_delivery::{
        RendererPageHashChangeDeliveryOwner, RendererPageHashChangeDeliverySender,
        RendererPageHashChangeDeliveryTask,
    },
    image_load_event::{
        RendererPageImageLoadEventOwner, RendererPageImageLoadEventSender,
        RendererPageImageLoadEventTask,
    },
    object_resource_selection::{
        RendererPageObjectResourceSelectionOwner, RendererPageObjectResourceSelectionSender,
        RendererPageObjectResourceSelectionTask,
    },
    popup_close::{
        RendererPageDeferredPopupClose, RendererPagePopupCloseOwner, RendererPagePopupCloseSender,
        RendererPagePopupCloseTask,
    },
    popup_document_lifecycle::{
        RendererPagePopupDocumentLifecycleOwner, RendererPagePopupDocumentLifecycleSender,
        RendererPagePopupDocumentLifecycleTask,
    },
    script_preparation_error::{
        RendererPageScriptPreparationErrorOwner, RendererPageScriptPreparationErrorSender,
        RendererPageScriptPreparationErrorTask,
    },
    storage_event_delivery::{
        RendererPageStorageEventDeliveryOwner, RendererPageStorageEventDeliverySender,
        RendererPageStorageEventDeliveryTask,
    },
    stylesheet_task::{
        PageConnectedStyleEventTurnAction, RendererPageConnectedStyleEventTask,
        RendererPageStylesheetTaskOwner,
    },
    text_track_default_mode::{
        RendererPageTextTrackDefaultModeOwner, RendererPageTextTrackDefaultModeSender,
        RendererPageTextTrackDefaultModeTask,
    },
    text_track_load::{RendererPageTextTrackLoadOwner, RendererPageTextTrackLoadTask},
    view_transition_update::{
        RendererPageViewTransitionUpdateOwner, RendererPageViewTransitionUpdateSender,
        RendererPageViewTransitionUpdateTask,
    },
};

use crate::runtime::RendererDocumentToken;

/// Cancellation shared by a producer and its queued DOM-manipulation task.
///
/// Algorithms cancel the old task and post the replacement at the tail. The
/// shared DOM source drops a cancelled head before exposing a ready descriptor,
/// so cancellation does not manufacture a browser task turn or checkpoint.
#[derive(Clone, Debug)]
pub(crate) struct RendererPageDomManipulationCancellation(Arc<AtomicBool>);

impl RendererPageDomManipulationCancellation {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub(crate) enum HtmlFragmentScriptTaskKind {
    SourceReady {
        job: u64,
        outcome: Result<Box<PreparedScriptSourceLoadOutcome>, String>,
    },
    StartModule {
        job: u64,
    },
    RunModule {
        job: u64,
    },
    RunDeferred,
    Retire,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HtmlFragmentModuleTaskTarget {
    pub(crate) document: WindowDocumentTaskTarget,
    pub(crate) stream: u64,
    pub(crate) job: u64,
}

#[derive(Debug)]
pub(crate) struct HtmlFragmentScriptTask {
    pub(crate) owner: RendererPageWindowDocumentTaskOwner,
    pub(crate) stream: u64,
    pub(crate) kind: HtmlFragmentScriptTaskKind,
}

/// Exact owner of the head of the HTML DOM-manipulation task source.
///
/// Variants remain typed for source-local authorization, while the outer enum
/// ensures different DOM-manipulation APIs share one FIFO and one fairness
/// slot instead of acquiring an API-specific scheduler source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RendererPageDomManipulationOwner {
    CheckDocumentCompletion(RendererPageMainDocumentTaskOwner),
    BroadcastChannel(RendererPageBroadcastChannelDeliveryOwner),
    PromiseRejection(RendererPagePromiseRejectionOwner),
    CrashReportInitialization(RendererPageWindowDocumentTaskOwner<WindowExecutionContextIdentity>),
    StorageEvent(RendererPageStorageEventDeliveryOwner),
    HashChange(RendererPageHashChangeDeliveryOwner),
    ElementToggle(RendererPageElementToggleEventOwner),
    FileEntryFileCallback(RendererPageFileEntryFileCallbackOwner),
    HtmlFragmentScript(RendererPageWindowDocumentTaskOwner),
    ScriptPreparationError(RendererPageScriptPreparationErrorOwner),
    ObjectResourceSelection(RendererPageObjectResourceSelectionOwner),
    ImageLoadEvent(RendererPageImageLoadEventOwner),
    ImageDecode(RendererDocumentToken),
    SvgUseEvent(RendererPageSvgUseEvent),
    MainDocumentLifecycle(super::RendererPageMainDocumentLifecycleOwner),
    ChildDocumentLifecycle(super::RendererPageChildFrameTaskOwner),
    ChildHostLoad(super::RendererPageChildFrameTaskOwner),
    PopupDocumentLifecycle(RendererPagePopupDocumentLifecycleOwner),
    PopupClose(RendererPagePopupCloseOwner),
    ConnectedStyleEvent(RendererPageStylesheetTaskOwner),
    FormNavigation(RendererPageFormNavigationOwner),
    TextTrackDefaultMode(RendererPageTextTrackDefaultModeOwner),
    TextTrackLoad(RendererPageTextTrackLoadOwner),
    ViewTransitionUpdate(RendererPageViewTransitionUpdateOwner),
}

/// One concrete task in the Page-owned DOM-manipulation source.
#[derive(Debug)]
pub(crate) enum RendererPageDomManipulationTask {
    CheckDocumentCompletion(RendererPageMainDocumentTaskOwner),
    BroadcastChannel(RendererPageBroadcastChannelDeliveryTask),
    PromiseRejection(RendererPagePromiseRejectionTask),
    CrashReportInitialization(RendererPageWindowDocumentTaskOwner<WindowExecutionContextIdentity>),
    StorageEvent(RendererPageStorageEventDeliveryTask),
    HashChange(RendererPageHashChangeDeliveryTask),
    ElementToggle(RendererPageElementToggleEventTask),
    FileEntryFileCallback(RendererPageFileEntryFileCallbackTask),
    HtmlFragmentScript(HtmlFragmentScriptTask),
    ScriptPreparationError(RendererPageScriptPreparationErrorTask),
    ObjectResourceSelection(RendererPageObjectResourceSelectionTask),
    ImageLoadEvent(RendererPageImageLoadEventTask),
    ImageDecodeReady {
        root_document: RendererDocumentToken,
        id: ImageDecodeRequestId,
        ready: bool,
    },
    ImageDecodeRejection {
        root_document: RendererDocumentToken,
        id: ImageDecodeRequestId,
    },
    SvgUseEvent(RendererPageSvgUseEvent),
    MainDocumentLifecycle(super::RendererPageMainDocumentLifecycleTask),
    ChildDocumentLifecycle(super::RendererPageChildFrameTask),
    ChildHostLoad(super::RendererPageChildFrameTask),
    PopupDocumentLifecycle(RendererPagePopupDocumentLifecycleTask),
    PopupClose(RendererPagePopupCloseTask),
    ConnectedStyleEvent(RendererPageConnectedStyleEventTask),
    FormNavigation(RendererPageFormNavigationTask),
    TextTrackDefaultMode(RendererPageTextTrackDefaultModeTask),
    TextTrackLoad(RendererPageTextTrackLoadTask),
    ViewTransitionUpdate(RendererPageViewTransitionUpdateTask),
}

impl RendererPageDomManipulationTask {
    pub(crate) const fn owner(&self) -> RendererPageDomManipulationOwner {
        match self {
            Self::CheckDocumentCompletion(owner) => {
                RendererPageDomManipulationOwner::CheckDocumentCompletion(*owner)
            }
            Self::BroadcastChannel(task) => {
                RendererPageDomManipulationOwner::BroadcastChannel(task.owner())
            }
            Self::PromiseRejection(task) => {
                RendererPageDomManipulationOwner::PromiseRejection(task.owner)
            }
            Self::CrashReportInitialization(owner) => {
                RendererPageDomManipulationOwner::CrashReportInitialization(*owner)
            }
            Self::StorageEvent(task) => {
                RendererPageDomManipulationOwner::StorageEvent(task.owner())
            }
            Self::HashChange(task) => RendererPageDomManipulationOwner::HashChange(task.owner()),
            Self::ElementToggle(task) => {
                RendererPageDomManipulationOwner::ElementToggle(task.owner())
            }
            Self::FileEntryFileCallback(task) => {
                RendererPageDomManipulationOwner::FileEntryFileCallback(task.owner())
            }
            Self::HtmlFragmentScript(task) => {
                RendererPageDomManipulationOwner::HtmlFragmentScript(task.owner)
            }
            Self::ScriptPreparationError(task) => {
                RendererPageDomManipulationOwner::ScriptPreparationError(task.owner())
            }
            Self::ObjectResourceSelection(task) => {
                RendererPageDomManipulationOwner::ObjectResourceSelection(task.owner())
            }
            Self::ImageLoadEvent(task) => {
                RendererPageDomManipulationOwner::ImageLoadEvent(task.owner())
            }
            Self::ImageDecodeReady { root_document, .. }
            | Self::ImageDecodeRejection { root_document, .. } => {
                RendererPageDomManipulationOwner::ImageDecode(*root_document)
            }
            Self::SvgUseEvent(task) => RendererPageDomManipulationOwner::SvgUseEvent(*task),
            Self::MainDocumentLifecycle(task) => {
                RendererPageDomManipulationOwner::MainDocumentLifecycle(task.owner)
            }
            Self::ChildDocumentLifecycle(task) => {
                RendererPageDomManipulationOwner::ChildDocumentLifecycle(task.owner())
            }
            Self::ChildHostLoad(task) => {
                RendererPageDomManipulationOwner::ChildHostLoad(task.owner())
            }
            Self::PopupDocumentLifecycle(task) => {
                RendererPageDomManipulationOwner::PopupDocumentLifecycle(task.owner())
            }
            Self::PopupClose(task) => RendererPageDomManipulationOwner::PopupClose(task.owner()),
            Self::ConnectedStyleEvent(task) => {
                RendererPageDomManipulationOwner::ConnectedStyleEvent(task.owner())
            }
            Self::FormNavigation(task) => {
                RendererPageDomManipulationOwner::FormNavigation(task.owner())
            }
            Self::TextTrackDefaultMode(task) => {
                RendererPageDomManipulationOwner::TextTrackDefaultMode(task.owner())
            }
            Self::TextTrackLoad(task) => {
                RendererPageDomManipulationOwner::TextTrackLoad(task.owner())
            }
            Self::ViewTransitionUpdate(task) => {
                RendererPageDomManipulationOwner::ViewTransitionUpdate(task.owner())
            }
        }
    }

    fn is_cancelled(&self) -> bool {
        match self {
            Self::ElementToggle(task) => task.is_cancelled(),
            Self::ObjectResourceSelection(task) => task.is_cancelled(),
            Self::FormNavigation(task) => task.is_cancelled(),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPageSvgUseEvent {
    pub(crate) root_document: RendererDocumentToken,
    pub(crate) element: DomHandle,
    pub(crate) sequence: u64,
}

/// A notification follows its Window realm across in-place document resets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPagePromiseRejectionOwner {
    pub(crate) root_document: RendererDocumentToken,
    pub(crate) execution_context: WindowExecutionContextIdentity,
}

slotmap::new_key_type! {
    pub(crate) struct RendererPagePromiseRejectionTaskId;
}

/// Promise handles stay on the owning ScriptVm. Only the notification ID
/// crosses the shared task route.
#[derive(Debug)]
pub(crate) struct RendererPagePromiseRejectionTask {
    pub(crate) owner: RendererPagePromiseRejectionOwner,
    pub(crate) id: RendererPagePromiseRejectionTaskId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PagePromiseRejectionTurnAction {
    Dispatched,
    AlreadyHandled,
    Retired,
}

/// Semantic result of one selected HTML DOM-manipulation task.
///
/// Scheduler and owner-loop wiring deliberately stop at this family boundary.
/// Adding another DOM-manipulation API extends this enum and the family-local
/// executor without creating another fairness source or central turn variant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PageDomManipulationTurnAction {
    CheckedDocumentCompletion,
    BroadcastChannel(super::PageBroadcastChannelDeliveryTurnAction),
    PromiseRejection(PagePromiseRejectionTurnAction),
    CrashReportInitialization { settled: bool },
    StorageEvent(super::PageStorageEventDeliveryTurnAction),
    HashChange(super::PageHashChangeDeliveryTurnAction),
    ElementToggle(super::PageElementToggleEventTurnAction),
    FileEntryFileCallback(super::PageFileEntryFileCallbackTurnAction),
    HtmlFragmentScript { dispatched: bool },
    ScriptPreparationError(super::PageScriptPreparationErrorTurnAction),
    ObjectResourceSelection(super::PageObjectResourceSelectionTurnAction),
    ImageLoadEvent(super::PageImageLoadEventTurnAction),
    ImageDecode { settled: bool },
    SvgUseEvent { dispatched: bool },
    MainDocumentLifecycle(super::PageMainDocumentLifecycleTurnAction),
    ChildDocumentLifecycle(super::PageChildDocumentLifecycleTurnAction),
    ChildHostLoad(super::PageChildHostLoadTurnAction),
    PopupDocumentLifecycle(super::PagePopupDocumentLifecycleTurnAction),
    PopupClose(super::PagePopupCloseTurnAction),
    ConnectedStyleEvent(PageConnectedStyleEventTurnAction),
    FormNavigation(super::PageFormNavigationTurnAction),
    TextTrackDefaultMode(super::PageTextTrackDefaultModeTurnAction),
    TextTrackLoad(super::PageTextTrackLoadTurnAction),
    ViewTransitionUpdate(super::PageViewTransitionUpdateTurnAction),
}

pub(crate) type PageDomManipulationTurnOutcome =
    PageOwnerTurnOutcome<PageDomManipulationTurnAction>;

/// PageVm-stamped producer capability for the shared DOM-manipulation source.
///
/// API-specific typed senders are derived from this family capability. The
/// atomic PageScriptHost capability set therefore grows by task-source class,
/// not once for every DOM-manipulation API migrated into the same FIFO.
#[derive(Clone, Debug)]
pub(crate) struct RendererPageDomManipulationSender {
    route: RendererPageDomManipulationRoute,
    root_document: RendererDocumentToken,
}

/// Completion tasks posted by one exact Document use the DOM task runner.
#[derive(Clone, Debug)]
pub(crate) struct RendererPageDocumentCompletionSender {
    route: RendererPageDomManipulationRoute,
    owner: RendererPageMainDocumentTaskOwner,
}

impl RendererPageDocumentCompletionSender {
    pub(crate) fn post_check(&self) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::CheckDocumentCompletion(
                self.owner,
            ))
    }
}

impl RendererPageDomManipulationSender {
    pub(super) fn new(
        route: RendererPageDomManipulationRoute,
        root_document: RendererDocumentToken,
    ) -> Self {
        Self {
            route,
            root_document,
        }
    }

    pub(crate) fn bind_document_completion(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> RendererPageDocumentCompletionSender {
        RendererPageDocumentCompletionSender {
            route: self.route.clone(),
            owner: RendererPageMainDocumentTaskOwner::new(self.root_document, owner),
        }
    }

    pub(crate) fn broadcast_channel_delivery(&self) -> RendererPageBroadcastChannelDeliverySender {
        RendererPageBroadcastChannelDeliverySender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn send_svg_use_event(
        &self,
        element: DomHandle,
        sequence: u64,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::SvgUseEvent(
                RendererPageSvgUseEvent {
                    root_document: self.root_document,
                    element,
                    sequence,
                },
            ))
    }

    pub(crate) fn send_image_decode_ready(
        &self,
        id: ImageDecodeRequestId,
        ready: bool,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::ImageDecodeReady {
                root_document: self.root_document,
                id,
                ready,
            })
    }

    pub(crate) fn send_image_decode_rejection(
        &self,
        id: ImageDecodeRequestId,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::ImageDecodeRejection {
                root_document: self.root_document,
                id,
            })
    }

    pub(crate) fn send_crash_report_initialization(
        &self,
        identity: WindowExecutionContextIdentity,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::CrashReportInitialization(
                RendererPageWindowDocumentTaskOwner::new(self.root_document, identity),
            ))
    }

    pub(crate) fn send_promise_rejection(
        &self,
        execution_context: WindowExecutionContextIdentity,
        id: RendererPagePromiseRejectionTaskId,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::PromiseRejection(
                RendererPagePromiseRejectionTask {
                    owner: RendererPagePromiseRejectionOwner {
                        root_document: self.root_document,
                        execution_context,
                    },
                    id,
                },
            ))
    }

    pub(crate) fn storage_event_delivery(&self) -> RendererPageStorageEventDeliverySender {
        RendererPageStorageEventDeliverySender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn hash_change_delivery(&self) -> RendererPageHashChangeDeliverySender {
        RendererPageHashChangeDeliverySender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn element_toggle_event(&self) -> RendererPageElementToggleEventSender {
        RendererPageElementToggleEventSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn file_entry_file_callback(&self) -> RendererPageFileEntryFileCallbackSender {
        RendererPageFileEntryFileCallbackSender::new(self.route.clone(), self.root_document)
    }
    pub(crate) fn send_html_fragment_script(
        &self,
        target: WindowDocumentTaskTarget,
        stream: u64,
        kind: HtmlFragmentScriptTaskKind,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::HtmlFragmentScript(
                HtmlFragmentScriptTask {
                    owner: RendererPageWindowDocumentTaskOwner::new(self.root_document, target),
                    stream,
                    kind,
                },
            ))
    }

    pub(crate) fn script_preparation_error(&self) -> RendererPageScriptPreparationErrorSender {
        RendererPageScriptPreparationErrorSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn object_resource_selection(&self) -> RendererPageObjectResourceSelectionSender {
        RendererPageObjectResourceSelectionSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn image_load_event(&self) -> RendererPageImageLoadEventSender {
        RendererPageImageLoadEventSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn main_document_lifecycle(&self) -> super::RendererPageMainDocumentLifecycleSender {
        super::RendererPageMainDocumentLifecycleSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn send_child_document_lifecycle(
        &self,
        target: super::RendererPageChildDocumentLifecycleTarget,
    ) -> Result<(), super::child_frame_task::RendererPageChildFrameTaskRouteClosed> {
        debug_assert!(!matches!(
            target.action(),
            crate::frame_owner_model::FrameDocumentLifecycleAction::Interactive(_)
        ));
        self.route
            .send(RendererPageDomManipulationTask::ChildDocumentLifecycle(
                super::RendererPageChildFrameTask::new(
                    super::RendererPageChildFrameTaskOwner::new(
                        self.root_document,
                        super::RendererPageChildFrameTaskTarget::DocumentLifecycle(target),
                    ),
                ),
            ))
            .map_err(|_| super::child_frame_task::RendererPageChildFrameTaskRouteClosed)
    }

    pub(crate) fn send_child_host_load(
        &self,
        target: super::RendererPageChildHostLoadTarget,
    ) -> Result<(), super::child_frame_task::RendererPageChildFrameTaskRouteClosed> {
        self.route
            .send(RendererPageDomManipulationTask::ChildHostLoad(
                super::RendererPageChildFrameTask::new(
                    super::RendererPageChildFrameTaskOwner::new(
                        self.root_document,
                        super::RendererPageChildFrameTaskTarget::HostLoad(target),
                    ),
                ),
            ))
            .map_err(|_| super::child_frame_task::RendererPageChildFrameTaskRouteClosed)
    }

    pub(crate) fn popup_document_lifecycle(&self) -> RendererPagePopupDocumentLifecycleSender {
        RendererPagePopupDocumentLifecycleSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn popup_close(&self) -> RendererPagePopupCloseSender {
        RendererPagePopupCloseSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn form_navigation(&self) -> RendererPageFormNavigationSender {
        RendererPageFormNavigationSender::new(self.route.clone(), self.root_document)
    }
    pub(crate) fn text_track_default_mode(&self) -> RendererPageTextTrackDefaultModeSender {
        RendererPageTextTrackDefaultModeSender::new(self.route.clone(), self.root_document)
    }

    pub(crate) fn view_transition_update(&self) -> RendererPageViewTransitionUpdateSender {
        RendererPageViewTransitionUpdateSender::new(self.route.clone(), self.root_document)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RendererPageDomManipulationRoute {
    task_route: OwnerReadyTaskRoute<DomManipulationQueueEntry, RendererPageTaskReadySignal>,
}

#[derive(Debug)]
enum DomManipulationQueueEntry {
    Task(ReadyPageTask<RendererPageDomManipulationTask>),
    PopupCloseMarker {
        _close: Arc<RendererPageDeferredPopupClose>,
    },
}

impl DomManipulationQueueEntry {
    fn task(&self) -> Option<&ReadyPageTask<RendererPageDomManipulationTask>> {
        match self {
            Self::Task(task) => Some(task),
            Self::PopupCloseMarker { .. } => None,
        }
    }
}

impl RendererPageDomManipulationRoute {
    pub(crate) fn send(
        &self,
        task: RendererPageDomManipulationTask,
    ) -> Result<(), RendererPageDomManipulationRouteClosed> {
        self.task_route
            .send_and_signal_if_newly_ready(DomManipulationQueueEntry::Task(ReadyPageTask::new(
                task,
            )))
            .map_err(|_| RendererPageDomManipulationRouteClosed)
    }

    pub(crate) fn defer_popup_close(&self, close: &Arc<RendererPageDeferredPopupClose>) {
        self.task_route
            .enqueue_after_pending(DomManipulationQueueEntry::PopupCloseMarker {
                _close: Arc::clone(close),
            });
    }

    #[cfg(test)]
    pub(super) fn same_route_as(&self, other: &Self) -> bool {
        self.task_route.same_route_as(&other.task_route)
    }

    pub(super) fn storage_event_source(&self) -> moli_web_storage::WebStorageEventSource {
        moli_web_storage::WebStorageEventSource::new(self.task_route.shared_identity())
    }

    fn same_source_as(&self, source: &RendererPageDomManipulationSource) -> bool {
        self.task_route.same_source_as(&source.source)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPageDomManipulationRouteClosed;

/// Unique consumer for the Page's HTML DOM-manipulation task source.
#[derive(Debug)]
pub(crate) struct RendererPageDomManipulationSource {
    source: OwnerReadyTaskSource<DomManipulationQueueEntry, RendererPageTaskReadySignal>,
}

impl RendererPageDomManipulationSource {
    pub(crate) fn has_document_lifecycle_task(
        &mut self,
        is_current: impl Fn(RendererPageDomManipulationOwner) -> bool,
    ) -> bool {
        self.source.has_matching_task(|entry| {
            let Some(ready) = entry.task() else {
                return false;
            };
            matches!(
                ready.value(),
                RendererPageDomManipulationTask::CheckDocumentCompletion(_)
                    | RendererPageDomManipulationTask::MainDocumentLifecycle(_)
                    | RendererPageDomManipulationTask::ChildDocumentLifecycle(_)
                    | RendererPageDomManipulationTask::ChildHostLoad(_)
            ) && is_current(ready.value().owner())
        })
    }

    /// Remove cancelled task closures and reached popup close markers.
    ///
    /// Element toggle coalescing cancels and reposts at the tail, matching the
    /// HTML algorithm. Cancellation is queue maintenance, not a browser task:
    /// no ready descriptor, fairness charge, output, or microtask checkpoint is
    /// produced for the cancelled closure.
    fn retire_completed_fronts(&mut self) {
        while self.source.front().is_some_and(|entry| {
            entry
                .task()
                .is_none_or(|ready| ready.value().is_cancelled())
        }) {
            let _ = self.source.pop_front();
        }
    }

    pub(crate) fn new(owner_wake: RendererOwnerWakeSender) -> Self {
        Self {
            source: OwnerReadyTaskSource::new(RendererPageTaskReadySignal::new(
                owner_wake,
                RendererOwnerWakeSource::DomManipulationTask,
            )),
        }
    }

    pub(crate) fn route(&self) -> RendererPageDomManipulationRoute {
        RendererPageDomManipulationRoute {
            task_route: self.source.route(),
        }
    }

    pub(crate) fn next_ready_metadata(&mut self) -> Option<RendererPageTaskReadyMetadata> {
        self.retire_completed_fronts();
        self.source
            .front()
            .and_then(DomManipulationQueueEntry::task)
            .map(ReadyPageTask::metadata)
    }

    pub(crate) fn next_ready_owner(&mut self) -> Option<RendererPageDomManipulationOwner> {
        self.retire_completed_fronts();
        self.source
            .front()
            .and_then(DomManipulationQueueEntry::task)
            .map(|ready| ready.value().owner())
    }

    /// Whether this stable source still owns any visible task payload.
    pub(crate) fn has_ready_task(&mut self) -> bool {
        self.retire_completed_fronts();
        self.source.front().is_some()
    }

    pub(crate) fn pop_front(
        &mut self,
    ) -> Option<(
        RendererPageTaskReadyMetadata,
        RendererPageDomManipulationTask,
    )> {
        self.retire_completed_fronts();
        let DomManipulationQueueEntry::Task(task) = self.source.pop_front()? else {
            unreachable!("popup close markers are retired at the front");
        };
        Some(task.into_parts())
    }

    pub(crate) fn clear(&mut self) {
        self.source.clear_local();
    }

    pub(crate) fn route_matches(&self, route: &RendererPageDomManipulationRoute) -> bool {
        route.same_source_as(self)
    }
}
