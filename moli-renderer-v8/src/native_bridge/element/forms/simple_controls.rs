use super::super::reflection::ElementReflectionInterface;
use super::*;
use crate::dom::native::DomStringValue;
use crate::native_bridge::document::{
    detached_element_local_name, detached_form_owner_object, detached_native_handle_for_runtime,
    detached_native_object_for_handle, detached_parent_node_object,
};
use crate::native_bridge::element::{html_element_getter_receiver, html_element_setter_receiver};
use crate::native_bridge::set_wrapped_handle_or_null_for_receiver;
use crate::util::v8_string_from_utf16_units;
use moli_dom::forms::{
    MeterElementValues, ProgressElementValues, meter_element_values, progress_element_values,
};

fn button_getter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    html_element_getter_receiver(scope, receiver, "HTMLButtonElement", member, "button")
}

fn button_setter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    html_element_setter_receiver(scope, receiver, "HTMLButtonElement", member, "button")
}

fn button_string_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    attribute: &str,
    property: &'static str,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, receiver, property) else {
        rv.set_empty_string();
        return;
    };
    let value = element_attribute(unsafe { &*runtime_ptr }, handle, attribute).unwrap_or_default();
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

fn set_button_dom_string_attribute_on_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    attribute: &str,
    value: v8::Local<'s, v8::Value>,
    property: &'static str,
) {
    let Some((runtime_ptr, handle)) = button_setter_receiver(scope, receiver, property) else {
        return;
    };
    let Some(value) =
        form_dom_string_property_value(scope, value, "HTMLButtonElement", property, false)
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, attribute, &value);
}

fn button_boolean_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    attribute: &str,
    property: &'static str,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, receiver, property) else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(
        unsafe { &*runtime_ptr }
            .dom_host()
            .has_attribute(handle, attribute),
    );
}

fn set_button_boolean_attribute_on_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    attribute: &str,
    value: v8::Local<'s, v8::Value>,
    property: &'static str,
) {
    let Some((runtime_ptr, handle)) = button_setter_receiver(scope, receiver, property) else {
        return;
    };
    set_reflected_boolean_attribute(
        scope,
        runtime_ptr,
        handle,
        attribute,
        value.boolean_value(scope),
    );
}

fn fieldset_getter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    html_element_getter_receiver(scope, receiver, "HTMLFieldSetElement", member, "fieldset")
}

fn fieldset_setter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    html_element_setter_receiver(scope, receiver, "HTMLFieldSetElement", member, "fieldset")
}

fn meter_getter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    html_element_getter_receiver(scope, receiver, "HTMLMeterElement", member, "meter")
}

fn progress_getter_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    html_element_getter_receiver(scope, receiver, "HTMLProgressElement", member, "progress")
}

pub(in crate::native_bridge) fn datalist_options_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        LiveCollectionQueryKind::TagName,
        Some("option".to_owned()),
        false,
    );
    rv.set(collection.into());
}

pub(in crate::native_bridge) fn legend_form_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(fieldset) = detached_legend_fieldset_object(scope, args.this()) {
        match detached_form_owner_object(scope, fieldset) {
            Some(form) => rv.set(form.into()),
            None => rv.set_null(),
        }
        return;
    }
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        set_wrapped_node_or_null(scope, &mut rv, std::ptr::null_mut(), None);
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let form = legend_fieldset_ancestor(runtime, handle)
        .and_then(|fieldset| runtime.dom_host().form_control_owner(fieldset));
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), form);
}

fn detached_legend_fieldset_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    legend: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if detached_element_local_name(scope, legend).as_deref() != Some("legend") {
        return None;
    }
    let mut current = detached_parent_node_object(scope, legend);
    while let Some(candidate) = current {
        if detached_element_local_name(scope, candidate).as_deref() == Some("fieldset") {
            return Some(candidate);
        }
        current = detached_parent_node_object(scope, candidate);
    }
    None
}

pub(in crate::native_bridge) fn fieldset_disabled_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = fieldset_getter_receiver(scope, args.this(), "disabled")
    else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(
        unsafe { &*runtime_ptr }
            .dom_host()
            .has_attribute(handle, "disabled"),
    );
}

