use super::*;
use crate::context_bootstrap::IntrinsicInterface;
use moli_webapi_declare::{WebApiInterfaceDescriptor, WebApiObjectTemplate, WebApiPayload};
use std::{cell::OnceCell, rc::Rc};

pub(super) fn install_live(template: v8::Local<'_, v8::ObjectTemplate>) {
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

// Interceptors belong to a V8 constructor. Keep the ordinary snapshot
// template free of interceptors so indexing small lists stays a direct load.
// Each other layout gets a private child of the same public interface.
#[derive(Default)]
struct CollectionTemplates {
    live_nodes: OnceCell<WebApiObjectTemplate>,
    live_elements: OnceCell<WebApiObjectTemplate>,
    handle_nodes: OnceCell<WebApiObjectTemplate>,
    detached_nodes: OnceCell<WebApiObjectTemplate>,
}

fn variant<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: WebApiInterfaceDescriptor,
    layout: WebApiPayload,
    slot: fn(&CollectionTemplates) -> &OnceCell<WebApiObjectTemplate>,
    configure: impl FnOnce(v8::Local<'_, v8::ObjectTemplate>),
) -> v8::Local<'s, v8::Object> {
    let templates = scope
        .get_slot::<Rc<CollectionTemplates>>()
        .cloned()
        .unwrap_or_else(|| {
            let templates = Rc::new(CollectionTemplates::default());
            scope.set_slot(templates.clone());
            templates
        });
    let objects = slot(&templates).get_or_init(|| {
        v8::scope!(let scope, scope);
        let (parent, _) = IntrinsicInterface::constructor_template(scope, interface.name())
            .expect("collection interface template must be available");
        let instance = layout
            .private_template(scope, interface, parent)
            .expect("collection variant");
        configure(instance);
        WebApiObjectTemplate::new(v8::Global::new(scope, instance), interface)
    });
    let wrapper = objects
        .new_instance(scope)
        .expect("failed to allocate collection variant");
    // Do not expose the private child prototype to script.
    set_named_constructor_prototype(scope, wrapper, interface.name());
    wrapper
}

pub(super) fn live<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: CollectionKind,
) -> v8::Local<'s, v8::Object> {
    let interface = collection_interface(kind);
    match kind {
        CollectionKind::NodeList => variant(
            scope,
            interface,
            builders::LIVE_FIELDS,
            |t| &t.live_nodes,
            install_live,
        ),
        CollectionKind::HtmlCollection => variant(
            scope,
            interface,
            builders::LIVE_FIELDS,
            |t| &t.live_elements,
            install_live,
        ),
        _ => interface
            .new_instance(scope)
            .expect("failed to allocate live collection"),
    }
}

pub(super) fn handle_node_list<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    variant(
        scope,
        web_api_interfaces::NodeList::DESCRIPTOR,
        builders::SNAPSHOT_FIELDS,
        |t| &t.handle_nodes,
        |template| {
            template.set_indexed_property_handler(
                v8::IndexedPropertyHandlerConfiguration::new()
                    .getter(static_handle_collection_indexed_getter)
                    .setter(static_handle_collection_indexed_setter)
                    .query(static_handle_collection_indexed_query)
                    .deleter(static_handle_collection_indexed_deleter)
                    .enumerator(static_handle_collection_indexed_enumerator)
                    .definer(static_handle_collection_indexed_definer)
                    .descriptor(static_handle_collection_indexed_descriptor),
            );
        },
    )
}

pub(in crate::native_bridge) fn detached_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    configure: impl FnOnce(v8::Local<'_, v8::ObjectTemplate>),
) -> v8::Local<'s, v8::Object> {
    variant(
        scope,
        web_api_interfaces::NodeList::DESCRIPTOR,
        builders::SNAPSHOT_FIELDS,
        |t| &t.detached_nodes,
        configure,
    )
}
