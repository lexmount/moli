use crate::{
    context_bootstrap::WINDOW_EVENT_HANDLER_PROPERTIES,
    document_runtime::EventTargetHandle,
    native_bridge::OwnerDispatchScope,
    util::{node_wrapper_from_handle, throw_type_error, v8_string, v8str},
};

use super::super::super::node::{
    node_is_document, node_is_element, reference::NativeNodeReference,
};
use super::super::forms::form_associated_form_owner;
use super::super::queue_text_track_load_if_needed;
use super::shared::compile_event_attribute_handler;

pub(crate) const GENERIC_EVENT_HANDLER_PROPERTIES: &[&str] = &[
    "onclick",
    "onauxclick",
    "onload",
    "onerror",
    "onfocus",
    "onblur",
    "onkeydown",
    "onkeyup",
    "onkeypress",
    "onmousedown",
    "onmouseup",
    "onmousemove",
    "onmouseover",
    "onmouseout",
    "onmouseenter",
    "onmouseleave",
    "ondblclick",
    "onpointerdown",
    "onpointerup",
    "onpointermove",
    "onpointerrawupdate",
    "onpointerover",
    "onpointerout",
    "onpointerenter",
    "onpointerleave",
    "onpointercancel",
    "ongotpointercapture",
    "onlostpointercapture",
    "ontouchstart",
    "ontouchend",
    "ontouchmove",
    "ontouchcancel",
    "onsubmit",
    "onreset",
    "onchange",
    "oninput",
    "oninvalid",
    "ondrag",
    "ondragstart",
    "ondragend",
    "ondragenter",
    "ondragleave",
    "ondragover",
    "ondrop",
    "oncopy",
    "oncut",
    "onpaste",
    "onscroll",
    "onscrollend",
    "onslotchange",
    "onresize",
    "onstorage",
    "onanimationstart",
    "onanimationend",
    "onanimationiteration",
    "onanimationcancel",
    "ontransitionstart",
    "ontransitionend",
    "ontransitionrun",
    "ontransitioncancel",
    "onwheel",
    "onbeforeinput",
    "onbeforematch",
    "onbeforetoggle",
    "ontoggle",
    "oncommand",
    "oncontextlost",
    "oncontextmenu",
    "oncontextrestored",
    "oncuechange",
    "onselect",
    "onselectionchange",
    "onselectstart",
    "onabort",
    "oncancel",
    "onclose",
    "onplay",
    "onpause",
    "onplaying",
    "onended",
    "onvolumechange",
    "onwaiting",
    "onseeking",
    "onseeked",
    "ontimeupdate",
    "onloadstart",
    "onprogress",
    "onstalled",
    "onsuspend",
    "oncanplay",
    "oncanplaythrough",
    "ondurationchange",
    "onemptied",
    "onloadeddata",
    "onloadedmetadata",
    "onratechange",
    "onformdata",
    "onsecuritypolicyviolation",
    "onwebkitanimationend",
    "onwebkitanimationiteration",
    "onwebkitanimationstart",
    "onwebkittransitionend",
];

const ON_FULLSCREEN_CHANGE: &str = "onfullscreenchange";
const ON_FULLSCREEN_ERROR: &str = "onfullscreenerror";

const DOCUMENT_EVENT_HANDLER_PROPERTIES: &[&str] = &[
    "onfreeze",
    ON_FULLSCREEN_CHANGE,
    ON_FULLSCREEN_ERROR,
    "onpointerlockchange",
    "onpointerlockerror",
    "onreadystatechange",
    "onresume",
    "onvisibilitychange",
];
pub(in crate::native_bridge::element) const ELEMENT_FULLSCREEN_EVENT_HANDLER_PROPERTIES: &[&str] =
    &[ON_FULLSCREEN_CHANGE, ON_FULLSCREEN_ERROR];