pub(in crate::native_bridge) fn fieldset_disabled_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = fieldset_setter_receiver(scope, args.this(), "disabled")
    else {
        rv.set_undefined();
        return;
    };
    set_reflected_boolean_attribute(
        scope,
        runtime_ptr,
        handle,
        "disabled",
        args.get(0).boolean_value(scope),
    );
    let runtime = unsafe { &*runtime_ptr };
    if runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.has_attribute("disabled"))
        && runtime
            .active_element_handle()
            .is_some_and(|active| node_contains(runtime, handle, active))
    {
        update_focus(scope, runtime_ptr, None);
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn fieldset_type_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if fieldset_getter_receiver(scope, args.this(), "type").is_none() {
        rv.set_empty_string();
        return;
    }
    match v8_string(scope, "fieldset") {
        Some(value) => rv.set(value.into()),
        None => rv.set_empty_string(),
    }
}

pub(in crate::native_bridge) fn output_type_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    match v8_string(scope, "output") {
        Some(value) => rv.set(value.into()),
        None => rv.set_empty_string(),
    }
}

pub(in crate::native_bridge) fn meter_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = meter_values_for_receiver(scope, args.this(), "value")
        .map(|values| values.value)
        .unwrap_or(0.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn meter_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "value",
        "HTMLMeterElement",
        "value",
        "meter",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn meter_min_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = meter_values_for_receiver(scope, args.this(), "min")
        .map(|values| values.min)
        .unwrap_or(0.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn meter_min_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "min",
        "HTMLMeterElement",
        "min",
        "meter",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn meter_max_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = meter_values_for_receiver(scope, args.this(), "max")
        .map(|values| values.max)
        .unwrap_or(1.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn meter_max_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "max",
        "HTMLMeterElement",
        "max",
        "meter",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn meter_low_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = meter_values_for_receiver(scope, args.this(), "low")
        .map(|values| values.low)
        .unwrap_or(0.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn meter_low_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "low",
        "HTMLMeterElement",
        "low",
        "meter",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn meter_high_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = meter_values_for_receiver(scope, args.this(), "high")
        .map(|values| values.high)
        .unwrap_or(1.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn meter_high_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "high",
        "HTMLMeterElement",
        "high",
        "meter",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn meter_optimum_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = meter_values_for_receiver(scope, args.this(), "optimum")
        .map(|values| values.optimum)
        .unwrap_or(0.5);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn meter_optimum_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "optimum",
        "HTMLMeterElement",
        "optimum",
        "meter",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn progress_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = progress_values_for_receiver(scope, args.this(), "value")
        .map(|values| values.value)
        .unwrap_or(0.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn progress_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_finite_double_attribute_on_receiver(
        scope,
        args.this(),
        args.get(0),
        "value",
        "HTMLProgressElement",
        "value",
        "progress",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn progress_max_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = progress_values_for_receiver(scope, args.this(), "max")
        .map(|values| values.max)
        .unwrap_or(1.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn progress_max_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_element_setter_receiver(scope, args.this(), "HTMLProgressElement", "max", "progress")
    else {
        rv.set_undefined();
        return;
    };
    let Some(number) = finite_double_from_value(scope, args.get(0), "HTMLProgressElement", "max")
    else {
        return;
    };
    if number > 0.0 {
        set_numeric_attribute(scope, runtime_ptr, handle, "max", number);
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn progress_position_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = progress_values_for_receiver(scope, args.this(), "position")
        .map(|values| values.position)
        .unwrap_or(-1.0);
    set_number_return(scope, rv, value);
}

pub(in crate::native_bridge) fn output_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_empty_string();
        return;
    };
    let value = unsafe { &*runtime_ptr }.text_content_utf16_units(handle);
    match v8_string_from_utf16_units(scope, &value) {
        Some(value) => rv.set(value.into()),
        None => rv.set_empty_string(),
    }
}

pub(super) fn output_default_value(runtime: &PageScriptHost, handle: DomHandle) -> DomStringValue {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::output_default_value)
        .cloned()
        .unwrap_or_else(|| DomStringValue::from_utf16(&runtime.text_content_utf16_units(handle)))
}

pub(in crate::native_bridge) fn output_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = output_string_argument(scope, args.get(0), "value") else {
        return;
    };
    let default_value = output_default_value(unsafe { &*runtime_ptr }, handle);
    let _ = unsafe { &mut *runtime_ptr }
        .dom_host_mut()
        .set_output_default_value_state(handle, Some(default_value));
    let _ = set_text_content_in_reaction_scope(scope, runtime_ptr, handle, value);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn output_default_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_empty_string();
        return;
    };
    let value = output_default_value(unsafe { &*runtime_ptr }, handle);
    match v8_string_from_utf16_units(scope, &value.utf16_units()) {
        Some(value) => rv.set(value.into()),
        None => rv.set_empty_string(),
    }
}

pub(in crate::native_bridge) fn output_default_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = output_string_argument(scope, args.get(0), "defaultValue") else {
        return;
    };
    let value_mode = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::output_default_value)
        .is_some();
    if value_mode {
        let _ = unsafe { &mut *runtime_ptr }
            .dom_host_mut()
            .set_output_default_value_state(handle, Some(value));
    } else {
        let _ = set_text_content_in_reaction_scope(scope, runtime_ptr, handle, value);
    }
    rv.set_undefined();
}

fn output_string_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    member: &'static str,
) -> Option<DomStringValue> {
    match webidl::convert::<webidl::DomString16>(
        scope,
        value,
        webidl::Context::member("HTMLOutputElement", member),
    ) {
        Ok(value) => Some(DomStringValue::from_utf16(&value.0)),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

use super::owner::node_contains;

fn legend_fieldset_ancestor(runtime: &PageScriptHost, handle: DomHandle) -> Option<DomHandle> {
    let mut current = runtime.dom_host().parent_node(handle);
    while let Some(parent) = current {
        if runtime.dom_host().is_html_element_named(parent, "fieldset") {
            return Some(parent);
        }
        current = runtime.dom_host().parent_node(parent);
    }
    None
}

fn meter_values_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<MeterElementValues> {
    let (runtime_ptr, handle) = meter_getter_receiver(scope, object, member)?;
    Some(meter_values(unsafe { &*runtime_ptr }, handle))
}

fn meter_values(runtime: &PageScriptHost, handle: DomHandle) -> MeterElementValues {
    let value = runtime.dom_host().get_attribute(handle, "value");
    let min = runtime.dom_host().get_attribute(handle, "min");
    let max = runtime.dom_host().get_attribute(handle, "max");
    let low = runtime.dom_host().get_attribute(handle, "low");
    let high = runtime.dom_host().get_attribute(handle, "high");
    let optimum = runtime.dom_host().get_attribute(handle, "optimum");
    meter_element_values(
        value.as_deref(),
        min.as_deref(),
        max.as_deref(),
        low.as_deref(),
        high.as_deref(),
        optimum.as_deref(),
    )
}

fn progress_values_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    member: &'static str,
) -> Option<ProgressElementValues> {
    let (runtime_ptr, handle) = progress_getter_receiver(scope, object, member)?;
    Some(progress_values(unsafe { &*runtime_ptr }, handle))
}

fn progress_values(runtime: &PageScriptHost, handle: DomHandle) -> ProgressElementValues {
    let value = runtime.dom_host().get_attribute(handle, "value");
    let max = runtime.dom_host().get_attribute(handle, "max");
    progress_element_values(value.as_deref(), max.as_deref())
}

fn set_finite_double_attribute_on_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
    owner: &'static str,
    property: &'static str,
    local_name: &'static str,
) {
    let Some((runtime_ptr, handle)) =
        html_element_setter_receiver(scope, receiver, owner, property, local_name)
    else {
        return;
    };
    let Some(number) = finite_double_from_value(scope, value, owner, property) else {
        return;
    };
    set_numeric_attribute(scope, runtime_ptr, handle, name, number);
}

