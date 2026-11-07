use super::*;
use crate::native_bridge::document::{detached_form_owner_object, detached_label_control_object};
use crate::native_bridge::element::set_dom_string_attribute_property_on_object;
use crate::native_bridge::set_wrapped_handle_or_null_for_receiver;

fn is_labelable_handle(runtime: &PageScriptHost, handle: DomHandle, element: &Element) -> bool {
    element.is_builtin_labelable()
        || crate::custom_elements::is_form_associated_custom_element_handle(runtime, handle)
}

fn is_label_interactive_content(element: &Element) -> bool {
    if element.namespace() != "http://www.w3.org/1999/xhtml" {
        return false;
    }
    match element.local_name() {
        "button" | "details" | "embed" | "iframe" | "select" | "textarea" => true,
        "a" | "area" => element.has_attribute("href"),
        "audio" | "video" => element.has_attribute("controls"),
        "img" => element.has_attribute("usemap"),
        "input" => element.input_type() != InputType::Hidden,
        "label" => true,
        _ => false,
    }
}

fn label_association(
    runtime: &PageScriptHost,
    label_handle: DomHandle,
) -> Option<moli_dom::native::LabelAssociation> {
    runtime
        .dom_host()
        .label_association(label_handle, |id, element| {
            is_labelable_handle(runtime, id, element)
        })
}

pub(crate) fn label_control_handle(
    runtime: &PageScriptHost,
    label_handle: DomHandle,
) -> Option<DomHandle> {
    label_association(runtime, label_handle).map(|association| association.control)
}

pub(crate) fn control_label_handles(
    runtime: &PageScriptHost,
    control_handle: DomHandle,
) -> Vec<DomHandle> {
    runtime
        .dom_host()
        .labels_for_control(control_handle, |id, element| {
            is_labelable_handle(runtime, id, element)
        })
}

pub(in crate::native_bridge) fn label_activation_control_handle(
    runtime: &PageScriptHost,
    target_handle: DomHandle,
) -> Option<DomHandle> {
    let label = label_activation_label_handle(runtime, target_handle)?;
    let control = label_control_handle(runtime, label)?;
    (control != target_handle).then_some(control)
}

pub(in crate::native_bridge) fn label_activation_label_handle(
    runtime: &PageScriptHost,
    target_handle: DomHandle,
) -> Option<DomHandle> {
    let mut current = Some(target_handle);
    let mut blocked_by_interactive_content = false;
    while let Some(handle) = current {
        let element = runtime.dom_host().node(handle).and_then(Node::as_element);
        if element.is_some_and(Element::is_html_label) {
            return (!blocked_by_interactive_content).then_some(handle);
        }
        if element.is_some_and(is_label_interactive_content) {
            blocked_by_interactive_content = true;
        }
        current = runtime.dom_host().parent_node(handle);
    }
    None
}

pub(in crate::native_bridge) fn label_receives_programmatic_focus(
    runtime: &PageScriptHost,
    label_handle: DomHandle,
) -> bool {
    let Some(label) = runtime
        .dom_host()
        .node(label_handle)
        .and_then(Node::as_element)
    else {
        return false;
    };
    if !label.is_html_label() {
        return false;
    }
    if label.attribute("style").is_some_and(|style| {
        style
            .split(';')
            .map(str::trim)
            .any(|declaration| declaration.eq_ignore_ascii_case("display:none"))
    }) {
        return false;
    }
    label
        .attribute("tabindex")
        .is_some_and(|value| !value.trim().is_empty())
}

pub(in crate::native_bridge) fn label_html_for_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    attribute_property_getter_from_object_or_detached(scope, args.this(), "for", rv);
}

pub(in crate::native_bridge) fn label_html_for_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_dom_string_attribute_property_on_object(
        scope,
        args.this(),
        "for",
        args.get(0),
        "HTMLLabelElement",
        "htmlFor",
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn label_control_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(control) = detached_label_control_object(scope, args.this()) {
        rv.set(control.into());
        return;
    }
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let owner = label_association(unsafe { &*runtime_ptr }, handle)
        .map(|association| association.reflected);
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), owner);
}

pub(in crate::native_bridge) fn label_form_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(control) = detached_label_control_object(scope, args.this()) {
        match detached_form_owner_object(scope, control) {
            Some(form) => rv.set(form.into()),
            None => rv.set_null(),
        }
        return;
    }
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let owner = label_control_handle(runtime, handle)
        .and_then(|control| super::owner::form_associated_form_owner(runtime, control));
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, args.this(), owner);
}

pub(in crate::native_bridge) fn control_labels_getter_function<'s>(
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
    let runtime = unsafe { &*runtime_ptr };
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        rv.set_null();
        return;
    };
    if !is_labelable_handle(runtime, handle, element) {
        rv.set_null();
        return;
    }

    let labels = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::NodeList,
        LiveCollectionQueryKind::Labels,
        None,
        false,
    );
    rv.set(labels.into());
}
