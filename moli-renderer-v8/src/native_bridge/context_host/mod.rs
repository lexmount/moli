use super::{NativeDomHostId, bridge::NativeDomBridge, history_queue::HistoryQueueState};
use crate::SharedWebStorageStore;
mod session_history;
use crate::{
    network::context::DocumentResourceLoaderRegistry,
    {
        broadcast_channel_runtime::SharedBroadcastChannelRegistry,
        context_bootstrap::{SharedStorageBucketStore, WeakIndexedDbManager},
        custom_elements::{
            CustomElementReactionCoordinator, CustomElementRegistryAssociation,
            CustomElementRegistryKey, CustomElementRegistryKind, CustomElementStore,
            RegistryAssociationRetarget,
        },
        document_runtime::{DocumentRuntime, DomHandle, EventTargetHandle},
        document_script_scheduler::{
            FrameDocumentScriptSchedulerStore, FrameParserClassicScriptRunnerStore,
            FrameParserDeferredScriptOrderStore,
        },
        frame_owner_model::{
            FrameDocumentImageLoadEventBinding, FrameDocumentMediaLoadDelayBinding,
            FrameDocumentTaskOwner, FrameOwnerStore, MainDocumentImageLoadDelayBinding,
            MainDocumentMediaLoadDelayBinding,
        },
        message_port_runtime::SharedMessagePortRegistry,
        native_bridge::{bindings::NativeBridgeBindings, element::ClientRect},
        observer_runtime::{ObserverStore, ObserverStoreAccessToken},
        page_task_queue::RendererResourceCompletionSender,
        runtime::{
            RendererBrowserContextRuntime, RendererDocumentLifecycleJournalHandle,
            RendererPageContextCancelReceiver, SharedRendererBackendNodeRegistry,
        },
        script_provenance::CompiledStringProvenance,
        shared_worker_runtime::SharedWorkerClientEndpointOwner,
        style_engine::MoliStyleEngine,
        types::{
            BroadcastChannelId, DedicatedWorkerId, ImageRequestKey, MessagePortId,
            NetworkBodySourceId, PendingSubresourceAuthState, PendingSubresourceFetchState,
            PendingSubresourceResponseState, PendingWebSocketResponseState,
            RunningSubresourceFetchState, StreamingSubresourceFetchState,
        },
    },
};
#[cfg(test)]
use crate::{
    runtime::{
        RendererPendingDownloadActivation, RendererPendingFileChooserActivation,
        RendererPendingPopupActivation,
    },
    types::{PendingSubresourceContinueEvent, PendingSubresourceFetchInfo},
};
use hashlink::LinkedHashMap;
use indexmap::IndexMap;
use moli_shared_worker::SharedWorkerClientOwnerId;
pub(crate) use session_history::HistoryBinding;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    ops::{Deref, DerefMut},
    rc::{Rc, Weak},
};
use url::Url;
use widestring::U16String;

pub(crate) use self::resource_timing::SharedResourceTimingBufferRegistry;

mod activity;
mod blob_navigation;
mod bridge_install;
mod broadcast_channels;
mod canvas_resources;
mod child_documents;
mod child_dynamic_scripts;
mod child_events;
mod child_frame_navigation;
mod child_frame_runtime;
mod child_runtime_script_order;
use crate::resource::decode_budget;
mod document_parser_owner;
pub(crate) mod svg_smil;
pub(crate) use child_frame_runtime::install_child_window_proxy_access_check_handlers;
pub(crate) use child_frame_runtime::{
    cross_origin_location_replace_function, install_synthetic_window_access_check_handlers,
    synthetic_window_context_can_access,
};
mod child_frame_snapshots;
mod child_frames;
mod close_watchers;
#[cfg(feature = "devtools")]
pub(crate) use close_watchers::RegisteredCloseWatcher;
mod core;
mod dialogs;
mod document_domain;
pub(crate) use document_domain::DocumentDomainSetOutcome;
mod document_script_ready_inputs;
#[cfg(feature = "devtools")]
mod dom_debugger;
#[cfg(not(feature = "devtools"))]
#[path = "dom_debugger_disabled.rs"]
mod dom_debugger;
mod element_toggle_events;
mod event_callbacks;
mod file_chooser;
mod file_entry_file_callbacks;
mod file_reading_tasks;
mod focus;
mod node_adoption;
pub(crate) use focus::SequentialFocusStartingPoint;
mod frame_document_ready_routes;
mod hash_changes;
mod host_environment;
mod host_loads;
mod html_serialization;
mod image_decodes;
pub(in crate::native_bridge) use image_decodes::reject_image_decode;
mod image_documents;
pub(crate) use image_documents::{NavigationImageDocumentCompletion, NavigationImageDocumentLoad};
mod image_loads;
mod input_images;
pub(crate) use input_images::InputImageRequestId;
mod image_resources;
mod object_resource_selections;
mod script_preparation_errors;
pub(crate) use image_resources::{
    CssImageDecodeCompletion, CssImagePaintSnapshot, CssImageResourceAdmission,
    CssImageResourceRequestIdentity, DecodedImageContent, ImageResponseDescriptor,
    ScannedImagePreloadAdmission,
};
mod indexed_db_tasks;
mod interaction_batch;
pub(crate) use interaction_batch::PendingScrollObservableEffects;
mod canvas_blob_serialization_tasks;
mod device_sensor_tasks;
mod font_loading;
mod font_loading_tasks;
mod intersection_observer_tasks;
mod layout;
pub(crate) use layout::LayoutQueryMode;
mod layout_snapshot;
#[cfg(feature = "devtools")]
pub(crate) use layout_snapshot::PublishedFrameGeometry;
mod animation_frames;
mod layout_state;
mod live_ranges;
mod main_document_lifecycle;
mod media_element_events;
mod media_loads;
mod media_playback;
mod media_queries;
#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
mod media_source_playback;
mod misc_platform_api_tasks;
#[cfg(feature = "molio")]
mod pinch_zoom;
mod realtime_layout;
#[cfg(feature = "molio")]
pub(crate) use pinch_zoom::PinchZoom;
mod rendering_environment;
mod rendering_events;
mod rendering_scheduler;
pub(crate) use rendering_events::RenderingEventPhase;
#[cfg(feature = "devtools")]
mod screencast_paint;
mod video_frame_callbacks;
#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
mod video_playback;
mod webrtc_tasks;
mod webtransport_tasks;
pub(crate) use media_loads::PendingMediaLoadTerminalFollowup;
pub(crate) use realtime_layout::LayoutPublicationRequest;
#[cfg(feature = "devtools")]
pub use screencast_paint::RendererScreencastPaintSession;
mod text_track_loads;
pub(crate) use text_track_loads::{
    PendingMediaCanPlayFollowup, PendingMediaTextTrackGateRegistration,
    PendingTextTrackLoadTerminal, PendingTextTrackLoadTerminalFollowup,
};
mod history_updates;
#[cfg(feature = "devtools")]
mod input_boundary;
mod message_ports;
mod messages;
mod module_owner_tasks;
#[cfg(feature = "devtools")]
pub(crate) use input_boundary::{BoundaryOrigin, BoundaryTransition};
#[cfg(feature = "devtools")]
mod mouse_click;
#[cfg(feature = "devtools")]
mod wheel_targets;
#[cfg(feature = "devtools")]
pub(crate) use mouse_click::common_flat_tree_ancestor;
#[cfg(feature = "devtools")]
pub(crate) use mouse_click::{HoverSample, MouseReleaseFollowUp};
mod long_tasks;
mod navigation;
mod navigation_permissions;
mod navigator_overrides;
mod page_swap;
mod permissions;
mod pointer_capture;
#[cfg(feature = "devtools")]
pub(crate) use pointer_capture::PointerCaptureDispatchEvent;
mod popups;
mod range_records;
mod resource_loading;
mod resource_timing;
mod storage_tasks;
mod value_ranges;
pub(crate) use resource_timing::ResourceTimingBufferId;
mod render_blocking_expect;
mod rendering_updates;
pub(crate) use rendering_updates::PostParseAutofocusAdmission;
mod runtime_bindings;
mod runtime_observable;
mod security_policy;

mod document_editing;
mod selection_records;
mod service_workers;
pub(crate) use service_workers::{ServiceWorkerWindowOwner, ServiceWorkerWindowRequestContext};
mod bitmap_tasks;
mod document_execution_context;
mod font_face_loads;
mod form_navigations;
mod shared_workers;
mod signal_bridge;
mod storage_events;
mod stylesheet_lifecycle;
mod stylesheet_subresource_loads;
mod svg_load;
mod svg_use;
pub(crate) use svg_use::SvgUseLoad;
mod traversal_state;
mod user_activation;
mod user_interaction_tasks;
mod view_transition_updates;
pub(crate) mod visual_resource_generation;
mod web_locks_tasks;
mod web_storage;
mod webcrypto_tasks;
mod websockets;
mod window_document_tasks;
pub(crate) use window_document_tasks::WindowTaskLedger;
mod window_execution_context;
mod window_security_tokens;
mod window_world;
pub(crate) use window_security_tokens::{
    WindowAccessOrigin, WindowOriginKey, WindowSecurityOrigin, window_contexts_allow_access,
};
mod workers;
pub(crate) use window_security_tokens::DocumentDomainState;
pub(crate) use window_security_tokens::set_window_security_token;

