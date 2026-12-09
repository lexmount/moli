pub(crate) use moli_webapi::abort_signal_values as abort_signal;
pub(crate) mod abort_signal_events;
mod animation_runtime;
pub(crate) use animation_runtime::{
    animation_playback_document, animation_playback_rate, animation_start_time,
    construct_css_animation_event, css_animation_clock_is_running, css_animation_event_timing,
    css_animation_sample_at_frame, css_timing, css_transitions, publish_document_timeline_sample,
    read_animation_current_time, remove_replaced_animations_on_element,
    request_css_animation_sample, resume_pending_animations_after_adoption,
    sample_script_animation_frame, script_animation_samples_for_node, synchronize_css_animations,
    take_css_animation_cancellation, take_css_animation_seek_time,
};
mod assets;
mod bar_prop;
pub(crate) mod bridge_descriptor;
pub(crate) mod push_interfaces;
pub(crate) mod service_worker_interfaces;
pub(crate) use bar_prop::install_window_bar_props;
use moli_webapi::external;
pub(crate) use runtime_state::{
    install_lightweight_popup_legacy_objects, window_realm_secure_context_available,
};
mod broadcast_channel;
mod canvas;
pub(crate) use canvas::CanvasPixels;
#[cfg(test)]
pub(crate) use canvas::taint_canvas_for_capture_test;
mod chrome_runtime;
mod close_watchers;
mod codecs;
#[cfg(feature = "devtools")]
pub(crate) use close_watchers::process_close_watchers;
mod constructors;
mod crypto;
mod css_fontface_runtime;
#[cfg(test)]
pub(crate) use css_fontface_runtime::font_request_discovery_count;
pub(crate) use css_fontface_runtime::{
    bind_stylesheet_font_face, discover_font_requests, finish_font_face_url_load,
    publish_font_face_load_changes,
};
mod css_runtime;
pub(crate) mod css_stylesheet_runtime;
pub(crate) use moli_webapi::dom_rect;
use moli_webapi::{
    dom_quad, dom_rect_list, encoded_video_chunk, geometry as geometry_runtime, geometry_clone,
    time_ranges,
};
mod event_document;
mod event_legacy;
pub(crate) mod event_target_dispatch;
mod event_template;
pub(crate) mod event_worlds;
mod events;
pub(crate) use events::DevicePermissionTask;
pub(crate) mod exposed_interfaces;
mod file_api;
mod form_data_runtime;
mod form_navigation;
pub(crate) use self::form_navigation::FormNavigationHistory;
mod history_mutation;
mod history_runtime;
use moli_webapi::picture_in_picture;
#[cfg(test)]
mod picture_in_picture_tests;
#[cfg(test)]
pub(crate) use picture_in_picture_tests::closed_window_for_test as closed_picture_in_picture_window_for_test;
pub(crate) mod media_key_status_map;
mod media_metadata;
mod media_recorder;
mod media_streams;
pub(crate) use media_streams::constraints::MediaTrackConstraintsTask;
#[cfg(test)]
pub(crate) use media_streams::inert_track_for_test;
pub(crate) use navigator_runtime::EncryptedMediaRequestTask;
mod payment_request;
pub(crate) mod remote_playback;
mod video_color_space;
pub(crate) mod video_frame;
mod video_playback_quality;
pub(crate) use video_playback_quality::{
    get_video_playback_quality, new_snapshot as new_video_playback_quality,
};
pub(crate) mod web_mcp;
pub(crate) use history_runtime::state::bind_isolated_window_history_owner;
mod idle_detection;
pub(crate) use self::idle_detection::{
    apply_idle_override_to_current_context, retire_idle_detectors_in_current_context,
};
mod image_data;
mod indexed_db;
#[cfg(test)]
pub(crate) use exposed_interfaces::{
    interface_materialization_count as lazy_constructor_materialization_count,
    interface_template_build_count as lazy_constructor_template_build_count,
    lazy_window_interface_names,
    materialized_interface_names as lazy_materialized_constructor_names,
    ready_interface_template_names as lazy_ready_constructor_template_names,
    realm_interface_is_materialized,
    storage_interface_materialization_count as lazy_storage_constructor_materialization_count,
};
pub(crate) use indexed_db::dispatch_indexed_db_event_callback;
#[cfg(test)]
pub(crate) use indexed_db::{
    IndexedDbMetadataSharingProbe, IndexedDbTaskKind, create_sql_database_for_test,
    create_sql_upgrade_for_test, deserialize_indexed_db_value_for_test,
    indexed_db_has_in_flight_sql_tasks_for_test, indexed_db_has_queued_task_kind_for_test,
    indexed_db_metadata_sharing_probe_for_test, indexed_db_native_cursor_count_for_test,
    indexed_db_transaction_commit_submitted_for_test, indexed_db_transaction_resources_for_test,
    serialize_indexed_db_value_for_test, sql_transaction_durability_for_test,
    sql_transaction_handle_for_test, sql_transaction_started_for_test,
};
mod location_history_storage;
mod location_navigation;
mod location_runtime;
mod media_cues;
pub(crate) use media_cues::new_media_error_value;
mod media_file_template;
mod media_queries;
pub(crate) mod media_source;
#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
pub(crate) mod media_source_playback;
mod message_ports;
mod microtask_checkpoint;
mod navigation_activation;
mod navigation_bootstrap;
mod navigation_callbacks;
mod navigation_cancellation;
mod navigation_cross_document;
mod navigation_download;
mod navigation_entry;
mod navigation_entry_state;
mod navigation_events;
mod navigation_handler_callbacks;
mod navigation_history_pruning;
mod navigation_interception;
mod navigation_lifecycle;
mod navigation_mutation;
mod navigation_projection;
mod navigation_reload;
mod navigation_restore;
mod navigation_result;
mod navigation_seed;
mod navigation_serialize;
pub(crate) use navigation_entry::navigation_entry_public_token;
pub(crate) use navigation_serialize::current_document_referrer_policy;
pub(crate) use navigation_serialize::{
    capture_navigation_entry_seed_for_holder, document_referrer_policy_for_native_document,
    history_document_id_for_holder, publish_top_level_navigation_history,
};
mod navigation_surface;
mod navigation_transition_worlds;
mod navigation_traversal;
mod navigation_traversal_coordinator;
mod navigation_traversal_execution;
mod navigation_traversal_plan;
mod navigation_window;
pub(crate) use navigation_window::{
    navigation_unload_event_active, replace_navigation_unload_event_active,
    window_location_for_holder,
};
mod navigator_runtime;
mod platform_object_worlds;
mod session_history;
mod session_history_traversal;
mod shared_event_targets;
pub(crate) use shared_event_targets::resolve_event_target;
#[cfg(test)]
pub(crate) use shared_event_targets::{bind_dispatch_target, bind_shared_target};
pub(crate) mod world_wrappers;
#[cfg(test)]
pub(crate) use navigator_runtime::{
    materialized_navigator_subobject_keys, navigator_storage_wrapper_diagnostics,
};
pub(crate) use session_history::prune_joint_session_history;
pub(crate) use session_history_traversal::finish_without_document_commit as finish_joint_history_without_document_commit;
mod notification_runtime;
mod observer_template;
mod opfs;
pub(crate) use self::opfs::{
    FileSystemFileSnapshotClonePayload, FileSystemHandleClonePayload,
    FileSystemHandleDurablePayload, attach_file_system_file_snapshot_clone_payload,
    build_file_system_handle_from_clone_payload, build_file_system_handle_from_durable_payload,
    file_system_file_snapshot_clone_payload_from_object,
    file_system_handle_clone_payload_from_object, file_system_handle_durable_payload_from_object,
    settle_opfs_directory_iterator_task_result, settle_opfs_move_task_result,
    settle_opfs_task_result,
};
mod performance_observer_runtime;
pub(crate) use performance_observer_runtime::notify_performance_observers;
mod reporting_observer;
pub(crate) use reporting_observer::notify_report as notify_reporting_observers;
mod worker_embedder_policy;
pub(crate) use worker_embedder_policy::{
    check_dedicated_worker_embedder_policy, worker_creator_document_url,
};
mod performance_runtime;
mod range;
mod range_algorithms;
#[cfg(feature = "devtools")]
pub(crate) use range_algorithms::selection_text_element_is_hidden;
#[cfg(feature = "devtools")]
pub(crate) use range_algorithms::{
    NativeSelectionDragSnapshot, document_selection_drag_snapshot_at_point,
};
mod range_live;
mod range_surface;
mod resize_observer_runtime;
#[cfg(test)]
pub(crate) use resize_observer_runtime::resize_observer_measurements_for_test;
pub(crate) use resize_observer_runtime::{
    broadcast_document_resize_observers, broadcast_realtime_resize_observer,
    gather_realtime_resize_observers, queue_resize_observer_checks,
    report_document_resize_observer_loop_error, resize_observer_observed_targets,
};
mod runtime_state;
mod selection;
mod selection_callbacks;
mod selection_modify;
mod selection_surface;
mod shared;
mod shared_installers;
mod shared_worker_host;
mod speech_synthesis;
mod storage_access;
mod storage_buckets;
#[cfg(feature = "molio")]
pub(crate) mod viewport_edit;
pub(crate) mod web_locks;

