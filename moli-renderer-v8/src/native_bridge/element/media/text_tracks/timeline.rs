use std::{cmp::Ordering, collections::HashSet};

use moli_webapi::media_cue_values::TEXT_TRACK_CUE_PAUSE_ON_EXIT_SLOT;

use super::{
    TEXT_TRACK_ACTIVE_CUES_SLOT, TEXT_TRACK_CUES_SLOT, TEXT_TRACK_MEDIA_HANDLE_SLOT,
    TEXT_TRACK_MODE_SLOT, TEXT_TRACKS_MANUAL_SLOT, ensure_track_element_text_track, indexed_items,
    owner_track_handle, private_dom_handle, private_string, track_media_parent,
    update_indexed_list,
};
use crate::context_bootstrap::text_track_cue_times;
use crate::document_runtime::DomHandle;
use crate::dom::native::Node;
use crate::native_bridge::PageScriptHost;
use crate::util::{
    context_host_ptr_from_global_bridge, get_private_value, node_wrapper_from_handle,
    set_private_value,
};

struct CueEvent<'s> {
    cue: v8::Local<'s, v8::Object>,
    time: f64,
    name: &'static str,
}

struct CueTimeline<'s> {
    position: Option<f64>,
    playback_start: Option<(f64, bool)>,
    events: Vec<CueEvent<'s>>,
    affected_tracks: Vec<v8::Local<'s, v8::Object>>,
    pause: bool,
}

impl<'s> CueTimeline<'s> {
    fn update_track(&mut self, scope: &mut v8::PinScope<'s, '_>, track: v8::Local<'s, v8::Object>) {
        let Some(position) = self.position.filter(|_| {
            private_string(scope, track, TEXT_TRACK_MODE_SLOT).as_deref() != Some("disabled")
        }) else {
            clear_active_cues(scope, track);
            return;
        };
        let Some(active) = active_cue_list(scope, track) else {
            return;
        };
        let Some(cues) = get_private_value(scope, track, TEXT_TRACK_CUES_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        else {
            return;
        };
        let previous = indexed_items(scope, active);
        let previously_active: HashSet<_> = previous
            .iter()
            .filter_map(|value| v8::Local::<v8::Object>::try_from(*value).ok())
            .collect();
        let mut current = Vec::new();
        let event_count = self.events.len();
        for value in indexed_items(scope, cues) {
            let Ok(cue) = v8::Local::<v8::Object>::try_from(value) else {
                continue;
            };
            let Some((start, end)) = text_track_cue_times(scope, cue) else {
                continue;
            };
            let was_active = previously_active.contains(&cue);
            if start <= position && position < end {
                current.push(value);
                if !was_active {
                    self.events.push(CueEvent {
                        cue,
                        time: start,
                        name: "enter",
                    });
                }
                continue;
            }
            let exit_time = end.max(start);
            let missed = !was_active
                && self.playback_start.is_some_and(|(previous, inclusive)| {
                    start >= previous
                        && exit_time <= position
                        && (exit_time > previous || inclusive)
                });
            if missed {
                self.events.push(CueEvent {
                    cue,
                    time: start,
                    name: "enter",
                });
            }
            if was_active || missed {
                self.events.push(CueEvent {
                    cue,
                    time: exit_time,
                    name: "exit",
                });
                self.pause |= self.playback_start.is_some()
                    && moli_webapi_declare::web_api_object_target(scope, cue)
                        .and_then(|cue| {
                            get_private_value(scope, cue, TEXT_TRACK_CUE_PAUSE_ON_EXIT_SLOT)
                        })
                        .is_some_and(|value| value.is_true());
            }
        }
        if current != previous {
            update_indexed_list(scope, active, &current);
        }
        if self.events.len() != event_count {
            self.affected_tracks.push(track);
        }
    }

    fn queue_events(
        mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host: &mut PageScriptHost,
        media: DomHandle,
    ) {
        if self.pause {
            host.pause_media_playback(scope, media);
        }
        // The collection order already breaks ties by track, then by cue,
        // and places enter before exit for an instantaneous cue.
        self.events.sort_by(|left, right| {
            left.time
                .partial_cmp(&right.time)
                .unwrap_or(Ordering::Equal)
        });
        for CueEvent { cue, name, .. } in self.events {
            host.queue_text_track_event(scope, media, cue, name, None);
        }
        for track in self.affected_tracks {
            let track_element = owner_track_handle(scope, track);
            host.queue_text_track_event(scope, media, track, "cuechange", track_element);
        }
    }
}

pub(in crate::native_bridge) fn refresh_media_active_text_track_cues(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    media: DomHandle,
) {
    update_media_cues(scope, host, media, false);
}

pub(in crate::native_bridge) fn advance_media_text_track_cues(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    media: DomHandle,
) {
    update_media_cues(scope, host, media, true);
}

pub(super) fn refresh_text_track_active_cues<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) {
    if let Some((host, media)) = text_track_media_target(scope, track) {
        if private_string(scope, track, TEXT_TRACK_MODE_SLOT).as_deref() == Some("disabled") {
            clear_active_cues(scope, track);
        }
        refresh_media_active_text_track_cues(scope, host, media);
    } else {
        clear_active_cues(scope, track);
    }
}