#[cfg(test)]
pub(crate) use crate::window_document_identity::LightweightPopupDocumentId;
pub(crate) use crate::window_document_identity::{
    LightweightPopupDocumentOwner, LightweightPopupLocalWindowId, WindowDocumentOwner,
};
use crate::{
    frame_owner_model::FrameDocumentLoadDeliveryTask, runtime::ServiceWorkerControlState,
    service_worker_runtime::ServiceWorkerClientId,
};
pub(crate) use bridge_install::PageScriptHostBridgeRef;
pub(crate) use child_documents::{
    ChildDocumentFetch, ChildDocumentLoadApplication, ChildDocumentLoadBodyActivity,
};
use child_documents::{ChildDocumentParserStore, PendingChildDocumentNavigation};
use child_frame_runtime::ChildWindowProxyRecords;
pub(crate) use child_frame_runtime::caller_can_access_window;
#[cfg(feature = "devtools")]
pub(crate) use child_frame_runtime::inspector_window_context_id;
pub(crate) use child_frame_runtime::{
    cross_origin_lightweight_popup_id, is_cross_origin_location_proxy,
    is_cross_origin_top_window_proxy, is_cross_origin_window_proxy,
    throw_cross_origin_location_security_error, throw_cross_origin_type_error,
};
#[cfg(feature = "devtools")]
pub(crate) use child_frame_snapshots::DetachedChildBrowsingContextDocumentSnapshot;
pub(crate) use child_frame_snapshots::{
    ChildBrowsingContextFrameSnapshot, ChildBrowsingContextSnapshot,
};
use child_frames::ChildBrowsingContextEntry;
pub(in crate::native_bridge::context_host) use child_frames::ChildParserClassicScriptCandidate;
pub(crate) use child_frames::NestedHistoryStore;
pub(crate) use document_execution_context::DocumentExecutionContext;
pub(crate) use event_callbacks::{EventCallbackId, PreparedEventCallback};
pub(crate) use host_loads::ChildFrameAttachmentSnapshot;
#[cfg(test)]
use host_loads::ChildFrameNavigationSnapshot;
use indexed_db_tasks::IndexedDbContextState;
use messages::QueuedWindowMessage;
pub(crate) use messages::{
    PendingWindowMessage, PendingWindowMessageEndpoint, PendingWindowMessageSource,
};
pub(crate) use moli_page_types::{
    NavigationActivationSeed, NavigationHistoryEntryId, NavigationHistoryEntrySeed,
    NavigationHistorySerializedEntry,
};
pub(crate) use moli_session_history::{NavigationHistoryDocumentId, NavigationHistoryEntryKey};
pub(crate) use navigation::{
    LocationNavigationSource, PendingLocationNavigation, PendingLocationNavigationKind,
    PendingTopLevelNavigation,
};
pub(crate) use popups::{
    LightweightPopupClassicScriptFetchTarget, LightweightPopupDocumentFetchTarget,
    LightweightPopupNavigationTaskToken, PopupClassicScriptLoadApplication,
    PopupDocumentLoadApplication, PopupDocumentLoadBodyActivity, PopupDocumentParserCompletion,
    active_lightweight_popup_id, defer_active_lightweight_popup_restore,
    enter_active_lightweight_popup_scope, enter_top_level_lightweight_popup_scope,
    lightweight_popup_id_from_window, restore_active_lightweight_popup_scope,
    restore_deferred_active_lightweight_popup_scope_if_present,
};
pub(crate) use range_records::{RangeBoundarySide, RangeRecordHandle};
pub(crate) use runtime_observable::{
    PendingRuntimeObservableConsoleSourceEvent, RuntimeObservableContextToken,
    current_runtime_observable_context_token, install_runtime_observable_context_token_for_context,
};
pub(crate) use selection_records::{
    DocumentSelectionSnapshot, SelectionBoundaryRole, SelectionBoundarySnapshot,
    SelectionRecordHandle,
};
use websockets::WebSocketConnectionState;
pub(crate) use window_execution_context::{
    DetachedWindowFetchContext, WindowEnvironmentSettings, WindowExecutionContextAccessPolicy,
    WindowExecutionContextBinding, WindowExecutionContextIdentity, WindowExecutionContextOwner,
    WindowFetchContext, WindowOperationReceiver, WindowTaskTarget,
};
use window_execution_context::{
    WindowExecutionContextRealmRecords, WindowExecutionContextRealmRegistration,
};
#[cfg(test)]
pub(crate) use window_world::install_isolated_window_world_for_context;
pub(crate) use window_world::{
    IsolatedWindowWorld, IsolatedWindowWorldId, PrebootstrappedIsolatedWindowContext,
    PrebootstrappedWindowContexts, WindowEventAccess, install_isolated_window_world_definition,
    isolated_window_world_for_context, remember_isolated_window_context,
    window_context_in_wrapper_world, window_event_access, window_in_wrapper_world,
};
use workers::WorkerConnectionState;
pub(crate) use workers::WorkerOwnerScope;

pub(crate) struct PrebootstrappedChildDefaultContext {
    pub(crate) frame_id: String,
    pub(crate) local_window_id: crate::frame_owner_model::LocalWindowId,
    pub(crate) runtime: crate::script_vm::WindowRealmRuntime,
}

impl std::ops::Deref for PrebootstrappedChildDefaultContext {
    type Target = crate::script_vm::WindowRealmRuntimeState;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

pub(crate) type SharedPrebootstrappedChildDefaultContexts =
    Rc<RefCell<PrebootstrappedWindowContexts>>;
pub(crate) type WeakPrebootstrappedChildDefaultContexts =
    Weak<RefCell<PrebootstrappedWindowContexts>>;

pub(crate) use popups::realm::SharedPopupDefaultContexts;

#[derive(Clone)]
struct WindowDefaultContextBootstrapConfig {
    host: Weak<RefCell<PageScriptHost>>,
    pending_contexts: WeakPrebootstrappedChildDefaultContexts,
    popup_contexts: popups::realm::WeakPopupDefaultContexts,
    resource_owner_id: crate::resource_owner::ResourceOwnerId,
    promise_reject_dispatch: crate::script_vm::PromiseRejectDispatchSlot,
    inspector: crate::script_vm::ChildInspectorContextRegistrar,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct RuntimeBindingExecutionContext {
    local_window_id: crate::frame_owner_model::LocalWindowId,
    context_token: RuntimeObservableContextToken,
}

impl RuntimeBindingExecutionContext {
    pub(crate) fn new(
        local_window_id: crate::frame_owner_model::LocalWindowId,
        context_token: RuntimeObservableContextToken,
    ) -> Self {
        Self {
            local_window_id,
            context_token,
        }
    }

    pub(crate) fn local_window_id(self) -> crate::frame_owner_model::LocalWindowId {
        self.local_window_id
    }

    pub(crate) fn context_token(self) -> RuntimeObservableContextToken {
        self.context_token
    }

    pub(crate) fn binding_call_source_identity(
        self,
    ) -> crate::protocol_types::RuntimeBindingCallSourceIdentity {
        crate::protocol_types::RuntimeBindingCallSourceIdentity::new(
            self.local_window_id.0,
            self.context_token.as_u64(),
        )
    }
}

pub(crate) struct BroadcastChannelWrapperEntry {
    pub(crate) identity: WindowExecutionContextIdentity,
    pub(crate) context: v8::Global<v8::Context>,
    pub(crate) wrapper: v8::Global<v8::Object>,
}

pub(crate) struct MessagePortWrapperEntry {
    pub(crate) identity: WindowExecutionContextIdentity,
    pub(crate) context: v8::Global<v8::Context>,
    pub(crate) wrapper: v8::Global<v8::Object>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum OwnerDispatchScope {
    Top,
    Child(DomHandle),
    LightweightPopup(u64),
}

pub(crate) struct OwnerDispatchRestore<'s> {
    previous_child: v8::Local<'s, v8::Value>,
    previous_popup: v8::Local<'s, v8::Value>,
}

/// Exact Document plus the Window dispatch address used by a queued task.
///
/// A `WindowDocumentOwner` alone is not enough for child frames and
/// lightweight popups: the dispatch scope is the stable address needed to
/// resolve the target realm and DOM handle after scheduler admission.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct WindowDocumentTaskTarget {
    owner: WindowDocumentOwner,
    dispatch_scope: OwnerDispatchScope,
}

impl WindowDocumentTaskTarget {
    pub(crate) const fn new(
        owner: WindowDocumentOwner,
        dispatch_scope: OwnerDispatchScope,
    ) -> Self {
        Self {
            owner,
            dispatch_scope,
        }
    }

    pub(crate) const fn owner(self) -> WindowDocumentOwner {
        self.owner
    }