pub(crate) use self::storage_access::request_storage_access_with_types;
pub(crate) use self::window_runtime::{
    LegacyStorageQuotaCallbackOutcome, LegacyStorageQuotaCallbackTask,
    LegacyStorageQuotaCallbackTaskEffect, window_close_callback, window_focus_callback,
    window_noop_callback,
};

pub use moli_storage_service::DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES;

#[cfg(test)]
pub(crate) use self::css_runtime::css_lazy_state_diagnostics;
pub(crate) use self::css_runtime::install_css_runtime_state_for_document;
#[cfg(any(feature = "devtools", test))]
pub(crate) use self::events::construct_native_touch_event;
#[cfg(feature = "devtools")]
pub(crate) use self::events::construct_original_text_input_event;
pub(crate) use self::events::{
    clear_input_event_target_ranges, construct_original_event,
    construct_original_page_reveal_event, construct_original_page_transition_event,
    construct_original_storage_event_utf16, construct_svg_time_event,
};
#[cfg(any(feature = "devtools", test))]
pub(crate) use self::touch_runtime::construct_native_touch;
pub(crate) use crypto::{
    CryptoKeyAlgorithmClonePayload, CryptoKeyClonePayload, WebCryptoRejection, WebCryptoTaskResult,
    crypto_key_clone_payload_from_object, crypto_key_object_from_clone_payload,
};
pub(crate) use css_fontface_runtime::{
    check_realtime_document_font_readiness, font_face_raw_family, mark_font_face_css_connected,
    new_font_face_set, rebuild_font_face_set_faces, settle_document_font_face_set_ready,
    sync_realtime_document_font_face_set,
};
pub(crate) use history_mutation::update_history_for_document_open;
#[cfg(feature = "molio")]
pub(crate) use location_navigation::navigate_top_level_from_browser;
pub(crate) use location_navigation::{
    HyperlinkNavigationOptions, LocationNavigationKind,
    dispatch_top_level_navigation_event_with_source_element,
    history_entry_seed_for_cross_document_location, history_entry_seed_for_location_kind,
    is_native_location, navigate_borrowed_location, navigate_child_meta_refresh,
    navigate_location_object_for_element_fragment, navigate_location_object_for_hyperlink,
    navigate_location_object_with_child_navigate_event,
    navigate_location_object_with_source_element, navigate_top_level_meta_refresh,
    navigate_top_level_same_document_from_browser, queue_related_popup_navigation,
    resolve_cross_window_location_target,
};
pub(crate) use navigation_cancellation::{
    NavigationCancellationReason, inform_about_canceled_navigation_for_window,
    stop_navigation_for_window_and_descendants,
};
pub(crate) use navigation_events::dispatch_cross_document_navigation_navigate_event_for_window_with_type_and_form_data;
pub(crate) use navigation_events::{
    PageSwapNavigation, construct_original_hash_change_event,
    dispatch_beforeunload_for_runtime_owner, dispatch_pagehide_for_runtime_owner,
    dispatch_pageswap_for_runtime_owner,
};
pub(crate) use navigation_history_pruning::{
    NavigationHistoryPrunePlan, apply_navigation_history_prune_plan,
    finalize_navigation_history_prune, plan_navigation_history_prune,
};
pub(crate) use navigation_result::finish_cross_document_navigation_for_window;
pub(crate) use navigation_result::{
    NavigationFinishedResultApplication, apply_pending_navigation_finished_result,
};
pub(crate) use navigation_traversal_coordinator::abort_history_traversal_admissions;
pub(crate) use navigation_traversal_execution::{
    apply_authorized_history_traversal_task, reject_canceled_history_traversal_results,
    resume_pending_history_traversals,
};
pub(crate) use selection::{
    EditingAlignment, EditingAlignmentState, EditingInlineProperty, EditingInlineStyle,
    EditingInlineStyleOverrides, EditingInlineStyleState, EditingInlineValueState, EditingListKind,
    EditingListState, FormatBlockState, align_editable_selection, delete_editable_selection,
    editable_selection_alignment_state, editable_selection_format_block_state,
    editable_selection_inline_style_state, editable_selection_inline_value_state,
    editable_selection_list_state, editing_styles_at_caret, focus_element_selection,
    format_block_host_allows_children, format_editable_selection, indent_editable_selection,
    link_editable_selection, remove_editable_selection_formatting,
    replace_editable_selection_fragment, replace_editable_selection_horizontal_rule,
    replace_editable_selection_line_break, replace_editable_selection_paragraph,
    replace_editable_selection_text, replace_editable_selection_with_image,
    restore_editing_selection, set_editable_selection_inline_value,
    toggle_editable_selection_inline_style, toggle_editable_selection_list,
    unlink_editable_selection,
};
#[cfg(feature = "devtools")]
pub(crate) use selection_surface::window_selection_is_collapsed;
pub(crate) use selection_surface::{
    bind_isolated_window_selection_owner, selection_text_for_clipboard, selection_value_for_window,
    sync_selection_owner_document_for_window,
};
pub(crate) use shared::{dom_time_since_origin_millis, unix_epoch_millis};
pub(crate) mod encoded_frames;
mod specs;
use moli_webapi::streams::adapter as stream_adapter;
mod streams;
mod style_font_template;
pub(crate) mod svg_runtime;
use moli_webapi::touch as touch_runtime;
mod trusted_types;
mod url_form;
mod url_pattern;
use moli_webapi::url_search_params as url_search_params_runtime;
pub(crate) mod sanitizer;
pub(crate) use url_pattern::RoutingPatternInput;
pub(crate) mod rtc_certificate;
mod rtc_rtp;
mod view_transition_runtime;
mod web_audio_runtime;
pub(crate) use web_audio_runtime::WorkletRenderTask;
pub(crate) use web_audio_runtime::decode as web_audio_decode;
pub(crate) use web_audio_runtime::realtime_context as web_audio_realtime;
pub(crate) use web_audio_runtime::retire_audio_contexts_in_current_realm;
pub(crate) use web_audio_runtime::{
    install_audio_worklet_worker_bindings, receive_audio_worklet_construction,
    receive_audio_worklet_module,
};
mod web_storage;
mod webassembly_runtime;
pub(crate) use rtc_rtp::rtp_transceivers::apply_task as apply_webrtc_task;
pub(crate) use rtc_rtp::script_transform::run_worker_task as run_rtp_transform_worker_task;
mod websocket;
pub(crate) mod webtransport;
mod window_accessors;
pub(crate) use window_accessors::{
    window_closed_value, window_frames_value, window_length_value, window_opener_value,
    window_parent_value, window_self_value, window_top_value,
};
mod window_events;
mod window_lazy_surface;
mod window_receiver;
pub(crate) use window_receiver::{is_window_receiver, require_same_origin_window_receiver};
mod window_runtime;

