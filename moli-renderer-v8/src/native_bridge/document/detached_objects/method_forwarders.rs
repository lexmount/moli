use super::*;
use crate::detached_event_target::dispatch_detached_focus_event;
use crate::native_bridge::document::{
    DocumentCreateElementArgs, DocumentCreateElementNsArgs, create_detached_element_for_document,
};
use crate::util::{
    context_host_ptr_from_global_bridge, get_private_object, get_private_value, set_private_value,
};
use crate::web_api_interfaces;
use crate::webidl;
use moli_webapi_declare::WebApiObject;

const DETACHED_DOCUMENT_IMPLEMENTATION_SLOT: &str = "__moliDetachedDOMImplementation";
const DOM_IMPLEMENTATION_SINGLETON_SLOT: &str = "__moliDOMImplementationSingleton";
const DOM_IMPLEMENTATION_OWNER_DOCUMENT_SLOT: &str = "__moliDOMImplementationOwnerDocument";
const DETACHED_ACTIVE_ELEMENT_SLOT: &str = "__moliDetachedActiveElement";
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DOMImplementation, prototype = "Object")]
struct DetachedDomImplementationDeclaration<'scope> {
    #[webapi(slot = DOM_IMPLEMENTATION_OWNER_DOCUMENT_SLOT)]
    owner_document: v8::Local<'scope, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createCDATASection")]
struct DetachedForwardCreateCdataSectionArgs {
    #[webidl(required)]
    data: String,
}

macro_rules! detached_bridge_method_forwarder {
    ($name:ident, $helper:literal) => {
        pub(in crate::native_bridge) fn $name<'a>(
            scope: &mut v8::PinScope<'a, '_>,
            args: v8::FunctionCallbackArguments<'a>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            match detached_method_forward(scope, args, $helper) {
                Some(value) => rv.set(value),
                None => rv.set_undefined(),
            }
        }
    };
}

pub(in crate::native_bridge) fn detached_clone_node_method_callback<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if detached_state_kind(scope, args.this()).as_deref() == Some("shadowRoot") {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "ShadowRoot cannot be cloned.",
        );
        return;
    }
    match detached_method_forward(scope, args, "__detachedCloneNode") {
        Some(value) => rv.set(value),
        None => rv.set_undefined(),
    }
}
detached_bridge_method_forwarder!(
    detached_get_attribute_method_callback,
    "__detachedGetAttribute"
);
detached_bridge_method_forwarder!(
    detached_get_attribute_ns_method_callback,
    "__detachedGetAttributeNS"
);
detached_bridge_method_forwarder!(
    detached_get_attribute_names_method_callback,
    "__detachedGetAttributeNames"
);
detached_bridge_method_forwarder!(
    detached_has_attribute_method_callback,
    "__detachedHasAttribute"
);
detached_bridge_method_forwarder!(
    detached_has_attribute_ns_method_callback,
    "__detachedHasAttributeNS"
);
pub(in crate::native_bridge) fn detached_set_attribute_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) =
        webidl::parse_args::<crate::native_bridge::element::SetAttributeArgs>(scope, &args)
    else {
        return;
    };
    let Some(name) = v8_string(scope, &parsed.name) else {
        return;
    };
    let Some(value) = v8_string(scope, &parsed.value) else {
        return;
    };
    if let Ok(result) = call_global_bridge_method(
        scope,
        "__detachedSetAttribute",
        &[args.this().into(), name.into(), value.into()],
    ) {
        rv.set(result);
    }
}

pub(in crate::native_bridge) fn detached_set_attribute_ns_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) =
        webidl::parse_args::<crate::native_bridge::element::SetAttributeNsArgs>(scope, &args)
    else {
        return;
    };
    let namespace = match parsed.namespace {
        Some(namespace) => {
            let Some(namespace) = v8_string(scope, &namespace) else {
                return;
            };
            namespace.into()
        }
        None => v8::null(scope).into(),
    };
    let Some(name) = v8_string(scope, &parsed.qualified_name) else {
        return;
    };
    let Some(value) = v8_string(scope, &parsed.value) else {
        return;
    };
    if let Ok(result) = call_global_bridge_method(
        scope,
        "__detachedSetAttributeNS",
        &[args.this().into(), namespace, name.into(), value.into()],
    ) {
        rv.set(result);
    }
}

detached_bridge_method_forwarder!(
    detached_remove_attribute_method_callback,
    "__detachedRemoveAttribute"
);
detached_bridge_method_forwarder!(
    detached_remove_attribute_ns_method_callback,
    "__detachedRemoveAttributeNS"
);
detached_bridge_method_forwarder!(
    detached_query_selector_method_callback,
    "__detachedQuerySelector"
);
detached_bridge_method_forwarder!(
    detached_query_selector_all_method_callback,
    "__detachedQuerySelectorAll"
);
detached_bridge_method_forwarder!(
    detached_create_text_node_method_callback,
    "__detachedCreateText"
);
detached_bridge_method_forwarder!(
    detached_create_comment_method_callback,
    "__detachedCreateComment"
);
detached_bridge_method_forwarder!(
    detached_create_document_fragment_method_callback,
    "__detachedCreateDocumentFragment"
);
detached_bridge_method_forwarder!(
    detached_create_processing_instruction_method_callback,
    "__detachedCreateProcessingInstruction"
);
detached_bridge_method_forwarder!(
    detached_create_cdata_section_method_callback,
    "__detachedCreateCDATASection"
);

