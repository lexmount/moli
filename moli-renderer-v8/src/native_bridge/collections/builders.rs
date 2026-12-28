use super::*;
use crate::native_bridge::element::element_attribute_for_object;
use crate::native_bridge::node::node_collection_context;
use crate::util::throw_type_error;
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

// Detached collections do not have the native snapshot fields.
pub(in crate::native_bridge) const STATIC_COLLECTION_LENGTH_SLOT: &str =
    "__lmStaticCollectionLength";
// Live collections store their descriptor or child-view identity here.
// Traced static queries may reuse this field for a primary-world marker.
pub(in crate::native_bridge) const LIVE_COLLECTION_ID_INTERNAL_FIELD: usize = 1;
const STATIC_COLLECTION_LENGTH_INTERNAL_FIELD: usize = 3;
// The indexed static template stores a traced-query symbol, a numeric
// snapshot ID, or the dense array of an eagerly resolved foreign result.
pub(in crate::native_bridge) const STATIC_NODE_LIST_PAYLOAD_FIELD: usize = 4;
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
    #[webapi(accessor_property, enumerable, resolved_getter = collection_length_getter)]
    length: (),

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

/// A repeated query can pass canonical wrappers straight from the tree
/// to the JS list without reconstructing any of its members from IDs.
/// Keep IDs for lazy large snapshots and for a cold or mixed result. If
/// materialization could run script, finish matching the whole tree first.
pub(in crate::native_bridge) fn query_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    receiver: v8::Local<'s, v8::Object>,
    root: DomHandle,
    selector: &str,
) -> Result<Option<v8::Local<'s, v8::Object>>, moli_selector::SelectorError> {
    let Some(context) = node_collection_context(scope, runtime_ptr, receiver) else {
        // An invalid receiver realm still observes selector syntax errors.
        unsafe { &*runtime_ptr }.visit_selector_all(Some(root), selector, &mut |_| {})?;
        return Ok(None);
    };
    let prototype = (context.owner != context.receiver).then_some(context.receiver);
    let list = if context.owner == scope.get_current_context() {
        query_in_realm(scope, runtime_ptr, root, selector, prototype)?
    } else {
        let scope = &mut v8::ContextScope::new(scope, context.owner);
        query_in_realm(scope, runtime_ptr, root, selector, prototype)?
    };
    Ok(Some(list))
}

fn query_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    root: DomHandle,
    selector: &str,
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> Result<v8::Local<'s, v8::Object>, moli_selector::SelectorError> {
    if unsafe { &*runtime_ptr }.can_trace_static_query(scope) {
        let mut wrapper = new_query_node_list(scope, runtime_ptr, prototype.is_none());
        if wrapper.is_api_wrapper() {
            let (length, key) =
                unsafe { &*runtime_ptr }.bind_static_query(scope, &mut wrapper, root, selector)?;
            return Ok(finish_static_node_list(
                scope,
                runtime_ptr,
                wrapper,
                length,
                key.into(),
                prototype,
            ));
        }
    }
    let handles = unsafe { &*runtime_ptr }.query_selector_all(Some(root), selector)?;
    Ok(build_node_list_from_handles(
        scope,
        runtime_ptr,
        &handles,
        prototype,
    ))
}

/// Build a static NodeList wrapper from a slice of DOM handles.
fn build_node_list_from_handles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handles: &[DomHandle],
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> v8::Local<'s, v8::Object> {
    if handles.len() <= STATIC_HANDLE_NODE_LIST_EAGER_LIMIT {
        let values = handles
            .iter()
            .copied()
            .map(|handle| {
                collection_member_value(scope, runtime_ptr, handle).unwrap_or_else(|| {
                    panic!("failed to materialize static NodeList handle `{handle:?}`")
                })
            })
            .collect::<Vec<_>>();
        // Keep the receiver world's actual wrappers. A cross-Page adoption
        // can replace their native identities even before the first read.
        // The private, fully populated array is the only copy. Use the
        // regular indexed handlers, never a public Set during construction.
        let members = v8::Array::new_with_elements(scope, &values);
        let wrapper = new_static_node_list(scope, runtime_ptr);
        return finish_static_node_list(
            scope,
            runtime_ptr,
            wrapper,
            values.len(),
            members.into(),
            prototype,
        );
    }
    build_static_handle_node_list_in_realm(scope, runtime_ptr, Some(&handles.into()), prototype)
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
    let descriptor = node_collection_descriptor(
        runtime_ptr,
        root,
        collection_kind,
        query_kind,
        query,
        include_root,
    );
    build_live_collection_wrapper(scope, runtime_ptr, descriptor)
}

/// Keep the receiver's JS realm separate from the Page that owns the native
/// root. A node adopted by another Page still has its original JS identity.
pub(in crate::native_bridge) fn build_live_collection_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    (runtime_ptr, root): (*mut PageScriptHost, DomHandle),
    collection_kind: CollectionKind,
    query_kind: LiveCollectionQueryKind,
    query: Option<String>,
    include_root: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let descriptor = node_collection_descriptor(
        runtime_ptr,
        root,
        collection_kind,
        query_kind,
        query,
        include_root,
    );
    build_live_collection_wrapper_for_receiver(scope, runtime_ptr, receiver, descriptor)
}

