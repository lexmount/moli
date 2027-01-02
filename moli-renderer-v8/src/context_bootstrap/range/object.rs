use super::static_storage::{
    set_static_range_boundary, static_range_boundary_container_object, static_range_boundary_offset,
};
use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{NativeNodeReference, RangeBoundarySide, RangeRecordHandle};
use crate::util::{get_private_object, set_private_value};
use moli_v8_util::private_key;

use moli_webapi_declare::WebApiPayload;

pub(in crate::context_bootstrap) const RANGE_FIELDS: WebApiPayload = WebApiPayload::new(2);
const LIFETIME: usize = 0;
const RECORD_ID: usize = 1;
const RANGE_ATTRIBUTE_CONTAINER_SLOT: &str = "__moliRangeAttributeContainer";

// Constructors may read storage before branding is complete. Isolated
// world wrappers keep their range state on the shared owner.
pub(in crate::context_bootstrap) fn range_backing_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let range = world_wrappers::owner(scope, range);
    (!range.is_proxy()).then_some(range)
}

pub(in crate::context_bootstrap) fn range_in_current_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let range = world_wrappers::owner(scope, range);
    let context = scope.get_current_context();
    if world_wrappers::belongs_to_world(scope, range, context) {
        return Some(range);
    }
    if let Some(wrapper) = world_wrappers::get(scope, range, context) {
        return Some(wrapper);
    }
    let wrapper = crate::web_api_interfaces::Range::DESCRIPTOR
        .new_instance(scope)
        .ok()?;
    // This view retains the original wrapper and uses its record. Only that
    // original wrapper owns the registry's weak finalizer for the live Range.
    world_wrappers::insert(scope, range, wrapper);
    Some(wrapper)
}

pub(in crate::context_bootstrap) fn current_document_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    global
        .get(scope, v8str(scope, "document").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(in crate::context_bootstrap) fn new_range_for_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let relevant_context = crate::native_bridge::node_relevant_context(scope, document)?;
    if relevant_context != scope.get_current_context() {
        let document = v8::Global::new(scope, document);
        let range = {
            let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
            let document = v8::Local::new(target_scope, &document);
            let range = new_range_for_document_in_current_context(target_scope, document)?;
            v8::Global::new(target_scope, range)
        };
        return Some(v8::Local::new(scope, &range));
    }
    new_range_for_document_in_current_context(scope, document)
}

fn new_range_for_document_in_current_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let range = crate::web_api_interfaces::Range::DESCRIPTOR
        .new_instance(scope)
        .ok()?;
    initialize_range_object(scope, range, document)?;
    Some(range)
}

pub(in crate::context_bootstrap) fn initialize_range_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    document: v8::Local<'s, v8::Object>,
) -> Option<()> {
    let offset = RANGE_FIELDS.offset(range)?;
    let existing_handle = range_native_record_handle(scope, range);
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let document_handle = dom_handle_for_range_object(scope, host_ptr, document)?;
    let handle = existing_handle
        .and_then(|handle| {
            unsafe { &mut *host_ptr }
                .reset_range_record(handle, document_handle)
                .then_some(handle)
        })
        .or_else(|| unsafe { &mut *host_ptr }.create_range_record(document_handle))?;
    if existing_handle.is_some() {
        let undefined = v8::undefined(scope);
        set_private_value(
            scope,
            range,
            RANGE_ATTRIBUTE_CONTAINER_SLOT,
            undefined.into(),
        );
    }
    let lifetime = v8::BigInt::new_from_u64(scope, handle.lifetime_token());
    assert!(range.set_internal_field(offset + LIFETIME, lifetime.into()));
    let id = v8::BigInt::new_from_u64(scope, handle.raw_id());
    assert!(range.set_internal_field(offset + RECORD_ID, id.into()));
    unsafe { &mut *host_ptr }.register_live_range_record(scope, range, handle);
    Some(())
}