pub(crate) use form_data_runtime::{
    construct_form_data_entries_for_form, form_data_entries_multipart_body,
    form_data_entries_to_string_pairs, form_data_object_from_entries_for_window,
    form_data_object_from_multipart_bytes, form_data_object_from_urlencoded_bytes,
    snapshot_form_data_value,
};
pub(crate) use view_transition_runtime::run_view_transition_update_callback;
pub(crate) use webassembly_runtime::{
    mark_module_instantiation_exceeds_v8_limit, module_instantiation_exceeds_v8_limit,
};
pub(crate) use window_runtime::{
    PublishedServiceWorker, ServiceWorkerClientMessageCallbackDispatchEffect,
    ServiceWorkerClientMessageDispatchEffect, ServiceWorkerInternalEventCallbackDispatchEffect,
    ServiceWorkerWindowObjects, dispatch_service_worker_client_message_body,
    dispatch_service_worker_controller_change, dispatch_service_worker_lifecycle_notification,
    dispatch_worker_service_worker_client_message_body,
    dispatch_worker_service_worker_controller_change, publish_service_worker_client_message_source,
    rebind_service_worker_container, retire_service_worker_container,
    settle_service_worker_ready_completion, settle_service_worker_registration_completion,
    settle_service_worker_unregister_completion,
};
mod window_template;
mod worker_host;
mod worker_location_runtime;

pub(super) use self::assets::ContextBootstrapAssets;
use self::assets::{
    build_constructor_template, build_constructor_template_for_profile,
    build_constructor_template_with_callback,
};
pub(crate) use self::broadcast_channel::{
    dispatch_authorized_page_broadcast_channel_event, dispatch_broadcast_channel_events_for_channel,
};
pub(crate) use self::canvas::{
    BitmapRejection, BitmapTaskResult, Canvas2dSettings, CanvasBlobCompletion, CanvasBlobEncodeJob,
    CanvasBlobFile, CanvasBlobPromise, CanvasBlobTask, CanvasBlobTaskEffect, CanvasContextKind,
    ImageBitmapClonePayload, OffscreenCanvasTransferPayload, attach_canvas_like_context_object,
    build_bitmap_renderer_context, build_canvas_rendering_context_2d_object,
    build_image_bitmap_from_clone_payload, build_offscreen_canvas_object,
    build_webgl_context_object, build_webgl2_context_object, canvas_like_to_data_url,
    create_image_bitmap_callback, detach_image_bitmap, image_bitmap_clone_payload_from_object,
    parse_canvas_2d_settings, reset_html_canvas_backing_store_for_dimension_assignment,
    settle_bitmap_task_result, transfer_offscreen_canvas,
};
pub(crate) use self::constructors::{
    WebTransportErrorClonePayload, WebTransportErrorSource, build_dom_exception_object,
    build_quota_exceeded_error_object, build_web_transport_error,
    build_web_transport_error_from_clone_payload, dom_exception_clone_fields,
    ensure_dom_implementation_singleton, install_dom_exception_error_classifier,
    new_dom_error_value, new_dom_exception_value, new_most_derived_dom_exception_value,
    new_quota_exceeded_error_value, quota_exceeded_error_clone_fields, throw_dom_exception_value,
    web_transport_error_clone_payload_from_object,
};
pub(crate) use self::css_stylesheet_runtime::{
    adopted_style_sheet_installations_from_value, bind_css_style_sheet_to_live_stylesheet,
    clear_css_style_sheet_owner_node, css_style_sheet_constructor_document_handle,
    css_style_sheet_id, css_style_sheet_is_constructed, initialize_css_module_style_sheet_object,
    initialize_css_style_sheet_rules_from_text, load_css_module_style_sheet_rules,
    new_css_style_sheet_object, new_style_sheet_list_object, set_css_style_sheet_href,
    set_css_style_sheet_origin_clean, set_css_style_sheet_owner_node,
    set_style_sheet_list_contents, sync_constructed_css_style_sheet_rules_from_text,
    sync_css_style_sheet_document_adopted_owner_tracking,
    sync_css_style_sheet_media_list_from_owner,
    sync_css_style_sheet_shadow_root_adopted_owner_tracking,
};
pub(crate) use self::dom_rect::build_dom_rect_object;
pub(crate) use self::dom_rect_list::build_dom_rect_list_object;

pub(crate) fn build_encoded_chunk_from_clone_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    payload: moli_webapi::encoded_chunk::ChunkClonePayload,
) -> Option<v8::Local<'s, v8::Object>> {
    if !exposed_interfaces::is_realm_interface_exposed(scope, name) {
        return None;
    }
    match name {
        "EncodedAudioChunk" => {
            moli_webapi::encoded_chunk::audio::build_from_clone_payload(scope, payload)
        }
        "EncodedVideoChunk" => {
            moli_webapi::encoded_chunk::video::build_from_clone_payload(scope, payload)
        }
        _ => None,
    }
}

