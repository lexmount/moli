use std::collections::HashSet;

use crate::webvtt::{ParsedWebVtt, parse_vtt_file};

use crate::context_bootstrap::{
    dispatch_simple_event_target_event, initialize_simple_event_target, new_vtt_cue_for_parsed,
    new_vtt_region_for_parsed, set_text_track_cue_track, simple_object_event_set_handler,
    text_track_cue_id, text_track_cue_times, text_track_cue_track,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::Node;
use crate::native_bridge::bridge::throw_dom_exception;
use crate::native_bridge::element::html_elements::canonical_track_kind;
use crate::native_bridge::{
    MediaLoadSequenceId, PageScriptHost, PendingMediaTextTrackGateRegistration,
    PendingTextTrackLoadTerminal, PendingTextTrackLoadTerminalFollowup, TextTrackLoadSequenceId,
};
use crate::network_host::CapturedBlobResource;
use crate::page_task_queue::{RendererPageTextTrackLoadTaskId, RendererPageTextTrackLoadTaskKind};
use crate::util::{
    callback_arg_string, context_host_ptr_from_global_bridge, get_private_value,
    node_wrapper_from_handle, serialize_v8_array, set_private_value, throw_type_error, v8_string,
    v8str,
};
use crate::web_api_interfaces;
use moli_webapi::events::subclasses::construct_native_track_event;
use moli_webapi::media_cue_values::{
    TEXT_TRACK_LIST_ITEMS_SLOT, TEXT_TRACK_LIST_ONADDTRACK_SLOT,
    TEXT_TRACK_LIST_ONREMOVETRACK_SLOT, new_text_track_cue_list, new_text_track_list,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

use super::super::super::node::node_runtime_and_handle_from_object_or_detached;
use super::super::{
    construct_simple_event, dispatch_public_event, html_media_element_getter_receiver,
    html_media_element_method_receiver, reflected_attribute,
};

mod timeline;
use timeline::{active_cue_list, refresh_text_track_active_cues, text_track_media_target};
pub(in crate::native_bridge) use timeline::{
    advance_media_text_track_cues, refresh_media_active_text_track_cues,
};

const TEXT_TRACK_CACHE_SLOT: &str = "__moliTextTrack";
const TEXT_TRACKS_CACHE_SLOT: &str = "__moliTextTracks";
const TEXT_TRACK_LIST_ONCHANGE_SLOT: &str = "__moliTextTrackListOnChange";
const TEXT_TRACKS_MANUAL_SLOT: &str = "__moliTextTracksManual";
const TEXT_TRACK_OWNER_HANDLE_SLOT: &str = "__moliTextTrackOwnerHandle";
const TEXT_TRACK_MEDIA_HANDLE_SLOT: &str = "__moliTextTrackMediaHandle";
const TEXT_TRACK_KIND_SLOT: &str = "__moliTextTrackKind";
const TEXT_TRACK_LABEL_SLOT: &str = "__moliTextTrackLabel";
const TEXT_TRACK_LANGUAGE_SLOT: &str = "__moliTextTrackLanguage";
const TEXT_TRACK_MODE_SLOT: &str = "__moliTextTrackMode";
const TEXT_TRACK_CUES_SLOT: &str = "__moliTextTrackCues";
const TEXT_TRACK_ACTIVE_CUES_SLOT: &str = "__moliTextTrackActiveCues";
const TEXT_TRACK_INSERTION_COUNTER_SLOT: &str = "__moliTextTrackInsertionCounter";
const TEXT_TRACK_CUE_ORDER_SLOT: &str = "__moliTextTrackCueOrder";
const TEXT_TRACK_ONCUECHANGE_SLOT: &str = "__moliTextTrackOnCueChange";
const TRACK_READY_STATE_SLOT: &str = "__moliTrackReadyState";

const TRACK_READY_STATE_NONE: u32 = 0;
const TRACK_READY_STATE_LOADING: u32 = 1;
const TRACK_READY_STATE_LOADED: u32 = 2;
const TRACK_READY_STATE_ERROR: u32 = 3;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextTrackCueList, enumerable, signature)]
struct TextTrackCueListTemplateDeclaration {
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),

    #[webapi(accessor_property, resolved_getter = text_track_list_length_getter)]
    length: (),

    #[webapi(
        method,
        length = 1,
        enumerable,
        resolved_callback = text_track_cue_list_get_cue_by_id_callback
    )]
    get_cue_by_id: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextTrackList, enumerable, signature)]
struct TextTrackListTemplateDeclaration {
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),

    #[webapi(accessor_property, resolved_getter = text_track_list_length_getter)]
    length: (),

    #[webapi(
        accessor_property,
        resolved_getter = text_track_list_onchange_getter,
        resolved_setter = text_track_list_onchange_setter
    )]
    onchange: (),

    #[webapi(
        accessor_property,
        resolved_getter = text_track_list_onaddtrack_getter,
        resolved_setter = text_track_list_onaddtrack_setter
    )]
    onaddtrack: (),

    #[webapi(
        accessor_property,
        resolved_getter = text_track_list_onremovetrack_getter,
        resolved_setter = text_track_list_onremovetrack_setter
    )]
    onremovetrack: (),

    #[webapi(
        method,
        length = 1,
        enumerable,
        resolved_callback = text_track_list_get_track_by_id_callback
    )]
    get_track_by_id: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::TextTrack)]
struct TextTrackObjectDeclaration {
    #[webapi(slot = TEXT_TRACK_KIND_SLOT)]
    kind: String,

    #[webapi(slot = TEXT_TRACK_LABEL_SLOT)]
    label: String,

    #[webapi(slot = TEXT_TRACK_LANGUAGE_SLOT)]
    language: String,

    #[webapi(slot = TEXT_TRACK_MODE_SLOT)]
    mode: String,

    #[webapi(slot = TEXT_TRACK_INSERTION_COUNTER_SLOT)]
    insertion_counter: f64,

    #[webapi(slot = TEXT_TRACK_OWNER_HANDLE_SLOT)]
    owner_handle: Option<u32>,

    #[webapi(slot = TEXT_TRACK_MEDIA_HANDLE_SLOT)]
    media_handle: Option<u32>,

    #[webapi(slot = TEXT_TRACK_ONCUECHANGE_SLOT, init = "null")]
    _oncuechange: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextTrack, enumerable, signature)]
struct TextTrackTemplateDeclaration {
    #[webapi(accessor_property, resolved_getter = text_track_kind_getter)]
    kind: (),

    #[webapi(accessor_property, resolved_getter = text_track_id_getter)]
    id: (),

    #[webapi(accessor_property, resolved_getter = text_track_label_getter)]
    label: (),