fn node_collection_descriptor(
    runtime_ptr: *mut PageScriptHost,
    root: DomHandle,
    collection_kind: CollectionKind,
    query_kind: LiveCollectionQueryKind,
    query: Option<String>,
    include_root: bool,
) -> LiveCollectionDescriptor {
    let tag_name_html_document = (query_kind == LiveCollectionQueryKind::TagName).then(|| {
        unsafe { &*runtime_ptr }
            .dom_host()
            .node_document_is_html_document(root)
            .unwrap_or(false)
    });
    LiveCollectionDescriptor {
        collection_kind,
        query_kind,
        root,
        query,
        include_root,
        tag_name_html_document,
        resolution_cache: Default::default(),
    }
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
    build_local_collection_wrapper(scope, runtime_ptr, &items, kind, None)
}

// A synchronous query already returns locals in this handle scope. Keep
// them rooted there until the snapshot and indexed properties are installed.
fn build_local_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    items: &[v8::Local<'s, v8::Value>],
    kind: CollectionKind,
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> v8::Local<'s, v8::Object> {
    let template = {
        let host = unsafe { &mut *runtime_ptr };
        host.native_bridge_mut().collection_wrapper_template()
    };
    let wrapper = template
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
    set_collection_prototype(scope, wrapper, kind, prototype);

    let length = items.len();
    assert!(
        wrapper.set_internal_field(
            STATIC_COLLECTION_LENGTH_INTERNAL_FIELD,
            v8::Number::new(scope, length as f64).into(),
        ),
        "static collection wrapper must expose its length field"
    );
    store_collection_snapshot(scope, wrapper, items);
    for (index, item) in items.iter().copied().enumerate() {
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

fn new_query_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    same_realm: bool,
) -> v8::Local<'s, v8::Object> {
    use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup, lookup_web_api_intrinsic};
    // Resolve the trusted constructor before walking the tree. A list
    // with a foreign prototype uses the plain indexed template.
    if same_realm
        && let WebApiIntrinsicLookup::Managed(Some(instance)) =
            lookup_web_api_intrinsic(scope, "NodeList", WebApiIntrinsicKind::Instance)
    {
        return instance;
    }
    new_static_node_list(scope, runtime_ptr)
}

fn new_static_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
) -> v8::Local<'s, v8::Object> {
    // SAFETY: The current call retains the source host.
    unsafe { &*runtime_ptr }
        .native_bridge()
        .bindings
        .new_static_node_list(scope)
}

pub(crate) fn build_static_handle_node_list_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handles: Option<&std::sync::Arc<[DomHandle]>>,
) -> v8::Local<'s, v8::Object> {
    build_static_handle_node_list_in_realm(scope, runtime_ptr, handles, None)
}

fn build_static_handle_node_list_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handles: Option<&std::sync::Arc<[DomHandle]>>,
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> v8::Local<'s, v8::Object> {
    let wrapper = new_static_node_list(scope, runtime_ptr);
    let length = handles.map_or(0, |nodes| nodes.len());
    let host = unsafe { &mut *runtime_ptr };
    let traced = handles
        .filter(|nodes| !nodes.is_empty())
        .is_some_and(|nodes| {
            let main_realm = Some(scope.get_current_context()) == host.page_default_context(scope);
            host.native_bridge()
                .identity
                .bind_static_list(scope, wrapper, nodes, main_realm)
        });
    let payload = match handles.filter(|nodes| !nodes.is_empty()) {
        None => 0,
        Some(nodes) if length == 1 => {
            if !traced {
                host.native_bridge_mut()
                    .identity
                    .register_singleton_list(scope, wrapper, nodes[0]);
            }
            nodes[0].index_u32()
        }
        Some(nodes) => {
            let store = host.native_bridge().static_handle_collection_store();
            let id = store.borrow_mut().register(nodes.clone(), traced);
            crate::v8_finalizer::track_context_owned_v8_finalizer(scope, wrapper, move || {
                store.borrow_mut().remove(id);
            });
            id
        }
    };
    let payload = v8::Integer::new_from_unsigned(scope, payload);
    finish_static_node_list(
        scope,
        runtime_ptr,
        wrapper,
        length,
        payload.into(),
        prototype,
    )
}

fn finish_static_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    wrapper: v8::Local<'s, v8::Object>,
    length: usize,
    payload: v8::Local<'s, v8::Data>,
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> v8::Local<'s, v8::Object> {
    let runtime_external = v8::External::new(scope, runtime_ptr as *mut c_void);
    assert!(wrapper.set_internal_field(
        crate::native_bridge::WRAPPER_HOST_FIELD,
        runtime_external.into()
    ));
    assert!(wrapper.set_internal_field(
        STATIC_COLLECTION_LENGTH_INTERNAL_FIELD,
        v8::Number::new(scope, length as f64).into(),
    ));
    assert!(wrapper.set_internal_field(STATIC_NODE_LIST_PAYLOAD_FIELD, payload));
    set_collection_prototype(scope, wrapper, CollectionKind::NodeList, prototype);
    wrapper
}