const ELEMENT_SPECIFIC_EVENT_HANDLER_PROPERTIES: &[&str] = &[
    "onencrypted",
    "onwaitingforkey",
    "onbegin",
    "onend",
    "onrepeat",
];

pub(in crate::native_bridge::element) fn is_element_event_handler_content_attribute_name(
    name: &str,
) -> bool {
    event_handler_content_attribute_names().any(|candidate| candidate == name)
}

pub(crate) fn event_handler_content_attribute_names() -> impl Iterator<Item = &'static str> {
    GENERIC_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(WINDOW_EVENT_HANDLER_PROPERTIES)
        .chain(ELEMENT_FULLSCREEN_EVENT_HANDLER_PROPERTIES)
        .chain(ELEMENT_SPECIFIC_EVENT_HANDLER_PROPERTIES)
        .copied()
        .chain(["onmessageerror"])
}

pub(crate) fn element_event_handler_content_attribute_applies(
    dom_host: &crate::dom::native::DomHost,
    handle: crate::document_runtime::DomHandle,
    name: &str,
) -> bool {
    let Some(node) = dom_host.node(handle) else {
        return false;
    };
    if !matches!(
        node.namespace(),
        Some(
            "http://www.w3.org/1999/xhtml"
                | "http://www.w3.org/2000/svg"
                | "http://www.w3.org/1998/Math/MathML"
        )
    ) {
        return false;
    }
    let interface_specific = match name {
        "onencrypted" | "onwaitingforkey" => {
            node.is_html_element_named("audio") || node.is_html_element_named("video")
        }
        "onbegin" | "onend" | "onrepeat" => {
            node.namespace() == Some("http://www.w3.org/2000/svg")
                && matches!(
                    node.local_name(),
                    Some("animate" | "animateMotion" | "animateTransform" | "set")
                )
        }
        _ => false,
    };
    (name != "onstorage" && GENERIC_EVENT_HANDLER_PROPERTIES.contains(&name))
        || ELEMENT_FULLSCREEN_EVENT_HANDLER_PROPERTIES.contains(&name)
        || interface_specific
        || ((node.is_html_element_named("body") || node.is_html_element_named("frameset"))
            && name
                .strip_prefix("on")
                .is_some_and(super::body_or_frameset_reflects_window_event_type))
}

#[derive(Clone, Copy)]
pub(crate) enum GlobalEventHandlerOwner {
    Document,
    Element,
}

pub(crate) fn install_global_event_handler_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    owner: GlobalEventHandlerOwner,
) {
    let owner_properties: &[&str] = match owner {
        GlobalEventHandlerOwner::Document => DOCUMENT_EVENT_HANDLER_PROPERTIES,
        GlobalEventHandlerOwner::Element => &[],
    };
    let prototype = template.prototype_template(scope);
    for name in GENERIC_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(owner_properties)
    {
        // Document does not include WindowEventHandlers, which owns `onstorage`.
        if matches!(owner, GlobalEventHandlerOwner::Document) && *name == "onstorage" {
            continue;
        }
        install_event_handler_template_binding(scope, prototype, owner, name);
    }
}

pub(crate) fn install_node_event_handler_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    names: &[&'static str],
) {
    for name in names {
        install_event_handler_template_binding(
            scope,
            prototype,
            GlobalEventHandlerOwner::Element,
            name,
        );
    }
}

fn install_event_handler_template_binding<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    owner: GlobalEventHandlerOwner,
    name: &'static str,
) {
    let data = v8str(scope, name).into();
    let (getter, setter) = match owner {
        GlobalEventHandlerOwner::Document => (
            v8::FunctionTemplate::builder(document_event_handler_getter_function)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .data(data)
                .length(0)
                .build(scope),
            v8::FunctionTemplate::builder(document_event_handler_setter_function)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .data(data)
                .length(1)
                .build(scope),
        ),
        GlobalEventHandlerOwner::Element => (
            v8::FunctionTemplate::builder(node_event_handler_getter_function)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .data(data)
                .length(0)
                .build(scope),
            v8::FunctionTemplate::builder(node_event_handler_setter_function)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .data(data)
                .length(1)
                .build(scope),
        ),
    };
    if let Some(function_name) = v8_string(scope, &format!("get {name}")) {
        getter.set_class_name(function_name);
    }
    if let Some(function_name) = v8_string(scope, &format!("set {name}")) {
        setter.set_class_name(function_name);
    }
    prototype.set_accessor_property(
        v8str(scope, name).into(),
        Some(getter),
        Some(setter),
        v8::PropertyAttribute::NONE,
    );
}