    #[webapi(accessor_property, resolved_getter = text_track_language_getter)]
    language: (),

    #[webapi(
        accessor_property,
        resolved_getter = text_track_mode_getter,
        resolved_setter = text_track_mode_setter
    )]
    mode: (),

    #[webapi(accessor_property, resolved_getter = text_track_cues_getter)]
    cues: (),

    #[webapi(accessor_property = "activeCues", resolved_getter = text_track_active_cues_getter)]
    active_cues: (),

    #[webapi(
        accessor_property,
        resolved_getter = text_track_oncuechange_getter,
        resolved_setter = text_track_oncuechange_setter
    )]
    oncuechange: (),

    #[webapi(method, length = 1, enumerable, resolved_callback = text_track_add_cue_callback)]
    add_cue: (),

    #[webapi(method, length = 1, enumerable, resolved_callback = text_track_remove_cue_callback)]
    remove_cue: (),
}

pub(crate) fn install_text_track_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "TextTrack" => {
            TextTrackTemplateDeclaration::initialize_prototype_template(scope, prototype)
        }
        "TextTrackList" => {
            TextTrackListTemplateDeclaration::initialize_prototype_template(scope, prototype)
        }
        "TextTrackCueList" => {
            TextTrackCueListTemplateDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

fn valid_text_track_kind(value: &str) -> bool {
    matches!(
        value,
        "subtitles" | "captions" | "descriptions" | "chapters" | "metadata"
    )
}

fn private_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<String> {
    get_private_value(scope, object, slot)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

fn set_private_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
    value: &str,
) {
    if let Some(value) = v8_string(scope, value) {
        set_private_value(scope, object, slot, value.into());
    }
}

fn private_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<f64> {
    get_private_value(scope, object, slot).and_then(|value| value.number_value(scope))
}

fn set_private_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
    value: f64,
) {
    set_private_value(scope, object, slot, v8::Number::new(scope, value).into());
}

fn owner_track_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    private_dom_handle(scope, track, TEXT_TRACK_OWNER_HANDLE_SLOT)
}

fn private_dom_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<DomHandle> {
    let value = v8::Local::<v8::Uint32>::try_from(get_private_value(scope, object, slot)?).ok()?;
    Some(DomHandle::new(value.value() as usize))
}

fn text_track_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    name: &str,
    slot: Option<&'static str>,
) -> Option<String> {
    if let Some(handle) = owner_track_handle(scope, track) {
        let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
        return reflected_attribute(unsafe { &*runtime_ptr }, handle, name);
    }
    slot.and_then(|key| private_string(scope, track, key))
}

fn make_cue_list<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let list = new_text_track_cue_list(scope)?;
    update_indexed_list(scope, list, &[]);
    Some(list)
}

fn make_text_track_list<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let list = new_text_track_list(scope)?;
    initialize_simple_event_target(scope, list);
    update_indexed_list(scope, list, &[]);
    Some(list)
}

fn indexed_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Value>> {
    private_array_items(scope, list, TEXT_TRACK_LIST_ITEMS_SLOT)
}

fn private_array_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Vec<v8::Local<'s, v8::Value>> {
    let Some(items) = get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        return Vec::new();
    };
    (0..items.length())
        .filter_map(|index| items.get_index(scope, index))
        .collect()
}

fn text_track_list_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let length = get_private_value(scope, receiver, TEXT_TRACK_LIST_ITEMS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .map_or(0, |items| items.length());
    rv.set_uint32(length);
}

fn text_track_list_onchange_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    text_track_event_handler_getter(scope, instance.target(), rv, TEXT_TRACK_LIST_ONCHANGE_SLOT);
}

fn text_track_list_onchange_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    text_track_event_handler_setter(
        scope,
        instance.target(),
        args.get(0),
        "change",
        TEXT_TRACK_LIST_ONCHANGE_SLOT,
    );
}

fn text_track_list_onaddtrack_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    text_track_event_handler_getter(scope, receiver, rv, TEXT_TRACK_LIST_ONADDTRACK_SLOT);
}

fn text_track_list_onaddtrack_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    text_track_event_handler_setter(
        scope,
        receiver,
        args.get(0),
        "addtrack",
        TEXT_TRACK_LIST_ONADDTRACK_SLOT,
    );
}

fn text_track_list_onremovetrack_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    text_track_event_handler_getter(scope, receiver, rv, TEXT_TRACK_LIST_ONREMOVETRACK_SLOT);
}

fn text_track_list_onremovetrack_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    text_track_event_handler_setter(
        scope,
        receiver,
        args.get(0),
        "removetrack",
        TEXT_TRACK_LIST_ONREMOVETRACK_SLOT,
    );
}

fn update_indexed_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    items: &[v8::Local<'s, v8::Value>],
) {
    let old_len = get_private_value(scope, list, TEXT_TRACK_LIST_ITEMS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .map_or(0, |items| items.length());
    for index in 0..old_len.max(items.len() as u32) {
        let Some(key) = v8_string(scope, &index.to_string()) else {
            continue;
        };
        let _ = list.delete(scope, key.into());
    }
    let array = serialize_v8_array(scope, items).unwrap_or_else(|| v8::Array::new(scope, 0));
    for (index, item) in items.iter().enumerate() {
        let Some(key) = v8_string(scope, &index.to_string()) else {
            continue;
        };
        let _ =
            list.define_own_property(scope, key.into(), *item, v8::PropertyAttribute::READ_ONLY);
    }
    if let Some(key) = v8_string(scope, &items.len().to_string()) {
        let _ = list.define_own_property(
            scope,
            key.into(),
            v8::undefined(scope).into(),
            v8::PropertyAttribute::READ_ONLY,
        );
    }
    set_private_value(scope, list, TEXT_TRACK_LIST_ITEMS_SLOT, array.into());
}

fn make_text_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    label: &str,
    language: &str,
    mode: &str,
    owner: Option<DomHandle>,
    media_owner: Option<DomHandle>,
) -> Option<v8::Local<'s, v8::Object>> {
    let owner_handle = owner.map(DomHandle::index_u32);
    let media_handle = media_owner.map(DomHandle::index_u32);
    let track = TextTrackObjectDeclaration::new(
        kind.to_owned(),
        label.to_owned(),
        language.to_owned(),
        mode.to_owned(),
        0.0,
        owner_handle,
        media_handle,
    )
    .bind(scope)
    .ok()?;
    initialize_simple_event_target(scope, track);
    let cues = make_cue_list(scope)?;
    let active_cues = make_cue_list(scope)?;
    set_private_value(scope, track, TEXT_TRACK_CUES_SLOT, cues.into());
    set_private_value(
        scope,
        track,
        TEXT_TRACK_ACTIVE_CUES_SLOT,
        active_cues.into(),
    );
    Some(track)
}

