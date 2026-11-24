pub(crate) use context_host::cross_origin_location_replace_function;
pub(crate) mod abort;
mod active_child_window;
pub(super) mod bindings;
mod bridge;
mod child_window_surface;
mod collections;
mod context_host;
pub(crate) use context_host::{SvgUseLoad, WindowTaskLedger};
mod current_input;
#[cfg(feature = "devtools")]
pub use context_host::RendererScreencastPaintSession;
#[cfg(feature = "devtools")]
pub(crate) use context_host::inspector_window_context_id;
#[cfg(feature = "devtools")]
pub(crate) use context_host::{BoundaryOrigin, BoundaryTransition};
pub(crate) use context_host::{
    ChildDocumentFetch, CssImagePaintSnapshot, DecodedImageContent, DocumentDomainState,
    DocumentSelectionSnapshot, InputImageRequestId, LayoutPublicationRequest,
    NavigationImageDocumentCompletion, NavigationImageDocumentLoad, PageScriptHost,
    PageScriptHostTaskCapabilities, PendingScrollObservableEffects, PostParseAutofocusAdmission,
    RenderingEventPhase, SelectionBoundarySnapshot, ServiceWorkerWindowRequestContext,
    SharedResourceTimingBufferRegistry, WindowAccessOrigin, WindowDocumentTaskTarget,
    WindowOriginKey,
};
#[cfg(feature = "devtools")]
pub(crate) use context_host::{
    HoverSample, MouseReleaseFollowUp, PointerCaptureDispatchEvent, PublishedFrameGeometry,
};
#[cfg(feature = "devtools")]
pub(crate) use current_input::CurrentInputEventScope;
pub(crate) use current_input::{
    CurrentInputEvent, InputNavigationPolicy, navigation_policy_from_event,
};
pub(crate) mod animation;
pub(crate) mod document;
pub(crate) mod element;
pub(crate) use element::{
    HtmlFragmentModuleTerminal, accept_html_fragment_module_terminal,
    apply_html_fragment_script_task, finish_html_fragment_module_turn,
    take_html_fragment_module_start, take_html_fragment_module_terminal,
};
pub(crate) mod fullscreen;
mod helpers;
mod history_queue;
pub(crate) mod history_traversal;
pub(super) mod identity;
pub(crate) mod inspector_nodes;
pub(crate) mod named_access;
mod node;
pub(crate) use node::reference::NativeNodeReference;
pub(crate) mod pointer_lock;
mod traversal;
mod user_activation;
mod window;
pub(crate) use user_activation::WindowUserActivationState;

use super::{
    document_runtime::DomHandle,
    util::{callback_arg_string, v8_string},
};

use bindings::NativeBridgeBindings;
pub(crate) use document::DOCUMENT_FONTS_SLOT;
pub(crate) use history_queue::{
    NavigationAttemptId, PendingCrossDocumentTraversal, PendingHistoryTraversal,
    PendingHistoryTraversalAction, PendingNavigationApiTaskAction, PendingNavigationFinishedResult,
    PendingNavigationResult,
};
pub(crate) use identity::NativeDomHostId;
use identity::{BridgeHandle, BridgeIdentityStore, DomTokenListKind, ReflectorId};
use identity::{CollectionKind, LiveCollectionDescriptor, LiveCollectionQueryKind};
pub(crate) use identity::{
    ComputedStyleDescriptor, ComputedStyleTargetKey, clear_context_wrapper_cache_for_teardown,
};

pub(crate) use active_child_window::{
    active_child_window_handle, child_window_handle_from_marker_data,
    defer_active_child_window_restore, enter_active_child_window_scope,
    entered_child_window_handle, restore_active_child_window_scope,
    restore_deferred_active_child_window_scope_if_present,
};
pub(crate) use child_window_surface::CALLBACK_ERROR_WINDOW_HANDLE_SLOT;
#[cfg(test)]
pub(crate) use collections::take_named_item_inspections_for_test;
pub(crate) use collections::{
    build_static_handle_node_list_wrapper, install_collection_template_bindings, observable_array,
    serialize_collection,
};
#[cfg(feature = "devtools")]
pub(crate) use context_host::DetachedChildBrowsingContextDocumentSnapshot;
#[cfg(feature = "molio")]
pub(crate) use context_host::caller_can_access_window;
pub(crate) use context_host::{
    DocumentExecutionContext, ImageDecodeRequestId, IsolatedWindowWorld,
    PrebootstrappedChildDefaultContext, RuntimeObservableContextToken, WindowEventAccess,
    WindowSecurityOrigin, cross_origin_lightweight_popup_id,
    current_runtime_observable_context_token, defer_active_lightweight_popup_restore,
    enter_active_lightweight_popup_scope, enter_top_level_lightweight_popup_scope,
    install_child_window_proxy_access_check_handlers, install_isolated_window_world_definition,
    install_runtime_observable_context_token_for_context, is_cross_origin_top_window_proxy,
    is_cross_origin_window_proxy, isolated_window_world_for_context,
    lightweight_popup_id_from_window, remember_isolated_window_context,
    restore_active_lightweight_popup_scope,
    restore_deferred_active_lightweight_popup_scope_if_present,
    synthetic_window_context_can_access, throw_cross_origin_location_security_error,
    throw_cross_origin_type_error, window_context_in_wrapper_world, window_contexts_allow_access,
    window_event_access, window_in_wrapper_world,
};
pub(crate) use identity::contexts_share_wrapper_world;

pub(crate) const ACTIVE_CHILD_WINDOW_HANDLE_SLOT: &str = "__moliActiveChildWindowHandle";
pub(crate) const ENTERED_CHILD_WINDOW_HANDLE_SLOT: &str = "__moliEnteredChildWindowHandle";

pub(crate) use bridge::wrapped_handle_value;
pub(super) use bridge::*;

// Native wrappers with an explicit host reserve field zero for Web IDL
// and field one for the reflector or collection descriptor.
pub(crate) const WRAPPER_HOST_FIELD: usize = 2;
pub(super) use context_host::*;
pub(crate) use document::install_document_template_bindings;
pub(crate) use element::{
    compute_mock_intersection_client_rect, compute_mock_intersection_scrollport_client_rect,
};
pub(super) use helpers::*;
pub(crate) use node::branded_node_handle;
pub(crate) use node::reference::NativeNodeReference;
pub(crate) use node::{
    current_or_live_delegate_node_arg_handle, node_or_foreign_arg_handle_allow_detached,
    node_owner_document_relevant_context, node_relevant_context,
    node_runtime_and_handle_from_object, node_runtime_and_handle_from_object_or_detached,
    node_target_relevant_context, receiver_has_detached_state, validate_document_sequence,
    validate_pre_insert_handles,
};
pub(crate) use node::{install_character_data_template_bindings, install_node_template_bindings};

pub(crate) use traversal::install_traversal_template_bindings;
#[cfg(test)]
pub(crate) use window::cached_window_wrapper_template;
