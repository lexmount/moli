use crate::web_api_interfaces;
use crate::{
    context_bootstrap::is_window_event_handler_property,
    document_runtime::EventTargetHandle,
    native_bridge::OwnerDispatchScope,
    util::{
        context_host_ptr_from_global_bridge, get_private_value, node_wrapper_from_handle,
        set_private_value, throw_type_error, v8_string, v8str,
    },
};
use moli_webapi_declare::WebApiFunctionTemplate;

use super::super::super::node::{
    node_is_document, node_is_element, reference::NativeNodeReference,
};
use super::super::forms::form_associated_form_owner;
use super::super::queue_text_track_load_if_needed;
use super::shared::compile_event_attribute_handler;

// Keep the parser's reflected handler names and both interface bindings in
// one declaration. Each accessor validates its own native interface before
// the shared callback resolves the receiver's Window.
macro_rules! declare_body_window_event_handlers {
    ($($name:ident),+ $(,)?) => {
        const BODY_WINDOW_PROPERTIES: &[&str] = &[
            $(stringify!($name)),+
        ];

        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::HTMLBodyElement, enumerable)]
        pub(in crate::native_bridge::element) struct HtmlBodyWindowEventHandlersDeclaration {
            $(#[webapi(
                accessor_property,
                getter = node_event_handler_getter_function,
                setter = node_event_handler_setter_function,
                data = v8str(scope, stringify!($name))
            )]
            $name: (),)+
        }

        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::HTMLFrameSetElement, enumerable)]
        pub(in crate::native_bridge::element) struct HtmlFrameSetWindowEventHandlersDeclaration {
            $(#[webapi(
                accessor_property,
                getter = node_event_handler_getter_function,
                setter = node_event_handler_setter_function,
                data = v8str(scope, stringify!($name))
            )]
            $name: (),)+
        }
    };
}

declare_body_window_event_handlers!(
    onblur,
    onerror,
    onfocus,
    onload,
    onresize,
    onscroll,
    onafterprint,
    onbeforeprint,
    onbeforeunload,
    ongamepadconnected,
    ongamepaddisconnected,
    onhashchange,
    onlanguagechange,
    onmessage,
    onmessageerror,
    onoffline,
    ononline,
    onpagehide,
    onpagereveal,
    onpageshow,
    onpageswap,
    onpopstate,
    onrejectionhandled,
    onstorage,
    onunhandledrejection,
    onunload,
);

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
const IDL_ONLY_EVENT_HANDLER_PROPERTIES: &[&str] = &[ON_FULLSCREEN_CHANGE, ON_FULLSCREEN_ERROR];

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
    GENERIC_EVENT_HANDLER_PROPERTIES.contains(&name)
        || is_window_event_handler_property(name)
        || ELEMENT_FULLSCREEN_EVENT_HANDLER_PROPERTIES.contains(&name)
        || ELEMENT_SPECIFIC_EVENT_HANDLER_PROPERTIES.contains(&name)
}

pub(crate) fn event_handler_content_attribute_names() -> impl Iterator<Item = &'static str> {
    GENERIC_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(ELEMENT_FULLSCREEN_EVENT_HANDLER_PROPERTIES)
        .chain(ELEMENT_SPECIFIC_EVENT_HANDLER_PROPERTIES)
        .copied()
        .chain(crate::context_bootstrap::window_event_handler_properties())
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
            && super::is_body_window_event_handler_attribute(name))
}

#[derive(Clone, Copy)]
pub(crate) enum GlobalEventHandlerOwner {
    Document,
    Element,
    ShadowRoot,
}