pub(in crate::native_bridge) fn track_text_track_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let holder = args.this();
    if let Some(cached) = cached_text_track(scope, holder) {
        rv.set(cached.into());
        return;
    }
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, holder)
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(track) = ensure_track_element_text_track(scope, runtime, holder, handle) else {
        rv.set_undefined();
        return;
    };
    rv.set(track.into());
}

fn cached_text_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, wrapper, TEXT_TRACK_CACHE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn ensure_track_element_text_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &PageScriptHost,
    wrapper: v8::Local<'s, v8::Object>,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(cached) = cached_text_track(scope, wrapper) {
        return Some(cached);
    }
    let element = runtime.dom_host().dom().element(handle)?;
    let kind = element
        .attribute("kind")
        .map(canonical_track_kind)
        .unwrap_or("subtitles");
    let label = element.attribute("label").unwrap_or_default();
    let language = element.attribute("srclang").unwrap_or_default();
    let context = crate::native_bridge::node_relevant_context(scope, wrapper)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let track = make_text_track(
        scope,
        kind,
        label,
        language,
        "disabled",
        Some(handle),
        track_media_parent(runtime, handle),
    )?;
    set_private_value(scope, wrapper, TEXT_TRACK_CACHE_SLOT, track.into());
    Some(track)
}

pub(in crate::native_bridge) fn media_text_tracks_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let holder = args.this();
    let Some((runtime_ptr, handle)) =
        html_media_element_getter_receiver(scope, holder, "textTracks")
    else {
        rv.set_undefined();
        return;
    };
    if let Some(list) = media_text_track_list(scope, holder) {
        let dom = unsafe { &*runtime_ptr }.dom_host();
        let tracks: Vec<_> = dom
            .child_handles(handle)
            .filter(|child| dom.is_html_element_named(*child, "track"))
            .collect();
        for track in tracks {
            queue_text_track_load_if_needed(scope, runtime_ptr, track);
        }
        rv.set(list.into());
    } else {
        rv.set_undefined();
    }
}

fn cached_media_text_track_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    media: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, media, TEXT_TRACKS_CACHE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn media_text_track_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    media: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = crate::native_bridge::node_relevant_context(scope, media)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let list = if let Some(cached) = cached_media_text_track_list(scope, media) {
        cached
    } else {
        let list = make_text_track_list(scope)?;
        set_private_value(scope, media, TEXT_TRACKS_CACHE_SLOT, list.into());
        list
    };
    update_media_text_track_list(scope, media, list);
    Some(list)
}

pub(in crate::native_bridge) fn media_add_text_track_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((_, media_handle)) =
        html_media_element_method_receiver(scope, args.this(), "addTextTrack")
    else {
        rv.set_undefined();
        return;
    };
    let Some(kind) = callback_arg_string(scope, &args, 0) else {
        return;
    };
    if !valid_text_track_kind(&kind) {
        throw_type_error(
            scope,
            "Failed to execute 'addTextTrack' on 'HTMLMediaElement': invalid TextTrack kind.",
        );
        return;
    }
    let label = optional_callback_string(scope, &args, 1);
    let language = optional_callback_string(scope, &args, 2);
    let Some(context) = crate::native_bridge::node_relevant_context(scope, args.this()) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(track) = make_text_track(
        scope,
        &kind,
        &label,
        &language,
        "hidden",
        None,
        Some(media_handle),
    ) else {
        rv.set_undefined();
        return;
    };
    let media = args.this();
    let manual = manual_text_track_array(scope, media);
    // Adding a manual track must not invoke an inherited numeric setter.
    let Some(index) = crate::util::v8_string(scope, &manual.length().to_string()) else {
        return;
    };
    if manual.create_data_property(scope, index.into(), track.into()) != Some(true) {
        return;
    }
    let _ = media_text_track_list(scope, media);
    rv.set(track.into());
}

pub(in crate::native_bridge) fn media_remove_text_track_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(track) = v8::Local::<v8::Object>::try_from(args.get(0))
        .ok()
        .and_then(|object| {
            web_api_interfaces::TextTrack::DESCRIPTOR.resolve_instance(scope, object)
        })
    else {
        throw_type_error(
            scope,
            "Failed to execute 'removeTextTrack' on 'HTMLMediaElement': expected a TextTrack.",
        );
        return;
    };
    let media = instance.target();
    let track = track.target();
    // Only tracks created by addTextTrack() on this element can be removed.
    let mut manual = private_array_items(scope, media, TEXT_TRACKS_MANUAL_SLOT);
    let Some(index) = manual
        .iter()
        .position(|item| item.strict_equals(track.into()))
    else {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The text track was not added to this media element.",
        );
        return;
    };
    let Some(context) = crate::native_bridge::node_relevant_context(scope, media) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    manual.remove(index);
    let remaining = v8::Array::new_with_elements(scope, &manual);
    set_private_value(scope, media, TEXT_TRACKS_MANUAL_SLOT, remaining.into());
    timeline::synchronize_track_media(scope, track, None);
    let _ = media_text_track_list(scope, media);
}

fn optional_callback_string(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    index: i32,
) -> String {
    let value = args.get(index);
    if value.is_undefined() {
        String::new()
    } else {
        callback_arg_string(scope, args, index).unwrap_or_default()
    }
}

fn manual_text_track_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    media: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Array> {
    if let Some(array) = get_private_value(scope, media, TEXT_TRACKS_MANUAL_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        return array;
    }
    let array = v8::Array::new(scope, 0);
    set_private_value(scope, media, TEXT_TRACKS_MANUAL_SLOT, array.into());
    array
}

