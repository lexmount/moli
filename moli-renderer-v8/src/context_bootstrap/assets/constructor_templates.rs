use super::super::constructors::*;
use super::super::{
    animation_runtime::{
        animation_constructor_callback, document_timeline_constructor_callback,
        dom_keyframe_effect_constructor_callback,
    },
    broadcast_channel::broadcast_channel_constructor_callback,
    canvas::{
        canvas_rendering_context_2d_constructor_callback, offscreen_canvas_constructor_callback,
        offscreen_canvas_rendering_context_2d_constructor_callback, path2d_constructor_callback,
        webgl_debug_renderer_info_constructor_callback, webgl_lose_context_constructor_callback,
        webgl_rendering_context_constructor_callback,
    },
    close_watchers::close_watcher_constructor_callback,
    css_fontface_runtime::font_face_constructor_callback,
    css_runtime::{
        build_css_color_constructor_template, css_keyword_value_constructor_callback,
        css_math_clamp_constructor_callback, css_math_invert_constructor_callback,
        css_math_max_constructor_callback, css_math_min_constructor_callback,
        css_math_negate_constructor_callback, css_math_product_constructor_callback,
        css_math_sum_constructor_callback, css_matrix_component_constructor_callback,
        css_perspective_constructor_callback, css_rotate_constructor_callback,
        css_scale_constructor_callback, css_skew_constructor_callback,
        css_skew_x_constructor_callback, css_skew_y_constructor_callback,
        css_transform_value_constructor_callback, css_translate_constructor_callback,
        css_unit_value_constructor_callback, css_unparsed_value_constructor_callback,
        css_variable_reference_value_constructor_callback,
    },
    css_stylesheet_runtime::css_style_sheet_constructor_callback,
    dom_quad::dom_quad_constructor_callback,
    encoded_video_chunk::encoded_video_chunk_constructor_callback,
    events::{
        EventSubclassKind, ValueEventKind, build_event_subclass_template,
        build_value_event_template, device_motion_event_constructor,
        device_orientation_event_constructor, event_constructor_callback,
    },
    exposed_interfaces::{TemplateBuildProfile, install_interface_template_metadata},
    file_api::{
        data_transfer_constructor_callback, file_constructor_callback,
        file_reader_constructor_callback, file_reader_sync_constructor_callback,
    },
    form_data_runtime::build_form_data_constructor_template,
    geometry_runtime::{
        dom_matrix_constructor_callback, dom_matrix_readonly_constructor_callback,
        dom_point_constructor_callback, dom_point_readonly_constructor_callback,
    },
    idle_detection::idle_detector_constructor_callback,
    image_data::image_data_constructor_callback,
    location_runtime::build_location_constructor_template,
    media_cues::{
        media_error_constructor_callback, text_track_cue_constructor_callback,
        vtt_cue_constructor_callback, vtt_region_constructor_callback,
    },
    message_ports::{message_channel_constructor_callback, message_port_constructor_callback},
    navigator_runtime::clipboard_item_constructor_callback,
    notification_runtime::notification_constructor_callback,
    performance_runtime::{
        performance_mark_constructor_callback, performance_observer_constructor_callback,
    },
    range_surface::{
        build_abstract_range_template, build_opaque_range_template,
        build_range_constructor_template, build_static_range_constructor_template,
    },
    resize_observer_runtime::resize_observer_constructor_callback,
    shared_worker_host::shared_worker_constructor_callback,
    specs::{ConstructorKind, ConstructorPrototypeProperty, ConstructorSpec},
    speech_synthesis::speech_synthesis_utterance_constructor_callback,
    touch_runtime::touch_constructor_callback,
    url_form::build_url_constructor_template,
    url_search_params_runtime::build_url_search_params_constructor_template,
    video_color_space::video_color_space_constructor_callback,
    web_audio_runtime::{
        analyser_constructor, audio_buffer_constructor, audio_buffer_source_constructor_callback,
        biquad_constructor, build_audio_context_constructor_template,
        build_audio_worklet_node_constructor_template, channel_merger_constructor,
        channel_splitter_constructor, constant_source_constructor_callback, convolver_constructor,
        delay_constructor, gain_node_constructor_callback, iir_constructor,
        media_element_source_constructor_callback, offline_audio_context_constructor_callback,
        oscillator_constructor, periodic_wave_constructor, stereo_panner_constructor,
        wave_shaper_constructor,
    },
    websocket::{
        websocket_constructor_callback, websocket_error_constructor_callback,
        websocket_stream_constructor_callback,
    },
    webtransport::constructor as webtransport_constructor_callback,
    worker_host::worker_constructor_callback,
};
use super::prototype_bindings::install_constructor_template_bindings;
use crate::web_api_interfaces;
use crate::{
    blob, dom_parser, native_bridge::abort, network_host, observer_runtime, util::v8_string,
    xml_serializer,
};
use anyhow::{Result, anyhow};
use moli_webapi::rtc::{
    rtc_data_channel_event_constructor_callback, rtc_error_event_constructor_callback,
    rtc_ice_candidate_constructor_callback, rtc_peer_connection_constructor_callback,
    rtc_peer_connection_ice_event_constructor_callback,
    rtc_session_description_constructor_callback,
};

