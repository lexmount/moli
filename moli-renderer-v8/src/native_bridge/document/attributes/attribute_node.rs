use super::*;
use crate::custom_elements;
use crate::dom::native::{Attribute, DomStringValue, Element};
use crate::native_bridge::element::{
    TrustedAttributeSetter, remove_live_element_attribute_ns_appending_to_current_reaction_queue,
    set_live_element_attribute_node_appending_to_current_reaction_queue,
    trusted_attribute_value_string16,
};
use crate::native_bridge::node::node_runtime_and_handle_from_object_or_detached;
use crate::native_bridge::node::reference::TreeNodeReference;
use crate::native_bridge::node_runtime_and_handle_from_object;
use crate::util::v8_string_from_dom_string_value;
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.getAttributeNode")]
struct DetachedElementGetAttributeNodeArgs {
    #[webidl(required)]
    name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Element.getAttributeNodeNS")]
struct DetachedElementGetAttributeNodeNsArgs {
    #[webidl(required, nullable)]
    namespace: Option<String>,
    #[webidl(required)]
    local_name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createAttribute")]
struct DetachedDocumentCreateAttributeArgs {
    #[webidl(required)]
    name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createAttributeNS")]
struct DetachedDocumentCreateAttributeNsArgs {
    #[webidl(required, nullable)]
    namespace: Option<String>,
    #[webidl(required)]
    qualified_name: String,
}

struct AttrNodeMetadata {
    name: String,
    value: DomStringValue,
    namespace_uri: Option<String>,
    prefix: Option<String>,
    local_name: String,
}

pub(in crate::native_bridge) fn detached_get_attribute_node_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = args.this();
    let Some(parsed) = webidl::parse_args::<DetachedElementGetAttributeNodeArgs>(scope, &args)
    else {
        return;
    };
    match live_get_attribute_node_object(scope, this, &parsed.name) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge) fn detached_get_attribute_node_ns_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = args.this();
    let Some(parsed) = webidl::parse_args::<DetachedElementGetAttributeNodeNsArgs>(scope, &args)
    else {
        return;
    };
    let namespace = parsed
        .namespace
        .as_deref()
        .filter(|namespace| !namespace.is_empty());
    match live_get_attribute_node_ns_object(scope, this, namespace, &parsed.local_name) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge::document) fn live_set_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let element = canonical_detached_node_object(scope, element)?;
    let Ok(attr) = v8::Local::<v8::Object>::try_from(value) else {
        throw_dom_exception(
            scope,
            "InUseAttributeError",
            10,
            "The provided attribute is invalid.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(state) = attr_state_object(scope, attr) else {
        throw_dom_exception(
            scope,
            "InUseAttributeError",
            10,
            "The provided attribute is invalid.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(mut metadata) = attr_node_metadata(scope, attr) else {
        return Some(v8::null(scope).into());
    };
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, element) else {
        return Some(v8::null(scope).into());
    };
    // DOM's "set an attribute" steps perform Trusted Types conversion before
    // checking InUseAttributeError. The policy callback can mutate ownership,
    // so the owner check below must observe its result.
    let input = v8_string_from_dom_string_value(scope, &metadata.value)?;
    let verified_value = trusted_attribute_value_string16(
        scope,
        Some((runtime_ptr, handle)),
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
        input.into(),
        TrustedAttributeSetter::SetAttributeNode,
    )?;
    metadata.value = DomStringValue::from_utf16(&verified_value);

    let owner = object_property_as_object(scope, state, "ownerElement");
    if owner.is_some_and(|owner| !same_element(scope, owner, element)) {
        throw_dom_exception(
            scope,
            "InUseAttributeError",
            10,
            "The attribute is already in use by another element.",
        );
        return Some(v8::undefined(scope).into());
    }

    let old_metadata =
        live_native_attribute_metadata_for_target(unsafe { &*runtime_ptr }, handle, &metadata);
    let old = old_metadata.as_ref().and_then(|old_metadata| {
        live_native_attr_object_from_metadata(scope, element, old_metadata)
    });
    if old.and_then(|old| attr_state_object(scope, old)) == Some(state) {
        return Some(attr.into());
    }

    detach_replaced_live_attr_node(scope, element, old, old_metadata.as_ref(), &metadata);
    attach_attr_node(scope, state, element, &metadata.value);
    cache_attached_attr_node(scope, element, attr, state, &metadata);
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let _ = set_live_attribute_node_native(scope, runtime_ptr, handle, &metadata);
    });
    Some(
        old.map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
    )
}