fn update_media_text_track_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    media: v8::Local<'s, v8::Object>,
    list: v8::Local<'s, v8::Object>,
) {
    let previous_items = indexed_items(scope, list);
    let mut items = Vec::new();
    let media_target = node_runtime_and_handle_from_object_or_detached(scope, media).ok();
    if let Some((runtime_ptr, handle)) = media_target {
        let runtime = unsafe { &*runtime_ptr };
        for child in runtime.dom_host().child_handles(handle) {
            if !runtime.dom_host().is_html_element_named(child, "track") {
                continue;
            }
            let Some(wrapper) = node_wrapper_from_handle(scope, child) else {
                continue;
            };
            let track = ensure_track_element_text_track(scope, runtime, wrapper, child)
                .map(|track| track.into());
            if let Some(track) = track {
                items.push(track);
            }
        }
    }
    let manual = manual_text_track_array(scope, media);
    for index in 0..manual.length() {
        if let Some(track) = manual.get_index(scope, index) {
            items.push(track);
        }
    }
    update_indexed_list(scope, list, &items);
    let Some((runtime_ptr, media_handle)) = media_target else {
        return;
    };
    if previous_items == items {
        return;
    }
    let previous: HashSet<_> = previous_items.iter().copied().collect();
    let current: HashSet<_> = items.iter().copied().collect();
    for (tracks, retained, event_type) in [
        (&previous_items, &current, "removetrack"),
        (&items, &previous, "addtrack"),
    ] {
        for &item in tracks {
            if !retained.contains(&item)
                && let Ok(track) = v8::Local::<v8::Object>::try_from(item)
            {
                queue_text_track_list_track_event(
                    scope,
                    runtime_ptr,
                    media_handle,
                    list,
                    track,
                    event_type,
                );
            }
        }
    }
}

fn text_track_kind_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let value = text_track_kind(scope, receiver);
    rv.set(
        v8_string(scope, value)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

fn text_track_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> &'static str {
    let kind = text_track_metadata(scope, track, "kind", Some(TEXT_TRACK_KIND_SLOT));
    kind.as_deref()
        .map(canonical_track_kind)
        .unwrap_or("subtitles")
}

fn text_track_id_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let value = text_track_metadata(scope, receiver, "id", None).unwrap_or_default();
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

fn text_track_label_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let value = text_track_metadata(scope, receiver, "label", Some(TEXT_TRACK_LABEL_SLOT))
        .unwrap_or_default();
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

fn text_track_language_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let value = text_track_metadata(scope, receiver, "srclang", Some(TEXT_TRACK_LANGUAGE_SLOT))
        .unwrap_or_default();
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

fn text_track_mode_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let value = private_string(scope, receiver, TEXT_TRACK_MODE_SLOT)
        .unwrap_or_else(|| "disabled".to_owned());
    rv.set(
        v8_string(scope, &value)
            .unwrap_or_else(|| v8str(scope, "disabled"))
            .into(),
    );
}

fn text_track_mode_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let Some(value) = args
        .get(0)
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
    else {
        return;
    };
    if matches!(value.as_str(), "disabled" | "hidden" | "showing")
        && set_text_track_mode(scope, receiver, &value)
        && value != "disabled"
        && let Some(handle) = owner_track_handle(scope, receiver)
        && let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
    {
        queue_text_track_load_if_needed(scope, runtime_ptr, handle);
    }
}

fn set_text_track_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    mode: &str,
) -> bool {
    if private_string(scope, track, TEXT_TRACK_MODE_SLOT).as_deref() == Some(mode) {
        return false;
    }
    set_private_string(scope, track, TEXT_TRACK_MODE_SLOT, mode);
    if let Some((runtime_ptr, media)) = text_track_media_target(scope, track)
        && let Some(wrapper) = node_wrapper_from_handle(scope, media)
        && let Some(list) = media_text_track_list(scope, wrapper)
    {
        unsafe { &mut *runtime_ptr }.queue_text_track_list_change(scope, media, list);
    }
    refresh_text_track_active_cues(scope, track);
    true
}

fn text_track_cues_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    if private_string(scope, receiver, TEXT_TRACK_MODE_SLOT).as_deref() == Some("disabled") {
        rv.set_null();
        return;
    }
    rv.set(
        get_private_value(scope, receiver, TEXT_TRACK_CUES_SLOT)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

fn text_track_active_cues_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    if private_string(scope, receiver, TEXT_TRACK_MODE_SLOT).as_deref() == Some("disabled") {
        rv.set_null();
        return;
    }
    rv.set(
        get_private_value(scope, receiver, TEXT_TRACK_ACTIVE_CUES_SLOT)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

fn text_track_oncuechange_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    text_track_event_handler_getter(scope, receiver, rv, TEXT_TRACK_ONCUECHANGE_SLOT);
}

fn text_track_oncuechange_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    text_track_event_handler_setter(
        scope,
        receiver,
        args.get(0),
        "cuechange",
        TEXT_TRACK_ONCUECHANGE_SLOT,
    );
}

fn text_track_event_handler_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    slot: &'static str,
) {
    rv.set(get_private_value(scope, receiver, slot).unwrap_or_else(|| v8::null(scope).into()));
}

fn text_track_event_handler_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    event_type: &str,
    slot: &'static str,
) {
    simple_object_event_set_handler(scope, receiver, event_type, slot, value);
}

fn text_track_add_cue_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let track = instance.target();
    let Ok(cue) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'addCue' on 'TextTrack': cue is required.",
        );
        return;
    };
    if let Some(previous_track) = text_track_cue_track(scope, cue) {
        remove_cue_from_track(scope, previous_track, cue);
    }
    add_cue_to_track(scope, track, cue);
    set_text_track_cue_track(scope, cue, track.into());
    refresh_text_track_active_cues(scope, track);
}

fn text_track_remove_cue_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let track = instance.target();
    let Ok(cue) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_dom_exception(scope, "NotFoundError", 8, "The cue was not found.");
        return;
    };
    if !remove_cue_from_track(scope, track, cue) {
        throw_dom_exception(scope, "NotFoundError", 8, "The cue was not found.");
        return;
    }
    set_text_track_cue_track(scope, cue, v8::null(scope).into());
    refresh_text_track_active_cues(scope, track);
}

fn add_cue_to_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    cue: v8::Local<'s, v8::Object>,
) {
    let Some(cues) = get_private_value(scope, track, TEXT_TRACK_CUES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let mut items = indexed_items(scope, cues);
    if !items.iter().any(|item| item.strict_equals(cue.into())) {
        let order = next_text_track_cue_order(scope, track);
        set_private_number(scope, cue, TEXT_TRACK_CUE_ORDER_SLOT, order);
        items.push(cue.into());
        items = sorted_cue_items(scope, items);
    }
    update_indexed_list(scope, cues, &items);
}

fn next_text_track_cue_order<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> f64 {
    let value = private_number(scope, track, TEXT_TRACK_INSERTION_COUNTER_SLOT).unwrap_or(0.0);
    set_private_number(scope, track, TEXT_TRACK_INSERTION_COUNTER_SLOT, value + 1.0);
    value
}

fn sorted_cue_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: Vec<v8::Local<'s, v8::Value>>,
) -> Vec<v8::Local<'s, v8::Value>> {
    let mut keyed = items
        .into_iter()
        .map(|item| (cue_sort_key(scope, item), item))
        .collect::<Vec<_>>();
    keyed.sort_by(|left, right| {
        left.0
            .0
            .total_cmp(&right.0.0)
            .then_with(|| right.0.1.total_cmp(&left.0.1))
            .then_with(|| left.0.2.total_cmp(&right.0.2))
    });
    keyed.into_iter().map(|(_, item)| item).collect()
}