fn non_constructible_interface_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.is_construct_call()
        && let Ok(name) = v8::Local::<v8::String>::try_from(args.data())
    {
        let name = name.to_rust_string_lossy(scope);
        crate::util::throw_type_error(
            scope,
            &format!("Failed to construct '{name}': Illegal constructor"),
        );
        return;
    }
    illegal_constructor_callback(scope, args, rv);
}

pub(in crate::context_bootstrap) fn build_constructor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    spec: ConstructorSpec,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    build_constructor_template_for_profile(scope, spec, TemplateBuildProfile::Window)
}

pub(in crate::context_bootstrap) fn build_constructor_template_for_profile<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    spec: ConstructorSpec,
    profile: TemplateBuildProfile,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    let template = match spec.kind {
        ConstructorKind::Illegal => {
            let name = crate::util::v8str(scope, spec.interface.name());
            v8::FunctionTemplate::builder(non_constructible_interface_callback)
                .data(name.into())
                .length(0)
                .build(scope)
        }
        ConstructorKind::Shell { length } => {
            v8::FunctionTemplate::builder(shell_constructor_callback)
                .length(i32::from(length))
                .build(scope)
        }
        ConstructorKind::TrustedHtmlParserOptions => {
            super::super::trusted_types::build_parser_options_constructor_template(scope)
        }
        ConstructorKind::TrustedTypePolicy => {
            super::super::trusted_types::build_policy_constructor_template(scope)
        }
        ConstructorKind::TrustedTypePolicyFactory => {
            super::super::trusted_types::build_policy_factory_constructor_template(scope)
        }
        ConstructorKind::Event => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Event,
                event_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::AnimationEvent => {
            build_value_event_template(scope, ValueEventKind::Animation)
        }
        ConstructorKind::AnimationPlaybackEvent => {
            build_value_event_template(scope, ValueEventKind::AnimationPlayback)
        }
        ConstructorKind::TransitionEvent => {
            build_value_event_template(scope, ValueEventKind::Transition)
        }
        ConstructorKind::MIDIMessageEvent => {
            build_value_event_template(scope, ValueEventKind::MidiMessage)
        }
        ConstructorKind::MIDIConnectionEvent => {
            build_value_event_template(scope, ValueEventKind::MidiConnection)
        }
        ConstructorKind::MediaStream => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MediaStream,
                super::super::media_streams::constructor
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::MediaStreamTrackEvent => {
            build_value_event_template(scope, ValueEventKind::MediaStreamTrack)
        }
        ConstructorKind::ImageCapture => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ImageCapture,
                super::super::media_streams::image_capture_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::BlobEvent => build_value_event_template(scope, ValueEventKind::Blob),
        ConstructorKind::GamepadEvent => build_value_event_template(scope, ValueEventKind::Gamepad),
        ConstructorKind::PictureInPictureEvent => {
            build_value_event_template(scope, ValueEventKind::PictureInPicture)
        }
        ConstructorKind::MediaEncryptedEvent => {
            build_value_event_template(scope, ValueEventKind::MediaEncrypted)
        }
        ConstructorKind::MediaKeyMessageEvent => {
            build_value_event_template(scope, ValueEventKind::MediaKeyMessage)
        }
        ConstructorKind::RtcDtmfToneChangeEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCDTMFToneChangeEvent,
                moli_webapi::rtc::rtc_dtmf_tone_event_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::RtcTrackEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCTrackEvent,
                moli_webapi::rtc::rtc_track_event_constructor
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::RtcRtpScriptTransform => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCRtpScriptTransform,
                super::super::rtc_rtp::script_transform::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::KeyFrameRequestEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::KeyFrameRequestEvent,
                super::super::rtc_rtp::script_transform::keyframe_event_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::WebGLContextEvent => {
            build_value_event_template(scope, ValueEventKind::WebGlContext)
        }
        ConstructorKind::ToolActivatedEvent => {
            build_value_event_template(scope, ValueEventKind::ToolActivated)
        }
        ConstructorKind::ToolCancelEvent => {
            build_value_event_template(scope, ValueEventKind::ToolCancel)
        }
        ConstructorKind::PaymentRequestUpdateEvent => {
            build_value_event_template(scope, ValueEventKind::PaymentRequestUpdate)
        }
        ConstructorKind::PaymentMethodChangeEvent => {
            build_value_event_template(scope, ValueEventKind::PaymentMethodChange)
        }
        ConstructorKind::RtcEncodedAudioFrame => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCEncodedAudioFrame,
                moli_webapi::rtc::encoded_frames::audio_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::RtcEncodedVideoFrame => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCEncodedVideoFrame,
                moli_webapi::rtc::encoded_frames::video_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::UiEvent => {
            build_event_subclass_template(scope, EventSubclassKind::UiEvent)
        }
        ConstructorKind::FocusEvent => {
            build_event_subclass_template(scope, EventSubclassKind::FocusEvent)
        }
        ConstructorKind::CompositionEvent => {
            build_event_subclass_template(scope, EventSubclassKind::CompositionEvent)
        }
        ConstructorKind::CustomEvent => {
            build_event_subclass_template(scope, EventSubclassKind::CustomEvent)
        }
        ConstructorKind::MouseEvent => {
            build_event_subclass_template(scope, EventSubclassKind::MouseEvent)
        }
        ConstructorKind::CapturedMouseEvent => {
            build_event_subclass_template(scope, EventSubclassKind::CapturedMouseEvent)
        }
        ConstructorKind::DragEvent => {
            build_event_subclass_template(scope, EventSubclassKind::DragEvent)
        }
        ConstructorKind::ClipboardEvent => {
            build_event_subclass_template(scope, EventSubclassKind::ClipboardEvent)
        }
        ConstructorKind::ClipboardChangeEvent => {
            build_event_subclass_template(scope, EventSubclassKind::ClipboardChangeEvent)
        }
        ConstructorKind::ClipboardItem => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ClipboardItem,
                clipboard_item_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::KeyboardEvent => {
            build_event_subclass_template(scope, EventSubclassKind::KeyboardEvent)
        }
        ConstructorKind::InputEvent => {
            build_event_subclass_template(scope, EventSubclassKind::InputEvent)
        }
        ConstructorKind::WheelEvent => {
            build_event_subclass_template(scope, EventSubclassKind::WheelEvent)
        }
        ConstructorKind::DeviceMotionEvent => {
            v8::FunctionTemplate::builder(device_motion_event_constructor)
                .length(1)
                .build(scope)
        }
        ConstructorKind::DeviceOrientationEvent => {
            v8::FunctionTemplate::builder(device_orientation_event_constructor)
                .length(1)
                .build(scope)
        }
        ConstructorKind::PointerEvent => {
            build_event_subclass_template(scope, EventSubclassKind::PointerEvent)
        }
        ConstructorKind::TouchEvent => {
            build_event_subclass_template(scope, EventSubclassKind::TouchEvent)
        }
        ConstructorKind::MessageEvent => {
            build_event_subclass_template(scope, EventSubclassKind::MessageEvent)
        }
        ConstructorKind::StorageEvent => {
            build_event_subclass_template(scope, EventSubclassKind::StorageEvent)
        }
        ConstructorKind::ErrorEvent => {
            build_event_subclass_template(scope, EventSubclassKind::ErrorEvent)
        }
        ConstructorKind::PromiseRejectionEvent => {
            build_event_subclass_template(scope, EventSubclassKind::PromiseRejectionEvent)
        }
        ConstructorKind::SecurityPolicyViolationEvent => {
            build_event_subclass_template(scope, EventSubclassKind::SecurityPolicyViolationEvent)
        }
        ConstructorKind::NavigationCurrentEntryChangeEvent => build_event_subclass_template(
            scope,
            EventSubclassKind::NavigationCurrentEntryChangeEvent,
        ),
        ConstructorKind::NavigateEvent => {
            build_event_subclass_template(scope, EventSubclassKind::NavigateEvent)
        }
        ConstructorKind::CloseEvent => {
            build_event_subclass_template(scope, EventSubclassKind::CloseEvent)
        }
        ConstructorKind::SubmitEvent => {
            build_event_subclass_template(scope, EventSubclassKind::SubmitEvent)
        }
        ConstructorKind::FormDataEvent => {
            build_event_subclass_template(scope, EventSubclassKind::FormDataEvent)
        }
        ConstructorKind::CommandEvent => {
            build_event_subclass_template(scope, EventSubclassKind::CommandEvent)
        }
        ConstructorKind::ToggleEvent => {
            build_event_subclass_template(scope, EventSubclassKind::ToggleEvent)
        }
        ConstructorKind::InterestEvent => {
            build_event_subclass_template(scope, EventSubclassKind::InterestEvent)
        }
        ConstructorKind::PopStateEvent => {
            build_event_subclass_template(scope, EventSubclassKind::PopStateEvent)
        }
        ConstructorKind::MediaQueryListEvent => {
            super::super::media_queries::build_media_query_list_event_template(scope)
        }
        ConstructorKind::HashChangeEvent => {
            build_event_subclass_template(scope, EventSubclassKind::HashChangeEvent)
        }
        ConstructorKind::PageRevealEvent => {
            build_event_subclass_template(scope, EventSubclassKind::PageRevealEvent)
        }
        ConstructorKind::PageSwapEvent => {
            build_event_subclass_template(scope, EventSubclassKind::PageSwapEvent)
        }
        ConstructorKind::PageTransitionEvent => {
            build_event_subclass_template(scope, EventSubclassKind::PageTransitionEvent)
        }
        ConstructorKind::FontFaceSetLoadEvent => {
            build_event_subclass_template(scope, EventSubclassKind::FontFaceSetLoadEvent)
        }
        ConstructorKind::DomException => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMException,
                dom_exception_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::WebTransportError => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WebTransportError,
                web_transport_error_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::RtcError => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCError,
                rtc_error_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::OverconstrainedError => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::OverconstrainedError,
                overconstrained_error_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::WebTransport => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WebTransport,
                webtransport_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::RtcErrorEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCErrorEvent,
                rtc_error_event_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::DomError => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMError,
                dom_error_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::QuotaExceededError => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::QuotaExceededError,
                quota_exceeded_error_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CustomElementRegistry => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CustomElementRegistry,
                custom_elements_registry_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Document => v8::FunctionTemplate::builder(document_constructor_callback)
            .length(0)
            .build(scope),
        ConstructorKind::DocumentFragment => {
            v8::FunctionTemplate::builder(document_fragment_constructor_callback)
                .length(0)
                .build(scope)
        }
        ConstructorKind::XmlHttpRequest => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::XMLHttpRequest,
                network_host::xhr_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Headers => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Headers,
                network_host::headers_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Request => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Request,
                network_host::request_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::Response => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Response,
                network_host::response_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::ProgressEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ProgressEvent,
                network_host::progress_event_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::Observable => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Observable,
                crate::observable::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::DomParser => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMParser,
                dom_parser::dom_parser_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::TextEncoder => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::TextEncoder,
                text_encoder_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::TextDecoder => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::TextDecoder,
                text_decoder_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Stream => {
            moli_webapi::streams::build_constructor_template(scope, spec.interface.name())
                .expect("constructible stream interface must have a template")
        }
        ConstructorKind::Blob => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Blob,
                blob::blob_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DataTransfer => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DataTransfer,
                data_transfer_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::EncodedAudioChunk => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::EncodedAudioChunk,
                moli_webapi::encoded_chunk::audio::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::EncodedVideoChunk => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::EncodedVideoChunk,
                encoded_video_chunk_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::VideoFrame => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::VideoFrame,
                super::super::video_frame::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::AudioData => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::AudioData,
                moli_webapi::audio_data::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::VideoColorSpace => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::VideoColorSpace,
                video_color_space_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::AudioDecoder => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::AudioDecoder,
                super::super::codecs::audio_decoder_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::VideoDecoder => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::VideoDecoder,
                super::super::codecs::decoder_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::VideoEncoder => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::VideoEncoder,
                super::super::codecs::encoder_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::PaymentRequest => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::PaymentRequest,
                super::super::payment_request::constructor
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::MediaMetadata => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MediaMetadata,
                super::super::media_metadata::constructor
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::MediaRecorder => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MediaRecorder,
                super::super::media_recorder::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ImageData => {
            let template =
                v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                    web_api_interfaces::ImageData,
                    image_data_constructor_callback
                ))
                .length(2)
                .build(scope);
            let instance = template.instance_template(scope);
            let _ = instance.set_internal_field_count(1);
            template
        }
        ConstructorKind::OffscreenCanvas => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::OffscreenCanvas,
                offscreen_canvas_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::Path2D => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Path2D,
                path2d_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CanvasRenderingContext2D => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CanvasRenderingContext2D,
                canvas_rendering_context_2d_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::OffscreenCanvasRenderingContext2D => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::OffscreenCanvasRenderingContext2D,
                offscreen_canvas_rendering_context_2d_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::WebGLRenderingContext => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WebGLRenderingContext,
                webgl_rendering_context_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::WebGlDebugRendererInfo => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WEBGLDebugRendererInfo,
                webgl_debug_renderer_info_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::WebGlLoseContext => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WEBGLLoseContext,
                webgl_lose_context_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::File => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::File,
                file_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::FileReader => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::FileReader,
                file_reader_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::FileReaderSync => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::FileReaderSync,
                file_reader_sync_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DomRectReadOnly => {
            super::super::dom_rect::build_dom_rect_readonly_constructor_template(scope)
        }
        ConstructorKind::DomRect => {
            super::super::dom_rect::build_dom_rect_constructor_template(scope)
        }
        ConstructorKind::DomPointReadOnly => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMPointReadOnly,
                dom_point_readonly_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DomPoint => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMPoint,
                dom_point_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DomQuad => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMQuad,
                dom_quad_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DomMatrixReadOnly => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DOMMatrixReadOnly,
                dom_matrix_readonly_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DomMatrix => {
            v8::FunctionTemplate::builder(dom_matrix_constructor_callback)
                .length(0)
                .build(scope)
        }
        ConstructorKind::XmlSerializer => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::XMLSerializer,
                xml_serializer::xml_serializer_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::AbortController => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::AbortController,
                abort::abort_controller_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::TaskController => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::TaskController,
                crate::scheduling::task_controller_constructor
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::TaskPriorityChangeEvent => {
            moli_webapi::events::task_priority_change_event::constructor_template(scope)
        }
        ConstructorKind::MessageChannel => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MessageChannel,
                message_channel_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::MessagePort => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MessagePort,
                message_port_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::BroadcastChannel => {
            // The callback initializes both live and detached instances through
            // BroadcastChannelObjectDeclaration in their relevant realm.
            v8::FunctionTemplate::builder(broadcast_channel_constructor_callback)
                .length(1)
                .build(scope)
        }
        ConstructorKind::EventSource => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::EventSource,
                network_host::event_source_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::IdleDetector => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::IdleDetector,
                idle_detector_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CloseWatcher => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CloseWatcher,
                close_watcher_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Notification => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Notification,
                notification_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::WebSocket => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WebSocket,
                websocket_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::RtcPeerConnection => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCPeerConnection,
                rtc_peer_connection_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::RtcIceCandidate => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCIceCandidate,
                rtc_ice_candidate_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::RtcSessionDescription => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCSessionDescription,
                rtc_session_description_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::RtcPeerConnectionIceEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCPeerConnectionIceEvent,
                rtc_peer_connection_ice_event_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::RtcPeerConnectionIceErrorEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCPeerConnectionIceErrorEvent,
                moli_webapi::rtc::rtc_peer_connection_ice_error_event_constructor
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::RtcDataChannelEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::RTCDataChannelEvent,
                rtc_data_channel_event_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::Navigator
        | ConstructorKind::WorkerNavigator
        | ConstructorKind::Permissions
        | ConstructorKind::PermissionStatus
        | ConstructorKind::WorkerLocation
        | ConstructorKind::Screen => v8::FunctionTemplate::builder(illegal_constructor_callback)
            .length(0)
            .build(scope),
        ConstructorKind::SpeechSynthesisEvent => super::super::events::speech::build_template(
            scope,
            super::super::events::speech::SpeechEventKind::Synthesis,
        ),
        ConstructorKind::SpeechSynthesisErrorEvent => super::super::events::speech::build_template(
            scope,
            super::super::events::speech::SpeechEventKind::Error,
        ),
        ConstructorKind::SpeechSynthesisUtterance => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::SpeechSynthesisUtterance,
                speech_synthesis_utterance_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::WebSocketError => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WebSocketError,
                websocket_error_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::WebSocketStream => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WebSocketStream,
                websocket_stream_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ResizeObserver => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ResizeObserver,
                resize_observer_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ReportingObserver => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ReportingObserver,
                super::super::reporting_observer::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::PerformanceObserver => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::PerformanceObserver,
                performance_observer_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::Selection => {
            v8::FunctionTemplate::builder(illegal_constructor_callback).build(scope)
        }
        ConstructorKind::History | ConstructorKind::Navigation => {
            v8::FunctionTemplate::builder(illegal_constructor_callback).build(scope)
        }
        ConstructorKind::Location => build_location_constructor_template(scope),
        ConstructorKind::MediaError
        | ConstructorKind::TextTrack
        | ConstructorKind::TextTrackList
        | ConstructorKind::TextTrackCueList => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::TextTrackCueList,
                media_error_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::TrackEvent => {
            build_event_subclass_template(scope, EventSubclassKind::TrackEvent)
        }
        ConstructorKind::TextTrackCue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::TextTrackCue,
                text_track_cue_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::VTTCue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::VTTCue,
                vtt_cue_constructor_callback
            ))
            .length(3)
            .build(scope)
        }
        ConstructorKind::VTTRegion => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::VTTRegion,
                vtt_region_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::PerformanceObserverEntryList => {
            v8::FunctionTemplate::builder(illegal_constructor_callback).build(scope)
        }
        ConstructorKind::PerformanceMark => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::PerformanceMark,
                performance_mark_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::PerformanceEntry
        | ConstructorKind::ResizeObserverEntry
        | ConstructorKind::ResizeObserverSize
        | ConstructorKind::PerformanceNavigationTiming
        | ConstructorKind::PerformanceMeasure
        | ConstructorKind::PerformanceResourceTiming
        | ConstructorKind::EventCounts
        | ConstructorKind::PerformanceNavigation
        | ConstructorKind::PerformanceTiming
        | ConstructorKind::NavigatorUAData
        | ConstructorKind::StorageManager
        | ConstructorKind::StorageEstimate
        | ConstructorKind::StorageBucketManager
        | ConstructorKind::StorageBucket
        | ConstructorKind::IdleDeadline
        | ConstructorKind::NavigationHistoryEntry
        | ConstructorKind::NavigationActivation
        | ConstructorKind::NavigationTransition
        | ConstructorKind::MediaQueryList
        | ConstructorKind::FontFaceSet => {
            v8::FunctionTemplate::builder(illegal_constructor_callback).build(scope)
        }
        ConstructorKind::MediaSource => {
            use crate::context_bootstrap::media_source::media_source_constructor_callback;
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MediaSource,
                media_source_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Animation => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Animation,
                animation_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::DocumentTimeline => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DocumentTimeline,
                document_timeline_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::KeyframeEffect => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::KeyframeEffect,
                dom_keyframe_effect_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::HtmlElement => {
            let Some(constructor_name) = v8_string(scope, spec.interface.name()) else {
                return Err(anyhow!("failed to allocate HTML element constructor name"));
            };
            v8::FunctionTemplate::builder(html_element_constructor_callback)
                .data(constructor_name.into())
                .length(0)
                .build(scope)
        }
        ConstructorKind::Option => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::HTMLOptionElement,
                option_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::MutationObserver => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MutationObserver,
                observer_runtime::mutation_observer_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::IntersectionObserver => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::IntersectionObserver,
                observer_runtime::intersection_observer_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::IntersectionObserverEntry => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::IntersectionObserverEntry,
                observer_runtime::intersection_observer_entry_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::MutationRecord => {
            v8::FunctionTemplate::builder(illegal_constructor_callback)
                .length(0)
                .build(scope)
        }
        ConstructorKind::Image => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::HTMLImageElement,
                image_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::Audio => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::HTMLAudioElement,
                audio_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::StyleSheet
        | ConstructorKind::StyleSheetList
        | ConstructorKind::MediaList
        | ConstructorKind::CssRuleList
        | ConstructorKind::CssRule
        | ConstructorKind::CssStyleRule => {
            v8::FunctionTemplate::builder(illegal_constructor_callback)
                .length(0)
                .build(scope)
        }
        ConstructorKind::CssStyleSheet => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSStyleSheet,
                css_style_sheet_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CssKeywordValue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSKeywordValue,
                css_keyword_value_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssColor => {
            build_css_color_constructor_template(scope, spec.interface.name())
        }
        ConstructorKind::CssUnitValue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSUnitValue,
                css_unit_value_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::CssMathSum => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathSum,
                css_math_sum_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CssMathProduct => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathProduct,
                css_math_product_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CssMathNegate => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathNegate,
                css_math_negate_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssMathInvert => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathInvert,
                css_math_invert_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssMathMin => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathMin,
                css_math_min_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CssMathMax => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathMax,
                css_math_max_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::CssMathClamp => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMathClamp,
                css_math_clamp_constructor_callback
            ))
            .length(3)
            .build(scope)
        }
        ConstructorKind::CssTransformValue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSTransformValue,
                css_transform_value_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssTranslate => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSTranslate,
                css_translate_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::CssRotate => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSRotate,
                css_rotate_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssScale => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSScale,
                css_scale_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::CssSkew => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSSkew,
                css_skew_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::CssSkewX => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSSkewX,
                css_skew_x_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssSkewY => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSSkewY,
                css_skew_y_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssPerspective => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSPerspective,
                css_perspective_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssMatrixComponent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSMatrixComponent,
                css_matrix_component_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssUnparsedValue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSUnparsedValue,
                css_unparsed_value_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::CssVariableReferenceValue => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::CSSVariableReferenceValue,
                css_variable_reference_value_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::FontFace => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::FontFace,
                font_face_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::AudioContext => build_audio_context_constructor_template(scope),
        ConstructorKind::AudioWorkletNode => build_audio_worklet_node_constructor_template(scope),
        ConstructorKind::GainNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::GainNode,
                gain_node_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::MediaElementAudioSourceNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::MediaElementAudioSourceNode,
                media_element_source_constructor_callback
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::AudioBufferSourceNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::AudioBufferSourceNode,
                audio_buffer_source_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ConstantSourceNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ConstantSourceNode,
                constant_source_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ConvolverNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ConvolverNode,
                convolver_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::BiquadFilterNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::BiquadFilterNode,
                biquad_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::AnalyserNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::AnalyserNode,
                analyser_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::IIRFilterNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::IIRFilterNode,
                iir_constructor
            ))
            .length(2)
            .build(scope)
        }
        ConstructorKind::PeriodicWave => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::PeriodicWave,
                periodic_wave_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::OscillatorNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::OscillatorNode,
                oscillator_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::WaveShaperNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::WaveShaperNode,
                wave_shaper_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ChannelMergerNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ChannelMergerNode,
                channel_merger_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::DynamicsCompressorNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DynamicsCompressorNode,
                moli_webapi::web_audio::compressor::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::ChannelSplitterNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::ChannelSplitterNode,
                channel_splitter_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::DelayNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::DelayNode,
                delay_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::StereoPannerNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::StereoPannerNode,
                stereo_panner_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::PannerNode => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::PannerNode,
                moli_webapi::web_audio::panner::constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::OfflineAudioContext => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::OfflineAudioContext,
                offline_audio_context_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::AudioBuffer => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::AudioBuffer,
                audio_buffer_constructor
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::BaseAudioContext
        | ConstructorKind::AudioDestinationNode
        | ConstructorKind::AudioParam => {
            v8::FunctionTemplate::builder(illegal_constructor_callback)
                .length(0)
                .build(scope)
        }
        ConstructorKind::Text => v8::FunctionTemplate::builder(text_constructor_callback)
            .length(0)
            .build(scope),
        ConstructorKind::Comment => v8::FunctionTemplate::builder(comment_constructor_callback)
            .length(0)
            .build(scope),
        ConstructorKind::Touch => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Touch,
                touch_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::EventTarget => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::EventTarget,
                event_target_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::XPathEvaluator => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::XPathEvaluator,
                xpath_evaluator_constructor_callback
            ))
            .length(0)
            .build(scope)
        }
        ConstructorKind::Worker => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::Worker,
                worker_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::SharedWorker => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::SharedWorker,
                shared_worker_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
        ConstructorKind::AbstractRange => build_abstract_range_template(scope),
        ConstructorKind::Range => build_range_constructor_template(scope),
        ConstructorKind::OpaqueRange => build_opaque_range_template(scope),
        ConstructorKind::StaticRange => build_static_range_constructor_template(scope),
        ConstructorKind::AudioProcessingEvent => {
            super::super::events::audio::build_audio_event_template(
                scope,
                super::super::events::audio::AudioEventKind::Processing,
            )
        }
        ConstructorKind::OfflineAudioCompletionEvent => {
            super::super::events::audio::build_audio_event_template(
                scope,
                super::super::events::audio::AudioEventKind::Completion,
            )
        }
        ConstructorKind::Url => build_url_constructor_template(scope, profile),
        ConstructorKind::UrlPattern => super::super::url_pattern::build_template(scope),
        ConstructorKind::Sanitizer => super::super::sanitizer::build_template(scope),
        ConstructorKind::UrlSearchParams => build_url_search_params_constructor_template(scope),
        ConstructorKind::FormData => build_form_data_constructor_template(scope),
        ConstructorKind::IndexedDb => v8::FunctionTemplate::builder(illegal_constructor_callback)
            .length(0)
            .build(scope),
        ConstructorKind::IndexedDbVersionChangeEvent => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                web_api_interfaces::IDBVersionChangeEvent,
                crate::context_bootstrap::indexed_db::idb_version_change_event_constructor_callback
            ))
            .length(1)
            .build(scope)
        }
    };
    finalize_constructor_template(scope, spec, template, profile)
}

pub(in crate::context_bootstrap) fn build_constructor_template_with_callback<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    spec: ConstructorSpec,
    length: i32,
    profile: TemplateBuildProfile,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    let template = v8::FunctionTemplate::builder(callback)
        .length(length)
        .build(scope);
    finalize_constructor_template(scope, spec, template, profile)
}

fn finalize_constructor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    spec: ConstructorSpec,
    template: v8::Local<'s, v8::FunctionTemplate>,
    profile: TemplateBuildProfile,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    let class_name = v8_string(scope, spec.interface.name()).ok_or_else(|| {
        anyhow!(
            "failed to allocate context bootstrap class `{}`",
            spec.interface.name()
        )
    })?;
    template.set_class_name(class_name);
    // WebIDL interface objects expose a non-writable `prototype` property.
    // V8 FunctionTemplate defaults to writable, so make the binding-level
    // descriptor explicit unless the interface metadata says a runtime pass
    // must install the final legacy-factory shape.
    if spec.prototype_property() == ConstructorPrototypeProperty::TemplateReadOnly {
        template.read_only_prototype();
    }

    install_constructor_template_bindings(scope, template, spec, profile);
    install_interface_template_metadata(scope, template, spec.interface.name());

    Ok(template)
}