pub(crate) fn install_global_event_handler_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    owner: GlobalEventHandlerOwner,
) {
    let global = matches!(
        owner,
        GlobalEventHandlerOwner::Element | GlobalEventHandlerOwner::Document
    );
    let extra: &[&str] = match owner {
        GlobalEventHandlerOwner::Document => DOCUMENT_EVENT_HANDLER_PROPERTIES,
        GlobalEventHandlerOwner::Element => &[],
        GlobalEventHandlerOwner::ShadowRoot => &["onslotchange"],
    };
    let prototype = template.prototype_template(scope);
    for name in GENERIC_EVENT_HANDLER_PROPERTIES
        .iter()
        .chain(IDL_ONLY_EVENT_HANDLER_PROPERTIES)
        .filter(|_| global)
        .chain(extra)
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
        GlobalEventHandlerOwner::Element | GlobalEventHandlerOwner::ShadowRoot => (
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
    event_handler_value(scope, runtime_ptr, target, event_type)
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
    let handler = v8::Local::<v8::Function>::try_from(value).ok();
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
    let Some(NativeNodeReference::Tree { object, node }) =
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
    let Some(target) =
        unsafe { &*runtime_ptr }.event_handler_attribute_target(handle, &handler_name)
    else {
        rv.set_null();
        return;
    };
    rv.set(event_handler_property_value_for_target(
        scope,
        runtime_ptr,
        target,
        args.data(),
    ));
}

pub(crate) fn event_handler_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: EventTargetHandle,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let world = isolated_window_world_for_context(scope.get_current_context());
    unsafe { &mut *host_ptr }.ensure_inline_handlers(target);
    let host = unsafe { &*host_ptr };
    match host.events.handler(target, event_type, world)? {
        HandlerValue::Compiled(id) => host.event_callback_value(scope, id),
        HandlerValue::Null => None,
        HandlerValue::Uncompiled(handle) => {
            // A syntax error may re-enter script and assign a replacement.
            // This read still returns the result of the original compilation.
            compile_inline_handler(scope, host_ptr, handle, target, event_type).map(Into::into)
        }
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

/// Bind content attributes when the parser creates an element. Prebuilt
/// DOMs and cloned subtrees can predate the runtime, so their first access
/// imports all attributes together, in source order, without creating JS.
impl PageScriptHost {
    fn event_handler_attribute_target(
        &self,
        handle: DomHandle,
        name: &str,
    ) -> Option<EventTargetHandle> {
        if BODY_WINDOW_PROPERTIES.contains(&name)
            && self.dom_host().node(handle).is_some_and(|node| {
                node.is_html_element_named("body") || node.is_html_element_named("frameset")
            })
        {
            return match self.owner_dispatch_scope_for_node(handle)? {
                OwnerDispatchScope::Top => Some(EventTargetHandle::Window),
                OwnerDispatchScope::Child(child) => self
                    .current_child_window_event_target(child)
                    .map(EventTargetHandle::ChildWindow),
                OwnerDispatchScope::LightweightPopup(_) => Some(EventTargetHandle::Node(handle)),
            };
        }
        Some(EventTargetHandle::Node(handle))
    }

    fn handler_source(&self, target: EventTargetHandle) -> Option<DomHandle> {
        let document = match target {
            EventTargetHandle::Node(node) => return Some(node),
            EventTargetHandle::Window => self.document_handle(),
            EventTargetHandle::ChildWindow(child) => {
                self.child_browsing_context_document_handle(child.child_handle())?
            }
        };
        let dom = self.dom_host().dom();
        dom.node(document)?
            .as_document()?
            .body_or_frameset_handle(dom, document)
    }

    pub(crate) fn ensure_inline_handlers(&mut self, target: EventTargetHandle) {
        if self.events.contains_target(target) {
            return;
        }
        let Some(handle) = self.handler_source(target) else {
            return;
        };
        let Some(element) = self
            .dom_host()
            .node(handle)
            .and_then(|node| node.as_element())
        else {
            return;
        };
        let types: smallvec::SmallVec<[String; 2]> = element
            .attributes()
            .iter()
            .filter(|attr| attr.namespace().is_empty())
            .filter_map(|attr| {
                inline_handler_event_type(element, attr.local_name(), target.is_window())
            })
            .map(str::to_owned)
            .collect();
        for event_type in types {
            self.events.set_handler(
                target,
                &event_type,
                None,
                Some(HandlerValue::Uncompiled(handle)),
            );
        }
    }

    pub(crate) fn register_parser_event_handlers(&mut self, handle: DomHandle) {
        let Some(element) = self
            .dom_host()
            .node(handle)
            .and_then(|node| node.as_element())
        else {
            return;
        };
        if !element
            .attributes()
            .iter()
            .any(|attr| attr.local_name().starts_with("on"))
        {
            return;
        }
        let body = element.is_html_element("body") || element.is_html_element("frameset");
        self.ensure_inline_handlers(EventTargetHandle::Node(handle));
        if body {
            // A head script may already have registered a Window listener.
            let names = self
                .dom_host()
                .node(handle)
                .and_then(|node| node.as_element())
                .into_iter()
                .flat_map(|el| el.attributes().iter())
                .filter(|attr| {
                    attr.namespace().is_empty()
                        && BODY_WINDOW_PROPERTIES.contains(&attr.local_name())
                })
                .map(|attr| attr.local_name().to_owned())
                .collect::<Vec<_>>();
            for name in names {
                self.update_inline_handler(handle, &name);
            }
        }
    }

    pub(crate) fn update_inline_handler(&mut self, handle: DomHandle, name: &str) {
        if !name.starts_with("on") {
            return;
        }
        let Some(target) = self.event_handler_attribute_target(handle, name) else {
            return;
        };
        let Some(element) = self
            .dom_host()
            .node(handle)
            .and_then(|node| node.as_element())
        else {
            return;
        };
        let Some(event_type) = inline_handler_event_type(element, name, target.is_window()) else {
            return;
        };
        let present = element.has_attribute(name);
        self.ensure_inline_handlers(target);
        if let Some(previous) = self.events.set_handler(
            target,
            event_type,
            None,
            present.then_some(HandlerValue::Uncompiled(handle)),
        ) {
            self.release_event_callback(previous);
        }
    }
}

pub(crate) fn inline_handler_event_type<'a>(
    element: &crate::dom::native::Element,
    name: &'a str,
    window: bool,
) -> Option<&'a str> {
    let event_type = event_handler_event_type(name)?;
    // Only the HTML, SVG and MathML element interfaces mix in GlobalEventHandlers.
    if element.wrapper_prototype_name() == "Element" {
        return None;
    }
    // These IDL properties forward to Window, but have no HTML source form.
    if matches!(name, "onrejectionhandled" | "onunhandledrejection") {
        return None;
    }
    let on_window = (element.is_html_element("body") || element.is_html_element("frameset"))
        && BODY_WINDOW_PROPERTIES.contains(&name);
    let animation = matches!(name, "onbegin" | "onend" | "onrepeat")
        && element.svg_descriptor().is_some_and(|desc| {
            desc.capabilities
                .contains(moli_svg::SvgCapabilities::ANIMATION)
        });
    (window == on_window
        && (window || animation || GENERIC_EVENT_HANDLER_PROPERTIES.contains(&name)))
    .then_some(event_type)
}

