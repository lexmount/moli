use std::collections::HashMap;

use indexmap::IndexMap;
use moli_webidl_callback::WebIdlCallbackFunction;

use super::{
    PageScriptHost, RuntimeObservableContextToken, WindowDocumentTaskTarget,
    WindowExecutionContextOwner,
};
use crate::{
    document_runtime::DomHandle,
    script_cleanup::{ScriptExecutionScope, perform_callback_cleanup_checkpoint},
    util::v8str,
    v8_execution_watchdog::V8ExecutionWatchdog,
    webidl_callback_execution::WebIdlCallbackExecutionOutcome,
    window_webidl_callback::WindowWebIdlCallbackFunction,
};

#[derive(Clone, Copy)]
struct PresentedFrame {
    epoch_ms: f64,
    media_time: f64,
    width: u32,
    height: u32,
    count: u64,
}

impl PresentedFrame {
    fn to_dictionary<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        time_origin: f64,
        now: f64,
    ) -> v8::Local<'s, v8::Object> {
        let metadata = v8::Object::new(scope);
        let presentation_time = moli_time::relative_dom_time_millis(self.epoch_ms, time_origin);
        for (name, value) in [
            ("presentationTime", presentation_time.min(now)),
            ("expectedDisplayTime", now),
            ("width", self.width.into()),
            ("height", self.height.into()),
            ("mediaTime", self.media_time),
            (
                "presentedFrames",
                u32::try_from(self.count).unwrap_or(u32::MAX).into(),
            ),
        ] {
            let key = v8str(scope, name);
            let value = v8::Number::new(scope, value);
            metadata.create_data_property(scope, key.into(), value.into());
        }
        metadata
    }
}

#[derive(Default)]
struct VideoFrameCallbacks {
    callbacks: IndexMap<u32, WindowWebIdlCallbackFunction>,
    presented: u64,
    last_dispatched: u64,
    latest: Option<PresentedFrame>,
}

impl VideoFrameCallbacks {
    fn ready_frame(&self) -> Option<PresentedFrame> {
        self.latest
            .filter(|frame| frame.count != self.last_dispatched && !self.callbacks.is_empty())
    }
}

#[derive(Default)]
pub(super) struct VideoFrameCallbackState {
    videos: HashMap<DomHandle, VideoFrameCallbacks>,
    next_handles: HashMap<DomHandle, u32>,
}

impl VideoFrameCallbackState {
    pub(super) fn retire_owner(&mut self, owner: WindowExecutionContextOwner) {
        for video in self.videos.values_mut() {
            video
                .callbacks
                .retain(|_, callback| !callback.is_owned_by(owner));
        }
    }

    pub(super) fn retire_realm(&mut self, token: RuntimeObservableContextToken) {
        for video in self.videos.values_mut() {
            video
                .callbacks
                .retain(|_, callback| !callback.belongs_to_context_token(token));
        }
    }
}

impl PageScriptHost {
    pub(crate) fn request_video_frame_callback(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        callback: WebIdlCallbackFunction,
    ) -> u32 {
        let Some(document) = self.dom_host().owner_document_handle(media) else {
            return 0;
        };
        let callback = WindowWebIdlCallbackFunction::new(scope, self, callback);
        if callback.relevant_identity().is_none() {
            return 0;
        }
        let next_handle = self
            .video_frame_callbacks
            .next_handles
            .entry(document)
            .or_default();
        let video = self.video_frame_callbacks.videos.entry(media).or_default();
        let handle = loop {
            *next_handle = next_handle.wrapping_add(1).max(1);
            if !video.callbacks.contains_key(next_handle) {
                break *next_handle;
            }
        };
        video.callbacks.insert(handle, callback);
        self.queue_ready_video_frame_callbacks(scope, media);
        handle
    }

    pub(crate) fn cancel_video_frame_callback(&mut self, media: DomHandle, handle: u32) {
        if let Some(video) = self.video_frame_callbacks.videos.get_mut(&media) {
            video.callbacks.shift_remove(&handle);
        }
    }

    pub(super) fn present_video_frame_for_callbacks(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
        media_time: f64,
        width: u32,
        height: u32,
    ) {
        let video = self.video_frame_callbacks.videos.entry(media).or_default();
        video.presented += 1;
        video.latest = Some(PresentedFrame {
            epoch_ms: moli_time::monotonic_timestamp_seconds() * 1000.0,
            media_time,
            width,
            height,
            count: video.presented,
        });
        self.queue_ready_video_frame_callbacks(scope, media);
    }

    pub(super) fn clear_presented_video_frame(&mut self, media: DomHandle) {
        if let Some(video) = self.video_frame_callbacks.videos.get_mut(&media) {
            // A new resource replaces the frame, but pending requests belong to the element.
            video.latest = None;
        }
    }

    pub(super) fn retire_video_frame_callbacks_for_document(&mut self, document: DomHandle) {
        self.video_frame_callbacks.next_handles.remove(&document);
        let dom_host = unsafe { &*self.document_runtime }.dom_host();
        self.video_frame_callbacks.videos.retain(|media, _| {
            dom_host
                .owner_document_handle(*media)
                .is_some_and(|owner| owner != document)
        });
    }

