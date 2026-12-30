use super::*;
use crate::native_bridge::element::element_attribute_for_object;
use crate::util::throw_type_error;
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

// Detached collections do not have the native snapshot fields.
pub(in crate::native_bridge) const STATIC_COLLECTION_LENGTH_SLOT: &str =
    "__lmStaticCollectionLength";
// Only live collections set this field. Snapshots leave it undefined.
pub(super) const LIVE_COLLECTION_ID_INTERNAL_FIELD: usize = 1;
const STATIC_COLLECTION_LENGTH_INTERNAL_FIELD: usize = 3;
// Only the indexed static template has this field. Its immutable length
// distinguishes no payload, one node index, and a registered slice ID.
pub(super) const STATIC_NODE_LIST_PAYLOAD_FIELD: usize = 4;
const STATIC_HANDLE_NODE_LIST_EAGER_LIMIT: usize = 1_000;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptionsCollection, enumerable)]
struct OptionsCollectionPrototypeDeclaration {
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),

    #[webapi(
        accessor_property,
        resolved_getter = collection_length_getter,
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
#[webapi(interface = web_api_interfaces::RadioNodeList, enumerable)]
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
#[webapi(interface = web_api_interfaces::HTMLCollection)]
struct HtmlCollectionPrototypeMembersDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        resolved_getter = collection_length_getter
    )]
    length: (),

    #[webapi(
        method,
        length = 1,
        enumerable,
        resolved_callback = html_collection_item_callback
    )]
    item: (),

    #[webapi(
        method,
        length = 1,
        enumerable,
        resolved_callback = collection_named_item_callback
    )]
    named_item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::NodeList)]
struct NodeListPrototypeMembersDeclaration {
    #[webapi(method, length = 1, enumerable, resolved_callback = node_list_item_callback)]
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
#[webapi(interface = web_api_interfaces::HTMLFormControlsCollection)]
struct FormControlsCollectionPrototypeDeclaration {
    #[webapi(method, length = 1, enumerable, resolved_callback = form_controls_named_item_callback)]
    named_item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLAllCollection)]
struct HtmlAllCollectionPrototypeDeclaration {
    #[webapi(accessor_property, enumerable, resolved_getter = collection_length_getter)]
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
    let wrapper = if matches!(kind, CollectionKind::NodeList) {
        static_node_list_template(scope).new_instance(scope)
    } else {
        let host = unsafe { &mut *runtime_ptr };
        host.native_bridge_mut()
            .collection_wrapper_template()
            .new_instance(scope)
    }
    .expect("failed to instantiate static collection wrapper");
    let runtime_external = v8::External::new(scope, runtime_ptr as *mut c_void);
    assert!(
        wrapper.set_internal_field(
            crate::native_bridge::WRAPPER_HOST_FIELD,
            runtime_external.into()
        ),
        "static collection wrapper must expose its runtime field"
    );
    set_collection_prototype(scope, wrapper, kind);

    let length = items.len();
    assert!(
        wrapper.set_internal_field(
            STATIC_COLLECTION_LENGTH_INTERNAL_FIELD,
            v8::Number::new(scope, length as f64).into(),
        ),
        "static collection wrapper must expose its length field"
    );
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
    let template = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .static_handle_node_list_wrapper_template();
    let wrapper = template
        .new_instance(scope)
        .expect("failed to instantiate handle-backed static NodeList wrapper");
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
    assert!(wrapper.set_internal_field(
        STATIC_COLLECTION_LENGTH_INTERNAL_FIELD,
        v8::Number::new(scope, length as f64).into(),
    ));
    assert!(wrapper.set_internal_field(
        STATIC_NODE_LIST_PAYLOAD_FIELD,
        v8::Integer::new_from_unsigned(scope, payload).into(),
    ));
    set_collection_prototype(scope, wrapper, CollectionKind::NodeList);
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

/// Collection getters can return a fresh JS object for a shared native query.
/// The form's own named properties still use the realm cache above.
pub(super) fn new_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
) -> v8::Local<'s, v8::Object> {
    let kind = descriptor.collection_kind;
    let collection_id = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .register_live_collection(descriptor);
    instantiate_live_collection_wrapper(scope, runtime_ptr, collection_id, kind)
}

