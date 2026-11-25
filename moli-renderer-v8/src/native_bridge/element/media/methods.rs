use crate::document_runtime::DomHandle;
use crate::native_bridge::PageScriptHost;
use crate::util::{node_wrapper_from_handle, v8_string};
use crate::webidl;
use moli_web_mime::media_mime_support;

use super::super::{
    apply_default_text_track_modes_for_media, html_media_element_method_receiver,
    refresh_media_active_text_track_cues,
};
use super::attributes::{queue_media_load_for_explicit_request, reset_media_load_state};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLMediaElement.canPlayType")]
struct MediaCanPlayTypeArgs {
    #[webidl(required)]
    media_type: String,
}

fn media_can_play_type_result(input: &str) -> &'static str {
    media_mime_support(input).as_can_play_type()
}

pub(in crate::native_bridge::element) enum MediaCommand {
    Play,
    Pause,
    PlayPause,
    ToggleMuted,
}

impl MediaCommand {
    pub(in crate::native_bridge::element) fn from_keyword(command: &str) -> Option<Self> {
        match command {
            "play" => Some(Self::Play),
            "pause" => Some(Self::Pause),
            "play-pause" => Some(Self::PlayPause),
            "toggle-muted" => Some(Self::ToggleMuted),
            _ => None,
        }
    }

    pub(in crate::native_bridge::element) fn invoke(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) {
        let Some(receiver) = node_wrapper_from_handle(scope, handle) else {
            return;
        };
        let Some(realm) = receiver.get_creation_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, realm);
        // A command listener can change playback or mute the element.
        let Some(media) = unsafe { &*runtime_ptr }.dom_host().element(handle) else {
            return;
        };
        match (self, media.media_paused()) {
            (Self::Play | Self::PlayPause, true) => {
                play(scope, runtime_ptr, handle, receiver, None)
            }
            (Self::Pause | Self::PlayPause, false) => pause(scope, runtime_ptr, handle, receiver),
            (Self::ToggleMuted, _) => {
                let muted = !media.media_muted();
                super::state::set_muted(
                    scope,
                    unsafe { &mut *runtime_ptr },
                    handle,
                    receiver,
                    muted,
                );
            }
            (Self::Play, false) | (Self::Pause, true) => {}
        }
    }
}

pub(in crate::native_bridge) fn media_play_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_method_receiver(scope, args.this(), "play")
    else {
        rv.set_undefined();
        return;
    };
    let Some(realm) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    play(scope, runtime_ptr, handle, args.this(), Some(resolver));
}

fn play<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    receiver: v8::Local<'s, v8::Object>,
    resolver: Option<v8::Local<'s, v8::PromiseResolver>>,
) {
    let _ = unsafe { &mut *runtime_ptr }.bind_media_playback_global(scope, handle, receiver);
    PageScriptHost::request_media_play(scope, runtime_ptr, handle, resolver);
    apply_default_text_track_modes_for_media(scope, runtime_ptr, handle);
    refresh_media_active_text_track_cues(scope, runtime_ptr, handle);
}

pub(in crate::native_bridge) fn media_pause_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_method_receiver(scope, args.this(), "pause")
    else {
        rv.set_undefined();
        return;
    };
    pause(scope, runtime_ptr, handle, args.this());
    rv.set_undefined();
}

fn pause<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    receiver: v8::Local<'s, v8::Object>,
) {
    let _ = unsafe { &mut *runtime_ptr }.bind_media_playback_global(scope, handle, receiver);
    let empty = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::as_element)
        .is_some_and(|element| element.media_network_state() == 0);
    if empty {
        queue_media_load_for_explicit_request(scope, runtime_ptr, handle);
    }
    unsafe { &mut *runtime_ptr }.pause_media_playback(scope, handle);
}

pub(in crate::native_bridge) fn media_load_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_method_receiver(scope, args.this(), "load")
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    runtime.reset_video_playback(scope, handle);
    let _ = runtime.bind_media_playback_global(scope, handle, args.this());
    runtime.reset_media_playback_for_load(scope, handle);
    if reset_media_load_state(scope, runtime, handle) {
        runtime.queue_media_emptied(scope, handle);
    }
    queue_media_load_for_explicit_request(scope, runtime_ptr, handle);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn media_can_play_type_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if html_media_element_method_receiver(scope, args.this(), "canPlayType").is_none() {
        rv.set_empty_string();
        return;
    }
    let Some(parsed) = webidl::parse_args::<MediaCanPlayTypeArgs>(scope, &args) else {
        return;
    };
    if let Some(result) = v8_string(scope, media_can_play_type_result(&parsed.media_type)) {
        rv.set(result.into());
    } else {
        rv.set_empty_string();
    }
}