pub(crate) fn compile_inline_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    target: EventTargetHandle,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let name = event_handler_content_attribute_name(event_type)?;
    let source = unsafe { &*host_ptr }
        .dom_host()
        .get_attribute(handle, &name)?;
    let (context, owner) = node_event_handler_target_context(scope, host_ptr, handle)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let previous = owner.enter(scope);
    let object = if target.is_window() {
        Some(context.global(scope))
    } else {
        node_wrapper_from_handle(scope, handle)
    };
    let handler = object.and_then(|object| {
        if !crate::context_bootstrap::event_handler_property_is_exposed(scope, object, &name)
            || !matches!(unsafe { &*host_ptr }.events.handler(target, event_type, None),
                Some(HandlerValue::Uncompiled(node)) if node == handle)
        {
            return None;
        }
        if target.is_window() {
            compile_registered_attribute_handler(scope, host_ptr, handle, &name, &source, &[])
        } else {
            compile_node_event_attribute_handler(
                scope, host_ptr, owner, handle, object, &name, &source,
            )
        }
    });
    owner.restore(scope, previous);
    handler
}

fn compile_node_event_attribute_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    owner: OwnerDispatchScope,
    handle: crate::document_runtime::DomHandle,
    object: v8::Local<'s, v8::Object>,
    handler_name: &str,
    source: &str,
) -> Option<v8::Local<'s, v8::Function>> {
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

    compile_registered_attribute_handler(
        scope,
        runtime_ptr,
        handle,
        handler_name,
        source,
        &context_extensions,
    )
}

/// A nested getter during error reporting sees null. An IDL assignment or
/// attribute mutation during compilation takes precedence over its result.
pub(super) fn compile_registered_attribute_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    name: &str,
    source: &str,
    context_extensions: &[v8::Local<'s, v8::Object>],
) -> Option<v8::Local<'s, v8::Function>> {
    let target = unsafe { &*host_ptr }.event_handler_attribute_target(handle, name)?;
    let event_type = event_handler_event_type(name)?;
    let arguments: &[v8::Local<'s, v8::String>] = if target.is_window() && name == "onerror" {
        &["event", "source", "lineno", "colno", "error"].map(|name| v8str(scope, name))
    } else {
        &[v8str(scope, "event")]
    };
    unsafe { &mut *host_ptr }.events.set_handler(
        target,
        event_type,
        None,
        Some(HandlerValue::Null),
    );
    let handler = compile_event_attribute_handler(
        scope,
        host_ptr,
        handle,
        source,
        arguments,
        context_extensions,
    );
    if !matches!(
        unsafe { &*host_ptr }
            .events
            .handler(target, event_type, None),
        Some(HandlerValue::Null)
    ) {
        return None;
    }
    let handler = handler?;
    if let Some(name) = v8_string(scope, name) {
        handler.set_name(name);
    }
    let target_context = scope.get_current_context();
    unsafe { &mut *host_ptr }.set_registered_content_attribute_event_handler_property(
        scope,
        target,
        event_type,
        Some(handler),
        target_context,
    );
    Some(handler)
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
    let Some(target) =
        unsafe { &*runtime_ptr }.event_handler_attribute_target(handle, &handler_name)
    else {
        rv.set_undefined();
        return;
    };
    set_event_handler_property_for_target(scope, runtime_ptr, target, args.data(), value);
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
        .map(|event_type| match event_type {
            "begin" => "beginEvent",
            "end" => "endEvent",
            "repeat" => "repeatEvent",
            event_type => event_type,
        })
}

fn legacy_lenient_this_event_handler(name: &str) -> bool {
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

pub(crate) fn event_handler_content_attribute_name(event_type: &str) -> Option<String> {
    let event_type = match event_type {
        "begin" | "end" | "repeat" => return None,
        "beginEvent" => "begin",
        "endEvent" => "end",
        "repeatEvent" => "repeat",
        event_type => event_type,
    };
    Some(format!("on{event_type}"))
}