    pub(crate) const fn dispatch_scope(self) -> OwnerDispatchScope {
        self.dispatch_scope
    }
}

/// Network requests use the same exact Document address as queued Window
/// tasks. Keep the domain name as an alias at network call sites; authority is
/// supplied by the enclosing request type, not by duplicating identity state.
pub(crate) type WindowDocumentNetworkRequestIdentity = WindowDocumentTaskTarget;

impl From<WorkerOwnerScope> for OwnerDispatchScope {
    fn from(owner: WorkerOwnerScope) -> Self {
        match owner {
            WorkerOwnerScope::Top => Self::Top,
            WorkerOwnerScope::Child(handle) => Self::Child(handle),
            WorkerOwnerScope::LightweightPopup(popup_id) => Self::LightweightPopup(popup_id),
        }
    }
}

impl OwnerDispatchScope {
    pub(crate) fn child_window(self) -> Option<DomHandle> {
        match self {
            Self::Child(handle) => Some(handle),
            Self::Top | Self::LightweightPopup(_) => None,
        }
    }

    pub(crate) fn enter<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> OwnerDispatchRestore<'s> {
        let previous_child = match self {
            Self::Top | Self::LightweightPopup(_) => {
                crate::native_bridge::enter_active_child_window_scope(scope, None)
            }
            Self::Child(handle) => {
                crate::native_bridge::enter_active_child_window_scope(scope, Some(handle))
            }
        };
        let previous_popup = match self {
            Self::Top | Self::Child(_) => {
                crate::native_bridge::enter_top_level_lightweight_popup_scope(scope)
            }
            Self::LightweightPopup(popup_id) => {
                crate::native_bridge::enter_active_lightweight_popup_scope(scope, popup_id)
            }
        };
        OwnerDispatchRestore {
            previous_child,
            previous_popup,
        }
    }

