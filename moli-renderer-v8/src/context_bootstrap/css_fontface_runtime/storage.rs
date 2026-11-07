use super::events::initialize_font_face_set_event_target;
use super::*;
use crate::util::{
    callback_data_index_value, callback_data_item, get_private_value, serialize_v8_iter_array,
    set_private_value,
};
use crate::web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

#[derive(Default, WebApiObject)]
#[webapi(interface = web_api_interfaces::FontFaceSet)]
struct FontFaceSetObjectDeclaration {
    #[webapi(slot = FONT_FACE_SET_FACES_SLOT, init = "array")]
    faces: (),
    #[webapi(slot = FONT_FACE_SET_MANUAL_FACES_SLOT, init = "array")]
    manual_faces: (),
    #[webapi(slot = FONT_FACE_SET_CONNECTED_FACES_SLOT, init = "array")]
    connected_faces: (),
    #[webapi(slot = crate::context_bootstrap::SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    listeners: (),
    #[webapi(slot = FONT_FACE_SET_STATUS_SLOT, init = string("loaded"))]
    status: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::FontFaceSet, signature)]
struct FontFaceSetPrototypeAccessorsDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = font_face_set_attribute_getter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    status: (),
    #[webapi(
        accessor_property,
        resolved_getter = font_face_set_attribute_getter_callback,
        data = callback_data_index_value(scope, 1),
        returns_promise,
        enumerable
    )]
    ready: (),
    #[webapi(
        accessor_property,
        resolved_getter = font_face_set_attribute_getter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    size: (),
}

#[derive(Clone, Copy)]
enum FontFaceSetAttribute {
    Status,
    Ready,
    Size,
}

const FONT_FACE_SET_ATTRIBUTES: &[FontFaceSetAttribute] = &[
    FontFaceSetAttribute::Status,
    FontFaceSetAttribute::Ready,
    FontFaceSetAttribute::Size,
];

pub(in crate::context_bootstrap) fn install_font_face_set_template_accessors<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    let prototype = template.prototype_template(scope);
    FontFaceSetPrototypeAccessorsDeclaration::initialize_prototype_template(scope, prototype);
}

fn font_face_set_attribute_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(attribute) = callback_data_item(
        scope,
        &args,
        FONT_FACE_SET_ATTRIBUTES,
        "FontFaceSet attributes",
    ) else {
        rv.set_undefined();
        return;
    };
    if matches!(
        attribute,
        FontFaceSetAttribute::Status | FontFaceSetAttribute::Ready
    ) {
        reconcile_document_font_face_set_ready(
            scope,
            instance.target(),
            matches!(attribute, FontFaceSetAttribute::Ready),
        );
    }
    match attribute {
        FontFaceSetAttribute::Status => rv.set(
            font_face_set_slot_value(scope, instance.target(), FONT_FACE_SET_STATUS_SLOT)
                .unwrap_or_else(|| v8::undefined(scope).into()),
        ),
        FontFaceSetAttribute::Ready => rv.set(
            font_face_set_slot_value(scope, instance.target(), FONT_FACE_SET_READY_SLOT)
                .unwrap_or_else(|| v8::undefined(scope).into()),
        ),
        FontFaceSetAttribute::Size => {
            apply_pending_stylesheet_source_css_projections(scope);
            let size = font_face_set_faces_array(scope, instance.target())
                .map(|faces| faces.length() as i32)
                .unwrap_or(0);
            rv.set(v8::Integer::new(scope, size).into());
        }
    }
}

pub(super) const DOCUMENT_FONT_FACE_SET_OWNER: &str = "__moliFontFaceSetOwnerDocument";

fn font_face_set_document_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fonts: v8::Local<'s, v8::Object>,
) -> Option<(
    *mut crate::native_bridge::PageScriptHost,
    crate::document_runtime::DomHandle,
)> {
    let document = get_private_value(scope, fonts, DOCUMENT_FONT_FACE_SET_OWNER)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    let (host_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object(scope, document).ok()?;
    unsafe { &*host_ptr }.owner_dispatch_scope_for_node(handle)?;
    Some((host_ptr, handle))
}

pub(super) fn document_font_face_set_is_pending<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fonts: v8::Local<'s, v8::Object>,
) -> bool {
    font_face_set_document_context(scope, fonts).is_some_and(|(host_ptr, document)| {
        let host = unsafe { &*host_ptr };
        host.document_ready_state_for_handle(document) != "complete"
            || host.document_is_completely_loaded(document) == Some(false)
            || host.document_web_fonts_have_pending_requests(document)
            || host.realtime_document_fonts_ready(document) == Some(false)
    })
}