pub(crate) use self::events::{
    EVENT_DISPATCHING_SLOT, EVENT_MOUSE_POSITIONLESS_SLOT, EVENT_PASSIVE_SLOT,
    EVENT_STOP_IMMEDIATE_PROPAGATION_SLOT, EVENT_STOP_PROPAGATION_SLOT, EventHandlerType,
    apply_before_unload_event_handler_return_value, apply_event_handler_return_value,
    clear_event_composed_path, construct_original_error_event, construct_original_message_event,
    error_event_handler_arguments, event_attribute, event_backing, event_bool_attribute,
    event_callback_values, event_initialized, event_internal_bool_flag, event_is_dispatching,
    event_is_error_event, event_is_mouse_event, event_private_value,
    event_source_retargets_on_access, initialize_event_object,
    initialize_native_security_policy_violation_event, mark_agent_submit_event, mark_event_trusted,
    new_event_state, new_event_wrapper, node_event_callback_values, set_event_composed_path,
    set_event_internal_flag, set_event_private_value, set_event_source_value, set_event_trusted,
    submit_event_submitter_value,
};
#[cfg(all(test, feature = "devtools"))]
pub(crate) use self::file_api::drag_data_read_count_for_test;
pub(crate) use self::file_api::{
    DataTransferStringCallbackTask, DataTransferStringCallbackTaskEffect,
    DirectoryReaderCallbackAdmission, DirectoryReaderCallbackTask,
    DirectoryReaderCallbackTaskEffect, FileEntryFileCallbackTask, FileEntryFileCallbackTaskEffect,
};