pub(in crate::native_bridge::document) fn live_remove_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let element = canonical_detached_node_object(scope, element)?;
    let Ok(attr) = v8::Local::<v8::Object>::try_from(value) else {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The provided attribute was not found.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(state) = attr_state_object(scope, attr) else {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The provided attribute was not found.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(name) = object_string_property(scope, state, "name") else {
        return Some(v8::null(scope).into());
    };
    let metadata = attr_node_metadata(scope, attr);
    let owner = object_property_as_object(scope, state, "ownerElement");
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, element) else {
        return Some(v8::null(scope).into());
    };
    let current_value = metadata
        .as_ref()
        .and_then(|metadata| {
            live_native_attribute_value_for_target(unsafe { &*runtime_ptr }, handle, metadata)
        })
        .or_else(|| {
            unsafe { &*runtime_ptr }
                .dom_host()
                .dom()
                .get_attribute_dom_string_value(handle, &name)
        });
    if !owner.is_some_and(|owner| same_element(scope, owner, element)) || current_value.is_none() {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The provided attribute was not found.",
        );
        return Some(v8::undefined(scope).into());
    }
    if let Some(metadata) = metadata.as_ref() {
        clear_live_attr_cache_for_metadata(scope, element, metadata);
    } else {
        clear_live_attr_cache_entry(scope, element, &name);
    }
    detach_attr_node(scope, state, current_value.as_ref().unwrap());
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        if let Some(metadata) = metadata.as_ref() {
            remove_live_attribute_node_native(scope, runtime_ptr, handle, metadata);
            return;
        }
        let runtime = unsafe { &mut *runtime_ptr };
        let _ = runtime.remove_attribute_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            handle,
            &name,
        );
    });
    Some(attr.into())
}