fn reconcile_document_font_face_set_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fonts: v8::Local<'s, v8::Object>,
    read_ready: bool,
) {
    let Some((host_ptr, handle)) = font_face_set_document_context(scope, fonts) else {
        return;
    };
    if let Some(ready) = unsafe { &*host_ptr }.realtime_document_fonts_ready(handle) {
        unsafe { &*host_ptr }.initialize_realtime_font_readiness(handle);
        if read_ready
            && ready
            && let Err(error) = unsafe { &*host_ptr }.ensure_realtime_font_layout()
        {
            let message = v8::String::new(scope, &error.to_string()).expect("layout error message");
            let exception = v8::Exception::error(scope, message);
            scope.throw_exception(exception);
            return;
        }
        crate::document_runtime::DocumentRuntime::reconcile_web_fonts_for_document_in_current_scope(
            scope, host_ptr, handle,
        );
        sync_realtime_document_font_face_set(scope, host_ptr, handle);
        unsafe { &*host_ptr }.queue_realtime_font_readiness(handle);
        return;
    }
    crate::document_runtime::DocumentRuntime::reconcile_web_fonts_for_document_in_current_scope(
        scope, host_ptr, handle,
    );
    super::automatic::discover_requests(scope);
    super::loading::start_queued_font_set_loads(scope, fonts);
    if unsafe { &*host_ptr }.document_web_fonts_have_pending_requests(handle) {
        super::events::font_face_set_loading_started(scope, fonts);
    } else {
        super::events::finish_font_set_if_idle(scope, fonts);
    }
}

pub(crate) fn settle_document_font_face_set_ready(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    document: crate::document_runtime::DomHandle,
) {
    if unsafe { &*host_ptr }
        .realtime_document_fonts_ready(document)
        .is_some()
    {
        sync_realtime_document_font_face_set(scope, host_ptr, document);
        unsafe { &*host_ptr }.queue_realtime_font_readiness(document);
        return;
    }
    // A load notification must not materialize a lazy Document in the caller's
    // realm. Only an existing FontFaceSet can have a promise to wake.
    crate::util::with_cached_node_wrapper_realm(
        scope,
        unsafe { &*host_ptr },
        document,
        |scope, document| {
            if let Some(fonts) = cached_document_font_face_set(scope, document) {
                super::events::finish_font_set_if_idle(scope, fonts);
            }
        },
    );
}

fn cached_document_font_face_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_wrapper: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    crate::util::get_private_object(
        scope,
        document_wrapper,
        crate::native_bridge::DOCUMENT_FONTS_SLOT,
    )
}

fn resolve_realtime_document_font_face_sets(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    document: crate::document_runtime::DomHandle,
) {
    let wrappers = unsafe { &*host_ptr }
        .native_bridge()
        .cached_handle_wrappers_in_worlds(scope, document);
    for wrapper in wrappers {
        // A then getter may start another load or retire this Document.
        // document.open() can change the task owner while preserving the
        // same Document and its FontFaceSets.
        let host = unsafe { &*host_ptr };
        if host.realtime_document_fonts_ready(document) != Some(true) {
            break;
        }
        let Some(context) = wrapper.get_creation_context(scope) else {
            continue;
        };
        if !host
            .window_execution_context_identity_for_access_check(context)
            .is_some_and(|identity| host.window_execution_context_identity_is_current(identity))
        {
            continue;
        }
        let scope = &mut v8::ContextScope::new(scope, context);
        if let Some(fonts) = cached_document_font_face_set(scope, wrapper) {
            super::events::finish_document_font_readiness(scope, fonts);
        }
    }
}

pub(crate) fn sync_realtime_document_font_face_set(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    document: crate::document_runtime::DomHandle,
) {
    let host = unsafe { &*host_ptr };
    if host.realtime_document_fonts_ready(document) != Some(false) {
        return;
    }
    // Readiness can advance before script exposes the Document in its own realm.
    crate::util::with_cached_node_wrapper_realm(scope, host, document, |scope, wrapper| {
        let Some(fonts) = cached_document_font_face_set(scope, wrapper) else {
            return;
        };
        if host.document_web_fonts_have_pending_requests(document) {
            super::events::font_face_set_loading_started(scope, fonts);
        }
        super::events::ensure_font_face_set_ready_is_pending(scope, fonts);
    });
}

