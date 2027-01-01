use super::set_wrapped_traversal_node_or_null;
use super::{
    algorithms::{IteratorDirection, traverse_node_iterator},
    identity::node_iterator_snapshot_from_object,
};
use crate::native_bridge::bridge::throw_dom_exception;

pub(super) fn node_iterator_root_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = instance.target();
    let Some(snapshot) = node_iterator_snapshot_from_object(scope, holder) else {
        rv.set_null();
        return;
    };
    set_wrapped_traversal_node_or_null(
        scope,
        &mut rv,
        snapshot.runtime_ptr,
        snapshot.state.root,
        Some(snapshot.state.root),
    );
}

pub(super) fn node_iterator_what_to_show_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = instance.target();
    let Some(snapshot) = node_iterator_snapshot_from_object(scope, holder) else {
        rv.set_null();
        return;
    };
    rv.set(v8::Number::new(scope, snapshot.state.what_to_show as f64).into());
}

pub(super) fn node_iterator_filter_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = instance.target();
    let Some(snapshot) = node_iterator_snapshot_from_object(scope, holder) else {
        rv.set_null();
        return;
    };
    let Some(filter) = snapshot.state.filter.as_ref() else {
        rv.set_null();
        return;
    };
    rv.set(filter.value(scope));
}

pub(super) fn node_iterator_reference_node_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = instance.target();
    let Some(snapshot) = node_iterator_snapshot_from_object(scope, holder) else {
        rv.set_null();
        return;
    };
    set_wrapped_traversal_node_or_null(
        scope,
        &mut rv,
        snapshot.runtime_ptr,
        snapshot.state.root,
        Some(snapshot.state.reference.node),
    );
}

pub(super) fn node_iterator_pointer_before_reference_node_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let holder = instance.target();
    let Some(snapshot) = node_iterator_snapshot_from_object(scope, holder) else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(snapshot.state.reference.pointer_before);
}

pub(super) fn node_iterator_next_node_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    traverse_callback(scope, instance.target(), rv, IteratorDirection::Forward);
}

pub(super) fn node_iterator_previous_node_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    traverse_callback(scope, instance.target(), rv, IteratorDirection::Backward);
}

fn traverse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    direction: IteratorDirection,
) {
    let Some(snapshot) = node_iterator_snapshot_from_object(scope, holder) else {
        rv.set_null();
        return;
    };
    if !unsafe { &mut *snapshot.runtime_ptr }
        .native_bridge_mut()
        .node_iterator_try_begin(snapshot.id)
    {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "NodeIterator filter recursion",
        );
        return;
    }
    let result = traverse_node_iterator(
        scope,
        snapshot.runtime_ptr,
        snapshot.id,
        &snapshot.state,
        direction,
    );
    unsafe { &mut *snapshot.runtime_ptr }
        .native_bridge_mut()
        .node_iterator_end(snapshot.id, matches!(result, Ok(Some(_))));
    let Ok(result) = result else {
        return;
    };
    set_wrapped_traversal_node_or_null(
        scope,
        &mut rv,
        snapshot.runtime_ptr,
        snapshot.state.root,
        result,
    );
}

pub(super) fn node_iterator_detach_callback(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}