pub(in crate::native_bridge::document) fn detached_native_set_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let element = canonical_detached_node_object(scope, element)?;
    read_detached_native_attribute_snapshot(scope, element)?;
    let Ok(attr) = v8::Local::<v8::Object>::try_from(value) else {
        throw_dom_exception(
            scope,
            "InUseAttributeError",
            10,
            "The provided attribute is invalid.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(state) = attr_state_object(scope, attr) else {
        throw_dom_exception(
            scope,
            "InUseAttributeError",
            10,
            "The provided attribute is invalid.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(mut metadata) = attr_node_metadata(scope, attr) else {
        return Some(v8::null(scope).into());
    };
    let runtime_and_handle = detached_native_element_runtime_and_handle(scope, element);
    // Keep this in the same order as the live path and the DOM algorithm:
    // Trusted Types conversion precedes the InUseAttributeError owner check.
    let input = v8_string_from_dom_string_value(scope, &metadata.value)?;
    let verified_value = trusted_attribute_value_string16(
        scope,
        runtime_and_handle,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
        input.into(),
        TrustedAttributeSetter::SetAttributeNode,
    )?;
    metadata.value = DomStringValue::from_utf16(&verified_value);

    let owner = object_property_as_object(scope, state, "ownerElement");
    if owner.is_some_and(|owner| !same_element(scope, owner, element)) {
        throw_dom_exception(
            scope,
            "InUseAttributeError",
            10,
            "The attribute is already in use by another element.",
        );
        return Some(v8::undefined(scope).into());
    }

    let old = native_attr_object_by_namespace(
        scope,
        element,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
    if old.and_then(|old| attr_state_object(scope, old)) == Some(state) {
        return Some(attr.into());
    }
    let replaced_value = old
        .and_then(|old| AttrReference::from_object(scope, old))
        .map(|old| old.value(scope));

    clear_live_attr_cache_entry_ns(
        scope,
        element,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
    if let Some((runtime_ptr, handle)) = detached_native_element_runtime_and_handle(scope, element)
        && set_live_attribute_node_native(scope, runtime_ptr, handle, &metadata)
    {
        detached_record_tree_mutation(scope, element);
    }
    attach_attr_node(scope, state, element, &metadata.value);
    cache_attached_attr_node(scope, element, attr, state, &metadata);
    match old {
        Some(old) => {
            if let Some(old_state) = attr_state_object(scope, old)
                && let Some(value) = replaced_value.as_ref()
            {
                detach_attr_node(scope, old_state, value);
            }
            Some(old.into())
        }
        None => Some(v8::null(scope).into()),
    }
}

pub(in crate::native_bridge::document) fn detached_native_remove_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let element = canonical_detached_node_object(scope, element)?;
    read_detached_native_attribute_snapshot(scope, element)?;
    let Ok(attr) = v8::Local::<v8::Object>::try_from(value) else {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The provided attribute was not found.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(state) = attr_state_object(scope, attr) else {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The provided attribute was not found.",
        );
        return Some(v8::undefined(scope).into());
    };
    let Some(metadata) = attr_node_metadata(scope, attr) else {
        return Some(v8::null(scope).into());
    };
    let owner = object_property_as_object(scope, state, "ownerElement");
    let current_value = read_detached_native_attribute_ns(
        scope,
        element,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
    if !owner.is_some_and(|owner| same_element(scope, owner, element)) || current_value.is_none() {
        throw_dom_exception(
            scope,
            "NotFoundError",
            8,
            "The provided attribute was not found.",
        );
        return Some(v8::undefined(scope).into());
    }
    let _ = remove_detached_native_attribute_ns_appending_to_current_reaction_queue(
        scope,
        element,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
    clear_live_attr_cache_entry_ns(
        scope,
        element,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
    detach_attr_node(scope, state, &metadata.value);
    Some(attr.into())
}

fn same_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Object>,
    right: v8::Local<'s, v8::Object>,
) -> bool {
    left.strict_equals(right.into())
        || TreeNodeReference::from_object(scope, left)
            .is_some_and(|left| Some(left) == TreeNodeReference::from_object(scope, right))
}

pub(super) fn attr_metadata_from_native_attribute(
    element: &Element,
    attribute: &Attribute,
) -> DetachedNativeAttributeSnapshot {
    DetachedNativeAttributeSnapshot {
        name: attribute.name(),
        value: attribute.value().to_owned(),
        value_utf16_units: element
            .attribute_ns_utf16_units(attribute.namespace(), attribute.local_name())
            .map(ToOwned::to_owned),
        namespace_uri: (!attribute.namespace().is_empty())
            .then(|| attribute.namespace().to_owned()),
        prefix: attribute.prefix().map(str::to_owned),
        local_name: attribute.local_name().to_owned(),
    }
}

fn attr_node_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attr: v8::Local<'s, v8::Object>,
) -> Option<AttrNodeMetadata> {
    let reference = AttrReference::from_object(scope, attr)?;
    Some(AttrNodeMetadata {
        name: reference.name(scope)?,
        value: reference.value(scope),
        prefix: reference.prefix(scope),
        namespace_uri: reference.namespace,
        local_name: reference.local_name,
    })
}

fn live_attr_metadata_from_native_attribute(
    element: &Element,
    attribute: &Attribute,
) -> AttrNodeMetadata {
    AttrNodeMetadata {
        name: attribute.name(),
        value: element
            .attribute_ns_utf16_units(attribute.namespace(), attribute.local_name())
            .map_or_else(
                || DomStringValue::from(attribute.value()),
                DomStringValue::from_utf16,
            ),
        namespace_uri: (!attribute.namespace().is_empty())
            .then(|| attribute.namespace().to_owned()),
        prefix: attribute.prefix().map(str::to_owned),
        local_name: attribute.local_name().to_owned(),
    }
}

fn live_native_attribute_metadata_for_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
    metadata: &AttrNodeMetadata,
) -> Option<AttrNodeMetadata> {
    live_native_attribute_metadata_for_namespace(
        runtime,
        handle,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    )
}

fn live_native_attribute_metadata_for_name(
    runtime: &PageScriptHost,
    handle: DomHandle,
    name: &str,
) -> Option<AttrNodeMetadata> {
    let dom = runtime.dom_host().dom();
    let element = dom.node(handle)?.as_element()?;
    let attribute = dom.find_attribute_by_qualified_name(handle, name)?;
    Some(live_attr_metadata_from_native_attribute(element, attribute))
}

fn live_native_attribute_metadata_for_namespace(
    runtime: &PageScriptHost,
    handle: DomHandle,
    namespace_uri: Option<&str>,
    local_name: &str,
) -> Option<AttrNodeMetadata> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    let attribute = element.find_attribute_ns(namespace_uri.unwrap_or_default(), local_name)?;
    Some(live_attr_metadata_from_native_attribute(element, attribute))
}

fn live_native_attribute_value_for_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
    metadata: &AttrNodeMetadata,
) -> Option<DomStringValue> {
    runtime.dom_host().dom().get_attribute_ns_dom_string_value(
        handle,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    )
}

