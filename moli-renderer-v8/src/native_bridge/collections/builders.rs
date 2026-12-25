use super::*;
use crate::native_bridge::element::element_attribute_for_object;
use crate::util::throw_type_error;
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

// Only live collections set this field. Snapshots leave it undefined.
pub(super) const LIVE_COLLECTION_ID_INTERNAL_FIELD: usize = 1;
const STATIC_COLLECTION_LENGTH_INTERNAL_FIELD: usize = 3;
// Only the indexed static template has this field. Its immutable length
// distinguishes no payload, one node index, and a registered slice ID.
pub(super) const STATIC_NODE_LIST_PAYLOAD_FIELD: usize = 4;
const STATIC_HANDLE_NODE_LIST_EAGER_LIMIT: usize = 1_000;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptionsCollection, enumerable, signature)]
struct OptionsCollectionPrototypeDeclaration {
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),

    #[webapi(
        accessor_property,
        getter = collection_length_getter,
        resolved_setter = options_collection_length_setter
    )]
    length: (),

    #[webapi(
        accessor_property,
        resolved_getter = options_collection_selected_index_getter,
        resolved_setter = options_collection_selected_index_setter
    )]
    selected_index: (),

    #[webapi(method, length = 1, resolved_callback = options_collection_add_callback)]
    add: (),

    #[webapi(method, length = 1, resolved_callback = options_collection_remove_callback)]
    remove: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::RadioNodeList, enumerable, signature)]
struct RadioNodeListPrototypeDeclaration {
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),

    #[webapi(
        accessor_property,
        resolved_getter = radio_node_list_value_getter,
        resolved_setter = radio_node_list_value_setter
    )]
    value: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLCollection, signature)]
struct HtmlCollectionPrototypeMembersDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        getter = collection_length_getter
    )]
    length: (),

    #[webapi(
        method,
        length = 1,
        enumerable,
        callback = html_collection_item_callback
    )]
    item: (),

    #[webapi(
        method,
        length = 1,
        enumerable,
        callback = collection_named_item_callback
    )]
    named_item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::NodeList, signature)]
struct NodeListPrototypeMembersDeclaration {
    #[webapi(accessor_property, enumerable, getter = collection_length_getter)]
    length: (),

    #[webapi(method, length = 1, enumerable, callback = node_list_item_callback)]
    item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoEntries,
        enumerable
    )]
    entries: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoKeys,
        enumerable
    )]
    keys: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        enumerable
    )]
    values: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoForEach,
        enumerable
    )]
    for_each: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLFormControlsCollection, signature)]
struct FormControlsCollectionPrototypeDeclaration {
    #[webapi(
        method,
        length = 1,
        enumerable,
        resolved_callback = form_controls_named_item_callback
    )]
    named_item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLAllCollection, signature)]
struct HtmlAllCollectionPrototypeDeclaration {
    #[webapi(accessor_property, enumerable, getter = collection_length_getter)]
    length: (),

    #[webapi(method, length = 1, enumerable, callback = html_all_collection_named_item_callback)]
    named_item: (),

    #[webapi(method, enumerable, callback = html_all_collection_item_callback)]
    item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

/// Build a static NodeList wrapper from a slice of DOM handles.
pub(in crate::native_bridge) fn build_node_list_from_handles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handles: &[DomHandle],
) -> v8::Local<'s, v8::Object> {
    if handles.len() <= STATIC_HANDLE_NODE_LIST_EAGER_LIMIT {
        let values = handles
            .iter()
            .copied()
            .map(|handle| {
                wrapped_handle_value(scope, runtime_ptr, handle).unwrap_or_else(|| {
                    panic!("failed to materialize static NodeList handle `{handle:?}`")
                })
            })
            .collect::<Vec<_>>();
        return build_static_collection(scope, runtime_ptr, values, CollectionKind::NodeList);
    }
    build_static_handle_node_list_wrapper(scope, runtime_ptr, Some(&handles.into()))
}

/// Build a live NodeList or HTMLCollection wrapper for a DOM node query.
pub(in crate::native_bridge) fn build_live_collection_for_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    root: DomHandle,
    collection_kind: CollectionKind,
    query_kind: LiveCollectionQueryKind,
    query: Option<String>,
    include_root: bool,
) -> v8::Local<'s, v8::Object> {
    let tag_name_html_document = (query_kind == LiveCollectionQueryKind::TagName).then(|| {
        unsafe { &*runtime_ptr }
            .dom_host()
            .node_document_is_html_document(root)
            .unwrap_or(false)
    });
    build_live_collection_wrapper(
        scope,
        runtime_ptr,
        LiveCollectionDescriptor {
            collection_kind,
            query_kind,
            root,
            query,
            include_root,
            tag_name_html_document,
            resolution_cache: Default::default(),
        },
    )
}

pub(in crate::native_bridge) fn build_live_html_children_collection_for_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    root: DomHandle,
) -> v8::Local<'s, v8::Object> {
    build_live_collection_for_node(
        scope,
        runtime_ptr,
        root,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::Children,
        None,
        false,
    )
}