/// The font task may discover new loads while updating style and layout.
/// Only publish readiness after both resource admission and current geometry
/// agree; no rAF/observer callbacks or nested event loop run in this body.
pub(crate) fn check_realtime_document_font_readiness(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    document: crate::document_runtime::DomHandle,
) -> anyhow::Result<()> {
    if unsafe { &*host_ptr }.realtime_document_fonts_ready(document) != Some(false) {
        return Ok(());
    }
    crate::document_runtime::DocumentRuntime::reconcile_web_fonts_for_document_in_current_scope(
        scope, host_ptr, document,
    );
    sync_realtime_document_font_face_set(scope, host_ptr, document);
    if unsafe { &*host_ptr }.document_web_fonts_have_pending_requests(document) {
        return Ok(());
    }
    if !unsafe { &*host_ptr }.font_readiness_environment_ready(document) {
        return Ok(());
    }
    unsafe { &*host_ptr }.ensure_realtime_font_layout()?;
    // The parent's new layout can change the child viewport and its font media.
    crate::document_runtime::DocumentRuntime::reconcile_web_fonts_for_document_in_current_scope(
        scope, host_ptr, document,
    );
    sync_realtime_document_font_face_set(scope, host_ptr, document);
    if unsafe { &*host_ptr }.document_web_fonts_have_pending_requests(document) {
        return Ok(());
    }
    // Synchronous data fonts can have registered during the second admission.
    unsafe { &*host_ptr }.ensure_realtime_font_layout()?;
    unsafe { &*host_ptr }.mark_realtime_document_fonts_ready(document);
    resolve_realtime_document_font_face_sets(scope, host_ptr, document);
    Ok(())
}

pub(crate) fn new_font_face_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = FontFaceSetObjectDeclaration::default().bind(scope).ok()?;
    initialize_font_face_set_event_target(scope, object);
    replace_font_face_set_ready_promise(scope, object);
    if let Some(document) = document {
        set_private_value(scope, object, DOCUMENT_FONT_FACE_SET_OWNER, document.into());
        if document_font_face_set_is_pending(scope, object) {
            super::events::ensure_font_face_set_ready_is_pending(scope, object);
        }
    }
    Some(object)
}

pub(super) fn replace_font_face_set_ready_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    if let Some(ready) = resolved_promise(scope, object.into()) {
        set_font_face_set_slot_value(scope, object, FONT_FACE_SET_READY_SLOT, ready.into());
    }
}

pub(super) fn font_face_set_faces_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    font_face_set_array_for_slot(scope, object, FONT_FACE_SET_FACES_SLOT)
}

pub(super) fn font_face_set_manual_faces_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    font_face_set_array_for_slot(scope, object, FONT_FACE_SET_MANUAL_FACES_SLOT)
}

fn font_face_set_connected_faces_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    font_face_set_array_for_slot(scope, object, FONT_FACE_SET_CONNECTED_FACES_SLOT)
}

pub(super) fn font_face_set_registration_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fonts: v8::Local<'s, v8::Object>,
    face: v8::Local<'s, v8::Object>,
) -> moli_layout::WebFontRegistrationScope {
    if font_face_set_connected_faces_array(scope, fonts)
        .is_some_and(|faces| array_contains_value(scope, faces, face.into()))
    {
        moli_layout::WebFontRegistrationScope::FontFaceSetConnected
    } else {
        moli_layout::WebFontRegistrationScope::FontFaceSetManual
    }
}

fn font_face_set_array_for_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Array>> {
    font_face_set_slot_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
}