#[cfg(any(test, feature = "devtools"))]
pub(crate) use self::file_api::readonly_data_transfer_for_input;
#[cfg(feature = "devtools")]
pub(crate) use self::file_api::{
    DragDataStoreMode, NativeDragDataStore, create_drag_data_transfer_view,
    create_external_drag_data_store, create_native_drag_data_store, finish_drag_data_transfer_view,
    native_data_transfer_drop_effect, native_data_transfer_effect_allowed,
    native_data_transfer_file_count, native_data_transfer_files, native_data_transfer_get_data,
    native_data_transfer_has_type, native_set_drag_drop_effect, populate_native_drag_data_store,
    protect_native_drag_source_view, read_string_drag_data, replace_drag_data_store_contents,
    update_drag_data_store_operations_mask,
};
pub(crate) use self::file_api::{
    FileReaderReadMode, FileReadingTask, build_file_list_object, build_file_object,
    build_file_object_unpublished, file_clone_metadata, file_list_files_from_object,
    finish_file_reader_read, flush_one_pending_file_reading_task, queue_file_reading_task,
    selected_file_from_object, set_file_relative_path,
};
pub(crate) use self::file_api::{
    build_clipboard_data_transfer, clipboard_data_transfer_contents,
    disable_clipboard_data_transfer,
};
pub(crate) use self::form_data_runtime::form_data_request_body;
pub(crate) use self::geometry_clone::{
    GeometryClonePayload, build_geometry_object_from_clone_payload,
    build_geometry_quad_from_cloned_points, geometry_clone_payload_from_object,
    geometry_quad_clone_points,
};
use self::geometry_runtime::{build_dom_point_object, optional_dom_point_init_arg};
pub(crate) use self::image_data::{
    ImageDataClonePayload, build_image_data_object_from_clone_payload,
    build_image_data_object_from_legacy_bytes, image_data_clone_payload_from_object,
};
pub(crate) use self::indexed_db::{
    IndexedDbTaskId, discard_indexed_db_task_by_id, flush_indexed_db_task_by_id,
    flush_indexed_db_transaction_starts, flush_next_indexed_db_task, indexed_db_has_pending_tasks,
    indexed_db_has_pending_work, install_worker_indexed_db_runtime_state,
    retain_indexed_db_state_in_retired_realm, retire_indexed_db_context,
    set_indexed_db_manager_for_context, set_worker_indexed_db_task_wake_for_context,
};
pub use self::indexed_db::{
    Key as IndexedDbKey, ObjectStoreOptions as IndexedDbObjectStoreOptions, SharedIndexedDbManager,
    TransactionMode as IndexedDbTransactionMode, WeakIndexedDbManager, clear_indexed_db_origin,
    clear_indexed_db_origins_with_prefix, downgrade_indexed_db_manager,
    indexed_db_origin_usage_bytes, new_indexed_db_manager, new_sqlite_indexed_db_manager,
    new_sqlite_indexed_db_manager_with_runtime,
};
pub(crate) use self::indexed_db::{
    bind_indexed_db_factory_to_window_execution_context,
    materialized_indexed_db_factory_for_window, scoped_indexed_db_factory,
};
#[cfg(test)]
pub(crate) use self::indexed_db::{
    indexed_db_manager_context_slot_present_for_test,
    indexed_db_manager_isolate_slot_present_for_test, indexed_db_request_state_entries_for_test,
    indexed_db_transaction_state_entries_for_test,
};
pub(in crate::context_bootstrap) use self::indexed_db::{
    indexed_db_usage_bytes_for_storage_key, scoped_storage_bucket_indexed_db_factory,
};
pub(crate) use self::location_runtime::refresh_global_location_security_origin;
pub(crate) use self::location_runtime::sync_global_location_runtime_state;
pub(crate) use self::location_runtime::{
    install_document_location_accessor, sync_window_location_history_navigation_runtime_surface,
    sync_window_location_runtime_state, window_location_href,
};
pub(crate) use self::media_cues::{
    new_vtt_cue_for_parsed, new_vtt_region_for_parsed, set_text_track_cue_track, text_track_cue_id,
    text_track_cue_times, text_track_cue_track,
};
#[cfg(feature = "devtools")]
pub(crate) use self::media_queries::SimpleObjectEventListenerInspectorSnapshot;
#[cfg(feature = "devtools")]
pub(crate) use self::media_queries::simple_event_target_inspector_listener_snapshots;
pub(crate) use self::media_queries::{
    ResolvedSimpleEventTarget, clear_simple_event_target_listeners, dispatch_media_query_events,
    dispatch_simple_event_target_event, dispatch_simple_event_target_event_collecting_errors,
    dispatch_simple_event_target_event_with_ancestors,
    dispatch_simple_event_target_event_with_checkpoint,
    dispatch_simple_event_target_event_with_original_target, initialize_simple_event_target,
    invoke_simple_event_target_listeners, simple_event_target_handler_getter_callback,
    simple_event_target_handler_setter_callback, simple_object_event_activate_uncompiled_handler,
    simple_object_event_listeners_snapshot, simple_object_event_set_handler,
    simple_object_event_target_register_webidl_listener, simple_object_has_event_listeners,
};
pub(crate) use self::message_ports::current_message_port_registry;
use self::message_ports::schedule_scope_callback;
pub(crate) use self::message_ports::{
    MessagePortDeliveryRunResult, MessagePortRealmBinding, TransferredMessagePort,
    detach_message_port_owner_for_transfer, detach_transferred_message_port,
    discard_message_port_channel, dispatch_one_authorized_message_port_event,
    dispatch_one_message_port_event_for_port, ensure_message_port_wrapper_for_id,
    ensure_message_port_wrapper_for_id_in_realm, message_port_id_from_object,
    message_port_keeps_event_loop_alive, message_port_transfer_from_object,
    new_disconnected_message_port_object,
};
pub(crate) use self::microtask_checkpoint::{
    install_agent_microtask_checkpoint_tasks, run_end_of_microtask_checkpoint_tasks,
};
pub(crate) use self::navigation_bootstrap::{
    reset_window_location_history_navigation_runtime_state, reset_window_location_runtime_state,
};
pub(crate) use self::navigation_events::dispatch_cross_document_navigation_navigate_event_for_window;
pub(crate) use self::navigation_events::dispatch_srcdoc_navigation_navigate_event_for_window;
pub(crate) use self::navigation_mutation::apply_local_window_location_navigation;
pub(crate) use self::navigation_restore::{
    capture_inherited_history_for_browser_commit, commit_navigation_history_for_document,
    inherited_history_seed_for_browser_commit, install_navigation_bootstrap_entry,
    install_navigation_bootstrap_entry_for_holder, install_navigation_entry_view_for_holder,
};
pub(crate) use self::navigation_traversal::queue_top_level_history_traversal_by_delta;
#[cfg(feature = "molio")]
pub(crate) use self::navigation_traversal::queue_viewport_history_traversal_by_delta;
pub(crate) use self::navigator_runtime::install_worker_navigator_runtime_state;
pub(crate) use self::navigator_runtime::{
    bind_window_navigator_identity_seed, navigator_owner_dispatch_scope,
    set_window_navigator_identity,
};
pub(crate) use self::navigator_runtime::{
    dispatch_screen_orientation_change, dispatch_window_visual_viewport_resize,
    notify_geolocation_override_changed,
};
pub(crate) use self::notification_runtime::{
    build_notification_object_from_snapshot, notification_get_options_tag,
    notification_options_payload,
};
#[cfg(test)]
pub(crate) use self::performance_runtime::bind_window_performance_seed;
pub(crate) use self::performance_runtime::record_long_task_entry;
pub(crate) use self::performance_runtime::{
    FetchResourceTiming, ResourcePerformanceEntry, ResourceTimingInitiator,
    bind_document_performance, bind_window_document_performance, current_performance_time_origin,
    current_window_performance_time_origin_seed, increment_performance_event_count,
    project_document_lifecycle_timing, project_window_document_lifecycle_timing,
    record_resource_performance_entry, run_resource_timing_buffer_full_task,
};
use self::range_live::{
    update_live_ranges_for_character_data_edit, update_live_ranges_for_character_data_reset,
    update_live_ranges_for_child_insertion, update_live_ranges_for_child_removal,
    update_live_ranges_for_detached_character_data_edit,
    update_live_ranges_for_detached_character_data_reset,
    update_live_ranges_for_detached_child_insertion, update_live_ranges_for_detached_text_split,
    update_live_ranges_for_text_split,
};
pub(crate) use self::runtime_state::define_replaceable_window_property;
pub(super) use self::runtime_state::finish_context_bootstrap;
pub(crate) use self::runtime_state::install_webassembly_runtime_state;
#[cfg(feature = "wpt-extensions")]
pub(crate) use self::runtime_state::install_wpt_webdriver_runtime_state;
pub(crate) use self::runtime_state::set_window_origin_runtime_state;
pub(crate) use self::runtime_state::{
    ORIGINAL_WEBASSEMBLY_COMPILE_ERROR_CONSTRUCTOR_SLOT,
    ORIGINAL_WEBASSEMBLY_GLOBAL_VALUE_GETTER_SLOT, ORIGINAL_WEBASSEMBLY_INSTANCE_CONSTRUCTOR_SLOT,
    ORIGINAL_WEBASSEMBLY_LINK_ERROR_CONSTRUCTOR_SLOT,
};
pub(crate) use self::shared::SIMPLE_EVENT_TARGET_LISTENERS_SLOT;
#[cfg(test)]
pub(crate) use self::shared::structured_deserialize_value;
#[cfg(test)]
pub(crate) use self::shared::structured_serialize_value;
pub(in crate::context_bootstrap) use self::shared::*;
pub(crate) use self::shared::{
    CHILD_BROWSING_CONTEXT_HANDLE_SLOT, WINDOW_CUSTOM_ELEMENTS_SLOT, WINDOW_DOCUMENT_SLOT,
    WINDOW_NAME_SLOT,
};
pub(crate) use self::shared::{
    RuntimeMessageSourceSecurity, SharedMemoryAgentCluster, prepare_value_for_window_post_message,
    runtime_message_allowed_for_current_target, runtime_message_allowed_for_target,
    shared_array_buffer_constructor_enabled_callback, structured_clone_value,
    structured_clone_value_with_options, structured_deserialize_value_for_message_event,
    structured_serialize_fetch_abort_reason, structured_serialize_value_for_post_message,
};
pub(crate) use self::shared::{
    console_arg_remote_object_json, console_label_arguments, current_console_stack,
    forward_native_console_arguments, initialize_console_namespace,
    install_console_message_buffers_for_context, install_registered_window_console_memory,
    snapshot_console_message_details_for_current_context,
    snapshot_console_messages_for_current_context,
};
pub(crate) use self::shared_worker_host::dispatch_shared_worker_client_error;
use self::specs::constructor_specs;
pub(crate) use self::storage_buckets::set_storage_bucket_store_for_context;
pub use self::storage_buckets::{
    SharedStorageBucketStore, StorageBucketIdentity, new_shared_sqlite_storage_bucket_store,
    new_shared_sqlite_storage_bucket_store_with_cache_root,
    new_shared_sqlite_storage_bucket_store_with_cache_root_and_indexed_db_manager,
    new_shared_sqlite_storage_bucket_store_with_storage_service, new_shared_storage_bucket_store,
    new_shared_storage_bucket_store_with_indexed_db_manager,
    new_shared_storage_bucket_store_with_storage_service,
    new_shared_storage_bucket_store_with_storage_service_and_indexed_db_manager,
    storage_bucket_indexed_db_storage_key,
};
pub(crate) use self::stream_adapter::{
    begin_readable_stream_body_consumption, cancel_readable_stream,
    cancel_readable_stream_for_fetch, close_stream, enqueue_byte_chunk, error_stream,
    maybe_pull_stream, prepare_readable_stream_read_with_steps, readable_stream_disturbed,
    readable_stream_error, readable_stream_has_pipe_owner, readable_stream_locked,
    require_internal_stream_value,
};
pub(crate) use self::streams::{
    ReadableStreamClonePayload, RequestBodyOwner, RequestBodyProducer, TransformStreamClonePayload,
    WritableStreamClonePayload, build_readable_stream_clone_shell,
    build_transform_stream_clone_shell, build_writable_stream_clone_shell,
    initialize_readable_stream_clone_shell, initialize_request_body_stream,
    initialize_transform_stream_clone_shell, initialize_writable_stream_clone_shell,
    install_request_body_abort, new_readable_stream_from_array_buffer,
    new_readable_stream_from_source, prepare_readable_stream_transfer,
    prepare_transform_stream_transfer, prepare_writable_stream_transfer, proxy_fetch_body_stream,
    request_body_owner, tee_fetch_body_stream, transfer_request_body,
};
pub(crate) use self::time_ranges::new_time_ranges_value;
#[cfg(test)]
pub(crate) use self::trusted_types::trusted_types_lazy_state_materialized;
pub(crate) use self::trusted_types::{
    CompliantParserOptions, TrustedTypeKind, TrustedTypesCodeGenerationCheck,
    UnsafeHtmlFragmentArgs, UnsafeHtmlStreamArgs, check_javascript_url_trusted_types,
    install_trusted_types_runtime_state, trusted_html_dom_string_or_throw,
    trusted_html_string_or_throw, trusted_html_value_string,
    trusted_script_string_for_script_element_execution, trusted_script_string_or_type_error,
    trusted_script_url_string_or_throw, trusted_type_kind, trusted_type_string_or_throw,
    trusted_type_string16, trusted_type_string16_or_throw, trusted_types_code_generation_check,
};
pub(crate) use self::url_search_params_runtime::url_search_params_request_body;
pub(crate) use self::web_storage::{WebStorageEventRecipient, install_storage_aliases_for_window};
pub(crate) use self::webassembly_runtime::{
    set_current_context_webassembly_default_prototype, webassembly_default_prototype_for_context,
};
pub(crate) use self::websocket::{
    WebSocketDispatchResult, WebSocketStreamAbortRegistration, dispatch_websocket_event,
};
pub(crate) use self::window_events::{
    WINDOW_EVENT_HANDLER_PROPERTIES, clear_simple_window_event_handler_values,
    dispatch_window_callback_exception, dispatch_window_error_event,
    dispatch_window_error_event_with_details, dispatch_window_promise_rejection_event,
    dispatch_window_report_error_message, install_secure_window_event_handler_accessors,
    install_simple_window_event_handlers, is_window_event_handler_property,
    window_event_handler_properties,
};
#[cfg(test)]
pub(crate) use self::window_lazy_surface::window_lazy_surface_diagnostics;
pub(crate) use self::window_lazy_surface::{
    WindowLazySurface, ensure_window_lazy_surface_object,
    rematerialize_window_lazy_surface_if_cached,
};
use self::window_runtime::global_caches_getter_callback;
pub(crate) use self::window_template::install_window_own_template_bindings;
pub(crate) use self::worker_host::{
    NestedWorkerScriptLoad, NestedWorkerScriptLoadCompletion, complete_nested_worker_script_load,
    dispatch_worker_error_event_with_kind, dispatch_worker_event,
    flush_pending_worker_messages_for_listener, worker_has_message_delivery_listener,
};
pub(crate) use self::worker_location_runtime::install_worker_location_runtime_state;
pub(super) use super::{
    blob,
    native_bridge::{self, PageScriptHost},
    util::{
        callback_data_item, context_host_ptr_from_global_bridge, get_private_value,
        object_number_property, set_private_value, throw_type_error, v8_string, v8str,
    },
};
use crate::web_api_interfaces;
use anyhow::{Result, anyhow};
pub(crate) use exposed_interfaces::{
    ensure_intrinsic_interface_constructor, ensure_intrinsic_interface_prototype,
    has_intrinsic_interface_registry,
};
pub(crate) use moli_web_storage::web_storage_area_key_for_storage_key;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