fn live_native_attr_object_from_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    metadata: &AttrNodeMetadata,
) -> Option<v8::Local<'s, v8::Object>> {
    let cache = live_attr_cache_object(scope, element)?;
    let namespace_key =
        namespace_attr_cache_key(metadata.namespace_uri.as_deref(), &metadata.local_name);
    if let Some(attr) = object_property_as_object(scope, cache, &namespace_key) {
        return Some(attr);
    }
    let context = TreeNodeReference::from_object(scope, element)
        .and_then(|tree| {
            let host = unsafe { &*tree.runtime_ptr };
            host.native_bridge().identity.attribute_creation_realm(
                scope,
                host,
                tree.handle,
                metadata.namespace_uri.as_deref(),
                &metadata.local_name,
            )
        })
        .or_else(|| crate::native_bridge::node_relevant_context(scope, element))?;
    let attr = if let Some(state) = cached_attr_state_in_worlds(scope, element, &namespace_key) {
        attr_wrapper_in_world(scope, state, context)?
    } else {
        let scope = &mut v8::ContextScope::new(scope, context);
        new_attr_object(
            scope,
            &metadata.name,
            &metadata.value,
            Some(element),
            None,
            metadata.namespace_uri.as_deref(),
            metadata.prefix.as_deref(),
            &metadata.local_name,
        )?
    };
    set_attr_cache_entry(scope, cache, &namespace_key, attr);
    if live_attr_metadata_can_alias_qualified_name(metadata) {
        set_attr_cache_entry(scope, cache, &metadata.name, attr);
    }
    Some(attr)
}

fn live_attr_metadata_can_alias_qualified_name(metadata: &AttrNodeMetadata) -> bool {
    metadata.namespace_uri.is_none()
        || metadata
            .prefix
            .as_deref()
            .is_some_and(|prefix| !prefix.is_empty())
}

fn clear_live_attr_cache_for_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    metadata: &AttrNodeMetadata,
) {
    clear_live_attr_cache_entry_ns(
        scope,
        element,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
}

fn detach_replaced_live_attr_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    old: Option<v8::Local<'s, v8::Object>>,
    old_metadata: Option<&AttrNodeMetadata>,
    new_metadata: &AttrNodeMetadata,
) {
    if let Some(old_metadata) = old_metadata {
        clear_live_attr_cache_for_metadata(scope, element, old_metadata);
    } else {
        clear_live_attr_cache_for_metadata(scope, element, new_metadata);
    }
    if let Some(old) = old
        && let Some(state) = attr_state_object(scope, old)
    {
        detach_attr_node(
            scope,
            state,
            old_metadata
                .map(|metadata| &metadata.value)
                .unwrap_or(&DomStringValue::default()),
        );
    }
}

