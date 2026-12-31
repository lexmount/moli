use super::*;
use moli_webapi_declare::WebApiObjectTemplate;
use std::cell::OnceCell;
use std::rc::Rc;

unsafe extern "C" {
    fn moli_clone_node_wrapper(
        isolate: v8::UnsafeRawIsolatePtr,
        boilerplate: &v8::Object,
    ) -> v8::SealedLocal<v8::Object>;
    fn moli_install_child_list_handlers(
        template: &v8::ObjectTemplate,
        getter: v8::IndexedPropertyGetterCallback,
        setter: v8::IndexedPropertySetterCallback,
        query: v8::IndexedPropertyQueryCallback,
        deleter: v8::IndexedPropertyDeleterCallback,
        enumerator: v8::IndexedPropertyEnumeratorCallback,
        definer: v8::IndexedPropertyDefinerCallback,
        descriptor: v8::IndexedPropertyDescriptorCallback,
    );
    fn moli_install_static_list_handlers(
        template: &v8::ObjectTemplate,
        iterable: bool,
        getter: v8::IndexedPropertyGetterCallback,
        query: v8::IndexedPropertyQueryCallback,
        deleter: v8::IndexedPropertyDeleterCallback,
        enumerator: v8::IndexedPropertyEnumeratorCallback,
        descriptor: v8::IndexedPropertyDescriptorCallback,
    );
}

pub(super) fn install_static_list_handlers(template: &v8::ObjectTemplate, iterable: bool) {
    use v8::MapFnTo;
    // SAFETY: This call is synchronous and the object template is local
    // to the current isolate. All callbacks are typed V8 entry points.
    unsafe {
        moli_install_static_list_handlers(
            template,
            iterable,
            static_handle_collection_indexed_getter.map_fn_to(),
            static_handle_collection_indexed_query.map_fn_to(),
            static_handle_collection_indexed_deleter.map_fn_to(),
            static_handle_collection_indexed_enumerator.map_fn_to(),
            static_handle_collection_indexed_descriptor.map_fn_to(),
        );
    }
}

pub(in crate::native_bridge) fn build_collection_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    moli_webapi_declare::web_api_object_template(scope, 4)
}

pub(in crate::native_bridge) fn build_static_handle_node_list_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let template = moli_webapi_declare::web_api_object_template(scope, 5);
    install_static_list_handlers(&template, false);
    template
}

pub(in crate::native_bridge) fn build_live_collection_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let template = moli_webapi_declare::web_api_object_template(scope, 3);
    template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(live_collection_indexed_getter)
            .setter(live_collection_indexed_setter)
            .query(live_collection_indexed_query)
            .deleter(live_collection_indexed_deleter)
            .enumerator(live_collection_indexed_enumerator)
            .definer(live_collection_indexed_definer)
            .descriptor(live_collection_indexed_descriptor),
    );
    configure_live_names(template);
    template
}

// This template contains only native callbacks. Cache it lazily on the
// isolate, never an instance, a prototype, a realm or a host pointer.
struct PrimaryChildTemplates {
    children: WebApiObjectTemplate,
    child_nodes: WebApiObjectTemplate,
    linked_children: OnceCell<LinkedTemplate>,
    linked_child_nodes: OnceCell<LinkedTemplate>,
}

// An independent constructor installs the trusted prototype at allocation.
// Never mutate the public constructor template. It can be reflected or
// subclassed, and must not produce objects with the native interceptor.
struct LinkedTemplate {
    constructor: v8::Global<v8::FunctionTemplate>,
    objects: WebApiObjectTemplate,
}

// A private binding marker scoped to the isolate. A retained document
// continues to use its list's descriptor after its native tree is exported.
struct ChildListKey(v8::Global<v8::Symbol>);

pub(in crate::native_bridge) fn has_child_list_marker(
    scope: &v8::PinScope<'_, '_>,
    field: v8::Local<'_, v8::Data>,
) -> bool {
    scope
        .get_slot::<ChildListKey>()
        .is_some_and(|key| key.0 == field)
}

// The isolate owns the symbol. Only unbound sources and their primary
// holders may carry it. It never identifies an individual list or owner.
fn mark_child_holder(scope: &mut v8::PinScope<'_, '_>, wrapper: v8::Local<'_, v8::Object>) {
    let marker = if let Some(key) = scope.get_slot::<ChildListKey>() {
        v8::Local::new(scope, &key.0)
    } else {
        let key = v8::Symbol::new(scope, None);
        let global = v8::Global::new(scope, key);
        scope.set_slot(ChildListKey(global));
        key
    };
    assert!(wrapper.set_internal_field(LIVE_COLLECTION_ID_INTERNAL_FIELD, marker.into()));
}