pub(in crate::native_bridge::document) fn detached_create_cdata_section_html_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DetachedForwardCreateCdataSectionArgs>(scope, &args)
    else {
        return;
    };
    let _ = parsed.data;
    throw_dom_exception(
        scope,
        "NotSupportedError",
        9,
        "This operation is not supported for HTML documents",
    );
}

detached_bridge_method_forwarder!(
    detached_import_node_method_callback,
    "__cloneNodeIntoDocument"
);
detached_bridge_method_forwarder!(
    detached_adopt_node_method_callback,
    "__adoptNodeIntoDocument"
);
detached_bridge_method_forwarder!(
    detached_get_element_by_id_method_callback,
    "__detachedGetElementById"
);
detached_bridge_method_forwarder!(
    detached_get_elements_by_tag_name_method_callback,
    "__detachedGetElementsByTagName"
);
detached_bridge_method_forwarder!(
    detached_get_elements_by_tag_name_ns_method_callback,
    "__detachedGetElementsByTagNameNS"
);
detached_bridge_method_forwarder!(
    detached_get_elements_by_class_name_method_callback,
    "__detachedGetElementsByClassName"
);
detached_bridge_method_forwarder!(
    detached_get_elements_by_name_method_callback,
    "__detachedGetElementsByName"
);
detached_bridge_method_forwarder!(detached_matches_method_callback, "__detachedMatches");

fn detached_document_active_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    detached_state_object(scope, document)
        .and_then(|state| object_property_as_object(scope, state, DETACHED_ACTIVE_ELEMENT_SLOT))
}

fn detached_shadow_host_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if detached_state_kind(scope, node).as_deref() != Some("shadowRoot") {
        return None;
    }
    detached_state_object(scope, node)
        .and_then(|state| object_property_as_object(scope, state, "host"))
}

fn detached_focus_document_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut current = Some(node);
    while let Some(candidate) = current {
        if detached_state_kind(scope, candidate).as_deref() == Some("document") {
            return Some(candidate);
        }
        current = detached_parent_node_object(scope, candidate)
            .or_else(|| detached_shadow_host_object(scope, candidate));
    }
    detached_owner_document_object(scope, node)
}

fn set_detached_document_active_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    active: Option<v8::Local<'s, v8::Object>>,
) {
    let stored_value = active
        .map(Into::<v8::Local<'_, v8::Value>>::into)
        .unwrap_or_else(|| v8::null(scope).into());
    if let Some(state) = detached_state_object(scope, document) {
        let _ = state.set(
            scope,
            v8str(scope, DETACHED_ACTIVE_ELEMENT_SLOT).into(),
            stored_value,
        );
    }
    let exposed = active
        .and_then(|active| detached_document_active_element_exposed_to_document(scope, active))
        .map(Into::<v8::Local<'_, v8::Value>>::into)
        .unwrap_or(stored_value);
    let _ = document.define_own_property(
        scope,
        v8str(scope, "activeElement").into(),
        exposed,
        v8::PropertyAttribute::DONT_ENUM,
    );
}

fn detached_document_active_element_exposed_to_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    active: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let active_handle = detached_native_handle_for_runtime(scope, runtime_ptr, active)?;
    let root = unsafe { &*runtime_ptr }
        .dom_host()
        .containing_shadow_root(active_handle)?;
    let host = unsafe { &*runtime_ptr }.dom_host().shadow_root_host(root)?;
    detached_native_object_for_handle(scope, runtime_ptr, host)
}

fn detached_element_has_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    name: &str,
) -> bool {
    let Some(attributes) = detached_attributes_map(scope, element) else {
        return false;
    };
    let normalized = detached_attribute_name(scope, element, name);
    detached_map_has(scope, attributes, &normalized)
}

fn detached_element_is_focusable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> bool {
    if detached_state_kind(scope, element).as_deref() != Some("element")
        || !detached_is_connected(scope, element)
    {
        return false;
    }
    matches!(
        detached_element_local_name(scope, element).as_deref(),
        Some("body" | "input" | "button" | "select" | "textarea" | "a")
    ) || detached_element_has_attribute(scope, element, "tabindex")
}