pub(super) fn text_track_media_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let host = context_host_ptr_from_global_bridge(scope)?;
    let media = if let Some(owner) = owner_track_handle(scope, track) {
        let media = track_media_parent(unsafe { &*host }, owner);
        synchronize_track_media(scope, track, media);
        media
    } else {
        private_dom_handle(scope, track, TEXT_TRACK_MEDIA_HANDLE_SLOT)
    }?;
    Some((host, media))
}

pub(super) fn active_cue_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    v8::Local::<v8::Object>::try_from(get_private_value(
        scope,
        track,
        TEXT_TRACK_ACTIVE_CUES_SLOT,
    )?)
    .ok()
}

fn clear_active_cues<'s>(scope: &mut v8::PinScope<'s, '_>, track: v8::Local<'s, v8::Object>) {
    if let Some(active) = active_cue_list(scope, track)
        && !indexed_items(scope, active).is_empty()
    {
        update_indexed_list(scope, active, &[]);
    }
}

pub(super) fn synchronize_track_media<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    media: Option<DomHandle>,
) {
    if private_dom_handle(scope, track, TEXT_TRACK_MEDIA_HANDLE_SLOT) == media {
        return;
    }
    clear_active_cues(scope, track);
    let value = match media {
        Some(media) => v8::Integer::new_from_unsigned(scope, media.index_u32()).into(),
        None => v8::undefined(scope).into(),
    };
    set_private_value(scope, track, TEXT_TRACK_MEDIA_HANDLE_SLOT, value);
}

fn update_media_cues(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    media: DomHandle,
    advancing: bool,
) {
    let runtime = unsafe { &*host };
    let Some(element) = runtime.dom_host().node(media).and_then(Node::as_element) else {
        return;
    };
    let position = (!runtime.media_show_poster(media)).then(|| element.media_current_time());
    if position.is_some() && element.media_seeking() {
        return;
    }
    let Some(wrapper) = node_wrapper_from_handle(scope, media) else {
        return;
    };
    let tracks = media_tracks(scope, runtime, media, wrapper);
    let runtime = unsafe { &mut *host };
    let mut timeline = CueTimeline {
        position,
        playback_start: position.and_then(|position| {
            runtime.sample_media_text_track_position(media, position, advancing)
        }),
        events: Vec::new(),
        affected_tracks: Vec::new(),
        pause: false,
    };
    for track in tracks {
        timeline.update_track(scope, track);
    }
    timeline.queue_events(scope, runtime, media);
}

fn media_tracks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &PageScriptHost,
    media: DomHandle,
    wrapper: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let dom = host.dom_host();
    let mut tracks = Vec::new();
    for child in dom.child_handles(media) {
        if dom.is_html_element_named(child, "track")
            && let Some(wrapper) = node_wrapper_from_handle(scope, child)
            && let Some(track) = ensure_track_element_text_track(scope, host, wrapper, child)
        {
            synchronize_track_media(scope, track, Some(media));
            tracks.push(track);
        }
    }
    if let Some(manual) = get_private_value(scope, wrapper, TEXT_TRACKS_MANUAL_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        tracks.extend((0..manual.length()).filter_map(|index| {
            v8::Local::<v8::Object>::try_from(manual.get_index(scope, index)?).ok()
        }));
    }
    tracks
}
