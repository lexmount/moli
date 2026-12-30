use super::super::*;
use crate::util::call_script_visible_function;

/// A JavaScript expando must not determine the node kind used for an
/// adoption or change the type check that pairs the result. Trust only a
/// native binding in its own live, script-accessible source context.
pub(super) fn bound_node(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let object = v8::Local::new(scope, object);
    let backing = node_backing_object(object)?;
    let producer = backing.get_creation_context(scope)?;
    let current = scope.get_current_context();
    if !crate::native_bridge::window_contexts_allow_access(scope, current, producer) {
        return None;
    }
    // A second adoption keeps the first Page's public wrapper. Only its
    // private delegate belongs to the Page that now owns the node.
    let target = live_delegate(scope, backing).unwrap_or(backing);
    let context = target.get_creation_context(scope)?;
    if context != producer
        && !crate::native_bridge::window_contexts_allow_access(scope, current, context)
    {
        return None;
    }
    let owner = crate::util::context_host_ptr_from_context_slot(context)?;
    let (host, handle) = node_runtime_and_handle_from_object_or_detached(scope, target).ok()?;
    (owner == host).then_some((host, handle))
}

pub(super) fn bound_node_type(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<i32> {
    let (host, handle) = bound_node(scope, object)?;
    // SAFETY: the target's context owns this handle. Copy only its type before
    // querying any other properties or entering script.
    unsafe { &*host }
        .dom_host()
        .dom()
        .node_ref(handle)
        .map(|node| node.value().node_type() as i32)
}

pub(super) fn js_node_type(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<i32> {
    object
        .get(scope, v8str(scope, "nodeType").into())?
        .int32_value(scope)
}

pub(super) use crate::util::object_defined_string_property as js_string_property;

pub(super) fn js_object_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
    key: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = v8_string(scope, key)?;
    let value = object.get(scope, key.into())?;
    if value.is_null_or_undefined() {
        return None;
    }
    v8::Local::<v8::Object>::try_from(value).ok()
}

pub(super) fn js_child_node_objects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let mut values = Vec::new();
    if let Some(children) = object.get(scope, v8str(scope, "childNodes").into())
        && let Some(children_obj) = children.to_object(scope)
    {
        let length = children_obj
            .get(scope, v8str(scope, "length").into())
            .and_then(|value| value.uint32_value(scope))
            .unwrap_or(0);
        values.reserve(length as usize);
        for index in 0..length {
            let Some(child) = children_obj.get_index(scope, index) else {
                continue;
            };
            let Ok(child) = v8::Local::<v8::Object>::try_from(child) else {
                continue;
            };
            values.push(child);
        }
    }
    if values.is_empty() {
        values = js_child_node_objects_by_pointers(scope, object);
    }
    values
}

fn js_child_node_objects_by_pointers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let mut values = Vec::new();
    let mut current = object.get(scope, v8str(scope, "firstChild").into());
    let mut steps = 0usize;
    while let Some(value) = current {
        if value.is_null_or_undefined() {
            break;
        }
        let Ok(child) = v8::Local::<v8::Object>::try_from(value) else {
            break;
        };
        values.push(child);
        steps += 1;
        if steps >= 4096 {
            break;
        }
        current = child.get(scope, v8str(scope, "nextSibling").into());
    }
    values
}

pub(super) fn js_attribute_names(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Vec<String> {
    let object = v8::Global::new(scope, object);
    let object = v8::Local::new(scope, object);
    let Some(get_attribute_names) = object.get(scope, v8str(scope, "getAttributeNames").into())
    else {
        return Vec::new();
    };
    let Ok(get_attribute_names) = v8::Local::<v8::Function>::try_from(get_attribute_names) else {
        return Vec::new();
    };
    let Ok(result) = call_script_visible_function(
        scope,
        get_attribute_names,
        object.into(),
        &[],
        "foreign node getAttributeNames",
    ) else {
        return Vec::new();
    };
    let Ok(array) = v8::Local::<v8::Array>::try_from(result) else {
        return Vec::new();
    };
    let mut names = Vec::with_capacity(array.length() as usize);
    for index in 0..array.length() {
        let Some(value) = array.get_index(scope, index) else {
            continue;
        };
        let Some(value) = value.to_string(scope) else {
            continue;
        };
        names.push(value.to_rust_string_lossy(scope));
    }
    names
}

pub(super) fn js_attribute_value(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    name: &str,
) -> Option<String> {
    let object = v8::Global::new(scope, object);
    let object = v8::Local::new(scope, object);
    let get_attribute = object.get(scope, v8str(scope, "getAttribute").into())?;
    let get_attribute = v8::Local::<v8::Function>::try_from(get_attribute).ok()?;
    let name = v8_string(scope, name)?;
    let value = call_script_visible_function(
        scope,
        get_attribute,
        object.into(),
        &[name.into()],
        "foreign node getAttribute",
    )
    .ok()?;
    if value.is_null_or_undefined() {
        return None;
    }
    value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
}