fn event_handler_property_value_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut super::super::super::PageScriptHost,
    target: EventTargetHandle,
    data: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let Some(handler_name) = event_handler_name_from_data(scope, data) else {
        return v8::null(scope).into();
    };
    let Some(event_type) = event_handler_event_type(&handler_name) else {
        return v8::null(scope).into();
    };
    unsafe { &*runtime_ptr }
        .registered_event_handler_property_value(scope, target, event_type)
        .unwrap_or_else(|| v8::null(scope).into())
}

fn set_event_handler_property_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut super::super::super::PageScriptHost,
    target: EventTargetHandle,
    data: v8::Local<'s, v8::Value>,
    value: v8::Local<'s, v8::Value>,
) {
    let Some(handler_name) = event_handler_name_from_data(scope, data) else {
        return;
    };
    let Some(event_type) = event_handler_event_type(&handler_name) else {
        return;
    };
    let handler = v8::Local::<v8::Object>::try_from(value).ok();
    unsafe { &mut *runtime_ptr }
        .set_registered_event_handler_property(scope, target, event_type, handler);
}

fn document_event_handler_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler_name) = event_handler_name_from_data(scope, args.data()) else {
        rv.set_undefined();
        return;
    };
    let Some(NativeNodeReference::Tree { node, .. }) =
        NativeNodeReference::from_object(scope, args.this())
    else {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    };
    if !node_is_document(unsafe { &*node.runtime_ptr }, node.handle) {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    }
    rv.set(event_handler_property_value_for_target(
        scope,
        node.runtime_ptr,
        EventTargetHandle::Node(node.handle),
        args.data(),
    ));
}

fn document_event_handler_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler_name) = event_handler_name_from_data(scope, args.data()) else {
        rv.set_undefined();
        return;
    };
    let Some(NativeNodeReference::Tree { node, .. }) =
        NativeNodeReference::from_object(scope, args.this())
    else {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    };
    if !node_is_document(unsafe { &*node.runtime_ptr }, node.handle) {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    }
    set_event_handler_property_for_target(
        scope,
        node.runtime_ptr,
        EventTargetHandle::Node(node.handle),
        args.data(),
        args.get(0),
    );
    rv.set_undefined();
}

pub(crate) fn shadow_root_event_handler_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(NativeNodeReference::Tree { node, .. }) =
        NativeNodeReference::from_object(scope, args.this())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(event_handler_property_value_for_target(
        scope,
        node.runtime_ptr,
        EventTargetHandle::Node(node.handle),
        args.data(),
    ));
}

pub(crate) fn shadow_root_event_handler_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(NativeNodeReference::Tree { node, .. }) =
        NativeNodeReference::from_object(scope, args.this())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    set_event_handler_property_for_target(
        scope,
        node.runtime_ptr,
        EventTargetHandle::Node(node.handle),
        args.data(),
        args.get(0),
    );
    rv.set_undefined();
}

