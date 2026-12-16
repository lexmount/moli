use super::{
    font_faces::sync_document_fonts,
    shared::{
        ADOPTED_STYLE_SHEETS_SLOT, FONT_FACE_SET_OWNER_DOCUMENT_SLOT, FONTS_SLOT, STYLE_SHEETS_SLOT,
    },
    style_sheets::sync_document_style_sheets,
};
use crate::{
    context_bootstrap::{
        adopted_style_sheet_installations_from_value, css_style_sheet_constructor_document_handle,
        css_style_sheet_is_constructed, new_style_sheet_list_object,
        sync_css_style_sheet_document_adopted_owner_tracking,
        sync_css_style_sheet_shadow_root_adopted_owner_tracking,
    },
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost,
        document::detached_native_handle_for_runtime,
        node::{node_backing_object, node_is_document, node_runtime_and_handle_from_object},
    },
    util::{
        context_host_ptr_from_global_bridge, get_private_value, node_wrapper_from_handle,
        set_private_value, throw_type_error, v8str,
    },
    webidl,
};
use std::convert::TryFrom;

mod observable_array;
pub(crate) use observable_array::install_adopted_style_sheets_array_primordials;
pub(in crate::native_bridge) use observable_array::{
    adopted_style_sheets_proxy, get_or_create_adopted_style_sheets_array,
    replace_adopted_style_sheets_array_contents,
};

const ADOPTED_STYLE_SHEETS_ARRAY_OWNER_KIND_SLOT: &str = "__moliAdoptedStyleSheetsArrayOwnerKind";
const ADOPTED_STYLE_SHEETS_ARRAY_OWNER_HANDLE_SLOT: &str =
    "__moliAdoptedStyleSheetsArrayOwnerHandle";
const ADOPTED_STYLE_SHEETS_ARRAY_STYLE_DOCUMENT_HANDLE_SLOT: &str =
    "__moliAdoptedStyleSheetsArrayStyleDocumentHandle";
const ADOPTED_STYLE_SHEETS_ARRAY_OWNER_DOCUMENT: i32 = 1;
const ADOPTED_STYLE_SHEETS_ARRAY_OWNER_SHADOW_ROOT: i32 = 2;

#[derive(Clone, Copy)]
pub(in crate::native_bridge) enum AdoptedStyleSheetsArrayOwner {
    Document {
        validation_document: DomHandle,
        style_document: DomHandle,
    },
    ShadowRoot(DomHandle),
}

pub(crate) fn node_document_adopted_style_sheets_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    get_document_adopted_style_sheets_for_receiver(scope, args.this(), &mut rv);
}

pub(crate) fn node_document_adopted_style_sheets_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    set_document_adopted_style_sheets_for_receiver(scope, args.this(), args.get(0));
    rv.set_undefined();
}

fn get_document_adopted_style_sheets_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let Some((_runtime_ptr, handle)) = document_runtime_and_handle_from_receiver(scope, receiver)
    else {
        throw_document_style_sheets_illegal_invocation(scope, "adoptedStyleSheets");
        rv.set_undefined();
        return;
    };
    let owner = AdoptedStyleSheetsArrayOwner::Document {
        validation_document: handle,
        style_document: handle,
    };
    if let Some(array) = get_or_create_adopted_style_sheets_array(scope, receiver, owner)
        && let Some(proxy) = adopted_style_sheets_proxy(scope, array)
    {
        rv.set(proxy);
    }
}

fn set_document_adopted_style_sheets_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_runtime_and_handle_from_receiver(scope, receiver)
    else {
        throw_document_style_sheets_illegal_invocation(scope, "adoptedStyleSheets");
        return;
    };
    let Some(values) = normalize_adopted_style_sheets_assignment(scope, value, Some(handle)) else {
        return;
    };
    let owner = AdoptedStyleSheetsArrayOwner::Document {
        validation_document: handle,
        style_document: handle,
    };
    let Some(array) = get_or_create_adopted_style_sheets_array(scope, receiver, owner) else {
        return;
    };
    if replace_adopted_style_sheets_array_contents(scope, array, &values).is_some() {
        apply_adopted_style_sheets_array_owner(scope, runtime_ptr, array.into(), owner);
    }
}

pub(in crate::native_bridge) fn normalize_adopted_style_sheets_assignment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    target_document: Option<DomHandle>,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    let options = webidl::InterfaceOptions {
        name: crate::web_api_interfaces::CSSStyleSheet::NAME,
        brand_check: crate::web_api_interfaces::CSSStyleSheet::is_instance,
    };
    let sheets = match webidl::convert_with_options::<webidl::Sequence<webidl::InterfaceObject>>(
        scope,
        value,
        webidl::Context::member("DocumentOrShadowRoot", "adoptedStyleSheets"),
        &options,
    ) {
        Ok(sheets) => sheets,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return None;
        }
    };
    let values = sheets
        .0
        .into_iter()
        .map(|sheet| sheet.0.into())
        .collect::<Vec<_>>();
    values
        .iter()
        .all(|&value| validate_adopted_style_sheet_value(scope, value, target_document))
        .then_some(values)
}