pub(crate) fn resort_text_track_cues_for_cue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cue: v8::Local<'s, v8::Object>,
) {
    let Some(track) = text_track_cue_track(scope, cue) else {
        return;
    };
    let Some(cues) = get_private_value(scope, track, TEXT_TRACK_CUES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let items = indexed_items(scope, cues);
    let items = sorted_cue_items(scope, items);
    update_indexed_list(scope, cues, &items);
    refresh_text_track_active_cues(scope, track);
}

fn cue_sort_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cue: v8::Local<'s, v8::Value>,
) -> (f64, f64, f64) {
    let Ok(cue) = v8::Local::<v8::Object>::try_from(cue) else {
        return (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY);
    };
    let (start, end) =
        text_track_cue_times(scope, cue).unwrap_or((f64::INFINITY, f64::NEG_INFINITY));
    let order = private_number(scope, cue, TEXT_TRACK_CUE_ORDER_SLOT).unwrap_or(f64::INFINITY);
    (start, end, order)
}

fn remove_cue_from_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    cue: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(cues) = get_private_value(scope, track, TEXT_TRACK_CUES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let mut removed = false;
    let items = indexed_items(scope, cues)
        .into_iter()
        .filter(|item| {
            let keep = !item.strict_equals(cue.into());
            removed |= !keep;
            keep
        })
        .collect::<Vec<_>>();
    if removed {
        update_indexed_list(scope, cues, &items);
        if let Some(active) = active_cue_list(scope, track) {
            let mut active_cues = indexed_items(scope, active);
            let old_len = active_cues.len();
            active_cues.retain(|item| !item.strict_equals(cue.into()));
            if active_cues.len() != old_len {
                update_indexed_list(scope, active, &active_cues);
            }
        }
    }
    removed
}

#[derive(crate::webidl::WebIdlArgs)]
#[webidl(prefix = "TextTrackCueList.getCueById")]
struct GetCueByIdArgs {
    #[webidl(required, converter = "dom_string16")]
    id: Vec<u16>,
}

fn text_track_cue_list_get_cue_by_id_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let list = instance.target();
    let Some(GetCueByIdArgs { id }) = crate::webidl::parse_args::<GetCueByIdArgs>(scope, &args)
    else {
        return;
    };
    if id.is_empty() {
        rv.set_null();
        return;
    }
    for item in indexed_items(scope, list) {
        let Ok(cue) = v8::Local::<v8::Object>::try_from(item) else {
            continue;
        };
        if text_track_cue_id(scope, cue).as_deref() == Some(id.as_slice()) {
            rv.set(cue.into());
            return;
        }
    }
    rv.set_null();
}

#[derive(crate::webidl::WebIdlArgs)]
#[webidl(prefix = "TextTrackList.getTrackById")]
struct GetTrackByIdArgs {
    #[webidl(required, converter = "dom_string16")]
    id: Vec<u16>,
}

fn text_track_list_get_track_by_id_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let list = instance.target();
    let Some(GetTrackByIdArgs { id }) = crate::webidl::parse_args::<GetTrackByIdArgs>(scope, &args)
    else {
        return;
    };
    for item in indexed_items(scope, list) {
        let Ok(track) = v8::Local::<v8::Object>::try_from(item) else {
            continue;
        };
        let track_id = text_track_metadata(scope, track, "id", None).unwrap_or_default();
        if track_id.encode_utf16().eq(id.iter().copied()) {
            rv.set(track.into());
            return;
        }
    }
    rv.set_null();
}

pub(crate) fn apply_default_text_track_modes_for_media(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    media_handle: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let has_default_track = runtime
        .dom_host()
        .child_handles(media_handle)
        .any(|handle| {
            runtime.dom_host().is_html_element_named(handle, "track")
                && super::super::has_reflected_attribute(runtime, handle, "default")
        });
    if !has_default_track {
        return false;
    }
    let Some(media) = node_wrapper_from_handle(scope, media_handle) else {
        return false;
    };
    let Some(list) = media_text_track_list(scope, media) else {
        return false;
    };

    struct SelectionCandidate<'s> {
        track: v8::Local<'s, v8::Object>,
        kind: &'static str,
        mode: String,
        default_owner: Option<DomHandle>,
    }

    let candidates: Vec<_> = indexed_items(scope, list)
        .into_iter()
        .filter_map(|item| v8::Local::<v8::Object>::try_from(item).ok())
        .map(|track| SelectionCandidate {
            track,
            kind: text_track_kind(scope, track),
            mode: private_string(scope, track, TEXT_TRACK_MODE_SLOT).unwrap_or_default(),
            default_owner: owner_track_handle(scope, track).filter(|handle| {
                reflected_attribute(unsafe { &*runtime_ptr }, *handle, "default").is_some()
            }),
        })
        .collect();
    let mut selections = Vec::new();
    let showing_groups: [&[_]; 2] = [&["subtitles", "captions"], &["descriptions"]];
    for kinds in showing_groups {
        if candidates
            .iter()
            .any(|candidate| kinds.contains(&candidate.kind) && candidate.mode == "showing")
        {
            continue;
        }
        let first_default = candidates
            .iter()
            .filter(|candidate| kinds.contains(&candidate.kind) && candidate.mode == "disabled")
            .find_map(|candidate| {
                candidate
                    .default_owner
                    .map(|handle| (candidate.track, handle))
            });
        if let Some((track, handle)) = first_default {
            selections.push((track, handle, "showing"));
        }
    }
    for candidate in candidates {
        if matches!(candidate.kind, "chapters" | "metadata")
            && candidate.mode == "disabled"
            && let Some(handle) = candidate.default_owner
        {
            selections.push((candidate.track, handle, "hidden"));
        }
    }
    let applied = !selections.is_empty();
    let runtime = unsafe { &*runtime_ptr };
    // A media load already established at stable state can acquire its track
    // gate here before loadstart, without applying the selection out of turn.
    let media_gate = runtime
        .pending_media_load_sequence(media_handle)
        .filter(|pending| {
            !pending.loadstart_dispatched()
                && runtime.pending_media_load_sequence_is_current(media_handle, pending.id())
        })
        .map(|pending| (media_handle, pending.id()));
    for (track, handle, mode) in selections {
        set_text_track_mode(scope, track, mode);
        queue_text_track_load_with_media_gate(scope, runtime_ptr, handle, media_gate);
    }
    applied
}