// InputEvent stores live copies and exposes fresh StaticRanges. Use intrinsic
// templates and native boundary storage, without invoking author constructors
// or boundary getters.
pub(in crate::context_bootstrap) fn live_range_from_static_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let start = static_range_boundary_container_object(scope, source, RangeBoundarySide::Start)?;
    let end = static_range_boundary_container_object(scope, source, RangeBoundarySide::End)?;
    let start_offset = static_range_boundary_offset(scope, source, RangeBoundarySide::Start) as u32;
    let end_offset = static_range_boundary_offset(scope, source, RangeBoundarySide::End) as u32;
    let document = current_document_object(scope)?;
    let range = new_range_for_document_in_current_context(scope, document)?;
    super::super::range_surface::set_range_boundary_checked(
        scope,
        range,
        RangeBoundarySide::Start,
        start,
        start_offset,
    )?;
    super::super::range_surface::set_range_boundary_checked(
        scope,
        range,
        RangeBoundarySide::End,
        end,
        end_offset,
    )?;
    Some(range)
}

pub(in crate::context_bootstrap) fn static_range_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let start = range_boundary_container_object(scope, source, RangeBoundarySide::Start)?;
    let end = range_boundary_container_object(scope, source, RangeBoundarySide::End)?;
    let start_offset = range_boundary_offset(scope, source, RangeBoundarySide::Start) as u32;
    let end_offset = range_boundary_offset(scope, source, RangeBoundarySide::End) as u32;
    let range = crate::web_api_interfaces::StaticRange::DESCRIPTOR
        .new_instance(scope)
        .ok()?;
    super::initialize_static_range_object(scope, range, start, start_offset, end, end_offset);
    Some(range)
}

pub(in crate::context_bootstrap) fn set_range_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
    container: v8::Local<'s, v8::Object>,
    offset: u32,
) {
    if set_native_range_record_boundary(scope, range, side, container, offset)
        || range_native_record_handle(scope, range).is_some()
    {
        return;
    }
    set_static_range_boundary(scope, range, side, container, offset);
}

pub(in crate::context_bootstrap) fn range_boundary_container_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
) -> Option<v8::Local<'s, v8::Object>> {
    // Only a live range record can have an Attr boundary. Snapshots can
    // read their private endpoints without looking for a live container.
    let Some(handle) = range_native_record_handle(scope, range) else {
        return static_range_boundary_container_object(scope, range, side);
    };
    if let Some(native) = native_range_boundary_container_object(scope, handle, side) {
        return Some(native);
    }
    if let Some(attr) = range_attribute_container(scope, range)
        && let NativeNodeReference::Attr(attr) = NativeNodeReference::from_object(scope, attr)?
    {
        return attr.wrapper_in_current_world(scope);
    }
    static_range_boundary_container_object(scope, range, side)
}

pub(in crate::context_bootstrap) fn range_boundary_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
) -> f64 {
    let Some(handle) = range_native_record_handle(scope, range) else {
        return static_range_boundary_offset(scope, range, side);
    };
    if let Some(native) = native_range_boundary_offset(scope, handle, side) {
        return native as f64;
    }
    if range_attribute_container(scope, range).is_some() {
        return 0.0;
    }
    static_range_boundary_offset(scope, range, side)
}

fn range_attribute_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let range = range_backing_object(scope, range)?;
    get_private_object(scope, range, RANGE_ATTRIBUTE_CONTAINER_SLOT)
}

pub(in crate::context_bootstrap) fn range_attribute_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let node = range_attribute_container(scope, range)?;
    let NativeNodeReference::Attr(attr) = NativeNodeReference::from_object(scope, node)? else {
        return None;
    };
    attr.owner_document(scope)
}

#[derive(Clone, Copy)]
pub(in crate::context_bootstrap) struct RangeBoundaryHandle {
    pub(in crate::context_bootstrap) container: DomHandle,
    pub(in crate::context_bootstrap) offset: u32,
}

#[derive(Clone, Copy)]
pub(in crate::context_bootstrap) struct RangeBoundaryHandles {
    pub(in crate::context_bootstrap) start: RangeBoundaryHandle,
    pub(in crate::context_bootstrap) end: RangeBoundaryHandle,
}

pub(in crate::context_bootstrap) fn native_range_boundary_handles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<RangeBoundaryHandles> {
    let handle = range_native_record_handle(scope, range)?;
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let (start, end) = unsafe { &mut *host_ptr }.range_record_boundary_handles(handle)?;
    Some(RangeBoundaryHandles {
        start: RangeBoundaryHandle {
            container: start.0,
            offset: start.1,
        },
        end: RangeBoundaryHandle {
            container: end.0,
            offset: end.1,
        },
    })
}