const WORKER_CURRENT_SCRIPT_URL_SLOT: &str = "__moliWorkerCurrentScriptUrl";

pub(crate) fn current_child_frame_id_for_runtime_scope(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    let owner = self::navigation_window::runtime_window_owner(scope, global);
    let handle =
        self::navigation_window::child_browsing_context_handle_for_runtime_owner(scope, owner)?;
    host.frame_owner_frame_id_for_child_handle(handle)
        .map(|frame_id| frame_id.0)
}

pub(crate) fn current_child_browsing_context_handle_for_runtime_scope(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::document_runtime::DomHandle> {
    if let Some(handle) = native_bridge::active_child_window_handle(scope) {
        return Some(handle);
    }
    child_browsing_context_handle_for_current_realm_scope(scope)
}

pub(crate) fn child_browsing_context_handle_for_current_realm_scope(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::document_runtime::DomHandle> {
    let global = scope.get_current_context().global(scope);
    if let Some(handle) = get_private_value(scope, global, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)
        .and_then(|value| self::navigation_window::dom_handle_from_marker_value(scope, value))
    {
        return Some(handle);
    }
    let key = v8str(scope, CHILD_BROWSING_CONTEXT_HANDLE_SLOT);
    if let Some(handle) = global
        .get(scope, key.into())
        .and_then(|value| self::navigation_window::dom_handle_from_marker_value(scope, value))
    {
        return Some(handle);
    }
    let owner = self::navigation_window::runtime_window_owner(scope, global);
    self::navigation_window::child_browsing_context_handle_for_runtime_owner(scope, owner)
}

pub(crate) fn build_lightweight_popup_window_navigator_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_popup: u64,
) -> Result<v8::Local<'s, v8::Object>> {
    navigator_runtime::build_lightweight_popup_window_navigator_object(scope, owner_popup)
}

fn find_constructor_spec(name: &str) -> Result<self::specs::ConstructorSpec> {
    constructor_specs()
        .into_iter()
        .find(|spec| spec.interface.name() == name)
        .ok_or_else(|| anyhow!("missing context bootstrap constructor spec `{name}`"))
}

#[cfg(test)]
pub(crate) fn build_named_constructor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    name: &str,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    build_constructor_template(scope, find_constructor_spec(name)?)
}

/// Installs a Worker interface which still owns bootstrap-time concrete state
/// outside the shared lazy template registry.
fn install_worker_constructor(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    name: &'static str,
) -> Result<()> {
    let template = build_constructor_template(scope, find_constructor_spec(name)?)?;
    let constructor = template
        .get_function(scope)
        .ok_or_else(|| anyhow!("failed to instantiate eager worker constructor `{name}`"))?;
    define_global_value(scope, global, name, constructor.into())?;
    install_to_string_tag(scope, global, name, name);
    Ok(())
}

pub(crate) fn install_worker_lazy_exposed_interfaces<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    realm_kind: exposed_interfaces::RealmKind,
    secure_context: bool,
) -> Result<()> {
    let specs = constructor_specs();
    exposed_interfaces::install_worker_exposed_interfaces(
        scope,
        global,
        realm_kind,
        secure_context,
        specs,
    )?;
    if !secure_context {
        return Ok(());
    }
    GlobalCachesAccessorDeclaration::default()
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize worker caches accessor: {error}"))
}