fn set_live_attribute_node_native(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    metadata: &AttrNodeMetadata,
) -> bool {
    // Attr already carries its exact namespace/local-name identity, including
    // mixed-case names attached to an element in an HTML document.
    set_live_element_attribute_node_appending_to_current_reaction_queue(
        scope,
        runtime_ptr,
        handle,
        metadata.namespace_uri.as_deref(),
        metadata.prefix.as_deref(),
        &metadata.local_name,
        &metadata.name,
        &metadata.value,
    )
}

fn remove_live_attribute_node_native(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    metadata: &AttrNodeMetadata,
) {
    let _ = remove_live_element_attribute_ns_appending_to_current_reaction_queue(
        scope,
        runtime_ptr,
        handle,
        metadata.namespace_uri.as_deref(),
        &metadata.local_name,
    );
}

pub(super) fn nullable_state_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<String> {
    let key = v8_string(scope, property)?;
    let value = state.get(scope, key.into())?;
    if value.is_null_or_undefined() {
        return None;
    }
    value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty())
}

pub(in crate::native_bridge::document) fn native_attr_object_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, element).ok()?;
    let metadata = live_native_attribute_metadata_for_name(unsafe { &*runtime_ptr }, handle, name)?;
    live_native_attr_object_from_metadata(scope, element, &metadata)
}

pub(in crate::native_bridge::document) fn native_attr_object_by_namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    namespace_uri: Option<&str>,
    local_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, element).ok()?;
    let metadata = live_native_attribute_metadata_for_namespace(
        unsafe { &*runtime_ptr },
        handle,
        namespace_uri,
        local_name,
    )?;
    live_native_attr_object_from_metadata(scope, element, &metadata)
}

pub(in crate::native_bridge::document) fn native_attr_object_from_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    attribute: &DetachedNativeAttributeSnapshot,
) -> Option<v8::Local<'s, v8::Object>> {
    let element = canonical_detached_node_object(scope, element)?;
    let metadata = AttrNodeMetadata {
        name: attribute.name.clone(),
        value: attribute.value_utf16_units.as_deref().map_or_else(
            || DomStringValue::from(attribute.value.as_str()),
            DomStringValue::from_utf16,
        ),
        namespace_uri: attribute.namespace_uri.clone(),
        prefix: attribute.prefix.clone(),
        local_name: attribute.local_name.clone(),
    };
    live_native_attr_object_from_metadata(scope, element, &metadata)
}

fn cache_attached_attr_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    attr: v8::Local<'s, v8::Object>,
    state: v8::Local<'s, v8::Object>,
    metadata: &AttrNodeMetadata,
) {
    let Some(context) = crate::native_bridge::node_relevant_context(scope, element) else {
        return;
    };
    // A registered alias is returned to its caller, but the cache must keep
    // the actual Attr wrapper in its original creation realm.
    let Some(attr) = moli_webapi_declare::web_api_object_target(scope, attr) else {
        return;
    };
    let attr = if attr
        .get_creation_context(scope)
        .is_some_and(|creation_context| {
            crate::native_bridge::identity::contexts_share_wrapper_world(creation_context, context)
        }) {
        attr
    } else if let Some(wrapper) = attr_wrapper_in_world(scope, state, context) {
        wrapper
    } else {
        return;
    };
    let Some(cache) = live_attr_cache_object(scope, element) else {
        return;
    };
    let namespace_key =
        namespace_attr_cache_key(metadata.namespace_uri.as_deref(), &metadata.local_name);
    set_attr_cache_entry(scope, cache, &namespace_key, attr);
    if live_attr_metadata_can_alias_qualified_name(metadata) {
        set_attr_cache_entry(scope, cache, &metadata.name, attr);
    }
}