pub(crate) fn queue_default_text_track_mode_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    let Some(media) = track_media_parent(runtime, handle) else {
        return;
    };
    if super::super::has_reflected_attribute(runtime, handle, "default") {
        let _ = unsafe { &mut *runtime_ptr }.queue_text_track_selection(scope, media);
    }
}

pub(crate) fn queue_text_track_load_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    queue_text_track_load_with_media_gate(scope, runtime_ptr, handle, None);
}

pub(crate) fn queue_media_selection_text_track_loads(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    media_handle: DomHandle,
    media_sequence: MediaLoadSequenceId,
) {
    let track_handles = unsafe { &*runtime_ptr }
        .dom_host()
        .child_handles(media_handle)
        .filter(|handle| {
            unsafe { &*runtime_ptr }
                .dom_host()
                .is_html_element_named(*handle, "track")
        })
        .collect::<Vec<_>>();
    for track_handle in track_handles {
        let Some(wrapper) = node_wrapper_from_handle(scope, track_handle) else {
            continue;
        };
        let Some(track) =
            ensure_track_element_text_track(scope, unsafe { &*runtime_ptr }, wrapper, track_handle)
        else {
            continue;
        };
        if private_string(scope, track, TEXT_TRACK_MODE_SLOT).as_deref() == Some("disabled") {
            continue;
        }
        queue_text_track_load_with_media_gate(
            scope,
            runtime_ptr,
            track_handle,
            Some((media_handle, media_sequence)),
        );
    }
}

fn queue_text_track_load_with_media_gate(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    media_gate: Option<(DomHandle, MediaLoadSequenceId)>,
) {
    let runtime = unsafe { &*runtime_ptr };
    if !track_has_media_parent(runtime, handle) {
        return;
    }
    let src = reflected_attribute(runtime, handle, "src").unwrap_or_default();
    let Some(wrapper) = node_wrapper_from_handle(scope, handle) else {
        return;
    };
    let ready_state = track_ready_state(scope, wrapper);
    if matches!(
        ready_state,
        TRACK_READY_STATE_LOADED | TRACK_READY_STATE_ERROR
    ) {
        return;
    }
    let Some(track) = ensure_track_element_text_track(scope, runtime, wrapper, handle) else {
        return;
    };
    if private_string(scope, track, TEXT_TRACK_MODE_SLOT).as_deref() == Some("disabled") {
        return;
    }
    if let Some(existing) = unsafe { &*runtime_ptr }.pending_text_track_load_sequence(handle)
        && unsafe { &*runtime_ptr }
            .pending_text_track_load_sequence_is_current(handle, existing.id())
        && (existing.source() == src
            || existing.has_failure_terminal()
            || ready_state == TRACK_READY_STATE_LOADING)
    {
        if let Some((media_handle, media_sequence)) = media_gate {
            register_media_text_track_gate(
                scope,
                runtime_ptr,
                media_handle,
                media_sequence,
                handle,
            );
        }
        if existing.source() != src
            && !existing.has_failure_terminal()
            && let Some(failure) = unsafe { &mut *runtime_ptr }
                .abort_pending_text_track_load_for_source_change(handle, existing.id())
        {
            queue_text_track_terminal_followup(
                scope,
                runtime_ptr,
                handle,
                failure,
                Some(PendingTextTrackLoadTerminalFollowup::FetchFailed),
            );
        }
        return;
    }
    if ready_state == TRACK_READY_STATE_LOADING {
        reset_track_ready_state(scope, handle);
    }
    let _ = unsafe { &mut *runtime_ptr }.cancel_pending_text_track_load_sequence(handle, false);
    register_and_queue_text_track_load(scope, runtime_ptr, handle, src, media_gate);
}

fn register_and_queue_text_track_load(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    src: String,
    media_gate: Option<(DomHandle, MediaLoadSequenceId)>,
) {
    let Some(pending) =
        unsafe { &mut *runtime_ptr }.register_pending_text_track_load_sequence(handle, src)
    else {
        return;
    };
    if let Some((media_handle, media_sequence)) = media_gate {
        register_media_text_track_gate(scope, runtime_ptr, media_handle, media_sequence, handle);
    }
    if !queue_track_load_start(runtime_ptr, handle, pending.id()) {
        cancel_text_track_sequence_and_settle_media(scope, runtime_ptr, handle);
    }
}

fn register_media_text_track_gate(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    media_handle: DomHandle,
    media_sequence: MediaLoadSequenceId,
    track_handle: DomHandle,
) {
    let registration: Option<PendingMediaTextTrackGateRegistration> = unsafe { &mut *runtime_ptr }
        .register_pending_media_text_track_gate(media_handle, media_sequence, track_handle);
    let followup = registration.and_then(|registration| registration.displaced_canplay_followup());
    super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, followup);
}

fn queue_track_load_start(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: TextTrackLoadSequenceId,
) -> bool {
    unsafe { &*runtime_ptr }
        .send_text_track_load_task(
            RendererPageTextTrackLoadTaskId::new(handle, sequence),
            RendererPageTextTrackLoadTaskKind::Start,
        )
        .is_ok()
}

fn apply_track_load_start(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    task_id: RendererPageTextTrackLoadTaskId,
) -> bool {
    let handle = task_id.track();
    let sequence = task_id.sequence();
    let runtime = unsafe { &*runtime_ptr };
    let Some(src) = runtime
        .pending_text_track_load_sequence(handle)
        .filter(|pending| pending.id() == sequence)
        .map(|pending| pending.source().to_owned())
    else {
        return false;
    };
    if !runtime.pending_text_track_load_sequence_is_current(handle, sequence)
        || !track_source_still_matches(runtime, handle, &src)
        || !track_has_media_parent(runtime, handle)
    {
        let followup =
            unsafe { &mut *runtime_ptr }.cancel_pending_text_track_load_sequence(handle, true);
        super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, followup);
        return false;
    }
    let Some(wrapper) = node_wrapper_from_handle(scope, handle) else {
        cancel_text_track_sequence_and_settle_media(scope, runtime_ptr, handle);
        return false;
    };
    if track_ready_state(scope, wrapper) == TRACK_READY_STATE_LOADING {
        cancel_text_track_sequence_and_settle_media(scope, runtime_ptr, handle);
        return false;
    }
    if ensure_track_element_text_track(scope, runtime, wrapper, handle).is_none() {
        cancel_text_track_sequence_and_settle_media(scope, runtime_ptr, handle);
        return false;
    }
    set_track_ready_state(scope, wrapper, TRACK_READY_STATE_LOADING);
    let blob_resource = CapturedBlobResource::from_owner(scope, wrapper);
    let start = crate::network_host::start_text_track_resource_fetch(
        scope,
        unsafe { &mut *runtime_ptr },
        handle,
        sequence,
        blob_resource,
    );
    match start {
        Ok(crate::network_host::TextTrackResourceFetchStart::Pending) => {}
        Ok(crate::network_host::TextTrackResourceFetchStart::PolicySkipped) => {
            let followup = unsafe { &mut *runtime_ptr }
                .complete_pending_text_track_policy_skip_if_matches(handle, sequence);
            queue_text_track_terminal_followup(scope, runtime_ptr, handle, sequence, followup);
        }
        Ok(crate::network_host::TextTrackResourceFetchStart::Local(result)) => {
            let followup = unsafe { &mut *runtime_ptr }
                .complete_pending_text_track_local_if_matches(handle, sequence, result);
            queue_text_track_terminal_followup(scope, runtime_ptr, handle, sequence, followup);
        }
        Err(error) => {
            tracing::debug!(
                track = handle.index(),
                sequence = sequence.get(),
                %error,
                "text-track resource selection failed"
            );
            let followup = unsafe { &mut *runtime_ptr }
                .complete_pending_text_track_local_if_matches(
                    handle,
                    sequence,
                    PendingTextTrackLoadTerminal::FetchFailed,
                );
            queue_text_track_terminal_followup(scope, runtime_ptr, handle, sequence, followup);
        }
    }
    true
}

