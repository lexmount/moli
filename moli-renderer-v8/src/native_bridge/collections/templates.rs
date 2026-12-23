use super::*;

pub(super) const LIVE_COLLECTION_FIELDS: usize = 2;

// The two snapshot layouts keep the runtime in field zero and the length
// in field two. Each isolate shares its native templates across realms.
struct SnapshotTemplate<const FIELDS: usize>(v8::Global<v8::ObjectTemplate>);

fn snapshot_template<'s, const FIELDS: usize>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    configure: impl FnOnce(v8::Local<'s, v8::ObjectTemplate>),
) -> v8::Local<'s, v8::ObjectTemplate> {
    if let Some(template) = scope.get_slot::<SnapshotTemplate<FIELDS>>() {
        return v8::Local::new(scope, &template.0);
    }
    let root = v8::FunctionTemplate::new_without_callback(scope);
    let template = root.instance_template(scope);
    assert!(template.set_internal_field_count(FIELDS));
    configure(template);
    moli_webapi_declare::register_web_api_type_field_at(scope, root, 1)
        .expect("one native template per snapshot layout");
    let shared = SnapshotTemplate::<FIELDS>(v8::Global::new(scope, template));
    scope.set_slot(shared);
    template
}

pub(in crate::native_bridge) fn build_collection_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    snapshot_template::<3>(scope, |_| {})
}

pub(in crate::native_bridge) fn build_static_handle_node_list_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    snapshot_template::<4>(scope, |template| {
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
    })
}

pub(in crate::native_bridge) fn build_live_collection_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let template = v8::ObjectTemplate::new(scope);
    assert!(template.set_internal_field_count(LIVE_COLLECTION_FIELDS));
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
    template
}