    pub(in crate::native_bridge) fn queue_ready_video_frame_callbacks(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        media: DomHandle,
    ) {
        if self.ready_video_frame_callback(media).is_none() {
            return;
        }
        let Some(document) = self.dom_host().owner_document_handle(media) else {
            return;
        };
        let Some(endpoint) = self.window_endpoint_for_document(document) else {
            return;
        };
        if self.layout_policy().is_realtime() {
            self.request_realtime_rendering_opportunity();
        } else {
            self.queue_document_video_frame_update(scope, endpoint.dispatch_scope());
        }
    }

    fn queue_document_video_frame_update(
        &self,
        _scope: &mut v8::PinScope<'_, '_>,
        dispatch_scope: super::OwnerDispatchScope,
    ) {
        if self
            .current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            .is_some()
        {
            self.request_document_frame();
        }
    }

    fn ready_video_frame_callback(&self, media: DomHandle) -> Option<PresentedFrame> {
        let frame = self
            .video_frame_callbacks
            .videos
            .get(&media)?
            .ready_frame()?;
        let element = self.dom_host().node(media)?.as_element()?;
        (element.media_ready_state() >= 2).then_some(frame)
    }

    pub(crate) fn has_ready_video_frame_callbacks(&self) -> bool {
        self.video_frame_callbacks
            .videos
            .values()
            .any(|video| video.ready_frame().is_some())
    }

    pub(crate) fn document_has_ready_video_frame_callbacks(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        self.current_rendering_update_document(target)
            .is_some_and(|document| {
                self.video_frame_callbacks.videos.keys().any(|&media| {
                    self.ready_video_frame_callback(media).is_some()
                        && self.dom_host().owner_document_handle(media) == Some(document)
                })
            })
    }

    pub(crate) fn dispatch_video_frame_callbacks(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        target: WindowDocumentTaskTarget,
        time_origin: f64,
        now: f64,
    ) -> bool {
        let host = unsafe { &*host_ptr };
        let Some(document) = host.current_rendering_update_document(target) else {
            return false;
        };
        let videos = host
            .video_frame_callbacks
            .videos
            .keys()
            .filter_map(|&media| {
                (host.ready_video_frame_callback(media).is_some()
                    && host.dom_host().owner_document_handle(media) == Some(document))
                .then_some(media)
            })
            .collect::<Vec<_>>();
        let mut invoked = false;
        for media in videos {
            let host = unsafe { &mut *host_ptr };
            if host.current_rendering_update_document(target) != Some(document) {
                break;
            }
            if host.dom_host().owner_document_handle(media) != Some(document) {
                continue;
            }
            let Some(frame) = host.ready_video_frame_callback(media) else {
                continue;
            };
            let video = host
                .video_frame_callbacks
                .videos
                .get_mut(&media)
                .expect("ready video frame");
            video.last_dispatched = frame.count;
            // Keep entries available for cancellation until their turn, and keep
            // requests made during dispatch out of this frame's snapshot.
            let handles = video.callbacks.keys().copied().collect::<Vec<_>>();
            for handle in handles {
                let host = unsafe { &mut *host_ptr };
                if host.current_rendering_update_document(target) != Some(document) {
                    return invoked;
                }
                if host.dom_host().owner_document_handle(media) != Some(document) {
                    break;
                }
                let Some(callback) = host
                    .video_frame_callbacks
                    .videos
                    .get_mut(&media)
                    .and_then(|video| video.callbacks.shift_remove(&handle))
                    .and_then(|callback| callback.prepare_execution(scope, host_ptr, None))
                else {
                    continue;
                };
                let result = V8ExecutionWatchdog::with_lifecycle_budget(
                    scope,
                    "video frame callback",
                    |scope| {
                        let execution = ScriptExecutionScope::enter(scope);
                        let argument = v8::Number::new(scope, now).into();
                        let metadata = {
                            let context = callback.relevant_context(scope);
                            let scope = &mut v8::ContextScope::new(scope, context);
                            frame.to_dictionary(scope, time_origin, now)
                        };
                        let receiver = v8::undefined(scope).into();
                        let outcome = callback.invoke_with_report(
                            scope,
                            "video frame callback",
                            "video frame callback threw",
                            "requestVideoFrameCallback",
                            receiver,
                            &[argument, metadata.into()],
                        );
                        invoked |= !matches!(outcome, WebIdlCallbackExecutionOutcome::Unavailable);
                        if let WebIdlCallbackExecutionOutcome::Failed(report) = outcome {
                            callback.report_exception(scope, "video frame callback", report);
                        }
                        drop(execution);
                        perform_callback_cleanup_checkpoint(scope);
                        Ok(())
                    },
                );
                if let Err(error) = result {
                    tracing::warn!(%error, "video frame callback dispatch interrupted");
                }
            }
        }
        invoked
    }
}