pub(crate) fn queue_text_track_terminal_followup(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: TextTrackLoadSequenceId,
    followup: Option<PendingTextTrackLoadTerminalFollowup>,
) {
    let kind = match followup {
        Some(PendingTextTrackLoadTerminalFollowup::Ready) => {
            RendererPageTextTrackLoadTaskKind::NetworkTerminal
        }
        Some(PendingTextTrackLoadTerminalFollowup::FetchFailed) => {
            RendererPageTextTrackLoadTaskKind::FailureTerminal
        }
        None => return,
    };
    let task_id = RendererPageTextTrackLoadTaskId::new(handle, sequence);
    if unsafe { &*runtime_ptr }
        .send_text_track_load_task(task_id, kind)
        .is_err()
    {
        let media_followup =
            unsafe { &mut *runtime_ptr }.cancel_pending_text_track_load_sequence(handle, true);
        super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, media_followup);
    }
}

fn apply_track_terminal(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    task_id: RendererPageTextTrackLoadTaskId,
    kind: RendererPageTextTrackLoadTaskKind,
) -> bool {
    let handle = task_id.track();
    let sequence = task_id.sequence();
    if !unsafe { &*runtime_ptr }.pending_text_track_load_sequence_is_current(handle, sequence) {
        let media_followup =
            unsafe { &mut *runtime_ptr }.cancel_pending_text_track_load_sequence(handle, true);
        super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, media_followup);
        return false;
    }
    let Some((source, terminal)) =
        unsafe { &mut *runtime_ptr }.take_pending_text_track_terminal_if_matches(handle, sequence)
    else {
        return false;
    };
    let Some(wrapper) = node_wrapper_from_handle(scope, handle) else {
        let media_followup =
            unsafe { &mut *runtime_ptr }.settle_pending_media_text_track_gate(handle);
        super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, media_followup);
        return false;
    };
    let Some(track) =
        ensure_track_element_text_track(scope, unsafe { &*runtime_ptr }, wrapper, handle)
    else {
        let media_followup =
            unsafe { &mut *runtime_ptr }.settle_pending_media_text_track_gate(handle);
        super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, media_followup);
        return false;
    };
    clear_track_cues(scope, track);
    let cues = match (kind, terminal) {
        (
            RendererPageTextTrackLoadTaskKind::NetworkTerminal,
            PendingTextTrackLoadTerminal::Ready(body),
        ) => parse_vtt_file(&body).ok(),
        (
            RendererPageTextTrackLoadTaskKind::NetworkTerminal,
            PendingTextTrackLoadTerminal::PolicySkipped,
        ) => Some(ParsedWebVtt::default()),
        (
            RendererPageTextTrackLoadTaskKind::FailureTerminal,
            PendingTextTrackLoadTerminal::FetchFailed,
        ) => None,
        (unexpected_kind, unexpected_terminal) => {
            tracing::error!(
                ?unexpected_kind,
                ?unexpected_terminal,
                track = handle.index(),
                sequence = sequence.get(),
                "text-track terminal task classification disagreed with its durable state"
            );
            let media_followup =
                unsafe { &mut *runtime_ptr }.settle_pending_media_text_track_gate(handle);
            super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, media_followup);
            return false;
        }
    };
    let source_changed = !track_source_still_matches(unsafe { &*runtime_ptr }, handle, &source);
    let event_type = if let Some(file) = cues {
        if !source_changed {
            let regions = file
                .regions
                .iter()
                .map(|region| new_vtt_region_for_parsed(scope, region))
                .collect::<Vec<_>>();
            for cue in file.cues {
                let region = cue.region.and_then(|index| regions[index]);
                if let Some(cue_object) = new_vtt_cue_for_parsed(scope, &cue, region) {
                    add_cue_to_track(scope, track, cue_object);
                    set_text_track_cue_track(scope, cue_object, track.into());
                }
            }
            refresh_text_track_active_cues(scope, track);
        }
        set_track_ready_state(scope, wrapper, TRACK_READY_STATE_LOADED);
        "load"
    } else {
        set_track_ready_state(scope, wrapper, TRACK_READY_STATE_ERROR);
        "error"
    };
    let media_followup = if source_changed {
        None
    } else {
        unsafe { &mut *runtime_ptr }.settle_pending_media_text_track_gate(handle)
    };
    if let Some(event) = construct_simple_event(scope, event_type, false, false, false) {
        let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
    }
    if source_changed
        && unsafe { &*runtime_ptr }
            .pending_text_track_load_sequence(handle)
            .is_none()
    {
        let runtime = unsafe { &*runtime_ptr };
        let next_source = reflected_attribute(runtime, handle, "src").unwrap_or_default();
        if next_source != source {
            if private_string(scope, track, TEXT_TRACK_MODE_SLOT).as_deref() == Some("disabled") {
                reset_track_ready_state(scope, handle);
            } else {
                register_and_queue_text_track_load(scope, runtime_ptr, handle, next_source, None);
            }
        }
        if unsafe { &*runtime_ptr }
            .pending_text_track_load_sequence(handle)
            .is_none()
        {
            let followup =
                unsafe { &mut *runtime_ptr }.settle_pending_media_text_track_gate(handle);
            super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, followup);
        }
    }
    super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, media_followup);
    true
}