pub(crate) fn prepare_worker_event_target_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    realm_kind: exposed_interfaces::RealmKind,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    exposed_interfaces::prepare_worker_event_target_template(scope, realm_kind, constructor_specs())
}

pub(in crate::context_bootstrap) fn build_profiled_exposed_interface_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    spec: self::specs::ConstructorSpec,
    profile: exposed_interfaces::TemplateBuildProfile,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    if profile == exposed_interfaces::TemplateBuildProfile::Window {
        let template = build_constructor_template(scope, spec)?;
        if spec.interface.name() == "XMLHttpRequest" {
            crate::network_host::install_window_xml_http_request_template_bindings(scope, template);
        }
        return Ok(template);
    }
    let template = match spec.interface.name() {
        "DOMMatrixReadOnly" => build_constructor_template_with_callback(
            scope,
            spec,
            0,
            profile,
            geometry_runtime::dom_matrix_readonly_worker_constructor_callback,
        )?,
        "DOMMatrix" => build_constructor_template_with_callback(
            scope,
            spec,
            0,
            profile,
            geometry_runtime::dom_matrix_worker_constructor_callback,
        )?,
        "StorageManager" => {
            let template = navigator_runtime::build_storage_manager_worker_template(scope);
            template.read_only_prototype();
            exposed_interfaces::install_interface_template_metadata(
                scope,
                template,
                "StorageManager",
            );
            template
        }
        "AbortSignal" => {
            let template = WorkerAbortSignalTemplateDeclaration::build(scope);
            template.read_only_prototype();
            exposed_interfaces::install_interface_template_metadata(
                scope,
                template,
                spec.interface.name(),
            );
            template
        }
        "AbortController" => {
            let template = WorkerAbortControllerTemplateDeclaration::build(scope);
            template.read_only_prototype();
            exposed_interfaces::install_interface_template_metadata(
                scope,
                template,
                spec.interface.name(),
            );
            template
        }
        _ => build_constructor_template_for_profile(scope, spec, profile)?,
    };
    if profile == exposed_interfaces::TemplateBuildProfile::DedicatedWorker
        && spec.interface.name() == "FileSystemFileHandle"
    {
        opfs::install_file_system_file_handle_sync_template_binding(scope, template);
    }
    Ok(template)
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
pub(in crate::context_bootstrap) struct GlobalCachesAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = global_caches_getter_callback,
        data = false,
        enumerable
    )]
    caches: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain, receiver = crate::context_bootstrap::is_window_receiver)]
pub(in crate::context_bootstrap) struct WindowCachesAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = global_caches_getter_callback,
        data = true,
        enumerable,
        access_policy = crate::context_bootstrap::require_same_origin_window_receiver
    )]
    caches: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct WorkerBase64OperationsDeclaration {
    #[webapi(
        method,
        callback = self::window_runtime::global_btoa_callback,
        length = 1
    )]
    btoa: (),
    #[webapi(
        method,
        callback = self::window_runtime::global_atob_callback,
        length = 1
    )]
    atob: (),
}

pub(crate) fn install_worker_base64_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    WorkerBase64OperationsDeclaration::default()
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize worker base64 operations: {error}"))
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AbortSignal, enumerable)]
struct WorkerAbortSignalTemplateDeclaration {
    #[webapi(
        static_method = "abort",
        length = 0,
        callback = crate::worker::abort::worker_abort_signal_static_abort_callback
    )]
    abort_static: (),

    #[webapi(
        static_method = "timeout",
        length = 1,
        callback = crate::worker::abort::worker_abort_signal_timeout_callback
    )]
    timeout: (),

    #[webapi(
        static_method = "any",
        length = 1,
        callback = crate::worker::abort::worker_abort_signal_any_callback
    )]
    any: (),

    #[webapi(
        method = "throwIfAborted",
        length = 0,
        callback = crate::worker::abort::worker_abort_signal_throw_if_aborted_callback
    )]
    throw_if_aborted: (),

    #[webapi(accessor_property, getter = crate::worker::abort::worker_abort_signal_aborted_getter_function)]
    aborted: (),

    #[webapi(accessor_property, getter = crate::worker::abort::worker_abort_signal_reason_getter_function)]
    reason: (),

    #[webapi(
        accessor_property,
        getter = abort_signal_events::onabort_getter,
        setter = abort_signal_events::onabort_setter
    )]
    onabort: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::AbortController,
    constructor_callback = crate::worker::abort::worker_abort_controller_constructor_callback,
    constructor_length = 0,
    enumerable)]
struct WorkerAbortControllerTemplateDeclaration {
    #[webapi(
        accessor_property,
        getter = crate::worker::abort::worker_abort_controller_signal_getter
    )]
    signal: (),

    #[webapi(
        method = "abort",
        length = 0,
        callback = crate::worker::abort::worker_abort_controller_abort_callback
    )]
    abort: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment, prototype = "WorkerGlobalScope", enumerable)]
struct WorkerGlobalScopePerformancePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = worker_performance_getter_callback,
        setter = worker_performance_setter_callback
    )]
    performance: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment, prototype = "WorkerGlobalScope", enumerable)]
struct WorkerGlobalScopeCryptoPrototypeDeclaration {
    #[webapi(accessor_property, getter = worker_crypto_getter_callback)]
    crypto: (),
}

pub(crate) fn initialize_worker_performance_realm_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    cross_origin_isolated: bool,
) -> Result<()> {
    self::performance_runtime::install_worker_performance_runtime_state(
        scope,
        global,
        cross_origin_isolated,
    )?;
    install_worker_performance_global_attribute(scope, global)
}

fn install_worker_performance_global_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let performance = get_private_value(scope, global, WINDOW_PERFORMANCE_SLOT)
        .filter(|value| !value.is_undefined())
        .ok_or_else(|| anyhow!("worker performance runtime state did not install performance"))?;
    let Some(prototype) = global_constructor_prototype(scope, "WorkerGlobalScope") else {
        return define_global_value(scope, global, "performance", performance);
    };
    WorkerGlobalScopePerformancePrototypeDeclaration::default()
        .initialize(scope, prototype)
        .map_err(|error| anyhow!("failed to initialize WorkerGlobalScope performance: {error}"))
}

fn worker_performance_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_current_worker_global_receiver(scope, args.this()) {
        return;
    }
    let global = scope.get_current_context().global(scope);
    match get_private_value(scope, global, WINDOW_PERFORMANCE_SLOT)
        .filter(|value| !value.is_undefined())
    {
        Some(value) => rv.set(value),
        None => rv.set_undefined(),
    }
}