#[derive(Default)]
struct RealmChildTemplates {
    // A number is published only after this context owns its boilerplate.
    // Neither the isolate nor a Rust Global keeps this realm alive.
    children: OnceCell<i32>,
    child_nodes: OnceCell<i32>,
}

/// Link each private constructor only after the first wrapper has safely
/// materialized its public prototype outside all native borrows. The
/// context itself retains each unbound object, including its prototype.
pub(super) fn link_primary_child_template(scope: &mut v8::PinScope<'_, '_>, kind: CollectionKind) {
    let context = scope.get_current_context();
    let realm = context
        .get_slot::<RealmChildTemplates>()
        .unwrap_or_else(|| {
            let realm = Rc::new(RealmChildTemplates::default());
            context.set_slot(realm.clone());
            moli_v8_util::context_slots::WeakSlot::<RealmChildTemplates>::remember(scope, context);
            realm
        });
    let templates = scope
        .get_slot::<Rc<PrimaryChildTemplates>>()
        .unwrap()
        .clone();
    let (ready, shared, interface, slot) = match kind {
        CollectionKind::HtmlCollection => (
            &realm.children,
            &templates.linked_children,
            web_api_interfaces::HTMLCollection::DESCRIPTOR,
            moli_v8_util::context_slots::PRIMARY_CHILDREN_TEMPLATE,
        ),
        CollectionKind::NodeList => (
            &realm.child_nodes,
            &templates.linked_child_nodes,
            web_api_interfaces::NodeList::DESCRIPTOR,
            moli_v8_util::context_slots::PRIMARY_CHILD_NODES_TEMPLATE,
        ),
        _ => unreachable!("only fixed child lists have a private prototype binding"),
    };
    if ready.get().is_some() {
        return;
    }
    let prototype =
        crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, interface.name())
            .expect("the first holder materialized its trusted prototype");
    let linked = shared.get_or_init(|| {
        let constructor = interface.illegal_constructor_template(scope);
        let template = constructor.instance_template(scope);
        configure_primary_child_template(template);
        // The private holder needs only its view marker in field one.
        // Reserve field zero for Web IDL before allocating any instances.
        moli_webapi_declare::register_web_api_constructor(scope, interface, constructor)
            .expect("one private constructor per child-list interface");
        LinkedTemplate {
            constructor: v8::Global::new(scope, constructor),
            objects: WebApiObjectTemplate::new(v8::Global::new(scope, template), interface),
        }
    });
    let constructor = v8::Local::new(scope, &linked.constructor)
        .get_function(scope)
        .expect("private child constructor");
    let mut property = v8::PropertyDescriptor::new_from_value_writable(prototype.into(), false);
    property.set_enumerable(false);
    property.set_configurable(false);
    let key = crate::util::v8str(scope, "prototype");
    assert_eq!(
        constructor.define_property(scope, key.into(), &property),
        Some(true)
    );
    // Copy only the Web IDL type and isolate marker. Neither this source
    // nor another holder can share the first wrapper's traced view.
    let source = linked
        .objects
        .new_instance(scope)
        .expect("unbound child holder");
    assert!(source.is_api_wrapper());
    mark_child_holder(scope, source);
    context.set_embedder_data(slot, source.into());
    assert!(ready.set(slot).is_ok());
}