pub(crate) fn apply_text_track_load_task(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    task_id: RendererPageTextTrackLoadTaskId,
    kind: RendererPageTextTrackLoadTaskKind,
) -> bool {
    match kind {
        RendererPageTextTrackLoadTaskKind::Start => {
            apply_track_load_start(scope, runtime_ptr, task_id)
        }
        RendererPageTextTrackLoadTaskKind::NetworkTerminal
        | RendererPageTextTrackLoadTaskKind::FailureTerminal => {
            apply_track_terminal(scope, runtime_ptr, task_id, kind)
        }
    }
}

fn cancel_text_track_sequence_and_settle_media(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let followup =
        unsafe { &mut *runtime_ptr }.cancel_pending_text_track_load_sequence(handle, true);
    super::queue_media_canplay_after_text_tracks(scope, runtime_ptr, followup);
}

fn track_source_still_matches(runtime: &PageScriptHost, handle: DomHandle, src: &str) -> bool {
    reflected_attribute(runtime, handle, "src").unwrap_or_default() == src
}

fn queue_text_track_list_track_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    media_handle: DomHandle,
    list: v8::Local<'s, v8::Object>,
    track: v8::Local<'s, v8::Object>,
    event_type: &str,
) {
    let _ = unsafe { &mut *runtime_ptr }.queue_text_track_list_event(
        scope,
        media_handle,
        list,
        track,
        event_type.to_owned(),
    );
}

pub(crate) fn dispatch_text_track_list_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    track: v8::Local<'s, v8::Object>,
    event_type: &str,
) -> bool {
    if let Some(event) = construct_native_track_event(scope, event_type, track) {
        let _ = dispatch_simple_event_target_event(scope, list, event_type, event);
        true
    } else {
        false
    }
}

fn track_has_media_parent(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    track_media_parent(runtime, handle).is_some()
}

fn track_media_parent(runtime: &PageScriptHost, handle: DomHandle) -> Option<DomHandle> {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::parent_node)
        .filter(|parent| {
            runtime.dom_host().is_html_element_named(*parent, "audio")
                || runtime.dom_host().is_html_element_named(*parent, "video")
        })
}

pub(in crate::native_bridge) fn queue_text_track_load_if_source(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    name: &str,
) {
    if (name.eq_ignore_ascii_case("src") || name.eq_ignore_ascii_case("default"))
        && unsafe { &*runtime_ptr }
            .dom_host()
            .is_html_element_named(handle, "track")
    {
        // src can be set and revoked while the track is detached or disabled.
        // Keep its backing with the attribute and read it only at fetch time.
        if name.eq_ignore_ascii_case("src")
            && let Some(wrapper) = node_wrapper_from_handle(scope, handle)
        {
            let resource =
                super::super::parsed_url_like_attribute(unsafe { &*runtime_ptr }, handle, "src")
                    .as_ref()
                    .and_then(CapturedBlobResource::capture);
            CapturedBlobResource::set_on_owner(scope, wrapper, resource);
        }
        if track_ready_state_for_handle(scope, handle) != TRACK_READY_STATE_LOADING {
            reset_track_ready_state(scope, handle);
        }
        clear_track_cues_for_handle(scope, handle);
        if name.eq_ignore_ascii_case("default") {
            queue_default_text_track_mode_if_needed(scope, runtime_ptr, handle);
        }
        queue_text_track_load_if_needed(scope, runtime_ptr, handle);
    }
}

fn clear_track_cues<'s>(scope: &mut v8::PinScope<'s, '_>, track: v8::Local<'s, v8::Object>) {
    let Some(cues) = get_private_value(scope, track, TEXT_TRACK_CUES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    for cue in indexed_items(scope, cues) {
        if let Ok(cue) = v8::Local::<v8::Object>::try_from(cue) {
            let no_track = v8::null(scope).into();
            set_text_track_cue_track(scope, cue, no_track);
        }
    }
    update_indexed_list(scope, cues, &[]);
    if let Some(active) = active_cue_list(scope, track) {
        update_indexed_list(scope, active, &[]);
    }
    refresh_text_track_active_cues(scope, track);
}

fn cached_text_track_for_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    let wrapper = node_wrapper_from_handle(scope, handle)?;
    cached_text_track(scope, wrapper)
}

fn clear_track_cues_for_handle(scope: &mut v8::PinScope<'_, '_>, handle: DomHandle) {
    if let Some(track) = cached_text_track_for_handle(scope, handle) {
        clear_track_cues(scope, track);
    }
}

pub(crate) fn update_text_track_after_tree_change(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    let media = track_media_parent(runtime, handle);
    let track = if media.is_some() {
        node_wrapper_from_handle(scope, handle)
            .and_then(|wrapper| ensure_track_element_text_track(scope, runtime, wrapper, handle))
    } else {
        cached_text_track_for_handle(scope, handle)
    };
    let Some(track) = track else {
        return;
    };
    let old_media = private_dom_handle(scope, track, TEXT_TRACK_MEDIA_HANDLE_SLOT);
    for changed in [old_media.filter(|old| Some(*old) != media), media]
        .into_iter()
        .flatten()
    {
        if let Some(wrapper) = node_wrapper_from_handle(scope, changed) {
            let _ = media_text_track_list(scope, wrapper);
        }
    }
    refresh_text_track_active_cues(scope, track);
}

fn track_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
) -> u32 {
    get_private_value(scope, wrapper, TRACK_READY_STATE_SLOT)
        .and_then(|value| value.uint32_value(scope))
        .unwrap_or(TRACK_READY_STATE_NONE)
}

fn set_track_ready_state(
    scope: &mut v8::PinScope<'_, '_>,
    wrapper: v8::Local<'_, v8::Object>,
    state: u32,
) {
    set_private_value(
        scope,
        wrapper,
        TRACK_READY_STATE_SLOT,
        v8::Integer::new_from_unsigned(scope, state).into(),
    );
}

fn reset_track_ready_state(scope: &mut v8::PinScope<'_, '_>, handle: DomHandle) {
    if let Some(wrapper) = node_wrapper_from_handle(scope, handle) {
        set_track_ready_state(scope, wrapper, TRACK_READY_STATE_NONE);
    }
}

pub(in crate::native_bridge) fn track_ready_state_for_handle(
    scope: &mut v8::PinScope<'_, '_>,
    handle: DomHandle,
) -> u32 {
    node_wrapper_from_handle(scope, handle)
        .map(|wrapper| track_ready_state(scope, wrapper))
        .unwrap_or(TRACK_READY_STATE_NONE)
}