use crate::webidl::finite_double_property_value as finite_double_from_value;

fn set_numeric_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    name: &str,
    number: f64,
) {
    let Some(serialized) = v8::Number::new(scope, number)
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, name, &serialized);
}

fn set_number_return(
    scope: &mut v8::PinScope<'_, '_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    value: f64,
) {
    rv.set(v8::Number::new(scope, value).into());
}

pub(in crate::native_bridge) fn button_disabled_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    button_boolean_attribute_getter(scope, args.this(), "disabled", "disabled", rv);
}

pub(in crate::native_bridge) fn button_disabled_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_boolean_attribute_on_receiver(
        scope,
        args.this(),
        "disabled",
        args.get(0),
        "disabled",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_value_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    button_string_attribute_getter(scope, args.this(), "value", "value", rv);
}

pub(in crate::native_bridge) fn button_value_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_dom_string_attribute_on_receiver(scope, args.this(), "value", args.get(0), "value");
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_form_action_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "formAction")
    else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let value = runtime
        .dom_host()
        .get_attribute(handle, "formaction")
        .filter(|value| !value.is_empty())
        .map(|_| resolve_url_like_attribute(runtime, handle, "formaction"))
        .unwrap_or_else(|| runtime.document_url().to_string());
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_null();
    }
}