pub(in crate::native_bridge) fn build_live_child_node_list_for_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    root: DomHandle,
) -> v8::Local<'s, v8::Object> {
    build_live_collection_for_node(
        scope,
        runtime_ptr,
        root,
        CollectionKind::NodeList,
        LiveCollectionQueryKind::ChildNodes,
        None,
        false,
    )
}

/// Build a static collection (NodeList / HTMLCollection) V8 object from pre-resolved values.
pub(in crate::native_bridge) fn build_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    items: &[v8::Global<v8::Value>],
    kind: CollectionKind,
) -> v8::Local<'s, v8::Object> {
    let items: Vec<_> = items
        .iter()
        .map(|item| v8::Local::new(scope, item))
        .collect();
    build_static_collection(scope, runtime_ptr, items, kind)
}

// The snapshot and indexed properties take ownership in this handle scope.
// DOM queries can materialize directly into locals without temporary GC roots.
fn build_static_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    items: Vec<v8::Local<'s, v8::Value>>,
    kind: CollectionKind,
) -> v8::Local<'s, v8::Object> {
    let wrapper = collection_interface(kind)
        .new_instance(scope)
        .expect("failed to instantiate static collection wrapper");
    let runtime_external = v8::External::new(scope, runtime_ptr as *mut c_void);
    assert!(
        wrapper.set_internal_field(
            crate::native_bridge::WRAPPER_HOST_FIELD,
            runtime_external.into()
        ),
        "static collection wrapper must expose its runtime field"
    );

    let length = items.len();
    set_snapshot_length(scope, wrapper, length);
    store_collection_snapshot(scope, wrapper, &items);
    for (index, item) in items.into_iter().enumerate() {
        assert!(
            wrapper
                .set_index(scope, index as u32, item)
                .is_some_and(|updated| updated),
            "failed to install static collection index `{index}`"
        );
        if matches!(
            kind,
            CollectionKind::HtmlCollection
                | CollectionKind::FormControlsCollection
                | CollectionKind::OptionsCollection
        ) {
            define_html_collection_named_properties(scope, wrapper, item);
        }
    }

    wrapper
}

pub(crate) fn build_static_handle_node_list_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handles: Option<&std::sync::Arc<[DomHandle]>>,
) -> v8::Local<'s, v8::Object> {
    let wrapper = templates::handle_node_list(scope);
    let length = handles.map_or(0, |nodes| nodes.len());
    let payload = match handles.filter(|nodes| !nodes.is_empty()) {
        None => 0,
        Some(nodes) if length == 1 => nodes[0].index_u32(),
        Some(nodes) => {
            let store = unsafe { &mut *runtime_ptr }
                .native_bridge_mut()
                .static_handle_collection_store();
            let id = store.borrow_mut().register(nodes.clone());
            crate::v8_finalizer::track_context_owned_v8_finalizer(scope, wrapper, move || {
                store.borrow_mut().remove(id);
            });
            id
        }
    };
    let runtime_external = v8::External::new(scope, runtime_ptr as *mut c_void);
    assert!(wrapper.set_internal_field(
        crate::native_bridge::WRAPPER_HOST_FIELD,
        runtime_external.into()
    ));
    set_snapshot_length(scope, wrapper, length);
    assert!(wrapper.set_internal_field(
        STATIC_NODE_LIST_PAYLOAD_FIELD,
        v8::Integer::new_from_unsigned(scope, payload).into(),
    ));

    // A static list can outlive the document that adopted one of its nodes.
    // Root a single owner directly, just as the node ID is stored inline.
    if let Some(nodes) = handles.filter(|nodes| !nodes.is_empty()) {
        let owner = |scope: &mut v8::PinScope<'s, '_>, handle| {
            unsafe { &mut *runtime_ptr }
                .native_bridge_mut()
                .identity
                .node_ownership(scope, runtime_ptr, handle)
                .anchor(scope)
                .expect("NodeList node has an owner realm")
        };
        let anchors = if length == 1 {
            owner(scope, nodes[0]).into()
        } else {
            let array = v8::Array::new(
                scope,
                i32::try_from(length).expect("NodeList length fits V8"),
            );
            array.set_prototype(scope, v8::null(scope).into());
            for (index, handle) in nodes.iter().copied().enumerate() {
                let anchor = owner(scope, handle);
                array.set_index(scope, index as u32, anchor.into());
            }
            array.into()
        };
        set_private_value(scope, wrapper, "__moliStaticCollectionNodeOwners", anchors);
    }
    wrapper
}

/// Build a live-resolving NodeList or HTMLCollection V8 object (queries DOM on each access).
pub(in crate::native_bridge) fn build_live_collection_wrapper_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    receiver: v8::Local<'_, v8::Object>,
    descriptor: LiveCollectionDescriptor,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = receiver.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    Some(build_live_collection_wrapper(
        scope,
        runtime_ptr,
        descriptor,
    ))
}