fn set_adopted_style_sheets_array_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    owner: AdoptedStyleSheetsArrayOwner,
) {
    let (kind, handle, style_document) = match owner {
        AdoptedStyleSheetsArrayOwner::Document {
            validation_document,
            style_document,
        } => (
            ADOPTED_STYLE_SHEETS_ARRAY_OWNER_DOCUMENT,
            validation_document.index_u32(),
            style_document.index_u32(),
        ),
        AdoptedStyleSheetsArrayOwner::ShadowRoot(handle) => (
            ADOPTED_STYLE_SHEETS_ARRAY_OWNER_SHADOW_ROOT,
            handle.index_u32(),
            handle.index_u32(),
        ),
    };
    set_private_value(
        scope,
        array.into(),
        ADOPTED_STYLE_SHEETS_ARRAY_OWNER_KIND_SLOT,
        v8::Integer::new(scope, kind).into(),
    );
    set_private_value(
        scope,
        array.into(),
        ADOPTED_STYLE_SHEETS_ARRAY_OWNER_HANDLE_SLOT,
        v8::Integer::new_from_unsigned(scope, handle).into(),
    );
    set_private_value(
        scope,
        array.into(),
        ADOPTED_STYLE_SHEETS_ARRAY_STYLE_DOCUMENT_HANDLE_SLOT,
        v8::Integer::new_from_unsigned(scope, style_document).into(),
    );
}

fn validate_adopted_style_sheet_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    target_document: Option<DomHandle>,
) -> bool {
    let Some(sheet) = v8::Local::<v8::Object>::try_from(value)
        .ok()
        .filter(|&sheet| crate::web_api_interfaces::CSSStyleSheet::is_instance(scope, sheet))
    else {
        webidl::throw_type_error(
            scope,
            "Document.adoptedStyleSheets entries must be CSSStyleSheet objects.",
        );
        return false;
    };
    if !css_style_sheet_is_constructed(scope, sheet) {
        webidl::throw_dom_exception(
            scope,
            "NotAllowedError",
            "Document.adoptedStyleSheets entries must be constructed CSSStyleSheet objects.",
        );
        return false;
    }
    if let (Some(sheet_document), Some(target_document)) = (
        css_style_sheet_constructor_document_handle(scope, sheet),
        target_document,
    ) && sheet_document != target_document
    {
        webidl::throw_dom_exception(
            scope,
            "NotAllowedError",
            "Document.adoptedStyleSheets entries must be constructed in this document.",
        );
        return false;
    }
    true
}

fn adopted_style_sheets_array_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Object>,
) -> Option<AdoptedStyleSheetsArrayOwner> {
    let kind = get_private_value(scope, array, ADOPTED_STYLE_SHEETS_ARRAY_OWNER_KIND_SLOT)
        .and_then(|value| value.int32_value(scope))?;
    let handle = get_private_value(scope, array, ADOPTED_STYLE_SHEETS_ARRAY_OWNER_HANDLE_SLOT)
        .and_then(|value| value.uint32_value(scope))
        .map(|value| DomHandle::new(value as usize))?;
    match kind {
        ADOPTED_STYLE_SHEETS_ARRAY_OWNER_DOCUMENT => {
            let style_document = get_private_value(
                scope,
                array,
                ADOPTED_STYLE_SHEETS_ARRAY_STYLE_DOCUMENT_HANDLE_SLOT,
            )
            .and_then(|value| value.uint32_value(scope))
            .map(|value| DomHandle::new(value as usize))
            .unwrap_or(handle);
            Some(AdoptedStyleSheetsArrayOwner::Document {
                validation_document: handle,
                style_document,
            })
        }
        ADOPTED_STYLE_SHEETS_ARRAY_OWNER_SHADOW_ROOT => {
            Some(AdoptedStyleSheetsArrayOwner::ShadowRoot(handle))
        }
        _ => None,
    }
}

fn adopted_style_sheets_owner_document(
    runtime: &PageScriptHost,
    owner: AdoptedStyleSheetsArrayOwner,
) -> Option<DomHandle> {
    match owner {
        AdoptedStyleSheetsArrayOwner::Document {
            validation_document,
            ..
        } => Some(validation_document),
        AdoptedStyleSheetsArrayOwner::ShadowRoot(handle) => runtime
            .dom_host()
            .node(handle)
            .and_then(crate::dom::native::Node::owner_document),
    }
}

fn sync_adopted_style_sheets_array_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Object>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(owner) = adopted_style_sheets_array_owner(scope, array) else {
        return;
    };
    let owner_handle = match owner {
        AdoptedStyleSheetsArrayOwner::Document { style_document, .. } => style_document,
        AdoptedStyleSheetsArrayOwner::ShadowRoot(handle) => handle,
    };
    let is_current = node_wrapper_from_handle(scope, owner_handle)
        .and_then(|holder| node_backing_object(scope, holder))
        .and_then(|holder| get_private_value(scope, holder, ADOPTED_STYLE_SHEETS_SLOT))
        .is_some_and(|current| current.strict_equals(array.into()));
    if is_current {
        apply_adopted_style_sheets_array_owner(scope, host_ptr, array, owner);
    }
}