pub(in crate::native_bridge) fn button_form_action_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_dom_string_attribute_on_receiver(
        scope,
        args.this(),
        "formaction",
        args.get(0),
        "formAction",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_form_enctype_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "formEnctype")
    else {
        rv.set_empty_string();
        return;
    };
    let value = (unsafe { &*runtime_ptr })
        .dom_host()
        .get_attribute(handle, "formenctype")
        .map(|value| normalized_form_enctype(&value))
        .unwrap_or("");
    if let Some(value) = v8_string(scope, value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn button_form_enctype_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_dom_string_attribute_on_receiver(
        scope,
        args.this(),
        "formenctype",
        args.get(0),
        "formEnctype",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_form_method_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "formMethod")
    else {
        rv.set_empty_string();
        return;
    };
    let method = (unsafe { &*runtime_ptr })
        .dom_host()
        .get_attribute(handle, "formmethod")
        .map(|value| normalized_form_method(&value))
        .unwrap_or("");
    if let Some(value) = v8_string(scope, method) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn button_form_method_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_dom_string_attribute_on_receiver(
        scope,
        args.this(),
        "formmethod",
        args.get(0),
        "formMethod",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_form_target_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "formTarget")
    else {
        rv.set_empty_string();
        return;
    };
    let value = (unsafe { &*runtime_ptr })
        .dom_host()
        .get_attribute(handle, "formtarget")
        .unwrap_or_default();
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn button_form_target_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_dom_string_attribute_on_receiver(
        scope,
        args.this(),
        "formtarget",
        args.get(0),
        "formTarget",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_form_no_validate_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "formNoValidate")
    else {
        rv.set_undefined();
        return;
    };
    rv.set_bool(
        unsafe { &*runtime_ptr }
            .dom_host()
            .has_attribute(handle, "formnovalidate"),
    );
}

pub(in crate::native_bridge) fn button_form_no_validate_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_boolean_attribute_on_receiver(
        scope,
        args.this(),
        "formnovalidate",
        args.get(0),
        "formNoValidate",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_type_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "type") else {
        rv.set_empty_string();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        rv.set_empty_string();
        return;
    };
    let value = element
        .button_type_state()
        .reflected_keyword(runtime.dom_host().button_is_submit_button(handle));
    if let Some(value) = v8_string(scope, value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn button_type_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_setter_receiver(scope, args.this(), "type") else {
        rv.set_undefined();
        return;
    };
    let Some(value) =
        form_dom_string_property_value(scope, args.get(0), "HTMLButtonElement", "type", false)
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, "type", &value);
    rv.set_undefined();
}

struct ElementReflectionValue<'s> {
    object: v8::Local<'s, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
}

impl<'s> webidl::WebIdlConverter<'s> for ElementReflectionValue<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        _context: webidl::Context,
        _options: &Self::Options,
    ) -> std::result::Result<Self, webidl::WebIdlError> {
        let object = v8::Local::<v8::Object>::try_from(value).map_err(|_| {
            webidl::WebIdlError::custom_message("Element reflection values must be Elements.")
        })?;
        let (runtime_ptr, handle) = node_runtime_and_handle_from_object_or_detached(scope, object)
            .map_err(|_| {
                webidl::WebIdlError::custom_message("Element reflection values must be Elements.")
            })?;
        if !node_is_element(unsafe { &*runtime_ptr }, handle) {
            return Err(webidl::WebIdlError::custom_message(
                "Element reflection values must be Elements.",
            ));
        }
        Ok(Self {
            object,
            runtime_ptr,
            handle,
        })
    }
}

fn element_reflection_handle_for_owner(
    scope: &mut v8::PinScope<'_, '_>,
    owner_runtime_ptr: *mut PageScriptHost,
    reference: ElementReflectionValue<'_>,
) -> Option<DomHandle> {
    current_or_live_delegate_node_arg_handle(scope, owner_runtime_ptr, reference.object.into())
        .filter(|handle| node_is_element(unsafe { &*owner_runtime_ptr }, *handle))
        .or_else(|| (reference.runtime_ptr == owner_runtime_ptr).then_some(reference.handle))
}

fn set_form_control_element_reflection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    interface: &'static str,
    property: &'static str,
    attribute: &'static str,
) {
    let Ok((runtime_ptr, owner)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let value = args.get(0);
    if value.is_null_or_undefined() {
        custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            let _ = unsafe { &mut *runtime_ptr }
                .remove_attribute_appending_to_current_reaction_queue(
                    scope,
                    runtime_ptr,
                    owner,
                    attribute,
                );
        });
        return;
    }
    let reference = match webidl::convert::<ElementReflectionValue<'_>>(
        scope,
        value,
        webidl::Context::member(interface, property),
    ) {
        Ok(reference) => reference,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let target = element_reflection_handle_for_owner(scope, runtime_ptr, reference);
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let _ = runtime.set_attribute_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            owner,
            attribute,
            "",
        );
        let _ = runtime.dom_host_mut().set_explicit_element_references(
            owner,
            attribute,
            target.into_iter().collect(),
        );
    });
}

