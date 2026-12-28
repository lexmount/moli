use super::*;

unsafe extern "C" {
    fn moli_install_static_list_handlers(
        template: &v8::ObjectTemplate,
        getter: v8::IndexedPropertyGetterCallback,
        query: v8::IndexedPropertyQueryCallback,
        deleter: v8::IndexedPropertyDeleterCallback,
        enumerator: v8::IndexedPropertyEnumeratorCallback,
        descriptor: v8::IndexedPropertyDescriptorCallback,
    );
}

fn install_static_list_handlers(template: &v8::ObjectTemplate) {
    use v8::MapFnTo;
    // SAFETY: This call is synchronous and the object template is local
    // to the current isolate. All callbacks are typed V8 entry points.
    unsafe {
        moli_install_static_list_handlers(
            template,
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
    let template = v8::ObjectTemplate::new(scope);
    let _ = template.set_internal_field_count(3);
    template
}

pub(in crate::native_bridge) fn build_static_handle_node_list_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let template = v8::ObjectTemplate::new(scope);
    assert!(
        template.set_internal_field_count(4),
        "handle-backed static NodeList template must expose four internal fields"
    );
    install_static_list_handlers(&template);
    template
}

pub(in crate::native_bridge) fn build_live_collection_wrapper_template<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    live_template(
        scope,
        v8::IndexedPropertyHandlerConfiguration::new().getter(live_collection_indexed_getter),
    )
}

// This template contains only native callbacks. Cache it lazily on the
// isolate, never an instance, a prototype, a realm or a host pointer.
struct PrimaryChildTemplate(v8::Global<v8::ObjectTemplate>);

/// # Safety
/// The caller must install the primary child-list binding before publishing
/// this object. Its indexed getter relies on that exact binding type.
pub(in crate::native_bridge) unsafe fn new_primary_child_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let template = if let Some(slot) = scope.get_slot::<PrimaryChildTemplate>() {
        v8::Local::new(scope, &slot.0)
    } else {
        let template = live_template(
            scope,
            v8::IndexedPropertyHandlerConfiguration::new().getter(primary_child_indexed_getter),
        );
        let global = v8::Global::new(scope, template);
        scope.set_slot(PrimaryChildTemplate(global));
        template
    };
    template
        .new_instance(scope)
        .expect("primary child list holder")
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

fn live_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    indexed: v8::IndexedPropertyHandlerConfiguration<'s>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let template = v8::ObjectTemplate::new(scope);
    assert!(template.set_internal_field_count(2));
    template.set_indexed_property_handler(
        indexed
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
