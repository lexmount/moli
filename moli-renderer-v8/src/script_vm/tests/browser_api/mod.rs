mod form_event_realms;
mod insert_adjacent_element_conversion;

use super::*;

mod media_attribute_namespaces;

mod abort_controller_receivers;
mod abort_signal_events;
mod abort_signal_statics;
mod adopted_style_sheets;
mod bar_prop;
mod basic_event_init;
mod broadcast_channel;
mod cache_add;
mod cache_array_results;
mod cache_query;
mod cache_query_init;
mod cache_request_state;
mod cache_results;
#[cfg(feature = "devtools")]
mod capture_click_targets;
mod chrome;
#[cfg(feature = "devtools")]
mod click_targets;
mod clipboard_exec_copy;
#[cfg(feature = "devtools")]
mod clipboard_input;
mod clipboard_storage;
#[cfg(feature = "devtools")]
mod compat_mouse_targets;
mod console;
mod control_activation;
mod crash_report;
mod crypto_misc;
mod crypto_subtle_aes;
mod crypto_subtle_digest;
mod crypto_subtle_hkdf_pbkdf;
mod crypto_subtle_hmac;
mod crypto_subtle_jwk;
mod crypto_subtle_other;
mod crypto_subtle_x25519;
mod css_image_worker;
mod css_unparsed_worker;
mod custom_event_init;
mod date_locale;
mod details;
mod document_domain_lifetime;
mod document_domain_setter;
mod document_node_factory_realms;
mod document_open_navigation_abort;
mod document_open_origin;
mod dom_event_worlds;
mod drag_data_modes;
#[cfg(feature = "devtools")]
mod drag_default_payload;
#[cfg(feature = "devtools")]
mod drag_init;
#[cfg(feature = "devtools")]
mod drag_lifecycle;
mod element_extended_bindings;
mod encrypted_media_events;
mod error_event_init;
mod event_constructor_type;
mod event_handlers;
mod event_listener_options;
mod event_listener_type;
mod event_prototype_attributes;
mod events_selection_storage;
mod font_face_event_init;
mod fontface_descriptors;
mod fonts;
#[cfg(feature = "devtools")]
mod frame_drag;
mod fullscreen;
mod gamepad;
mod history_worlds;
mod ice_candidate;
mod ice_error_event;
mod idle_callbacks;
mod idle_detection;
pub(super) mod images;
mod input_event_init;
mod input_patterns;
mod interaction_event_init;
mod joint_history_child_pushes;
mod keyboard_event_init;
mod legacy_event_init;
mod location_entry_settings;
mod media;
mod media_devices;
mod media_metadata;
mod media_player_init;
mod media_query_list_events;
mod message_channel;
mod message_event_init;
mod message_port_events;
mod message_port_lifecycle;
mod midi_events;
mod misc;
mod mouse_event_init;
#[cfg(feature = "devtools")]
mod move_button;
mod native_event_construction;
#[cfg(feature = "devtools")]
mod native_hover_paths;
mod native_owner_xhr;
mod navigation;
mod navigation_event_init;
mod navigation_recursion;
mod nested_frame_access;
mod node_tree_mutation_bindings;
mod notification_init;
mod opaque_document_cookie;
mod opaque_ranges;
mod opaque_wasm_origins;
mod parent_node_bindings;
mod payload_event_init;
mod performance;
mod performance_memory;
mod platform_identity;
mod pointer_capture;
mod pointer_lock;
mod pointing_event_init;
mod popup_document_open_listeners;
mod popup_document_open_url;
mod popup_document_stream;
mod popup_hyperlinks;
mod popup_live_document_stream;
mod prioritized_tasks;
mod promise_rejection;
mod protocol_handlers;
mod readable_algorithm_arrays;
mod request_init;
mod retained_simple_targets;
mod rtc_dictionary_init;
mod rtc_error;
mod rtc_peer_dictionary;
mod rtp_capabilities;
mod scroll_dictionary;
mod security_policy;
mod security_policy_event_init;
mod service_worker_drain;
mod session_description;
mod shadow_root_init;
mod shadow_root_receivers;
mod simple_event_dispatch;
mod simple_event_target_handlers;
mod simple_handler_object;
#[cfg(feature = "devtools")]
mod slotted_mouse_targets;
mod speech_synthesis;
mod speech_synthesis_events;
mod storage_access;
mod storage_event_init;
mod storage_events_across_pages;
mod structured_clone;
mod stylesheet_init;
mod transferable_streams;
mod traversal;
mod traversal_coordinator;
mod traversal_receivers;
mod tree_script_preparation;
mod trusted_types;
mod trusted_types_attributes;
mod ui_event_init;
mod user_activation;
mod value_errors;
mod value_event_init;
mod value_events;
mod view_transition_dictionary;
mod web_audio;
mod web_audio_curve;
mod web_audio_exponential;
mod web_audio_target;
mod web_mcp;
mod webrtc;
mod webrtc_events;
mod window_close_lifecycle;
mod window_current_event_private;
mod window_event_target;
mod window_legacy_objects;
mod window_onerror;
mod window_open_empty_url;
mod window_open_referrer;
mod window_open_special_targets;
mod window_stop_requests;
mod worker_listener_invocation;
mod worker_options;

mod xml_fragments;

mod video_codec_support;

mod borrowed_receivers;
mod event_target_identity;
mod event_target_prototype;
mod named_node_map_receivers;
mod range_bindings;
mod window_focus;
mod window_open_named_targets;

mod web_transport_error_values;
mod xpath_result_bindings;

#[cfg(feature = "devtools")]
mod native_input_realms;

mod attr_node_native_dispatch;

mod page_reveal;
mod secure_context_ancestors;