pub(crate) fn node_event_handler_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler_name) = event_handler_name_from_data(scope, args.data()) else {
        rv.set_null();
        return;
    };
    let Some(NativeNodeReference::Tree { node, .. }) =
        NativeNodeReference::from_object(scope, args.this())
    else {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    };
    let runtime_ptr = node.runtime_ptr;
    let handle = node.handle;
    if !node_is_element(unsafe { &*runtime_ptr }, handle) {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    }
    let target = EventTargetHandle::Node(handle);
    let Some(event_type) = event_handler_event_type(&handler_name) else {
        rv.set_null();
        return;
    };
    unsafe { &mut *runtime_ptr }.ensure_inline_handlers(target);
    if let Some(current) =
        unsafe { &*runtime_ptr }.registered_event_handler_property_value(scope, target, event_type)
    {
        rv.set(current);
    } else if let Some(handler) = compile_inline_handler(scope, runtime_ptr, target, event_type) {
        rv.set(handler.into());
    } else {
        rv.set_null();
    }
}

fn node_event_handler_target_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<(v8::Local<'s, v8::Context>, OwnerDispatchScope)> {
    let runtime = unsafe { &mut *runtime_ptr };
    let owner = runtime.owner_dispatch_scope_for_node(handle)?;
    if let OwnerDispatchScope::LightweightPopup(popup_id) = owner
        && !runtime.ensure_lightweight_popup_execution_context(scope, popup_id)
    {
        return None;
    }
    let execution_owner = runtime.current_window_execution_context_owner(owner)?;
    if let Some((_, context)) = runtime.window_execution_context(scope, execution_owner, owner) {
        return Some((context, owner));
    }
    let child_handle = owner.child_window()?;
    runtime
        .ensure_prebootstrapped_child_default_context(scope, child_handle)
        .ok()
        .map(|context| (context, owner))
}

fn compile_node_event_attribute_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    owner: OwnerDispatchScope,
    handle: crate::document_runtime::DomHandle,
    object: v8::Local<'s, v8::Object>,
    handler_name: &str,
    handler: &crate::host::UncompiledEventHandler,
) -> Option<v8::Local<'s, v8::Function>> {
    let target = EventTargetHandle::Node(handle);
    let event_type = event_handler_event_type(handler_name)?;
    let target_context = scope.get_current_context();
    // A parse error reports to author code. Re-entrant getters must see null
    // without removing the listener's position, and any changes made while
    // reporting the error must survive this compilation attempt.
    unsafe { &mut *runtime_ptr }.events.set_handler(
        target,
        event_type,
        None,
        Some(crate::host::HandlerValue::Null),
    );
    let event_argument = v8_string(scope, "event")?;
    let mut context_extensions = Vec::with_capacity(4);
    let window = match owner {
        OwnerDispatchScope::LightweightPopup(popup_id) => {
            let popup = unsafe { &*runtime_ptr }.lightweight_popup_window(scope, popup_id)?;
            // Popup Windows currently share a concrete V8 realm with their opener.
            context_extensions.push(popup);
            popup
        }
        OwnerDispatchScope::Top | OwnerDispatchScope::Child(_) => {
            scope.get_current_context().global(scope)
        }
    };
    if let Some(document) = window
        .get(scope, v8str(scope, "document").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        context_extensions.push(document);
    }
    if let Some(form_owner) = form_associated_form_owner(unsafe { &*runtime_ptr }, handle)
        .and_then(|form_owner| node_wrapper_from_handle(scope, form_owner))
    {
        context_extensions.push(form_owner);
    }
    context_extensions.push(object);

    let handler = compile_event_attribute_handler(
        scope,
        runtime_ptr,
        handle,
        handler,
        &[event_argument],
        &context_extensions,
    );
    if let Some(handler) = handler
        && let Some(name) = v8_string(scope, handler_name)
    {
        handler.set_name(name);
    }
    unsafe { &mut *runtime_ptr }.finish_inline_handler_compilation(
        scope,
        target,
        event_type,
        handler,
        target_context,
    )
}