fn worker_performance_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    if !require_current_worker_global_receiver(scope, receiver) {
        return;
    }
    let _ = receiver.define_own_property(
        scope,
        v8str(scope, "performance").into(),
        args.get(0),
        v8::PropertyAttribute::NONE,
    );
}

fn require_current_worker_global_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    receiver: v8::Local<'_, v8::Object>,
) -> bool {
    let global = scope.get_current_context().global(scope);
    if receiver.strict_equals(global.into()) {
        return true;
    }
    throw_type_error(scope, "Illegal invocation");
    false
}

pub(crate) fn initialize_worker_crypto_realm_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    subtle_crypto_available: bool,
) -> Result<()> {
    self::crypto::install_worker_crypto_runtime_state(scope, global, subtle_crypto_available)?;
    install_worker_crypto_global_attribute(scope, global)?;
    Ok(())
}

fn install_worker_crypto_global_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let Some(prototype) = global_constructor_prototype(scope, "WorkerGlobalScope") else {
        // Some unit tests install only the worker crypto surface in a bare V8
        // context. Real dedicated workers install WorkerGlobalScope first and
        // take the WebIDL prototype-attribute path below.
        return global
            .set_lazy_data_property_with_configuration(
                scope,
                v8str(scope, "crypto").into(),
                v8::LazyDataPropertyConfiguration::new(worker_crypto_lazy_getter_callback)
                    .property_attribute(v8::PropertyAttribute::DONT_ENUM),
            )
            .unwrap_or(false)
            .then_some(())
            .ok_or_else(|| anyhow!("failed to install lazy worker crypto property"));
    };
    WorkerGlobalScopeCryptoPrototypeDeclaration::default()
        .initialize(scope, prototype)
        .map_err(|error| anyhow!("failed to initialize WorkerGlobalScope crypto: {error}"))
}

fn worker_crypto_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !require_current_worker_global_receiver(scope, args.this()) {
        return;
    }
    let global = scope.get_current_context().global(scope);
    match self::crypto::ensure_worker_crypto_for_global(scope, global) {
        Ok(crypto) => rv.set(crypto.into()),
        Err(error) => throw_error(
            scope,
            &format!("Failed to materialize worker crypto: {error}"),
        ),
    }
}

fn worker_crypto_lazy_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(relevant_context) = args.holder().get_creation_context(scope) else {
        throw_error(scope, "Worker crypto holder has no creation context.");
        return;
    };
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    let global = relevant_context.global(target_scope);
    match self::crypto::ensure_worker_crypto_for_global(target_scope, global) {
        Ok(crypto) => rv.set(crypto.into()),
        Err(error) => throw_error(
            target_scope,
            &format!("Failed to materialize worker crypto: {error}"),
        ),
    }
}

pub(crate) fn initialize_worker_file_realm_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    self::resize_observer_runtime::initialize_resize_observer_runtime_state(scope, global)?;
    Ok(())
}

pub(crate) fn install_worker_script_url_runtime_state(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    script_url: &url::Url,
) -> Result<()> {
    let url = v8_string(scope, script_url.as_str())
        .ok_or_else(|| anyhow!("failed to allocate worker script url"))?;
    set_private_value(scope, global, WORKER_CURRENT_SCRIPT_URL_SLOT, url.into());
    Ok(())
}

pub(crate) fn current_worker_script_url(scope: &mut v8::PinScope<'_, '_>) -> Option<url::Url> {
    let global = scope.get_current_context().global(scope);
    get_private_value(scope, global, WORKER_CURRENT_SCRIPT_URL_SLOT)
        .and_then(|value| value.to_string(scope))
        .and_then(|value| url::Url::parse(&value.to_rust_string_lossy(scope)).ok())
}

pub(crate) fn live_ranges_character_data_edit(
    scope: &mut v8::PinScope<'_, '_>,
    target: super::document_runtime::DomHandle,
    edit_offset: u32,
    removed_count: u32,
    inserted_count: u32,
) {
    update_live_ranges_for_character_data_edit(
        scope,
        target,
        edit_offset,
        removed_count,
        inserted_count,
    );
}

pub(crate) fn live_ranges_character_data_reset(
    scope: &mut v8::PinScope<'_, '_>,
    target: super::document_runtime::DomHandle,
    removed_count: u32,
    inserted_count: u32,
) {
    update_live_ranges_for_character_data_reset(scope, target, removed_count, inserted_count);
}

pub(crate) fn live_ranges_detached_character_data_edit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    edit_offset: u32,
    removed_count: u32,
    inserted_count: u32,
) {
    update_live_ranges_for_detached_character_data_edit(
        scope,
        target,
        edit_offset,
        removed_count,
        inserted_count,
    );
}

pub(crate) fn live_ranges_detached_character_data_reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    removed_count: u32,
    inserted_count: u32,
) {
    update_live_ranges_for_detached_character_data_reset(
        scope,
        target,
        removed_count,
        inserted_count,
    );
}

pub(crate) fn live_ranges_child_insertion(
    scope: &mut v8::PinScope<'_, '_>,
    parent: super::document_runtime::DomHandle,
    index: u32,
    inserted_child: super::document_runtime::DomHandle,
) {
    update_live_ranges_for_child_insertion(scope, parent, index, inserted_child);
}

pub(crate) fn live_ranges_child_removal(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    parent: super::document_runtime::DomHandle,
    removed_child: super::document_runtime::DomHandle,
    index: u32,
    previous_sibling: Option<super::document_runtime::DomHandle>,
    state_preserving_move: bool,
) {
    update_live_ranges_for_child_removal(
        scope,
        host_ptr,
        parent,
        removed_child,
        index,
        previous_sibling,
        state_preserving_move,
    );
}

pub(crate) fn live_ranges_detached_child_insertion<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent: v8::Local<'s, v8::Object>,
    index: u32,
) {
    update_live_ranges_for_detached_child_insertion(scope, parent, index);
}

pub(crate) fn live_ranges_text_split(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    original: super::document_runtime::DomHandle,
    new_text: super::document_runtime::DomHandle,
    offset: u32,
) {
    update_live_ranges_for_text_split(scope, host_ptr, original, new_text, offset);
}

pub(crate) fn live_ranges_detached_text_split<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    original: v8::Local<'s, v8::Object>,
    new_text: v8::Local<'s, v8::Object>,
    offset: u32,
) {
    update_live_ranges_for_detached_text_split(scope, original, new_text, offset);
}

pub(crate) use self::window_accessors::{
    bind_current_child_window_document, retain_window_document_in_retired_realm,
    window_parent_or_top,
};

pub(crate) use session_history::{
    initialize_main_session_history, install_session_history_position,
    publish_removed_child_history_steps,
};

pub(crate) fn set_event_private_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    slot: &'static str,
    value: bool,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        slot,
        v8::Boolean::new(scope, value).into(),
    );
}

pub(crate) use self::events::event_trusted;
#[cfg(test)]
pub(crate) use navigator_runtime::midi_map_for_test;

#[cfg(test)]
pub(crate) use self::media_queries::install_simple_event_target_handlers;