    pub(crate) fn defer_restore<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        previous: OwnerDispatchRestore<'s>,
    ) {
        match self {
            Self::Top | Self::Child(_) => {
                crate::native_bridge::defer_active_lightweight_popup_restore(
                    scope,
                    previous.previous_popup,
                );
                crate::native_bridge::defer_active_child_window_restore(
                    scope,
                    previous.previous_child,
                );
            }
            Self::LightweightPopup(_) => {
                crate::native_bridge::defer_active_child_window_restore(
                    scope,
                    previous.previous_child,
                );
                crate::native_bridge::defer_active_lightweight_popup_restore(
                    scope,
                    previous.previous_popup,
                );
            }
        }
    }

    pub(crate) fn restore<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        previous: OwnerDispatchRestore<'s>,
    ) {
        match self {
            Self::Top | Self::Child(_) => {
                crate::native_bridge::restore_active_lightweight_popup_scope(
                    scope,
                    previous.previous_popup,
                );
                crate::native_bridge::restore_active_child_window_scope(
                    scope,
                    previous.previous_child,
                );
            }
            Self::LightweightPopup(_) => {
                crate::native_bridge::restore_active_child_window_scope(
                    scope,
                    previous.previous_child,
                );
                crate::native_bridge::restore_active_lightweight_popup_scope(
                    scope,
                    previous.previous_popup,
                );
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImageLoadEventId(u64);

impl ImageLoadEventId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ImageDecodeRequestId(u64);

impl ImageDecodeRequestId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PendingImageDecodeRequestState {
    PendingMicrotask,
    PendingLoad,
    Decoding(ImageLoadEventId),
}

struct PendingImageDecodeRequest {
    id: ImageDecodeRequestId,
    relevant_context: WindowExecutionContextBinding,
    resolver: v8::Global<v8::PromiseResolver>,
    source: Option<ImageDecodeSource>,
    state: PendingImageDecodeRequestState,
}

/// Identity captured by decode(). A missing source still has a promise and
/// a position in the microtask queue, but cannot acquire a later request.
struct ImageDecodeSource {
    element: DomHandle,
    owner_document_handle: DomHandle,
    element_owner: FrameDocumentTaskOwner,
    request_key: ImageRequestKey,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ImageDecodeRetirementOutcome {
    queued_count: usize,
    rejected_count: usize,
    dropped_context_count: usize,
}

impl ImageDecodeRetirementOutcome {
    pub(crate) fn queued_count(self) -> usize {
        self.queued_count
    }

    pub(crate) fn rejected_count(self) -> usize {
        self.rejected_count
    }

    pub(crate) fn dropped_context_count(self) -> usize {
        self.dropped_context_count
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct MediaLoadSequenceId(u64);

impl MediaLoadSequenceId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct TextTrackLoadSequenceId(u64);

impl TextTrackLoadSequenceId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

/// The exact parser transaction delayed by a resource. This is independent of
/// the LocalWindow that owns the resource and its completion tasks.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PendingMediaLoadDelay {
    Main(MainDocumentMediaLoadDelayBinding),
    Child(FrameDocumentMediaLoadDelayBinding),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingMediaLoadSequence {
    id: MediaLoadSequenceId,
    selection_id: MediaLoadSequenceId,
    owner_document_handle: DomHandle,
    load_delay: Option<PendingMediaLoadDelay>,
    delaying_load_event: bool,
    task_target: WindowTaskTarget,
    task_document_handle: DomHandle,
    network_state: PendingMediaLoadNetworkState,
    event_state: PendingMediaLoadEventState,
    resource_fetched: bool,
    child_sources: Option<MediaSourceCursor>,
    pending_text_track_count: usize,
    canplay_waiting_for_text_tracks: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MediaSourceCursor {
    // The cursor is immediately after this node, or before the first child.
    pub(crate) before: Option<DomHandle>,
    pub(crate) candidate: Option<DomHandle>,
    pub(crate) can_continue: bool,
}

pub(crate) struct SelectedMediaSource {
    pub(crate) request_url: url::Url,
    pub(crate) original_input: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PendingMediaLoadEventState {
    BeforeLoadStart,
    AfterLoadStart,
    TerminalFollowupQueued,
    TerminalFollowupDispatched,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PendingMediaLoadNetworkState {
    Unbound,
    Pending(u64),
    Ready,
    PolicySkipped,
    Failed,
    WaitingForSource,
    PreloadDeferred,
}

impl PendingMediaLoadSequence {
    pub(crate) fn new(
        id: MediaLoadSequenceId,
        owner_document_handle: DomHandle,
        task_target: WindowTaskTarget,
        task_document_handle: DomHandle,
        load_delay: Option<PendingMediaLoadDelay>,
    ) -> Self {
        Self {
            id,
            selection_id: id,
            owner_document_handle,
            load_delay,
            delaying_load_event: true,
            task_target,
            task_document_handle,
            network_state: PendingMediaLoadNetworkState::Unbound,
            event_state: PendingMediaLoadEventState::BeforeLoadStart,
            resource_fetched: false,
            child_sources: None,
            pending_text_track_count: 0,
            canplay_waiting_for_text_tracks: false,
        }
    }

    pub(crate) fn id(self) -> MediaLoadSequenceId {
        self.id
    }

    pub(crate) fn selection_id(self) -> MediaLoadSequenceId {
        self.selection_id
    }

    pub(crate) fn loadstart_dispatched(self) -> bool {
        self.event_state != PendingMediaLoadEventState::BeforeLoadStart
    }

    pub(crate) fn child_sources(self) -> Option<MediaSourceCursor> {
        self.child_sources
    }

    pub(crate) fn waiting_for_source(self) -> bool {
        self.network_state == PendingMediaLoadNetworkState::WaitingForSource
    }

    pub(crate) fn preload_deferred(self) -> bool {
        self.network_state == PendingMediaLoadNetworkState::PreloadDeferred
    }

    pub(crate) fn can_defer_fetch(self) -> bool {
        matches!(
            self.network_state,
            PendingMediaLoadNetworkState::Unbound | PendingMediaLoadNetworkState::WaitingForSource
        )
    }

    pub(crate) fn resource_fetched(self) -> bool {
        self.resource_fetched
    }

    pub(crate) fn owner_document_handle(self) -> DomHandle {
        self.owner_document_handle
    }

    pub(crate) fn load_delay(self) -> Option<PendingMediaLoadDelay> {
        self.load_delay
    }

    pub(crate) fn task_target(self) -> WindowTaskTarget {
        self.task_target
    }

    pub(crate) fn network_request_id(self) -> Option<u64> {
        match self.network_state {
            PendingMediaLoadNetworkState::Pending(internal_id) => Some(internal_id),
            PendingMediaLoadNetworkState::Unbound
            | PendingMediaLoadNetworkState::Ready
            | PendingMediaLoadNetworkState::PolicySkipped
            | PendingMediaLoadNetworkState::Failed
            | PendingMediaLoadNetworkState::WaitingForSource
            | PendingMediaLoadNetworkState::PreloadDeferred => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PendingTextTrackLoadNetworkState {
    Unbound,
    Pending(u64),
    Ready(String),
    FetchFailed,
    PolicySkipped,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingTextTrackLoadSequence {
    id: TextTrackLoadSequenceId,
    owner_document_handle: DomHandle,
    media_handle: DomHandle,
    target: WindowDocumentTaskTarget,
    source: String,
    network_state: PendingTextTrackLoadNetworkState,
    terminal_followup_queued: bool,
}

impl PendingTextTrackLoadSequence {
    pub(crate) fn new(
        id: TextTrackLoadSequenceId,
        owner_document_handle: DomHandle,
        media_handle: DomHandle,
        target: WindowDocumentTaskTarget,
        source: String,
    ) -> Self {
        Self {
            id,
            owner_document_handle,
            media_handle,
            target,
            source,
            network_state: PendingTextTrackLoadNetworkState::Unbound,
            terminal_followup_queued: false,
        }
    }

    pub(crate) fn id(&self) -> TextTrackLoadSequenceId {
        self.id
    }

    pub(crate) fn owner_document_handle(&self) -> DomHandle {
        self.owner_document_handle
    }

    pub(crate) fn media_handle(&self) -> DomHandle {
        self.media_handle
    }

    pub(crate) fn target(&self) -> WindowDocumentTaskTarget {
        self.target
    }

    pub(crate) fn source(&self) -> &str {
        &self.source
    }

    pub(crate) fn has_failure_terminal(&self) -> bool {
        self.network_state == PendingTextTrackLoadNetworkState::FetchFailed
    }

    pub(crate) fn network_request_id(&self) -> Option<u64> {
        match self.network_state {
            PendingTextTrackLoadNetworkState::Pending(internal_id) => Some(internal_id),
            PendingTextTrackLoadNetworkState::Unbound
            | PendingTextTrackLoadNetworkState::Ready(_)
            | PendingTextTrackLoadNetworkState::FetchFailed
            | PendingTextTrackLoadNetworkState::PolicySkipped => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingMediaTextTrackGate {
    media_handle: DomHandle,
    media_sequence: MediaLoadSequenceId,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PendingImageLoadEventOwner {
    Main(MainDocumentImageLoadDelayBinding),
    Child(FrameDocumentImageLoadEventBinding),
}

#[derive(Clone, Debug)]
pub(crate) struct PendingImageLoadEvent {
    id: ImageLoadEventId,
    owner_document_handle: DomHandle,
    target: WindowDocumentTaskTarget,
    owner: PendingImageLoadEventOwner,
    request_initiator_type: crate::types::SubresourceRequestInitiatorType,
    resource_timing_initiator_type: &'static str,
    request_key: Option<ImageRequestKey>,
    resource_timing_initiator: crate::context_bootstrap::ResourceTimingInitiator,
    network_state: PendingImageLoadNetworkState,
    terminal_followup_queued: bool,
    environment_update: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PendingImageLoadNetworkState {
    Unbound,
    Deferred,
    Pending(u64),
    DecodeQueued(PendingImageLoadTerminalSource),
    Ready(PendingImageLoadTerminalSource),
    Failed(PendingImageLoadTerminalSource),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PendingImageLoadTerminalSource {
    Local,
    Network,
    /// Decoded pixels accepted by this Document; no new fetch took place.
    Reused,
}

impl PendingImageLoadEvent {
    pub(crate) fn new(
        id: ImageLoadEventId,
        owner_document_handle: DomHandle,
        target: WindowDocumentTaskTarget,
        owner: PendingImageLoadEventOwner,
        request_initiator_type: crate::types::SubresourceRequestInitiatorType,
        resource_timing_initiator_type: &'static str,
        environment_update: bool,
    ) -> Self {
        Self {
            id,
            owner_document_handle,
            target,
            owner,
            request_initiator_type,
            resource_timing_initiator_type,
            request_key: None,
            resource_timing_initiator: Default::default(),
            network_state: PendingImageLoadNetworkState::Unbound,
            terminal_followup_queued: false,
            environment_update,
        }
    }

    pub(crate) fn id(&self) -> ImageLoadEventId {
        self.id
    }

    pub(crate) fn with_resource_timing_initiator(
        mut self,
        initiator: crate::context_bootstrap::ResourceTimingInitiator,
    ) -> Self {
        self.resource_timing_initiator = initiator;
        self
    }

    pub(crate) fn resource_timing_initiator(
        &self,
    ) -> &crate::context_bootstrap::ResourceTimingInitiator {
        &self.resource_timing_initiator
    }

    pub(crate) fn owner_document_handle(&self) -> DomHandle {
        self.owner_document_handle
    }

    pub(crate) fn target(&self) -> WindowDocumentTaskTarget {
        self.target
    }

    pub(crate) fn owner(&self) -> PendingImageLoadEventOwner {
        self.owner
    }

    pub(crate) fn request_initiator_type(&self) -> crate::types::SubresourceRequestInitiatorType {
        self.request_initiator_type
    }

    pub(crate) fn resource_timing_initiator_type(&self) -> &'static str {
        self.resource_timing_initiator_type
    }

    pub(crate) fn request_key(&self) -> Option<&ImageRequestKey> {
        self.request_key.as_ref()
    }

    pub(crate) fn is_deferred(&self) -> bool {
        self.network_state == PendingImageLoadNetworkState::Deferred
    }

    pub(crate) fn awaits_source_selection(&self) -> bool {
        self.network_state == PendingImageLoadNetworkState::Unbound && self.request_key.is_none()
    }

    pub(crate) fn network_request_id(&self) -> Option<u64> {
        match self.network_state {
            PendingImageLoadNetworkState::Pending(internal_id) => Some(internal_id),
            PendingImageLoadNetworkState::Unbound
            | PendingImageLoadNetworkState::Deferred
            | PendingImageLoadNetworkState::DecodeQueued(_)
            | PendingImageLoadNetworkState::Ready(_)
            | PendingImageLoadNetworkState::Failed(_) => None,
        }
    }

    pub(crate) fn terminal_source(&self) -> Option<PendingImageLoadTerminalSource> {
        match self.network_state {
            PendingImageLoadNetworkState::Ready(source)
            | PendingImageLoadNetworkState::Failed(source) => Some(source),
            PendingImageLoadNetworkState::Unbound
            | PendingImageLoadNetworkState::Deferred
            | PendingImageLoadNetworkState::Pending(_)
            | PendingImageLoadNetworkState::DecodeQueued(_) => None,
        }
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self.network_state, PendingImageLoadNetworkState::Failed(_))
    }

    pub(crate) fn is_environment_update(&self) -> bool {
        self.environment_update
    }

    pub(crate) fn terminal_followup(
        &self,
    ) -> Option<crate::page_task_queue::RendererPageImageLoadEventKind> {
        if !self.terminal_followup_queued {
            return None;
        }
        match self.network_state {
            PendingImageLoadNetworkState::Ready(_) => {
                Some(crate::page_task_queue::RendererPageImageLoadEventKind::Load)
            }
            PendingImageLoadNetworkState::Failed(_) => {
                Some(crate::page_task_queue::RendererPageImageLoadEventKind::Error)
            }
            PendingImageLoadNetworkState::Unbound
            | PendingImageLoadNetworkState::Deferred
            | PendingImageLoadNetworkState::Pending(_)
            | PendingImageLoadNetworkState::DecodeQueued(_) => None,
        }
    }
}

/// The complete PageVm-stamped route set is created at the stable Page source
/// boundary and installed atomically before a live Window can use Web APIs.
pub(crate) type PageScriptHostTaskCapabilities =
    crate::page_task_queue::RendererPageJsContextTaskSenders;

/// Native DOM and Web API host shared by the Window realms of a page's
/// document execution instance.
///
/// This is neither a V8 Context nor an isolate-wide singleton. Its lifetime is
/// distinct from the navigation-stable `RendererPageScriptEnvironment`.
pub(crate) struct PageScriptHost {
    pub(crate) session_histories: session_history::RendererSessionHistories,
    pub(crate) pending_history_traversal_admissions:
        super::history_traversal::PendingHistoryTraversalAdmissions,
    /// Non-owning pointer kept valid by the execution owner or a retained-host
    /// handoff of the same boxed runtime.
    document_runtime: *mut DocumentRuntime,
    layout_policy: moli_page_types::LayoutPolicy,
    scrollbars_hidden: bool,
    document_layout_state: Rc<RefCell<layout_state::DocumentLayoutState>>,
    media_queries: RefCell<media_queries::MediaQueryState>,
    realtime_layout_state: Option<Box<realtime_layout::RealtimeLayoutState>>,
    layout_pass_active: Cell<bool>,
    completed_layout_pass_count: Cell<u64>,
    completed_layout_pass_time: Cell<std::time::Duration>,
    last_layout_pass_metrics: Cell<Option<moli_layout::LayoutPassMetrics>>,
    layout_snapshot_cache_hits: Cell<u64>,
    layout_snapshot_cache_misses: Cell<u64>,
    layout_snapshot_cache_publishes: Cell<u64>,
    style_viewport_generation: Cell<u64>,
    root_document_lifecycle: Option<RendererDocumentLifecycleJournalHandle>,
    output_journal: Option<crate::runtime::RendererTurnOutputJournal>,
    native_interception_output: Option<(
        crate::runtime::RendererDocumentLifecycleIdentity,
        crate::network::interception_output::InterceptionOutput,
    )>,
    page_context_resources_closed: bool,
    context_host_lifecycle: Rc<Cell<crate::util::ContextHostLifecycle>>,
    deferred_context_host_release_queue: crate::script_vm::RendererDeferredContextHostReleaseQueue,
    page_default_context: Option<v8::Weak<v8::Context>>,
    pub(crate) common: Rc<crate::common_runtime::CommonRuntimeState>,
    pub(super) bridge: NativeDomBridge,
    backend_node_registry: SharedRendererBackendNodeRegistry,
    dom_agent_state: crate::runtime::RendererDomAgentState,
    dom_debugger_state: dom_debugger::DomDebuggerState,
    #[cfg(feature = "devtools")]
    pub(crate) isolated_world_policies: HashMap<
        moli_page_types::DevToolsSessionKey,
        HashMap<String, Rc<crate::content_security_policy::IsolatedWorldTrustedTypesPolicy>>,
    >,
    #[cfg(test)]
    bridge_ref_count: Rc<Cell<usize>>,
    value_ranges: value_ranges::ValueRanges,
    range_record_registry: range_records::RangeRecordRegistry,
    selection_record_registry: selection_records::SelectionRecordRegistry,
    executing_editing_commands: std::collections::HashSet<DomHandle>,
    custom_elements: CustomElementStore,
    custom_element_reactions: CustomElementReactionCoordinator,
    // Child registries belong to Documents, including across LocalWindow reuse.
    child_custom_elements: HashMap<DomHandle, CustomElementStore>,
    scoped_custom_elements: HashMap<u32, CustomElementStore>,
    foreign_custom_elements: HashMap<CustomElementRegistryKey, CustomElementStore>,
    pub(crate) custom_element_registry_bindings:
        Option<Rc<crate::custom_elements::CustomElementRegistryBindings>>,
    pub(in crate::native_bridge) custom_element_registry_references_enabled: Cell<bool>,
    pub(in crate::native_bridge) custom_element_registry_references_version: Cell<Option<u64>>,
    parser_defined_autonomous_custom_elements: VecDeque<String>,
    // Parser-created direct construction leaves html5ever's open-stack
    // placeholder alive but detached. The runtime-visible element is the
    // constructor result, and this map moves later parser-appended children to
    // that result before the next script observes the DOM.
    parser_custom_element_handoff_replacements: HashMap<DomHandle, DomHandle>,
    scoped_custom_element_registry_wrappers: HashMap<u32, v8::Weak<v8::Object>>,
    scoped_custom_element_registry_documents: HashSet<DomHandle>,
    custom_element_registry_associations:
        LinkedHashMap<DomHandle, CustomElementRegistryAssociation>,
    next_scoped_custom_elements_registry_id: u32,
    observers: ObserverStore,
    // Key order is browsing-context insertion order and therefore frame-tree sibling order.
    child_browsing_contexts: IndexMap<DomHandle, ChildBrowsingContextEntry>,
    // A failed `data` attribute load keeps an object in fallback until that
    // resource selection is invalidated; ordinary context discovery must not
    // recreate its nested browsing context in the meantime.
    object_fallback_bootstraps: HashMap<DomHandle, ChildBrowsingContextBootstrap>,
    embedded_content_csp_admissions: HashMap<DomHandle, child_frames::EmbeddedContentCspAdmission>,
    frame_owner_store: FrameOwnerStore,
    inert_document_execution_contexts:
        Option<Box<document_execution_context::InertDocumentExecutionContexts>>,
    frame_parser_classic_scripts: FrameParserClassicScriptRunnerStore,
    frame_parser_deferred_script_order: FrameParserDeferredScriptOrderStore,
    child_document_script_schedulers: FrameDocumentScriptSchedulerStore,
    html_fragment_module_loads: std::collections::HashMap<
        (crate::frame_owner_model::FrameDocumentTaskOwner, DomHandle),
        crate::page_task_queue::HtmlFragmentModuleTaskTarget,
    >,
    child_document_parsers: ChildDocumentParserStore,
    child_window_proxy_records: ChildWindowProxyRecords,
    top_window_opener: Option<(PendingWindowMessageEndpoint, v8::Global<v8::Object>)>,
    window_default_context_bootstrap: Option<WindowDefaultContextBootstrapConfig>,
    #[cfg(test)]
    force_child_default_context_preflight_failure: bool,
    #[cfg(test)]
    force_reused_isolated_proxy_bootstrap_failure: std::cell::Cell<bool>,
    child_browsing_context_document_handles: HashMap<DomHandle, DomHandle>,
    document_domain_override: DocumentDomainState,
    about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
    next_child_document_load_id: u64,
    next_child_classic_script_load_id: u64,
    pending_child_document_navigations: HashMap<u64, PendingChildDocumentNavigation>,
    document_resource_loaders: DocumentResourceLoaderRegistry,
    web_storage_store: SharedWebStorageStore,
    web_storage_areas: HashMap<WindowExecutionContextOwner, web_storage::WindowStorageAreas>,
    session_storage_store: SharedWebStorageStore,
    storage_event_recipients: HashMap<
        WindowExecutionContextOwner,
        std::sync::Arc<crate::context_bootstrap::WebStorageEventRecipient>,
    >,
    indexed_db_manager: Option<WeakIndexedDbManager>,
    storage_bucket_store: Option<SharedStorageBucketStore>,
    stored_document_start_scripts: Vec<crate::DocumentStartScript>,
    stored_runtime_bindings: Vec<crate::protocol_types::RuntimeBindingRegistration>,
    app_manifest_link_change_epoch: u64,
    extra_http_headers: moli_fetch::RequestHeaders,
    permission_overrides: Vec<crate::protocol_types::PermissionOverrideRegistration>,
    idle_override: Option<crate::protocol_types::EmulatedIdleOverride>,
    close_watcher_managers:
        HashMap<WindowExecutionContextOwner, close_watchers::CloseWatcherManager>,
    user_activations: HashMap<WindowExecutionContextOwner, user_activation::UserActivationState>,
    current_input_event: Option<crate::native_bridge::CurrentInputEvent>,
    webdriver_bidi_file_prompt_handler_stack: Vec<String>,
    document_activity: moli_page_types::DocumentActivity,
    initial_empty_main_document: bool,
    subframe_loading_disabled_documents: Rc<RefCell<HashMap<DomHandle, usize>>>,
    wpt_extensions_enabled: bool,
    network_offline: bool,
    navigator_overrides: moli_page_types::NavigatorOverrides,
    geolocation_objects: Vec<v8::Weak<v8::Object>>,
    blocked_url_patterns: Vec<String>,
    service_worker_client_id: ServiceWorkerClientId,
    service_worker_control: Option<ServiceWorkerControlState>,
    pending_service_worker_registrations: service_workers::ServiceWorkerWindowPending<
        crate::service_worker_request_ids::ServiceWorkerRegistrationRequestId,
        service_workers::ServiceWorkerRegistrationResolver,
    >,
    pending_service_worker_unregisters: service_workers::ServiceWorkerWindowPending<
        crate::service_worker_request_ids::ServiceWorkerUnregisterRequestId,
        service_workers::ServiceWorkerPromiseResolver,
    >,
    pending_service_worker_ready: service_workers::ServiceWorkerWindowPending<
        crate::service_worker_request_ids::ServiceWorkerReadyRequestId,
        service_workers::ServiceWorkerRegistrationResolver,
    >,
    service_worker_window_environments: HashMap<
        crate::window_document_identity::WindowIdentity,
        service_workers::ServiceWorkerWindowEnvironment,
    >,
    service_worker_client_message_queues:
        HashMap<WindowDocumentOwner, service_workers::ServiceWorkerClientMessageQueue>,
    service_worker_popup_clients: HashMap<u64, ServiceWorkerClientId>,
    pending_service_worker_clients_open_window_popups:
        HashMap<u64, service_workers::PendingServiceWorkerClientsOpenWindowPopup>,
    pending_window_messages: VecDeque<QueuedWindowMessage>,
    next_window_message_task_id: crate::page_task_queue::RendererPageWindowMessageTaskId,
    indexed_db_context_tasks: IndexedDbContextState,
    window_execution_contexts: HashMap<WindowExecutionContextOwner, WindowExecutionContextBinding>,
    window_xhr_lifecycle_observers:
        HashMap<RuntimeObservableContextToken, crate::network_host::WindowXhrLifecycleObserver>,
    history_update_limits: history_updates::HistoryUpdateLimits,
    current_window_message_source: Option<PendingWindowMessageEndpoint>,
    pending_active_child_window_restore: Option<Option<DomHandle>>,
    pending_active_lightweight_popup_restore: Option<Option<u64>>,
    /// One child async-subresource body can keep its request attribution
    /// scope active until the enclosing selected task runs its checkpoint.
    /// The task dispatcher consumes this bit immediately after that
    /// checkpoint; it must never survive into another selected task.
    pending_child_subresource_request_scope_pop: bool,
    pending_text_control_change_commit: Option<PendingTextControlChangeCommit>,
    #[cfg(feature = "molio")]
    pub(crate) control_history:
        Option<Box<crate::context_bootstrap::viewport_edit::ControlHistory>>,
    file_reading_tasks: file_reading_tasks::FileReadingState,
    misc_platform_api_tasks: misc_platform_api_tasks::MiscPlatformApiTaskState,
    intersection_observer_tasks:
        Option<Box<intersection_observer_tasks::IntersectionObserverTaskState>>,
    font_loading_tasks: std::cell::RefCell<font_loading_tasks::FontLoadingTaskState>,
    device_sensor_tasks: device_sensor_tasks::DeviceSensorTaskState,
    canvas_blob_serialization_tasks:
        canvas_blob_serialization_tasks::CanvasBlobSerializationTaskState,
    file_entry_file_callbacks: file_entry_file_callbacks::FileEntryFileCallbackState,
    script_preparation_errors: script_preparation_errors::ScriptPreparationErrorState,
    object_resource_selections: object_resource_selections::ObjectResourceSelectionState,
    pending_selectedcontent_updates: HashSet<DomHandle>,
    user_interaction_tasks: user_interaction_tasks::UserInteractionTaskState,
    pending_image_load_events: HashMap<DomHandle, PendingImageLoadEvent>,
    next_image_load_event_id: u64,
    // Source selection can change before its pending request becomes available or broken. Keep
    // the request exposed by currentSrc separate from the element's mutable source attributes.
    current_image_requests: HashMap<DomHandle, ImageRequestKey>,
    responsive_images: IndexMap<DomHandle, DomHandle>,
    pending_media_load_sequences: HashMap<DomHandle, PendingMediaLoadSequence>,
    deferred_media_loads: HashMap<MediaLoadSequenceId, SelectedMediaSource>,
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    video_playbacks: HashMap<DomHandle, video_playback::VideoPlayback>,
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    media_source_urls: HashMap<String, media_source_playback::MediaSourceUrl>,
    next_media_load_sequence_id: u64,
    pending_text_track_load_sequences: HashMap<DomHandle, PendingTextTrackLoadSequence>,
    next_text_track_load_sequence_id: u64,
    pending_media_text_track_gates: HashMap<DomHandle, PendingMediaTextTrackGate>,
    pointers: HashMap<i32, pointer_capture::PointerState>,
    pub(super) synthetic_clicks_in_progress: HashSet<DomHandle>,
    #[cfg(feature = "devtools")]
    mouse_input: mouse_click::MouseInputState,
    #[cfg(feature = "devtools")]
    wheel_scroll_targets: RefCell<Vec<wheel_targets::WheelTargetWatch>>,
    lazy_media_load_candidates: HashSet<DomHandle>,
    canvas_resources: canvas_resources::CanvasResourceStore,
    image_resources: image_resources::ImageResourceStore,
    svg_use_resources: svg_use::SvgUseResources,
    input_images: input_images::InputImageStateStore,
    next_image_decode_id: u64,
    pending_image_decode_requests: HashMap<ImageDecodeRequestId, PendingImageDecodeRequest>,
    retired_image_decode_requests: HashMap<ImageDecodeRequestId, PendingImageDecodeRequest>,
    resource_timing_buffers: SharedResourceTimingBufferRegistry,
    pending_font_face_loads: HashMap<u64, font_face_loads::PendingFontFaceLoad>,
    next_bitmap_task_id: crate::page_task_queue::RendererPageBitmapTaskId,
    next_web_locks_task_id: crate::page_task_queue::RendererPageWebLocksTaskId,
    web_locks_clients: HashMap<
        crate::page_task_queue::RendererPageWebLocksTaskId,
        web_locks_tasks::WindowWebLocksClient,
    >,
    next_webcrypto_task_id: crate::page_task_queue::RendererPageWebCryptoTaskId,
    #[cfg(feature = "audio-ext")]
    pub(crate) window_audio: HashMap<
        RuntimeObservableContextToken,
        moli_webapi::web_audio::graph::realtime::WindowAudio,
    >,
    pending_bitmap_tasks:
        HashMap<crate::page_task_queue::RendererPageBitmapTaskId, bitmap_tasks::PendingBitmapTask>,
    pending_webcrypto_tasks: HashMap<
        crate::page_task_queue::RendererPageWebCryptoTaskId,
        webcrypto_tasks::PendingWebCryptoTask,
    >,
    storage_task_state: Option<storage_tasks::WindowStorageTaskState>,
    pub(super) history_queue: HistoryQueueState,
    popup_nested_histories: HashMap<OwnerDispatchScope, NestedHistoryStore>,
    claimed_child_histories: HashMap<DomHandle, HashSet<child_frames::ChildHistoryIdentity>>,
    rendering: Box<rendering_scheduler::RenderingScheduler>,
    rendering_updates: rendering_updates::RenderingUpdateState,
    animation_service: super::animation::state::AnimationService,
    expect_links: render_blocking_expect::ExpectLinkState,
    svg_smil: RefCell<svg_smil::SvgSmilState>,
    scroll_observable_effect_batch: interaction_batch::ScrollObservableEffectBatchState,
    view_transition_updates: view_transition_updates::ViewTransitionUpdateState,
    media_element_events: media_element_events::MediaElementEventState,
    media_playback: media_playback::MediaPlaybackState,
    video_frame_callbacks: video_frame_callbacks::VideoFrameCallbackState,
    webrtc_tasks: webrtc_tasks::WebRtcTaskState,
    webtransport_tasks: webtransport_tasks::WebTransportTaskState,
    element_toggle_events: element_toggle_events::ElementToggleEventState,
    form_navigations: form_navigations::FormNavigationState,
    child_document_script_ready_tasks:
        document_script_ready_inputs::ChildDocumentScriptReadyTaskLedger,
    child_runtime_script_order: child_runtime_script_order::ChildRuntimeScriptOrder,
    pending_child_external_classic_document_scripts:
        HashMap<u64, child_frames::PendingChildExternalClassicDocumentScriptLoad>,
    pending_child_modulepreload_work_awaiting_realm:
        VecDeque<crate::frame_owner_model::FrameDocumentModulepreloadWorkAwaitingRealm>,
    pending_child_parser_preloads: Vec<child_documents::PendingChildParserPreload>,
    pending_document_resource_timings: Vec<(
        WindowDocumentTaskTarget,
        crate::context_bootstrap::ResourcePerformanceEntry,
    )>,
    child_meta_refresh_navigations: HashMap<DomHandle, host_loads::ChildMetaRefreshState>,
    disconnected_shadow_roots: HashSet<DomHandle>,
    live_stylesheets: crate::live_stylesheet::LiveStylesheetRegistry,
    style_engine: MoliStyleEngine,
    css_module_preloads_by_url: HashMap<Url, crate::module_runtime::ModuleGraphFetchedSource>,
    css_module_failed_urls: HashSet<String>,
    pub(super) document_popovers: HashMap<DomHandle, super::element::DocumentPopovers>,
    popover_focus_restore_targets: HashMap<DomHandle, Option<DomHandle>>,
    pending_slotchange_slots: Vec<DomHandle>,
    deferred_slotchange_slots: Vec<DomHandle>,
    slotchange_flush_scheduled: bool,
    mutation_observer_delivery_depth: usize,
    #[cfg(test)]
    pending_child_frame_tree_events: Vec<crate::protocol_types::ChildFrameTreeEventSnapshot>,
    #[cfg(test)]
    completed_child_browsing_context_loads: Vec<ChildFrameNavigationSnapshot>,
    #[cfg(test)]
    completed_child_document_networks:
        Vec<crate::protocol_types::ChildFrameDocumentNetworkActivitySnapshot>,
    active_child_subresource_request_scopes: Vec<DomHandle>,
    event_callbacks: event_callbacks::EventCallbackRegistry,
    active_window_error_report_owners: HashSet<WindowExecutionContextOwner>,
    browser_context_runtime: crate::runtime::RendererBrowserContextRuntime,
    window_identity: crate::runtime::RendererPageWindowIdentity,
    page_script_environment: Option<crate::script_vm::WeakRendererPageScriptEnvironment>,
    top_level_navigation_handoff_tx:
        crate::page_task_queue::RendererTopLevelNavigationHandoffSender,
    service_worker_task_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    message_port_registry: SharedMessagePortRegistry,
    message_port_wrappers: HashMap<MessagePortId, MessagePortWrapperEntry>,
    broadcast_channel_registry: SharedBroadcastChannelRegistry,
    shared_worker_client_owner_id: SharedWorkerClientOwnerId,
    child_shared_worker_client_owner_ids: HashMap<DomHandle, SharedWorkerClientOwnerId>,
    shared_worker_clients: SharedWorkerClientEndpointOwner,
    top_level_storage_key: Option<moli_storage_key::MoliStorageKey>,
    web_storage_opaque_context_nonce: Option<moli_storage_key::OpaqueOriginNonce>,
    child_web_storage_opaque_context_nonces:
        HashMap<DomHandle, moli_storage_key::OpaqueOriginNonce>,
    broadcast_channel_wrappers: HashMap<BroadcastChannelId, BroadcastChannelWrapperEntry>,
    form_past_named_items: HashMap<(DomHandle, String), DomHandle>,
    constructing_form_data_forms: Vec<DomHandle>,
    active_form_submission_forms: Vec<DomHandle>,
    active_dialog_request_closes: HashSet<crate::dom::native::DialogOpening>,
    pending_form_submission_child_targets: HashMap<DomHandle, Vec<DomHandle>>,
    active_image_submitter_coordinate: Option<(DomHandle, u32, u32)>,
    current_inline_script_stack: Vec<DomHandle>,
    compiled_string_provenance: Vec<CompiledStringProvenance>,
    /// Dynamically scoped identity of the Runtime Inspector command currently
    /// entering V8. Only effects created synchronously inside that dispatch
    /// may copy this value; it is never inferred from later Page work.
    active_runtime_command_cause: Option<crate::runtime::RendererRuntimeCommandCausalIdentity>,
    /// True only while V8 Inspector is synchronously dispatching a protocol
    /// command. DebugEvaluate can expose StackFrame objects whose location
    /// accessors are invalid, so callbacks use this scope to avoid probing them.
    active_inspector_dispatch: bool,
    pending_top_level_navigation: Option<PendingTopLevelNavigation>,
    deferred_page_swaps: HashMap<WindowExecutionContextOwner, page_swap::DeferredPageSwap>,
    /// Capture the browser-owner action without replacing a pending Location.
    #[cfg(test)]
    recorded_top_level_history_traversal:
        Option<crate::runtime::RendererPendingTopLevelHistoryTraversal>,
    top_level_navigation_history: crate::runtime::RendererNavigationHistory,
    ordinary_page_turn_navigation_handoff_active: bool,
    pub(super) next_navigation_attempt_id: u64,
    pub(super) active_navigation_attempts:
        HashMap<u64, super::history_queue::ActiveNavigationAttempt>,
    pub(super) navigation_lifecycle_trace: VecDeque<(u64, &'static str, &'static str)>,
    command_turn_output: Option<crate::runtime::RendererCommandTurnOutputRecorder>,
    runtime_binding_execution_context_owners:
        HashMap<RuntimeBindingExecutionContext, FrameDocumentTaskOwner>,
    window_execution_context_realms: WindowExecutionContextRealmRecords,
    document_global_csp_contexts:
        RefCell<HashMap<DomHandle, std::rc::Rc<RefCell<security_policy::WindowGlobalCspContext>>>>,
    #[cfg(test)]
    pending_runtime_binding_calls: Vec<PendingRuntimeBindingCall>,
    next_runtime_observable_context_token: RuntimeObservableContextToken,
    pending_runtime_observable_console_source_events:
        Vec<PendingRuntimeObservableConsoleSourceEvent>,
    #[cfg(test)]
    pending_file_chooser_activations: Vec<RendererPendingFileChooserActivation>,
    #[cfg(test)]
    pending_download_activations: Vec<RendererPendingDownloadActivation>,
    #[cfg(test)]
    pending_popup_activations: Vec<RendererPendingPopupActivation>,
    next_lightweight_popup_local_window_id: u64,
    next_lightweight_popup_document_id: u64,
    next_lightweight_popup_document_load_id: u64,
    next_lightweight_popup_classic_script_load_id: u64,
    lightweight_popup_browsing_contexts:
        HashMap<u64, popups::LightweightPopupBrowsingContextRecord>,
    lightweight_popup_document_handles: HashMap<DomHandle, u64>,
    // Retain each popup Document's origin after its Window has navigated away.
    lightweight_popup_document_origins:
        HashMap<DomHandle, window_security_tokens::WindowAccessOrigin>,
    pending_lightweight_popup_document_loads:
        HashMap<u64, popups::PendingLightweightPopupDocumentLoad>,
    pending_lightweight_popup_classic_script_loads:
        HashMap<u64, popups::PendingLightweightPopupClassicScriptLoad>,
    completed_popup_javascript_url_parsers: Vec<PopupDocumentParserCompletion>,
    /// Standalone-only compatibility storage for locally materialized popup
    /// documents whose test/runtime adapter has no stable Page source.
    #[cfg(test)]
    pending_javascript_dialogs: Vec<dialogs::PendingJavaScriptDialogRecord>,
    javascript_dialog_runtime: crate::runtime::RendererJavaScriptDialogRuntime,
    next_javascript_dialog_id: u64,
    resource_network_output: crate::network::ResourceNetworkOutput,
    focused_window: PendingWindowMessageEndpoint,
    focused_window_notified: bool,
    document_focus_changes: HashMap<DomHandle, focus::DocumentFocusChangeState>,
    window_focus_history: HashMap<OwnerDispatchScope, focus::WindowFocusHistory>,
    focused_viewport_document: Option<DomHandle>,
    /// The target policy remains available even when the current Document
    /// loader has been retired. Documents and dedicated Workers share its
    /// live interception eligibility, without local fallback values.
    page_network_policy: crate::network::PageNetworkPolicy,
    active_subresource_requests: usize,
    pending_subresource_fetches: HashMap<u64, PendingSubresourceFetchState>,
    pending_window_request_aborts: HashMap<u64, crate::types::PendingWindowRequestAbort>,
    pending_subresource_auths: HashMap<u64, PendingSubresourceAuthState>,
    pending_subresource_responses: HashMap<u64, PendingSubresourceResponseState>,
    pending_websocket_responses: HashMap<u64, PendingWebSocketResponseState>,
    #[cfg(test)]
    pending_subresource_fetch_infos: Vec<PendingSubresourceFetchInfo>,
    running_subresource_fetches: HashMap<u64, RunningSubresourceFetchState>,
    streaming_subresource_fetches: HashMap<u64, StreamingSubresourceFetchState>,
    #[cfg(test)]
    pending_subresource_continue_events: Vec<PendingSubresourceContinueEvent>,
    pub(crate) pending_network_body_sources:
        HashMap<NetworkBodySourceId, crate::network_host::PendingNetworkBodySourceState>,
    pub(crate) pending_network_body_clones: HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    page_task_capabilities: OnceCell<PageScriptHostTaskCapabilities>,
    resource_completion_tx: RendererResourceCompletionSender,
    next_worker_id: u64,
    workers: HashMap<DedicatedWorkerId, WorkerConnectionState>,
    next_websocket_id: u64,
    websockets: HashMap<u64, WebSocketConnectionState>,
    page_context_cancel_rx: RendererPageContextCancelReceiver,
    layout_metric_trace: RefCell<LayoutMetricTrace>,
    layout_rect_cache: RefCell<HashMap<DomHandle, (u64, ClientRect)>>,
    layout_flow_top_cache: RefCell<HashMap<DomHandle, (u64, f64)>>,
    layout_mock_rendered_element_cache: RefCell<HashMap<DomHandle, (u64, bool)>>,
    layout_preceding_flow_count_cache: RefCell<HashMap<DomHandle, (u64, usize)>>,
    layout_flow_prefix_cursor_cache: RefCell<HashMap<DomHandle, (u64, Option<DomHandle>, usize)>>,
    #[cfg(test)]
    layout_flow_subtree_node_visits: Cell<u64>,
    #[cfg(test)]
    style_world_update_materializations: Cell<u64>,
    #[cfg(test)]
    style_world_full_snapshots: Cell<u64>,
    #[cfg(test)]
    style_world_document_scope_materializations: Cell<u64>,
    #[cfg(test)]
    style_world_shadow_scope_materializations: Cell<u64>,
    #[cfg(test)]
    style_observation_environment_resolutions: Cell<u64>,
    retained_document_runtime: Option<Box<DocumentRuntime>>,
    published_document_host: bool,
}

struct PendingTextControlChangeCommit {
    handle: DomHandle,
    committed_value: moli_dom::native::DomStringValue,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct LayoutMetricTrace {
    pub(crate) client_rect_count: u64,
    pub(crate) client_rect_ns: u128,
    pub(crate) offset_parent_count: u64,
    pub(crate) offset_parent_ns: u128,
    pub(crate) offset_position_count: u64,
    pub(crate) offset_position_ns: u128,
}

impl LayoutMetricTrace {
    pub(crate) fn saturating_delta(self, before: Self) -> Self {
        Self {
            client_rect_count: self
                .client_rect_count
                .saturating_sub(before.client_rect_count),
            client_rect_ns: self.client_rect_ns.saturating_sub(before.client_rect_ns),
            offset_parent_count: self
                .offset_parent_count
                .saturating_sub(before.offset_parent_count),
            offset_parent_ns: self
                .offset_parent_ns
                .saturating_sub(before.offset_parent_ns),
            offset_position_count: self
                .offset_position_count
                .saturating_sub(before.offset_position_count),
            offset_position_ns: self
                .offset_position_ns
                .saturating_sub(before.offset_position_ns),
        }
    }

    pub(crate) fn client_rect_ms(self) -> u128 {
        self.client_rect_ns / 1_000_000
    }

    pub(crate) fn offset_parent_ms(self) -> u128 {
        self.offset_parent_ns / 1_000_000
    }

    pub(crate) fn offset_position_ms(self) -> u128 {
        self.offset_position_ns / 1_000_000
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildBrowsingContextNavigationRequest {
    pub(crate) initiator: crate::runtime::RendererNavigationInitiator,
    pub(crate) url: Url,
    pub(crate) method: String,
    pub(crate) body: Option<bytes::Bytes>,
    pub(crate) request_headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChildBrowsingContextBootstrap {
    AboutBlank,
    Url(Url),
    Request(ChildBrowsingContextNavigationRequest),
    Srcdoc { base_url: Url, markup: String },
}

impl ChildBrowsingContextBootstrap {
    pub(in crate::native_bridge::context_host) fn security_origin_inherited(&self) -> bool {
        match self {
            Self::AboutBlank | Self::Srcdoc { .. } => true,
            Self::Url(url) => child_browsing_context_url_inherits_security_origin(url),
            Self::Request(request) => {
                child_browsing_context_url_inherits_security_origin(&request.url)
            }
        }
    }

    pub(in crate::native_bridge::context_host) fn content_security_policy_inherited(&self) -> bool {
        match self {
            Self::AboutBlank | Self::Srcdoc { .. } => true,
            Self::Url(url) => child_browsing_context_url_inherits_content_security_policy(url),
            Self::Request(request) => {
                child_browsing_context_url_inherits_content_security_policy(&request.url)
            }
        }
    }
}

fn child_browsing_context_url_inherits_security_origin(url: &url::Url) -> bool {
    (url.scheme() == "about" && url.path() == "blank") || url.scheme() == "javascript"
}

fn child_browsing_context_url_inherits_content_security_policy(url: &url::Url) -> bool {
    child_browsing_context_url_inherits_security_origin(url)
        || matches!(url.scheme(), "blob" | "data" | "filesystem")
}

pub use crate::protocol_types::PendingRuntimeBindingCall;

impl fmt::Debug for PageScriptHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageScriptHost")
            .field("document_runtime", &self.document_runtime)
            .field("bridge", &self.bridge)
            .finish()
    }
}

#[cfg(test)]
impl PageScriptHost {
    pub(crate) fn child_browsing_context_attribute_bootstrap_for_test(
        &self,
        handle: crate::document_runtime::DomHandle,
    ) -> Option<ChildBrowsingContextBootstrap> {
        self.child_browsing_contexts
            .get(&handle)
            .map(|entry| entry.attribute_bootstrap().clone())
    }

    pub(crate) fn child_browsing_context_pending_live_navigation_for_test(
        &self,
        handle: crate::document_runtime::DomHandle,
    ) -> Option<ChildBrowsingContextBootstrap> {
        self.child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.pending_live_navigation())
    }

    pub(crate) fn set_child_browsing_context_document_handle_for_test(
        &mut self,
        handle: crate::document_runtime::DomHandle,
        document_handle: crate::document_runtime::DomHandle,
    ) {
        self.child_browsing_context_document_handles
            .insert(handle, document_handle);
    }
}

impl Deref for PageScriptHost {
    type Target = DocumentRuntime;

    fn deref(&self) -> &Self::Target {
        unsafe { &*self.document_runtime }
    }
}

impl DerefMut for PageScriptHost {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.document_runtime }
    }
}

impl PageScriptHost {
    pub(crate) fn document_animation_origin(
        &self,
        document: DomHandle,
    ) -> Option<std::time::Instant> {
        if document == self.document_handle() {
            Some(self.common.animation_clock.origin)
        } else {
            self.child_document_animation_origin(document)
                .or_else(|| self.popup_document_animation_origin(document))
        }
    }

    pub(crate) fn animation_time(&self) -> std::time::Instant {
        self.common.animation_clock.sample_time()
    }
    pub(crate) fn animation_service(&self) -> &super::animation::state::AnimationService {
        &self.animation_service
    }

    pub(crate) fn advance_app_manifest_link_change_epoch(&mut self) {
        self.app_manifest_link_change_epoch = self.app_manifest_link_change_epoch.wrapping_add(1);
    }

    pub(crate) fn app_manifest_link_change_epoch(&self) -> u64 {
        self.app_manifest_link_change_epoch
    }

    pub(crate) fn document_host_is_published(&self) -> bool {
        self.published_document_host
    }

    pub(crate) fn publish_document_host(&mut self) {
        self.published_document_host = true;
    }

    pub(crate) fn mark_page_context_detached(&self) {
        if self.context_host_lifecycle.get() == crate::util::ContextHostLifecycle::Active {
            self.context_host_lifecycle
                .set(crate::util::ContextHostLifecycle::Detached);
        }
    }

    pub(crate) fn context_host_lifecycle_handle(
        &self,
    ) -> Rc<Cell<crate::util::ContextHostLifecycle>> {
        self.context_host_lifecycle.clone()
    }

    pub(crate) fn deferred_context_host_release_queue(
        &self,
    ) -> crate::script_vm::RendererDeferredContextHostReleaseQueue {
        self.deferred_context_host_release_queue.clone()
    }

    pub(crate) fn adopt_retained_document_runtime(
        &mut self,
        document_runtime: Box<DocumentRuntime>,
    ) {
        assert!(
            self.retained_document_runtime.is_none(),
            "PageScriptHost must adopt its DocumentRuntime at most once"
        );
        assert!(
            std::ptr::eq(
                self.document_runtime.cast_const(),
                document_runtime.as_ref()
            ),
            "retained DocumentRuntime transfer must preserve the host raw pointer"
        );
        self.retained_document_runtime = Some(document_runtime);
    }
    pub(crate) fn bind_deferred_context_host_release_queue(
        &mut self,
        queue: crate::script_vm::RendererDeferredContextHostReleaseQueue,
    ) {
        self.deferred_context_host_release_queue = queue;
    }

    pub(crate) fn page_context_resources_closed(&self) -> bool {
        self.page_context_resources_closed
    }

    pub(crate) fn close_page_context_resources_for_teardown(&mut self) {
        self.mark_page_context_detached();
        if self.page_context_resources_closed {
            return;
        }
        self.page_context_resources_closed = true;
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        self.discard_video_playbacks_for_teardown();
        self.video_frame_callbacks = video_frame_callbacks::VideoFrameCallbackState::default();
        self.bridge.web_mcp.clear();
        self.retire_all_window_execution_context_resources_for_teardown();
        // Detached realms can still own this host through their DOM wrappers.
        // The retired Page no longer owns a rendered presentation.
        self.retire_page_presentation();
        self.pending_history_traversal_admissions.clear();
        self.retire_all_document_resource_loaders();
        self.page_default_context = None;

        self.clear_pending_top_level_navigation();
        self.unregister_all_service_worker_child_clients();
        self.unregister_all_service_worker_popup_clients();
        self.browser_context_runtime
            .unregister_service_worker_client(self.service_worker_client_id);
        self.close_shared_worker_clients();
        self.close_owned_broadcast_channels();
        self.storage_event_recipients.clear();
        self.close_owned_message_ports();
        self.shutdown_workers();
        self.output_journal = None;
        if let Some((_, output)) = self.native_interception_output.take() {
            output.close();
        }
        self.root_document_lifecycle = None;
        self.window_default_context_bootstrap = None;
        self.command_turn_output = None;
        self.lightweight_popup_browsing_contexts.clear();
    }
}

impl Drop for PageScriptHost {
    fn drop(&mut self) {
        self.close_page_context_resources_for_teardown();
        self.context_host_lifecycle
            .set(crate::util::ContextHostLifecycle::Destroyed);
        self.common.clear_for_context_teardown();
    }
}

#[cfg(test)]
mod child_content_security_policy_inheritance_tests {
    use super::*;

    #[test]
    fn local_scheme_csp_inheritance_is_independent_from_origin_inheritance() {
        let cases = [
            ("about:blank", true, true),
            ("javascript:void 0", true, true),
            ("blob:https://example.test/id", false, true),
            ("data:text/html,child", false, true),
            (
                "filesystem:https://example.test/temporary/child",
                false,
                true,
            ),
            ("https://example.test/child", false, false),
        ];

        for (input, inherits_origin, inherits_csp) in cases {
            let url = Url::parse(input).expect("test URL should parse");
            assert_eq!(
                child_browsing_context_url_inherits_security_origin(&url),
                inherits_origin,
                "origin inheritance for {input}",
            );
            assert_eq!(
                child_browsing_context_url_inherits_content_security_policy(&url),
                inherits_csp,
                "CSP inheritance for {input}",
            );
        }
    }
}