/// Build a live collection in the current realm, preserving that realm's cache.
pub(in crate::native_bridge) fn build_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
) -> v8::Local<'s, v8::Object> {
    let kind = descriptor.collection_kind;
    let bridge = unsafe { &mut *runtime_ptr }.native_bridge_mut();
    let collection_id = bridge.register_live_collection(descriptor);
    if let Some(wrapper) = bridge.cached_live_collection_wrapper(scope, collection_id) {
        return wrapper;
    }
    let wrapper = instantiate_live_collection_wrapper(scope, runtime_ptr, collection_id, kind);
    unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .cache_live_collection_wrapper(scope, collection_id, wrapper);
    wrapper
}

// Duplicate-name lookups on form.elements and document.all create distinct
// JavaScript objects, even when they share the same native live query.
pub(super) fn new_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
) -> v8::Local<'s, v8::Object> {
    let root = descriptor.root;
    let kind = descriptor.collection_kind;
    let collection_id = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .register_live_collection(descriptor);
    let wrapper = instantiate_live_collection_wrapper(scope, runtime_ptr, collection_id, kind);
    unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .identity
        .node_ownership(scope, runtime_ptr, root)
        .bind(scope, wrapper);
    wrapper
}

fn instantiate_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    collection_id: u32,
    collection_kind: CollectionKind,
) -> v8::Local<'s, v8::Object> {
    let wrapper = templates::live(scope, collection_kind);
    let runtime_external = v8::External::new(scope, runtime_ptr as *mut c_void);
    assert!(
        wrapper.set_internal_field(
            crate::native_bridge::WRAPPER_HOST_FIELD,
            runtime_external.into()
        ),
        "live collection wrapper must expose its runtime field"
    );
    assert!(
        wrapper.set_internal_field(
            LIVE_COLLECTION_ID_INTERNAL_FIELD,
            v8::Integer::new_from_unsigned(scope, collection_id).into(),
        ),
        "live collection wrapper must expose its descriptor id field"
    );
    wrapper
}

fn define_html_collection_named_properties(
    scope: &mut v8::PinScope<'_, '_>,
    wrapper: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) {
    let Ok(item) = v8::Local::<v8::Object>::try_from(value) else {
        return;
    };

    for attribute_name in ["id", "name"] {
        let Some(key_text) = element_attribute_for_object(scope, item, attribute_name) else {
            continue;
        };
        if key_text.is_empty() {
            continue;
        }
        let Some(key) = v8_string(scope, &key_text) else {
            continue;
        };
        if wrapper
            .get(scope, key.into())
            .is_some_and(|existing| !existing.is_null_or_undefined())
        {
            continue;
        }
        let _ =
            wrapper.define_own_property(scope, key.into(), value, v8::PropertyAttribute::DONT_ENUM);
    }
}

pub(crate) fn install_collection_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "NodeList" => {
            assert!(
                template
                    .instance_template(scope)
                    .set_internal_field_count(4)
            );
            NodeListPrototypeMembersDeclaration::initialize_prototype_template(scope, prototype)
        }
        "HTMLCollection" => {
            assert!(
                template
                    .instance_template(scope)
                    .set_internal_field_count(4)
            );
            HtmlCollectionPrototypeMembersDeclaration::initialize_prototype_template(
                scope, prototype,
            )
        }
        "HTMLFormControlsCollection" => {
            templates::install_live(template.instance_template(scope));
            FormControlsCollectionPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            )
        }
        "HTMLOptionsCollection" => {
            templates::install_live(template.instance_template(scope));
            OptionsCollectionPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "RadioNodeList" => {
            templates::install_live(template.instance_template(scope));
            RadioNodeListPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "HTMLAllCollection" => {
            let instance = template.instance_template(scope);
            templates::install_live(instance);
            // Only document.all is callable and has [[IsHTMLDDA]].
            instance.mark_as_undetectable();
            instance
                .set_call_as_function_handler_with_data(html_all_collection_item_callback, None);
            HtmlAllCollectionPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

fn collection_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(length) = native_collection_length(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(length);
}

fn native_collection_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(length) = static_collection_length_from_internal_field(scope, object) {
        return Some(length);
    }
    let (runtime_ptr, descriptor) = live_collection_descriptor_from_object(scope, object).ok()?;
    let length = descriptor.len(unsafe { &*runtime_ptr });
    Some(v8::Number::new(scope, length as f64).into())
}

// All snapshots, including collections from parsed documents, use the
// same slot. Only live wrappers have a shorter layout and no cached length.
pub(in crate::native_bridge) fn set_snapshot_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    length: usize,
) {
    assert!(
        wrapper.set_internal_field(
            STATIC_COLLECTION_LENGTH_INTERNAL_FIELD,
            v8::Number::new(scope, length as f64).into(),
        ),
        "static collection wrapper must expose its length field"
    );
}

pub(super) fn static_collection_length_from_internal_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    // The branded static wrapper factories store an immutable V8 Number here.
    // Reuse it instead of converting through Rust on every property read.
    // get_internal_field checks the field count; live wrappers have no slot.
    object
        .get_internal_field(scope, STATIC_COLLECTION_LENGTH_INTERNAL_FIELD)
        .and_then(|value| v8::Local::<v8::Value>::try_from(value).ok())
}