fn instantiate_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    collection_id: u32,
    collection_kind: CollectionKind,
) -> v8::Local<'s, v8::Object> {
    let wrapper = if collection_kind == CollectionKind::HtmlAllCollection {
        // Only document.all is callable and has [[IsHTMLDDA]]. Keep these flags
        // off the template shared by ordinary live collections.
        let template = build_live_collection_wrapper_template(scope);
        template.mark_as_undetectable();
        template.set_call_as_function_handler_with_data(html_all_collection_item_callback, None);
        template.new_instance(scope)
    } else {
        unsafe { &mut *runtime_ptr }
            .native_bridge_mut()
            .live_collection_wrapper_template()
            .new_instance(scope)
    }
    .expect("failed to instantiate live collection wrapper");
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
    set_collection_prototype(scope, wrapper, collection_kind);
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

fn set_collection_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    kind: CollectionKind,
) {
    initialize_collection_identity(scope, wrapper, kind);
    let prototype_name = collection_interface_name(kind);
    set_named_constructor_prototype(scope, wrapper, prototype_name);
}

pub(crate) fn install_collection_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "NodeList" => {
            let getter = v8::FunctionTemplate::builder(node_list_length_getter)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope);
            getter.set_class_name(v8_string(scope, "get length").unwrap());
            let name = v8_string(scope, "length").unwrap();
            prototype.set_accessor_property(
                name.into(),
                Some(getter),
                None,
                v8::PropertyAttribute::NONE,
            );
            NodeListPrototypeMembersDeclaration::initialize_prototype_template(scope, prototype)
        }
        "HTMLCollection" => {
            HtmlCollectionPrototypeMembersDeclaration::initialize_prototype_template(
                scope, prototype,
            )
        }
        "HTMLFormControlsCollection" => {
            FormControlsCollectionPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            )
        }
        "HTMLOptionsCollection" => {
            OptionsCollectionPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "RadioNodeList" => {
            RadioNodeListPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "HTMLAllCollection" => {
            HtmlAllCollectionPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

// Only eager static NodeLists use this private template. Its identity survives
// JS prototype changes and never depends on an observable property.
struct StaticNodeListTemplate(v8::Global<v8::FunctionTemplate>);

fn static_node_list_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    if let Some(template) = scope.get_slot::<StaticNodeListTemplate>() {
        return v8::Local::new(scope, &template.0).instance_template(scope);
    }
    let template =
        v8::FunctionTemplate::new(scope, moli_webapi_declare::illegal_constructor_callback);
    let instance = template.instance_template(scope);
    assert!(instance.set_internal_field_count(STATIC_COLLECTION_LENGTH_INTERNAL_FIELD + 1));
    moli_webapi_declare::register_web_api_type_field(scope, template)
        .expect("static NodeList template");
    let cached = v8::Global::new(scope, template);
    scope.set_slot(StaticNodeListTemplate(cached));
    instance
}

fn node_list_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if moli_v8_util::js::is_stopping(scope) {
        return;
    }
    let object = args.this();
    // The template check and immutable field read cannot run script. Live,
    // handle-backed and detached lists use the full receiver and getter path.
    if let Some(template) = scope.get_slot::<StaticNodeListTemplate>()
        && v8::Local::new(scope, &template.0).has_instance(object.into())
        && let Some(length) = static_collection_length_from_internal_field(scope, object)
        && length.is_number()
    {
        rv.set(length);
        return;
    }
    moli_v8_util::js::invoke_native(scope, |scope| {
        let Some(instance) =
            web_api_interfaces::NodeList::DESCRIPTOR.resolve_instance(scope, object)
        else {
            return throw_type_error(scope, "Illegal invocation");
        };
        collection_length_getter(scope, instance, args, rv);
    });
}

fn collection_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(length) = native_collection_length(scope, instance.target()) else {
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
    let length = if let Ok((runtime_ptr, descriptor)) =
        live_collection_descriptor_from_object(scope, object)
    {
        descriptor.len(unsafe { &*runtime_ptr })
    } else {
        get_private_value(scope, object, STATIC_COLLECTION_LENGTH_SLOT)
            .and_then(|value| value.number_value(scope))
            .filter(|value| value.is_finite() && *value >= 0.0)? as usize
    };
    Some(v8::Number::new(scope, length as f64).into())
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