pub(crate) fn node_event_handler_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler_name) = event_handler_name_from_data(scope, args.data()) else {
        rv.set_undefined();
        return;
    };
    let value = args.get(0);
    let Some(NativeNodeReference::Tree { node, .. }) =
        NativeNodeReference::from_object(scope, args.this())
    else {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    };
    let runtime_ptr = node.runtime_ptr;
    let handle = node.handle;
    if !node_is_element(unsafe { &*runtime_ptr }, handle) {
        handle_invalid_event_handler_receiver(scope, &mut rv, &handler_name);
        return;
    }
    if let Some(event_type) = event_handler_event_type(&handler_name) {
        let handler = v8::Local::<v8::Object>::try_from(value).ok();
        unsafe { &mut *runtime_ptr }.set_registered_event_handler_property(
            scope,
            EventTargetHandle::Node(handle),
            event_type,
            handler,
        );
    }
    if matches!(handler_name.as_str(), "onload" | "onerror")
        && unsafe { &*runtime_ptr }
            .dom_host()
            .is_html_element_named(handle, "track")
    {
        queue_text_track_load_if_needed(scope, runtime_ptr, handle);
    }
    rv.set_undefined();
}

fn event_handler_name_from_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> Option<String> {
    v8::Local::<v8::String>::try_from(data)
        .ok()
        .map(|name| name.to_rust_string_lossy(scope))
}

fn event_handler_event_type(name: &str) -> Option<&str> {
    name.strip_prefix("on")
        .filter(|event_type| !event_type.is_empty())
        .map(canonical_event_handler_event_type)
}

pub(crate) fn legacy_lenient_this_event_handler(name: &str) -> bool {
    matches!(name, "onmouseenter" | "onmouseleave" | "onreadystatechange")
}

fn handle_invalid_event_handler_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rv: &mut v8::ReturnValue<'s, v8::Value>,
    handler_name: &str,
) {
    if legacy_lenient_this_event_handler(handler_name) {
        rv.set_undefined();
    } else {
        throw_type_error(scope, "Illegal invocation");
    }
}

pub(crate) fn canonical_event_handler_event_type(event_type: &str) -> &str {
    match event_type {
        "begin" => "beginEvent",
        "end" => "endEvent",
        "repeat" => "repeatEvent",
        "webkitanimationend" => "webkitAnimationEnd",
        "webkitanimationiteration" => "webkitAnimationIteration",
        "webkitanimationstart" => "webkitAnimationStart",
        "webkittransitionend" => "webkitTransitionEnd",
        event_type => event_type,
    }
}

pub(crate) fn event_handler_content_attribute_name(event_type: &str) -> Option<String> {
    let event_type = match event_type {
        // The SVG handlers observe the *Event types, not events named after
        // their attributes. Do not invoke onbegin for dispatchEvent("begin").
        "begin" | "end" | "repeat" => return None,
        "beginEvent" => "begin",
        "endEvent" => "end",
        "repeatEvent" => "repeat",
        "webkitAnimationEnd" => "webkitanimationend",
        "webkitAnimationIteration" => "webkitanimationiteration",
        "webkitAnimationStart" => "webkitanimationstart",
        "webkitTransitionEnd" => "webkittransitionend",
        event_type => event_type,
    };
    Some(format!("on{event_type}"))
}

fn compile_node_content_attribute_for_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let name = event_handler_content_attribute_name(event_type)?;
    if !element_event_handler_content_attribute_applies(
        unsafe { &*host_ptr }.dom_host(),
        handle,
        &name,
    ) {
        return None;
    }
    let handler = unsafe { &*host_ptr }
        .uncompiled_event_handler_content_attribute(EventTargetHandle::Node(handle), event_type)?;
    let (context, dispatch_scope) = node_event_handler_target_context(scope, host_ptr, handle)?;
    let handler = {
        let scope = &mut v8::ContextScope::new(scope, context);
        let object = node_wrapper_from_handle(scope, handle)?;
        let previous = dispatch_scope.enter(scope);
        let compiled = compile_node_event_attribute_handler(
            scope,
            host_ptr,
            dispatch_scope,
            handle,
            object,
            &name,
            &handler,
        )
        .map(|handler| v8::Global::new(scope, handler));
        dispatch_scope.restore(scope, previous);
        compiled
    }?;
    Some(v8::Local::new(scope, &handler))
}