/// # Safety
/// The caller must install the primary child-list binding before publishing
/// this object. Its indexed getter relies on that exact binding type.
/// The supplied context must be the currently entered one.
pub(in crate::native_bridge) unsafe fn new_primary_child_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Context>,
    kind: LiveCollectionQueryKind,
) -> (v8::Local<'s, v8::Object>, bool) {
    debug_assert_eq!(context, scope.get_current_context());
    if let Some(realm) =
        moli_v8_util::context_slots::WeakSlot::<RealmChildTemplates>::get(scope, context)
    {
        let ready = match kind {
            LiveCollectionQueryKind::Children => realm.children.get(),
            LiveCollectionQueryKind::ChildNodes => realm.child_nodes.get(),
            _ => unreachable!("only fixed children use this holder"),
        };
        if let Some(&slot) = ready {
            let value = context
                .get_embedder_data(scope, slot)
                .expect("initialized child template");
            let source =
                v8::Local::<v8::Object>::try_from(value).expect("child template is an object");
            // SAFETY: The active context owns this unbound API object.
            // Its indexed and named handlers live on the immutable map.
            // Each clone starts with the marker and no native pointer.
            // The caller installs its CHILD_LIST_TAG before publication.
            let isolate = unsafe { scope.as_raw_isolate_ptr() };
            let holder = unsafe { scope.unseal(moli_clone_node_wrapper(isolate, &source)) };
            debug_assert!(has_child_list_marker(
                scope,
                holder
                    .get_internal_field(scope, LIVE_COLLECTION_ID_INTERNAL_FIELD)
                    .unwrap()
            ));
            return (holder, true);
        }
    }
    let templates = if let Some(slot) = scope.get_slot::<Rc<PrimaryChildTemplates>>() {
        slot.clone()
    } else {
        let template = moli_webapi_declare::web_api_object_template(scope, 2);
        configure_primary_child_template(template);
        // Both types have the same native layout and interceptors. Their
        // Web IDL brands belong to this isolate, their prototypes to the
        // creation or receiver realm selected by the caller.
        let templates = Rc::new(PrimaryChildTemplates {
            linked_children: OnceCell::new(),
            linked_child_nodes: OnceCell::new(),
            children: WebApiObjectTemplate::new(
                v8::Global::new(scope, template),
                web_api_interfaces::HTMLCollection::DESCRIPTOR,
            ),
            child_nodes: WebApiObjectTemplate::new(
                v8::Global::new(scope, template),
                web_api_interfaces::NodeList::DESCRIPTOR,
            ),
        });
        scope.set_slot(templates.clone());
        templates
    };
    let factory = match kind {
        LiveCollectionQueryKind::Children => &templates.children,
        LiveCollectionQueryKind::ChildNodes => &templates.child_nodes,
        _ => unreachable!("only fixed child lists have this template"),
    };
    let holder = factory
        .new_instance(scope)
        .expect("primary child list holder");
    mark_child_holder(scope, holder);
    (holder, false)
}

fn primary_child_indexed_getter(
    scope: &mut v8::PinScope<'_, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    use crate::native_bridge::node::RelatedNode;

    let holder = args.holder();
    if holder.get_creation_context(scope) == Some(scope.get_current_context())
        // An adopted list still has its original holder, but reads must
        // follow the replacement backend in the destination realm.
        && live_view_backend(scope, holder).is_none()
        // SAFETY: This getter belongs exclusively to the template above.
        // The holder is the interceptor object even through a Proxy or a
        // prototype chain. The factory binds the view before publication.
        && let Some((runtime, child)) =
            unsafe { PageScriptHost::primary_child_from_holder(scope, holder, index as usize) }
    {
        match child {
            RelatedNode::Null => return v8::Intercepted::kNo,
            RelatedNode::Wrapper(wrapper) => rv.set(wrapper.into()),
            RelatedNode::Handle(handle) => {
                // No native borrow crosses a possibly reentrant wrap.
                let Some(value) = wrapped_handle_value(scope, runtime, handle) else {
                    return v8::Intercepted::kNo;
                };
                rv.set(value);
            }
        }
        return v8::Intercepted::kYes;
    }
    // Cross-realm and retired lists retain the ordinary descriptor path.
    live_collection_indexed_getter(scope, index, args, rv)
}

fn configure_primary_child_template(template: v8::Local<'_, v8::ObjectTemplate>) {
    use v8::MapFnTo;
    assert!(template.set_internal_field_count(2));
    // SAFETY: These callbacks are the regular live handlers with the typed
    // child getter and a search that requires the same private binding.
    unsafe {
        moli_install_child_list_handlers(
            &template,
            primary_child_indexed_getter.map_fn_to(),
            live_collection_indexed_setter.map_fn_to(),
            live_collection_indexed_query.map_fn_to(),
            live_collection_indexed_deleter.map_fn_to(),
            live_collection_indexed_enumerator.map_fn_to(),
            live_collection_indexed_definer.map_fn_to(),
            live_collection_indexed_descriptor.map_fn_to(),
        );
    }
    configure_live_names(template);
}

fn configure_live_names(template: v8::Local<'_, v8::ObjectTemplate>) {
    template.set_named_property_handler(
        v8::NamedPropertyHandlerConfiguration::new()
            .getter(live_collection_named_getter)
            .setter(live_collection_named_setter)
            .query(live_collection_named_query)
            .deleter(live_collection_named_deleter)
            .enumerator(live_collection_named_enumerator)
            .definer(live_collection_named_definer)
            .descriptor(live_collection_named_descriptor)
            .flags(
                v8::PropertyHandlerFlags::NON_MASKING
                    | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
            ),
    );
}