pub(crate) fn rebuild_font_face_set_faces<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) {
    let previous =
        font_face_set_faces_array(scope, object).unwrap_or_else(|| v8::Array::new(scope, 0));
    let mut combined = Vec::new();
    if let Some(connected) = font_face_set_connected_faces_array(scope, object) {
        for index in 0..connected.length() {
            let Some(face) = connected.get_index(scope, index) else {
                continue;
            };
            combined.push(face);
        }
    }
    if let Some(manual) = font_face_set_manual_faces_array(scope, object) {
        for index in 0..manual.length() {
            let Some(face) = manual.get_index(scope, index) else {
                continue;
            };
            combined.push(face);
        }
    }
    let combined =
        serialize_v8_iter_array(scope, combined).unwrap_or_else(|| v8::Array::new(scope, 0));
    set_font_face_set_slot_value(scope, object, FONT_FACE_SET_FACES_SLOT, combined.into());
    sync_font_face_set_matching_order(scope, object);
    // Publish membership before changing owners can start a loading cycle.
    // Reentrant FontFaceSet queries must see the same members as that cycle.
    sync_font_face_set_owners(scope, object, previous, combined);
    super::events::finish_font_set_if_idle(scope, object);
}

fn sync_font_face_set_matching_order<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fonts: v8::Local<'s, v8::Object>,
) {
    let Some((host_ptr, document)) = font_face_set_document_context(scope, fonts) else {
        return;
    };
    let connected = font_face_set_connected_faces_array(scope, fonts);
    let manual = font_face_set_manual_faces_array(scope, fonts);
    let mut project = |faces: Option<v8::Local<'s, v8::Array>>| {
        let mut loads = Vec::new();
        if let Some(faces) = faces {
            for index in 0..faces.length() {
                if let Some(face) = faces
                    .get_index(scope, index)
                    .and_then(|face| v8::Local::<v8::Object>::try_from(face).ok())
                    && let Some(load) = super::state::get(scope, face)
                {
                    loads.push(load);
                }
            }
        }
        loads
    };
    let mut connected = project(connected);
    let mut manual = project(manual);
    // Preserve the combined public array's last-handle-wins mapping for
    // duplicate slots before reordering CSS candidates for native matching.
    let mut by_slot = std::collections::HashMap::new();
    for load in connected.iter_mut().chain(manual.iter_mut()).rev() {
        let slot = load.borrow().slot().to_owned();
        let canonical = by_slot.entry(slot).or_insert_with(|| load.clone());
        *load = canonical.clone();
    }
    // SAFETY: the native font service cannot call V8 while borrowed.
    let host = unsafe { &*host_ptr };
    if !connected.is_empty()
        && let Some(root) = host
            .dom_host()
            .dom()
            .document_element_handle_for_document(document)
        && let Some(resources) =
            crate::document_runtime::DocumentRuntime::current_stylesheet_resources(host, root)
    {
        let cascade_order = resources
            .web_fonts()
            .iter()
            .filter_map(|resource| resource.web_font())
            .enumerate()
            .map(|(index, font)| (font.registration_slot(), index))
            .collect::<std::collections::HashMap<_, _>>();
        // Only native matching uses cascade order. FontFaceSet's public array
        // above retains document order, followed by manual insertion order.
        connected.sort_by_key(|load| {
            cascade_order
                .get(load.borrow().slot())
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    let slots = |loads: &[crate::font_loading::FontFaceLoad]| {
        loads
            .iter()
            .map(|load| load.borrow().slot().to_owned())
            .collect::<Vec<_>>()
    };
    if host.with_font_services(document, |services| {
        services.set_web_font_order(&slots(&connected), &slots(&manual))
    }) {
        host.invalidate_document_font_layout(document);
    }
    let manual_start = connected.len();
    let ordered = connected.into_iter().chain(manual).collect();
    super::automatic::update_sources(scope, fonts, host_ptr, document, ordered, manual_start);
}

pub(super) fn font_face_set_owner_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    face: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Some(owners) = font_face_set_owner_array(scope, face.into(), false) else {
        return Vec::new();
    };
    let mut snapshot = Vec::with_capacity(owners.length() as usize);
    for index in 0..owners.length() {
        let Some(owner) = owners.get_index(scope, index) else {
            continue;
        };
        let Ok(owner) = v8::Local::<v8::Object>::try_from(owner) else {
            continue;
        };
        snapshot.push(owner);
    }
    snapshot
}

fn sync_font_face_set_owners<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    previous: v8::Local<'s, v8::Array>,
    current: v8::Local<'s, v8::Array>,
) {
    // A declaration projected by multiple stylesheet contributions retains one
    // registration until its final set membership leaves.
    let mut retained_slots = std::collections::HashSet::new();
    for index in 0..current.length() {
        let Some(face) = current
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        else {
            continue;
        };
        if let Some(load) = super::state::get(scope, face) {
            retained_slots.insert(load.borrow().slot().to_owned());
        }
    }
    let mut removed_faces = Vec::new();
    let mut removed_slots = Vec::new();
    for index in 0..previous.length() {
        let Some(face) = previous.get_index(scope, index) else {
            continue;
        };
        if !array_contains_value(scope, current, face) {
            if let Ok(face) = v8::Local::<v8::Object>::try_from(face)
                && let Some(load) = super::state::get(scope, face)
                && !retained_slots.contains(load.borrow().slot())
            {
                removed_slots.push(load.borrow().slot().to_owned());
            }
            removed_faces.push(face);
        }
    }
    if !removed_slots.is_empty()
        && let Some((host_ptr, document)) = font_face_set_document_context(scope, owner)
    {
        // SAFETY: native font membership updates cannot call into page code.
        let host = unsafe { &*host_ptr };
        if host.with_font_services(document, |services| {
            services.remove_font_face_set_web_fonts(removed_slots.iter().map(String::as_str))
        }) {
            host.invalidate_document_font_layout(document);
        }
    }
    for face in removed_faces {
        remove_font_face_set_owner(scope, face, owner);
    }
    for index in 0..current.length() {
        let Some(face) = current.get_index(scope, index) else {
            continue;
        };
        if !array_contains_value(scope, previous, face) {
            add_font_face_set_owner(scope, face, owner);
            if let Ok(face) = v8::Local::<v8::Object>::try_from(face) {
                super::loading::sync_registration(scope, owner, face);
                if super::loading::status(scope, face)
                    == crate::font_loading::FontFaceStatus::Loading
                {
                    super::events::font_face_loading_started(scope, face);
                }
            }
        }
    }
}