pub(in crate::context_bootstrap) fn native_range_boundary_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
) -> Option<crate::range_boundary::RangeBoundaryPoint> {
    let handle = range_native_record_handle(scope, range)?;
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    unsafe { &*host_ptr }.range_record_boundary_point(handle, side)
}

pub(in crate::context_bootstrap) fn range_native_record_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<RangeRecordHandle> {
    let range = range_backing_object(scope, range)?;
    let offset = RANGE_FIELDS.offset(range)?;
    let lifetime_value = range.get_internal_field(scope, offset + LIFETIME)?;
    let lifetime_big = v8::Local::<v8::BigInt>::try_from(lifetime_value).ok()?;
    let (lifetime_token, lifetime_lossless) = lifetime_big.u64_value();
    if !lifetime_lossless {
        return None;
    }
    let id_value = range.get_internal_field(scope, offset + RECORD_ID)?;
    let id_big = v8::Local::<v8::BigInt>::try_from(id_value).ok()?;
    let (id, id_lossless) = id_big.u64_value();
    id_lossless
        .then(|| RangeRecordHandle::new(lifetime_token, id))
        .flatten()
}

fn native_range_boundary_container_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: RangeRecordHandle,
    side: RangeBoundarySide,
) -> Option<v8::Local<'s, v8::Object>> {
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let handle = unsafe { &*host_ptr }.range_record_boundary_container(handle, side)?;
    native_bridge::wrapped_handle_value(scope, host_ptr, handle)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn native_range_boundary_offset(
    scope: &mut v8::PinScope<'_, '_>,
    handle: RangeRecordHandle,
    side: RangeBoundarySide,
) -> Option<u32> {
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    unsafe { &mut *host_ptr }.range_record_boundary_offset(handle, side)
}

fn set_native_range_record_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
    container: v8::Local<'s, v8::Object>,
    offset: u32,
) -> bool {
    let Some(handle) = range_native_record_handle(scope, range) else {
        return false;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return false;
    };
    if let Some(container_handle) = dom_handle_for_range_object(scope, host_ptr, container) {
        let Some(restored_tree_boundaries) = unsafe { &mut *host_ptr }.set_range_record_boundary(
            handle,
            side,
            container_handle,
            offset,
        ) else {
            return false;
        };
        if restored_tree_boundaries && let Some(backing) = range_backing_object(scope, range) {
            let undefined = v8::undefined(scope);
            set_private_value(
                scope,
                backing,
                RANGE_ATTRIBUTE_CONTAINER_SLOT,
                undefined.into(),
            );
        }
        return true;
    }

    if offset != 0 {
        return false;
    }
    let Some(NativeNodeReference::Attr(attr)) = NativeNodeReference::from_object(scope, container)
    else {
        return false;
    };
    let Some(backing) = range_backing_object(scope, range) else {
        return false;
    };
    let Some(key) = private_key(scope, RANGE_ATTRIBUTE_CONTAINER_SLOT) else {
        return false;
    };
    if backing.set_private(scope, key, attr.object.into()) != Some(true) {
        return false;
    }
    if unsafe { &mut *host_ptr }.set_range_record_attr_root(handle) {
        return true;
    }
    let undefined = v8::undefined(scope);
    let _ = backing.set_private(scope, key, undefined.into());
    false
}

fn dom_handle_for_range_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    object: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    if !crate::web_api_interfaces::Node::is_instance(scope, object) {
        return None;
    }
    native_bridge::callback_value_dom_handle(scope, object.into()).or_else(|| {
        native_bridge::document::detached_native_handle_for_runtime(scope, host_ptr, object)
    })
}

pub(in crate::context_bootstrap) fn range_is_collapsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> bool {
    if let Some(handle) = range_native_record_handle(scope, range)
        && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(collapsed) = unsafe { &mut *host_ptr }.range_record_is_collapsed(handle)
    {
        return collapsed;
    }
    let Some(start_container) =
        range_boundary_container_object(scope, range, RangeBoundarySide::Start)
    else {
        return true;
    };
    let Some(end_container) = range_boundary_container_object(scope, range, RangeBoundarySide::End)
    else {
        return true;
    };
    start_container.strict_equals(end_container.into())
        && (range_boundary_offset(scope, range, RangeBoundarySide::Start)
            == range_boundary_offset(scope, range, RangeBoundarySide::End))
}
