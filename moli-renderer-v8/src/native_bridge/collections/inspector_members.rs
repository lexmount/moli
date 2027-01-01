use std::sync::Arc;

use super::*;
use crate::{
    native_bridge::{
        document::DETACHED_NATIVE_NODE_LIST_HANDLES_SLOT,
        inspector_nodes::{
            NodeSerialization, remote_node, serialize_node_with_options,
            serialize_tree_with_options,
        },
        node::reference::TreeNodeReference,
    },
    util::context_host_ptr_from_context_slot,
};

const COLLECTION_SNAPSHOT_SLOT: &str = "__moliInspectorCollectionMembers";

pub(in crate::native_bridge) fn store_collection_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    members: &[v8::Local<'s, v8::Value>],
) {
    let snapshot = v8::Array::new_with_elements(scope, members);
    set_private_value(scope, wrapper, COLLECTION_SNAPSHOT_SLOT, snapshot.into());
}

/// The eager collection already owns its immutable JS members. Both
/// inspector serialization and item() need the original sequence, even
/// if script has supplied a different public length or prototype.
pub(super) fn original_members<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if let Some(payload) =
        object.get_internal_field(scope, builders::STATIC_NODE_LIST_PAYLOAD_FIELD)
        && let Ok(members) = v8::Local::<v8::Array>::try_from(payload)
    {
        return Some(members);
    }
    let snapshot = get_private_value(scope, object, COLLECTION_SNAPSHOT_SLOT)?;
    v8::Local::<v8::Array>::try_from(snapshot).ok()
}

enum InspectorCollectionMembers<'s> {
    Live(*mut PageScriptHost, Arc<[DomHandle]>),
    Snapshot(*mut PageScriptHost, Arc<[DomHandle]>),
    Objects(v8::Local<'s, v8::Array>),
}

/// Reads the native query or original snapshot. Public indexed properties
/// and prototype methods can be replaced by script.
fn collection_members_for_inspector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<InspectorCollectionMembers<'s>> {
    if let Some(snapshot) = original_members(scope, object) {
        return Some(InspectorCollectionMembers::Objects(snapshot));
    }
    if let Ok((runtime, query)) = live_collection_descriptor_from_object(scope, object) {
        let handles = query.resolve(unsafe { &*runtime });
        return Some(InspectorCollectionMembers::Live(runtime, handles));
    }
    if let Some((runtime, handles)) = read_static_node_list(scope, object) {
        return Some(InspectorCollectionMembers::Snapshot(runtime, handles));
    }
    if let Some(handles) = get_private_value(scope, object, DETACHED_NATIVE_NODE_LIST_HANDLES_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        let runtime = context_host_ptr_from_context_slot(scope.get_current_context())?;
        let handles = (0..handles.length())
            .map(|index| {
                let value =
                    v8::Local::<v8::BigInt>::try_from(handles.get_index(scope, index)?).ok()?;
                let (handle, exact) = value.u64_value();
                exact.then(|| DomHandle::new(handle as usize))
            })
            .collect::<Option<Vec<_>>>()?;
        return Some(InspectorCollectionMembers::Snapshot(
            runtime,
            handles.into(),
        ));
    }
    None
}

pub(crate) fn serialize_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    interface: &str,
    max_depth: i32,
    parameters: Option<v8::Local<'s, v8::Object>>,
) -> Option<(&'static str, Option<v8::Local<'s, v8::Value>>)> {
    let tag = if is_node_list_kind(collection_kind_from_interface(interface)?) {
        "nodelist"
    } else {
        "htmlcollection"
    };
    let value = if max_depth > 0 {
        serialize_members(scope, object, parameters).map(Into::into)
    } else {
        None
    };
    Some((tag, value))
}

fn serialize_members<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    parameters: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Array>> {
    let options = NodeSerialization::read(scope, parameters);
    // Resolve each member in the holder's world. A static list may span
    // several Pages after adoption while its stored IDs remain source-local.
    let object = moli_webapi_declare::web_api_object_target(scope, object)?;
    let context = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let members = collection_members_for_inspector(scope, object)?;
    let (runtime_ptr, handles, snapshot) = match members {
        InspectorCollectionMembers::Live(runtime, handles) => (runtime, handles, false),
        InspectorCollectionMembers::Snapshot(runtime, handles) => (runtime, handles, true),
        InspectorCollectionMembers::Objects(objects) => {
            let mut entries = Vec::with_capacity(objects.length() as usize);
            for index in 0..objects.length() {
                let object =
                    v8::Local::<v8::Object>::try_from(objects.get_index(scope, index)?).ok()?;
                let node = serialize_node_with_options(scope, object, options)?;
                entries.push(remote_node(scope, node).into());
            }
            return Some(v8::Array::new_with_elements(scope, &entries));
        }
    };
    let mut entries = Vec::with_capacity(handles.len());
    for &handle in handles.iter() {
        let member = if snapshot
            && let Some(object) =
                PageScriptHost::adopted_snapshot_member(scope, runtime_ptr, handle)
        {
            TreeNodeReference::from_object(scope, object)?
        } else {
            TreeNodeReference {
                runtime_ptr,
                handle,
            }
        };
        let node = serialize_tree_with_options(scope, member, options)?;
        entries.push(remote_node(scope, node).into());
    }
    Some(v8::Array::new_with_elements(scope, &entries))
}