fn set_attr_snapshot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    value: &DomStringValue,
) {
    let value =
        v8_string_from_dom_string_value(scope, value).unwrap_or_else(|| v8::String::empty(scope));
    let _ = state.set(scope, v8str(scope, "value").into(), value.into());
}

fn attach_attr_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    element: v8::Local<'s, v8::Object>,
    value: &DomStringValue,
) {
    let _ = state.set(scope, v8str(scope, "ownerElement").into(), element.into());
    set_attr_snapshot_value(scope, state, value);
}

fn detach_attr_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    value: &DomStringValue,
) {
    set_attr_snapshot_value(scope, state, value);
    let _ = state.set(
        scope,
        v8str(scope, "ownerElement").into(),
        v8::null(scope).into(),
    );
}

pub(in crate::native_bridge::document) fn new_document_attr_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    name: &str,
    namespace: Option<&str>,
    prefix: Option<&str>,
    local_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = crate::native_bridge::node_relevant_context(scope, document)
        .unwrap_or_else(|| scope.get_current_context());
    let target_scope = &mut v8::ContextScope::new(scope, context);
    new_attr_object(
        target_scope,
        name,
        "",
        None,
        Some(document),
        namespace,
        prefix,
        local_name,
    )
}

pub(in crate::native_bridge::document) fn detached_create_attribute_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DetachedDocumentCreateAttributeArgs>(scope, &args)
    else {
        return;
    };
    if !validate_attribute_name(&parsed.name) {
        throw_dom_exception(
            scope,
            "InvalidCharacterError",
            5,
            "String contains an invalid character",
        );
        return;
    }
    let name =
        if detached_state_string(scope, args.this(), "documentKind").as_deref() == Some("html") {
            parsed.name.to_ascii_lowercase()
        } else {
            parsed.name
        };
    match new_document_attr_object(scope, args.this(), &name, None, None, &name) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge::document) fn detached_create_attribute_ns_method_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DetachedDocumentCreateAttributeNsArgs>(scope, &args)
    else {
        return;
    };
    create_namespaced_document_attribute(
        scope,
        args.this(),
        parsed.namespace,
        &parsed.qualified_name,
        rv,
    );
}

pub(in crate::native_bridge::document) fn create_namespaced_document_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    namespace: Option<String>,
    qualified_name: &str,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let namespace = normalize_namespace(namespace);
    let (prefix, local_name) =
        match validate_qualified_name_and_namespace(namespace.as_deref(), qualified_name) {
            Ok(parts) => parts,
            Err((name, code, message)) => {
                throw_dom_exception(scope, name, code, message);
                return;
            }
        };
    match new_document_attr_object(
        scope,
        document,
        qualified_name,
        namespace.as_deref(),
        prefix.as_deref(),
        &local_name,
    ) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

pub(in crate::native_bridge) fn set_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    attr: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let backing = moli_webapi_declare::web_api_object_target(scope, element)?;
    let (runtime_ptr, _) = node_runtime_and_handle_from_object_or_detached(scope, backing).ok()?;
    if detached_native_handle_for_runtime(scope, runtime_ptr, backing).is_none() {
        return live_set_attribute_node(scope, element, attr.into());
    }
    // Native conversion can throw after invoking the default policy. Do not
    // retry the mutation through the live path after that exception.
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        detached_native_set_attribute_node(scope, element, attr.into())
    })
}

pub(in crate::native_bridge) fn remove_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    attr: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let backing = moli_webapi_declare::web_api_object_target(scope, element)?;
    let (runtime_ptr, _) = node_runtime_and_handle_from_object_or_detached(scope, backing).ok()?;
    if detached_native_handle_for_runtime(scope, runtime_ptr, backing).is_none() {
        return live_remove_attribute_node(scope, element, attr.into());
    }
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        detached_native_remove_attribute_node(scope, element, attr.into())
    })
}