fn set_wrapped_reflected_element_or_null<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    source: v8::Local<'s, v8::Object>,
    target: Option<DomHandle>,
) {
    let Some(target) = target else {
        rv.set_null();
        return;
    };
    if detached_native_handle_for_runtime(scope, runtime_ptr, source).is_some()
        && let Some(object) = detached_native_object_for_handle(scope, runtime_ptr, target)
    {
        rv.set(object.into());
        return;
    }
    set_wrapped_handle_or_null_for_receiver(scope, rv, runtime_ptr, source, Some(target));
}

pub(in crate::native_bridge) fn button_interest_for_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    let Some((runtime_ptr, source_handle)) =
        button_getter_receiver(scope, source, "interestForElement")
    else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let target = reflected_element_attribute_handle(runtime, source_handle, "interestfor");
    set_wrapped_reflected_element_or_null(scope, &mut rv, runtime_ptr, source, target);
}

pub(in crate::native_bridge) fn button_interest_for_element_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_form_control_element_reflection(
        scope,
        args,
        "HTMLButtonElement",
        "interestForElement",
        "interestfor",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn popover_target_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    let Ok((runtime_ptr, source_handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, source)
    else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let target = reflected_element_attribute_handle(runtime, source_handle, "popovertarget");
    set_wrapped_reflected_element_or_null(scope, &mut rv, runtime_ptr, source, target);
}

pub(in crate::native_bridge) fn popover_target_element_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(interface) = ElementReflectionInterface::from_callback_data(scope, args.data()) {
        set_form_control_element_reflection(
            scope,
            args,
            interface.name(),
            "popoverTargetElement",
            "popovertarget",
        );
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn popover_target_action_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let action = super::super::popover::popover_target_action(unsafe { &*runtime_ptr }, handle);
    let Some(action) = v8_string(scope, action) else {
        rv.set_null();
        return;
    };
    rv.set(action.into());
}

pub(in crate::native_bridge) fn popover_target_action_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(interface) = ElementReflectionInterface::from_callback_data(scope, args.data()) {
        set_dom_string_attribute_property_on_object(
            scope,
            args.this(),
            "popovertargetaction",
            args.get(0),
            interface.name(),
            "popoverTargetAction",
        );
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_command_for_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    let Some((runtime_ptr, source_handle)) =
        button_getter_receiver(scope, source, "commandForElement")
    else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let target = reflected_element_attribute_handle(runtime, source_handle, "commandfor");
    set_wrapped_reflected_element_or_null(scope, &mut rv, runtime_ptr, source, target);
}

pub(in crate::native_bridge::element) fn popover_command_action(
    command: &str,
) -> Option<&'static str> {
    match command {
        "toggle-popover" | "toggle-menu" => Some("toggle"),
        "show-popover" | "show-menu" => Some("show"),
        "hide-popover" | "hide-menu" => Some("hide"),
        _ => None,
    }
}

pub(in crate::native_bridge::element) fn is_dialog_command(command: &str) -> bool {
    matches!(command, "close" | "request-close" | "show-modal")
}

pub(in crate::native_bridge::element) fn normalized_button_command(
    value: Option<String>,
) -> String {
    let Some(mut value) = value else {
        return String::new();
    };
    if value.starts_with("--") {
        return value;
    }
    value.make_ascii_lowercase();
    if popover_command_action(&value).is_some() || is_dialog_command(&value) {
        return value;
    }
    String::new()
}

pub(in crate::native_bridge) fn button_command_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = button_getter_receiver(scope, args.this(), "command") else {
        rv.set_empty_string();
        return;
    };
    let command = normalized_button_command(
        unsafe { &*runtime_ptr }
            .dom_host()
            .get_attribute(handle, "command"),
    );
    let Some(command) = v8_string(scope, &command) else {
        rv.set_empty_string();
        return;
    };
    rv.set(command.into());
}

pub(in crate::native_bridge) fn button_command_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_button_dom_string_attribute_on_receiver(
        scope,
        args.this(),
        "command",
        args.get(0),
        "command",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn button_command_for_element_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_form_control_element_reflection(
        scope,
        args,
        "HTMLButtonElement",
        "commandForElement",
        "commandfor",
    );
    rv.set_undefined();
}