pub(in crate::native_bridge) fn apply_adopted_style_sheets_array_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    array: v8::Local<'s, v8::Object>,
    owner: AdoptedStyleSheetsArrayOwner,
) {
    let installations = adopted_style_sheet_installations_from_value(scope, array.into());
    let host = unsafe { &mut *host_ptr };
    match owner {
        AdoptedStyleSheetsArrayOwner::ShadowRoot(handle) => {
            host.set_shadow_root_adopted_style_sheet_installations(handle, installations);
            sync_css_style_sheet_shadow_root_adopted_owner_tracking(scope, array, handle);
        }
        AdoptedStyleSheetsArrayOwner::Document { style_document, .. } => {
            host.set_document_adopted_style_sheet_installations(style_document, installations);
            sync_css_style_sheet_document_adopted_owner_tracking(scope, array, style_document);
            super::sync_document_fonts_for_handle(scope, host, style_document);
        }
    }
}

pub(crate) fn node_document_style_sheets_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    get_document_style_sheets_for_receiver(scope, args.this(), &mut rv);
}

fn get_document_style_sheets_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_runtime_and_handle_from_receiver(scope, receiver)
    else {
        throw_document_style_sheets_illegal_invocation(scope, "styleSheets");
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(context) = crate::native_bridge::node_relevant_context(scope, receiver) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let holder = receiver;
    let slot = v8str(scope, STYLE_SHEETS_SLOT);
    if let Some(existing) = holder.get(scope, slot.into())
        && !existing.is_undefined()
    {
        rv.set(existing);
        return;
    }
    let list = new_style_sheet_list_object(scope);
    let _ = holder.set(scope, slot.into(), list.into());
    let _ = sync_document_style_sheets(scope, holder, runtime.dom_host(), handle);
    rv.set(list.into());
}

fn document_runtime_and_handle_from_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    if let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, receiver)
        && node_is_document(unsafe { &*runtime_ptr }, handle)
    {
        return Some((runtime_ptr, handle));
    }
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let handle = detached_native_handle_for_runtime(scope, runtime_ptr, receiver)?;
    node_is_document(unsafe { &*runtime_ptr }, handle).then_some((runtime_ptr, handle))
}

fn throw_document_style_sheets_illegal_invocation(scope: &mut v8::PinScope<'_, '_>, member: &str) {
    throw_type_error(
        scope,
        &format!("Failed to get '{member}' on 'Document': Illegal invocation."),
    );
}

pub(in crate::native_bridge) fn document_fonts_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = args.this();
    let Some((runtime_ptr, handle)) = document_runtime_and_handle_from_receiver(scope, holder)
    else {
        let mut rv = rv;
        rv.set_undefined();
        return;
    };
    document_fonts_for_receiver(scope, holder, runtime_ptr, handle, rv);
}

fn document_fonts_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let is_detached = detached_native_handle_for_runtime(scope, runtime_ptr, holder).is_some();
    unsafe { &mut *runtime_ptr }
        .apply_pending_stylesheet_source_css_projections(scope, runtime_ptr);
    let runtime = unsafe { &*runtime_ptr };
    let slot = v8str(scope, FONTS_SLOT);
    if let Some(existing) = holder.get(scope, slot.into())
        && !existing.is_undefined()
    {
        rv.set(existing);
        return;
    }
    let Some(fonts) = create_document_font_face_set(scope, holder) else {
        rv.set_undefined();
        return;
    };
    if !is_detached {
        let _ = sync_document_fonts(scope, holder, runtime, handle);
    }
    rv.set(fonts.into());
}

pub(in crate::native_bridge::document) fn detached_document_fonts_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = args.this();
    let slot = v8str(scope, FONTS_SLOT);
    if let Some(existing) = holder.get(scope, slot.into())
        && !existing.is_undefined()
    {
        rv.set(existing);
        return;
    }
    let Some(fonts) = create_document_font_face_set(scope, holder) else {
        rv.set_undefined();
        return;
    };
    rv.set(fonts.into());
}

fn create_document_font_face_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    // FontFaceSource creates its set natively in the Document's realm; the
    // public FontFaceSet interface object is not a callable constructor.
    let context = holder.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let fonts = crate::context_bootstrap::new_font_face_set(scope)?;
    set_private_value(
        scope,
        fonts,
        FONT_FACE_SET_OWNER_DOCUMENT_SLOT,
        holder.into(),
    );
    let _ = holder.set(scope, v8str(scope, FONTS_SLOT).into(), fonts.into());
    if let Ok((host_ptr, document)) =
        crate::native_bridge::node_runtime_and_handle_from_object(scope, holder)
    {
        unsafe { &*host_ptr }.initialize_realtime_font_readiness(document);
        crate::context_bootstrap::sync_realtime_document_font_face_set(scope, host_ptr, document);
    }
    Some(fonts)
}