/// Build a live-resolving NodeList or HTMLCollection V8 object (queries DOM on each access).
pub(in crate::native_bridge) fn build_live_collection_wrapper_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    receiver: v8::Local<'_, v8::Object>,
    descriptor: LiveCollectionDescriptor,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = node_collection_context(scope, runtime_ptr, receiver)?;
    let prototype = (context.owner != context.receiver).then_some(context.receiver);
    if context.owner == scope.get_current_context() {
        return Some(build_live_collection_in_realm(
            scope,
            runtime_ptr,
            descriptor,
            prototype,
        ));
    }
    let scope = &mut v8::ContextScope::new(scope, context.owner);
    Some(build_live_collection_in_realm(
        scope,
        runtime_ptr,
        descriptor,
        prototype,
    ))
}

/// Build a live collection in the current realm, preserving that realm's cache.
pub(in crate::native_bridge) fn build_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
) -> v8::Local<'s, v8::Object> {
    build_live_collection_in_realm(scope, runtime_ptr, descriptor, None)
}

fn build_live_collection_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> v8::Local<'s, v8::Object> {
    if let Some(wrapper) = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .cached_live_collection_wrapper(scope, &descriptor)
    {
        return live_view_identity(scope, wrapper).unwrap_or(wrapper);
    }
    instantiate_live_collection_wrapper(scope, runtime_ptr, descriptor, true, prototype)
}

/// Fresh named results still keep their owner alive. The owner does not
/// retain an unbounded list of results for which identity is not promised.
pub(super) fn new_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
) -> v8::Local<'s, v8::Object> {
    instantiate_live_collection_wrapper(scope, runtime_ptr, descriptor, false, None)
}

fn instantiate_live_collection_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    descriptor: LiveCollectionDescriptor,
    cached: bool,
    prototype: Option<v8::Local<'s, v8::Context>>,
) -> v8::Local<'s, v8::Object> {
    let collection_kind = descriptor.collection_kind;
    let host = unsafe { &*runtime_ptr };
    let main_realm = host.is_page_default_context(scope.get_current_context());
    let child = if cached && main_realm {
        host.new_primary_child_list(scope, descriptor)
    } else {
        Err(descriptor)
    };
    let descriptor = match child {
        Ok((wrapper, linked)) => {
            if prototype.is_some() {
                set_branded_collection_prototype(scope, wrapper, collection_kind, prototype);
            } else if !linked {
                finish_primary_child_list(scope, wrapper, collection_kind);
            }
            return wrapper;
        }
        Err(descriptor) => descriptor,
    };
    let wrapper = if collection_kind == CollectionKind::HtmlAllCollection {
        // Only document.all is callable and has [[IsHTMLDDA]].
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
    let binding = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .register_live_collection(scope, descriptor, wrapper, cached, main_realm);
    let runtime_external = v8::External::new(scope, runtime_ptr as *mut c_void);
    assert!(
        wrapper.set_internal_field(
            crate::native_bridge::WRAPPER_HOST_FIELD,
            runtime_external.into()
        ),
        "live collection wrapper must expose its runtime field"
    );
    assert!(
        wrapper.set_internal_field(LIVE_COLLECTION_ID_INTERNAL_FIELD, binding),
        "live collection wrapper must expose its native binding"
    );
    set_collection_prototype(scope, wrapper, collection_kind, prototype);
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
    prototype: Option<v8::Local<'s, v8::Context>>,
) {
    initialize_collection_identity(scope, wrapper, kind);
    set_branded_collection_prototype(scope, wrapper, kind, prototype);
}

/// Called after releasing all native borrows on a fresh primary list.
pub(in crate::native_bridge) fn finish_primary_child_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    kind: CollectionKind,
) {
    set_branded_collection_prototype(scope, wrapper, kind, None);
    super::templates::link_primary_child_template(scope, kind);
}

fn set_branded_collection_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    kind: CollectionKind,
    prototype: Option<v8::Local<'s, v8::Context>>,
) {
    let prototype_name = collection_interface_name(kind);
    // Install the receiver's trusted intrinsic only during creation. A cache
    // hit must preserve any user changes to the collection's prototype.
    if let Some(context) = prototype {
        let scope = &mut v8::ContextScope::new(scope, context);
        set_named_constructor_prototype(scope, wrapper, prototype_name);
    } else {
        set_named_constructor_prototype(scope, wrapper, prototype_name);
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
            NodeListPrototypeMembersDeclaration::initialize_prototype_template(scope, prototype);
            // The built-in iterator and length getter must belong to this
            // exact constructor template for V8's iteration guards.
            let instance = template.instance_template(scope);
            // A private property would add an own descriptor and disable
            // V8's guarded IterableToList specialization.
            assert!(instance.set_internal_field_count(5));
            super::templates::install_static_list_handlers(&instance, true);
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
        descriptor.resolve(unsafe { &*runtime_ptr }).len()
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