fn sync_detached_native_focus_for_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: Option<v8::Local<'s, v8::Object>>,
    next: Option<v8::Local<'s, v8::Object>>,
) {
    let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let previous_handle = previous
        .and_then(|previous| detached_native_handle_for_runtime(scope, runtime_ptr, previous));
    let next_handle =
        next.and_then(|next| detached_native_handle_for_runtime(scope, runtime_ptr, next));
    if previous_handle == next_handle {
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    runtime.mark_focus_changed();
    if let Some(next) = next_handle {
        runtime.set_element_focus(next);
    } else {
        runtime.clear_element_focus(None);
    }
}

pub(in crate::native_bridge) fn detached_focus_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = args.this();
    if !detached_element_is_focusable(scope, target) {
        return;
    }
    let Some(document) = detached_focus_document_object(scope, target) else {
        return;
    };
    let previous = detached_document_active_element(scope, document);
    if previous.is_some_and(|previous| previous.strict_equals(target.into())) {
        return;
    }

    sync_detached_native_focus_for_style(scope, previous, Some(target));
    let target_value = Some(target.into());
    if let Some(previous) = previous {
        let _ = dispatch_detached_focus_event(scope, previous, "blur", target_value, false);
        let _ = dispatch_detached_focus_event(scope, previous, "focusout", target_value, true);
    }
    set_detached_document_active_element(scope, document, Some(target));

    let previous_value = previous.map(Into::into);
    let _ = dispatch_detached_focus_event(scope, target, "focus", previous_value, false);
    let _ = dispatch_detached_focus_event(scope, target, "focusin", previous_value, true);
}

pub(in crate::native_bridge) fn detached_blur_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = args.this();
    let Some(document) = detached_focus_document_object(scope, target) else {
        return;
    };
    if !detached_document_active_element(scope, document)
        .is_some_and(|active| active.strict_equals(target.into()))
    {
        return;
    }

    sync_detached_native_focus_for_style(scope, Some(target), None);
    set_detached_document_active_element(scope, document, None);
    let _ = dispatch_detached_focus_event(scope, target, "blur", None, false);
    let _ = dispatch_detached_focus_event(scope, target, "focusout", None, true);
}

pub(in crate::native_bridge) fn detached_click_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = args.this();
    let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(handle) = detached_native_handle_for_runtime(scope, runtime_ptr, target) else {
        if let Some(delegate) = detached_live_delegate_object(scope, target) {
            let _ = call_object_method(scope, delegate, "click", &[]);
        }
        return;
    };
    // Reflected attributes already live in the native DOM. Reading public
    // href/download properties here would invoke author getters and turn the
    // default empty download value into a real download attribute.
    let outcome = crate::native_bridge::element::activate_handle_via_synthetic_click(
        scope,
        runtime_ptr,
        handle,
        0.0,
        0.0,
        0,
        0,
    );
    if let Some(download) = outcome.pending_download {
        unsafe { &mut *runtime_ptr }.record_pending_download_activation(download);
    }
    if let Some(file_chooser) = outcome.pending_file_chooser {
        unsafe { &mut *runtime_ptr }.record_pending_file_chooser_activation(file_chooser);
    }
}

pub(in crate::native_bridge::document) fn detached_create_html_element_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DocumentCreateElementArgs>(scope, &args) else {
        return;
    };
    match create_detached_element_for_document(
        scope,
        args.this(),
        &parsed.local_name,
        Some(XHTML_NS.to_owned()),
        "html",
        false,
        parsed.options,
    ) {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge::document) fn detached_create_xml_element_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DocumentCreateElementArgs>(scope, &args) else {
        return;
    };
    match create_detached_element_for_document(
        scope,
        args.this(),
        &parsed.local_name,
        None,
        "xml",
        false,
        parsed.options,
    ) {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge::document) fn detached_create_html_element_ns_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DocumentCreateElementNsArgs>(scope, &args) else {
        return;
    };
    match create_detached_element_for_document(
        scope,
        args.this(),
        &parsed.qualified_name,
        parsed.namespace,
        "html",
        true,
        parsed.options,
    ) {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge::document) fn detached_create_xml_element_ns_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DocumentCreateElementNsArgs>(scope, &args) else {
        return;
    };
    match create_detached_element_for_document(
        scope,
        args.this(),
        &parsed.qualified_name,
        parsed.namespace,
        "xml",
        true,
        parsed.options,
    ) {
        Some(value) => rv.set(value.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge::document) fn detached_document_implementation_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let document = args.this();
    let relevant_context = crate::native_bridge::node_relevant_context(scope, document)
        .unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, relevant_context);
    let global = relevant_context.global(target_scope);
    let _ = crate::context_bootstrap::ensure_dom_implementation_singleton(target_scope, global);
    match ensure_detached_document_implementation(target_scope, document) {
        Some(implementation) => rv.set(implementation.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn ensure_detached_document_implementation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = canonical_detached_node_object(scope, document)?;
    let backing = crate::native_bridge::node::node_backing_object(scope, document)?;
    if let Some(cached) = get_private_object(scope, backing, DETACHED_DOCUMENT_IMPLEMENTATION_SLOT)
    {
        return Some(cached);
    }

    let global = scope.get_current_context().global(scope);
    let singleton = get_private_value(scope, global, DOM_IMPLEMENTATION_SINGLETON_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;

    let implementation = DetachedDomImplementationDeclaration::new(document)
        .bind(scope)
        .ok()?;
    if let Some(prototype) = singleton.get_prototype(scope) {
        implementation
            .set_prototype(scope, prototype)?
            .then_some(())?;
    }
    set_private_value(
        scope,
        backing,
        DETACHED_DOCUMENT_IMPLEMENTATION_SLOT,
        implementation.into(),
    );
    Some(implementation)
}