impl crate::native_bridge::PageScriptHost {
    // Prebuilt documents have not gone through parser insertion callbacks.
    // Import their attributes once, before allocating a later listener slot.
    pub(crate) fn ensure_inline_handlers(&mut self, target: EventTargetHandle) {
        if self.events.contains_target(target) {
            return;
        }
        let handle = match target {
            EventTargetHandle::Node(node) => node,
            EventTargetHandle::Window | EventTargetHandle::ChildWindow(_) => {
                let document = match target {
                    EventTargetHandle::ChildWindow(child) => {
                        let Some(doc) =
                            self.child_browsing_context_document_handle(child.child_handle())
                        else {
                            return;
                        };
                        doc
                    }
                    _ => self.document_handle(),
                };
                let dom = self.dom_host().dom();
                let Some(body) = dom
                    .node(document)
                    .and_then(|node| node.as_document())
                    .and_then(|doc| doc.body_or_frameset_handle(dom, document))
                else {
                    return;
                };
                body
            }
            EventTargetHandle::PopupWindow(_) => return,
        };
        let Some(element) = self.dom_host().element(handle) else {
            return;
        };
        let handlers = element
            .attributes()
            .iter()
            .filter(|attr| attr.namespace().is_empty())
            .filter_map(|attr| {
                let name = attr.local_name();
                let key = canonical_event_handler_event_type(name.strip_prefix("on")?);
                let reflects = (element.is_html_element("body")
                    || element.is_html_element("frameset"))
                    && super::body_or_frameset_reflects_window_event_type(key);
                if target.is_window() != reflects
                    || !element_event_handler_content_attribute_applies(
                        self.dom_host(),
                        handle,
                        name,
                    )
                {
                    return None;
                }
                let handler = crate::host::UncompiledEventHandler::from_attribute(
                    self.dom_host(),
                    handle,
                    key,
                )?;
                Some((key.to_owned(), handler))
            })
            .collect::<smallvec::SmallVec<[_; 2]>>();
        for (key, handler) in handlers {
            self.events
                .set_event_handler_content_attribute(target, &key, Some(handler));
        }
    }
}

pub(crate) fn compile_inline_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    target: EventTargetHandle,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let runtime = unsafe { &mut *host_ptr };
    let (owner, context) = match target {
        EventTargetHandle::Window => {
            let owner = OwnerDispatchScope::Top;
            let current = runtime.current_window_execution_context_owner(owner)?;
            let (_, context) = runtime.window_execution_context(scope, current, owner)?;
            (owner, context)
        }
        EventTargetHandle::ChildWindow(child) => {
            if !runtime.child_window_event_target_is_current(child) {
                return None;
            }
            let handle = child.child_handle();
            let context = runtime
                .ensure_prebootstrapped_child_default_context(scope, handle)
                .ok()?;
            (OwnerDispatchScope::Child(handle), context)
        }
        EventTargetHandle::Node(node) => {
            return compile_node_content_attribute_for_dispatch(scope, host_ptr, node, event_type);
        }
        EventTargetHandle::PopupWindow(_) => return None,
    };
    // Dispatch and inspection may originate in an isolated world. Content
    // attributes always compile in the target document's default world.
    let uncompiled = runtime.uncompiled_event_handler_content_attribute(target, event_type)?;
    runtime.events.set_handler(
        target,
        event_type,
        None,
        Some(crate::host::HandlerValue::Null),
    );
    let scope = &mut v8::ContextScope::new(scope, context);
    let previous = owner.enter(scope);
    let handler =
        super::compile_body_window_event_attribute(scope, host_ptr, owner, &uncompiled, event_type);
    owner.restore(scope, previous);
    unsafe { &mut *host_ptr }
        .finish_inline_handler_compilation(scope, target, event_type, handler, context)
}