fn font_face_set_owner_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    face: v8::Local<'s, v8::Value>,
    create: bool,
) -> Option<v8::Local<'s, v8::Array>> {
    let face = v8::Local::<v8::Object>::try_from(face).ok()?;
    if let Some(owners) = get_private_value(scope, face, FONT_FACE_SET_OWNERS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        return Some(owners);
    }
    if !create {
        return None;
    }
    let owners = v8::Array::new(scope, 0);
    set_private_value(scope, face, FONT_FACE_SET_OWNERS_SLOT, owners.into());
    Some(owners)
}

fn add_font_face_set_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    face: v8::Local<'s, v8::Value>,
    owner: v8::Local<'s, v8::Object>,
) {
    let Some(owners) = font_face_set_owner_array(scope, face, true) else {
        return;
    };
    if !array_contains_value(scope, owners, owner.into()) {
        let _ = owners.set_index(scope, owners.length(), owner.into());
    }
}

fn remove_font_face_set_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    face: v8::Local<'s, v8::Value>,
    owner: v8::Local<'s, v8::Object>,
) {
    let Some(owners) = font_face_set_owner_array(scope, face, false) else {
        return;
    };
    let next = v8::Array::new(scope, 0);
    for index in 0..owners.length() {
        let Some(candidate) = owners.get_index(scope, index) else {
            continue;
        };
        if !candidate.strict_equals(owner.into()) {
            let _ = next.set_index(scope, next.length(), candidate);
        }
    }
    let Ok(face) = v8::Local::<v8::Object>::try_from(face) else {
        return;
    };
    set_private_value(scope, face, FONT_FACE_SET_OWNERS_SLOT, next.into());
}

pub(in crate::context_bootstrap) fn set_font_face_set_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
    value: v8::Local<'s, v8::Value>,
) {
    set_private_value(scope, object, slot, value);
}

pub(super) fn set_font_face_set_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    status: &'static str,
) {
    let value = v8_string(scope, status).unwrap_or_else(|| v8::String::empty(scope));
    set_font_face_set_slot_value(scope, object, FONT_FACE_SET_STATUS_SLOT, value.into());
}

pub(super) fn is_font_face_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return false;
    };
    web_api_interfaces::FontFace::is_instance(scope, object)
}

pub(super) fn array_contains_value(
    scope: &mut v8::PinScope<'_, '_>,
    array: v8::Local<'_, v8::Array>,
    candidate: v8::Local<'_, v8::Value>,
) -> bool {
    for index in 0..array.length() {
        let Some(existing) = array.get_index(scope, index) else {
            continue;
        };
        if existing.strict_equals(candidate) {
            return true;
        }
    }
    false
}

fn font_face_set_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    get_private_value(scope, object, slot)
}
