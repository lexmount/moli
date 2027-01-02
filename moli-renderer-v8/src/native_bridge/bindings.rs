use crate::web_api_interfaces;
use std::{cell::OnceCell, collections::HashMap, ffi::c_void, rc::Rc};

use moli_webapi_declare::{WebApiInterfaceDescriptor, WebApiObjectTemplate};

use super::super::context_bootstrap::bridge_descriptor::{
    BridgeDescriptor, WrapperKind, node_bridge_descriptors,
};
use super::{BridgeHandle, PageScriptHost, ReflectorId, element, window};

mod native_template;
mod node_template;

use crate::context_bootstrap::IntrinsicInterface;
pub(crate) use native_template::native_bridge_template;
use node_template::install_node_wrapper_template;

/// Native Page ownership does not require V8 wrapper templates. The first
/// Window bootstrap initializes these while its isolate is entered.
pub(crate) struct NativeBridgeBindings {
    templates: Option<NativeBridgeTemplates>,
}

impl NativeBridgeBindings {
    pub(crate) fn deferred() -> Self {
        Self { templates: None }
    }

    pub(crate) fn build(
        scope: &mut v8::PinScope<'_, '_, ()>,
        global: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin: v8::Local<'_, v8::ObjectTemplate>,
    ) -> Self {
        Self {
            templates: Some(NativeBridgeTemplates::build(scope, global, cross_origin)),
        }
    }

    pub(crate) fn initialize_if_needed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        global: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin: v8::Local<'_, v8::ObjectTemplate>,
    ) {
        if self.templates.is_none() {
            *self = Self::build(scope, global, cross_origin);
        }
    }

    pub(crate) fn build_peer_in_scope(&self, scope: &mut v8::PinScope<'_, '_>) -> Self {
        Self {
            templates: Some(std::ops::Deref::deref(self).build_peer_in_scope(scope)),
        }
    }
}

impl std::ops::Deref for NativeBridgeBindings {
    type Target = NativeBridgeTemplates;
    fn deref(&self) -> &Self::Target {
        self.templates
            .as_ref()
            .expect("Window bindings must be initialized before creating JS wrappers")
    }
}

impl std::ops::DerefMut for NativeBridgeBindings {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.templates
            .as_mut()
            .expect("Window bindings must be initialized before creating JS wrappers")
    }
}

// This is the allocation table for the two auxiliary property wrappers.
// The lazy registry reads this same table before installing any signatures.
const PROPERTY_REFLECTORS: [(WrapperKind, WebApiInterfaceDescriptor); 2] = [
    (
        WrapperKind::ClassList,
        web_api_interfaces::DOMTokenList::DESCRIPTOR,
    ),
    (
        WrapperKind::Dataset,
        web_api_interfaces::DOMStringMap::DESCRIPTOR,
    ),
];

pub(crate) fn reflector_interfaces() -> impl Iterator<Item = WebApiInterfaceDescriptor> {
    node_bridge_descriptors()
        .iter()
        .map(|node| node.interface)
        .chain(PROPERTY_REFLECTORS.map(|(_, interface)| interface))
}

// Reflector templates install native callbacks only. Pages in one isolate can
// share them, while prototypes and instances stay in their own contexts.
struct ReflectorTemplates {
    entries: HashMap<&'static str, NodeWrapperTemplate>,
    properties: [OnceCell<ReflectorFactory>; PROPERTY_REFLECTORS.len()],
}

impl ReflectorTemplates {
    fn for_isolate(scope: &mut v8::PinScope<'_, '_, ()>) -> Rc<Self> {
        if let Some(templates) = scope.get_slot::<Rc<Self>>() {
            return templates.clone();
        }
        let entries = node_bridge_descriptors()
            .iter()
            .map(|descriptor| {
                (
                    descriptor.interface.name(),
                    NodeWrapperTemplate {
                        descriptor,
                        factory: OnceCell::new(),
                    },
                )
            })
            .collect();
        let templates = Rc::new(Self {
            entries,
            properties: std::array::from_fn(|_| OnceCell::new()),
        });
        scope.set_slot(templates.clone());
        templates
    }
}

struct NodeWrapperTemplate {
    descriptor: &'static BridgeDescriptor,
    factory: OnceCell<ReflectorFactory>,
}

struct ReflectorFactory {
    objects: WebApiObjectTemplate,
    interface: IntrinsicInterface,
}

// Called before V8 publishes the FunctionTemplate, even if it is first
// requested by a constructor lookup instead of a native wrapper allocation.
pub(crate) fn prepare_node_instance_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    constructor: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let templates = ReflectorTemplates::for_isolate(scope);
    if let Some(slot) = templates.entries.get(name) {
        let template = constructor.instance_template(scope);
        assert_eq!(template.internal_field_count(), 1);
        install_node_wrapper_template(scope, template, slot.descriptor);
    }
}

impl ReflectorFactory {
    fn get_or_init<'a>(
        cell: &'a OnceCell<Self>,
        scope: &mut v8::PinScope<'_, '_>,
        descriptor: WebApiInterfaceDescriptor,
    ) -> &'a Self {
        cell.get_or_init(|| {
            v8::scope!(let scope, scope);
            let (template, interface) = IntrinsicInterface::template(scope, descriptor.name())
                .expect("reflector interface template must be available");
            Self {
                objects: WebApiObjectTemplate::new(v8::Global::new(scope, template), descriptor),
                interface,
            }
        })
    }

    fn instantiate<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: Option<ReflectorId>,
    ) -> anyhow::Result<v8::Local<'s, v8::Object>> {
        self.interface.ensure_ready(scope)?;
        Ok(self
            .objects
            .new_instance_with_handle(scope, id.map(ReflectorId::raw))?)
    }
}

impl NodeWrapperTemplate {
    fn factory(&self, scope: &mut v8::PinScope<'_, '_>) -> &ReflectorFactory {
        ReflectorFactory::get_or_init(&self.factory, scope, self.descriptor.interface)
    }

    fn instantiate<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        reflector_id: Option<ReflectorId>,
    ) -> anyhow::Result<v8::Local<'s, v8::Object>> {
        let prototype_name = self.descriptor.interface.name();
        let wrapper = self.factory(scope).instantiate(scope, reflector_id)?;
        if matches!(prototype_name, "Document" | "HTMLDocument" | "XMLDocument") {
            crate::context_bootstrap::install_constructed_document_location_runtime_state(
                scope, wrapper,
            )?;
        }
        element::install_specialized_instance_properties(
            scope,
            wrapper,
            self.descriptor.instance_cleanup,
        );
        Ok(wrapper)
    }
}

// Detached nodes use the same realm-specific interface and handlers as
// live wrappers. Their identity lives in detached state, not a reflector.
pub(super) fn new_detached_node_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    let templates = ReflectorTemplates::for_isolate(scope);
    templates
        .entries
        .get(interface)?
        .instantiate(scope, None)
        .ok()
}

pub(crate) struct NativeBridgeTemplates {
    window_global_template: v8::Global<v8::ObjectTemplate>,
    cross_origin_window_global_template: v8::Global<v8::ObjectTemplate>,
    reflectors: Rc<ReflectorTemplates>,
}

fn wrapper_kind_for_handle(handle: &BridgeHandle) -> WrapperKind {
    match handle {
        BridgeHandle::Window => WrapperKind::Window,
        BridgeHandle::ClassList(_, _) => WrapperKind::ClassList,
        BridgeHandle::Dataset(_) => WrapperKind::Dataset,
        BridgeHandle::Style(_) => WrapperKind::Style,
        BridgeHandle::ComputedStyle(_, _) => WrapperKind::ComputedStyle,
        BridgeHandle::Node(_) => WrapperKind::Node,
    }
}

fn prototype_name_for_handle(host_ptr: *mut PageScriptHost, handle: &BridgeHandle) -> &'static str {
    match handle {
        BridgeHandle::Window => "Window",
        BridgeHandle::ClassList(_, _) => "DOMTokenList",
        BridgeHandle::Dataset(_) => "DOMStringMap",
        BridgeHandle::Style(_) | BridgeHandle::ComputedStyle(_, _) => "CSSStyleProperties",
        BridgeHandle::Node(node_handle) => {
            use crate::dom::native::NodeData;
            let runtime = unsafe { &*host_ptr };
            let dom = runtime.dom_host();
            let Some(node) = dom.node(*node_handle) else {
                return "Node";
            };
            match node.data() {
                NodeData::Document(document) => document.interface_name(),
                NodeData::DocumentFragment(_) if dom.is_shadow_root(*node_handle) => "ShadowRoot",
                NodeData::Element(element)
                    if crate::custom_elements::is_valid_custom_element_name(
                        element.local_name(),
                    ) && runtime
                        .custom_elements_for_node_handle(*node_handle)
                        .is_some_and(|store| store.is_failed_construction_handle(*node_handle)) =>
                {
                    "HTMLUnknownElement"
                }
                _ => node.wrapper_prototype_name(),
            }
        }
    }
}

impl NativeBridgeTemplates {
    pub(crate) fn build_peer_in_scope(&self, scope: &mut v8::PinScope<'_, '_>) -> Self {
        let window_template = v8::Local::new(scope, &self.window_global_template);
        let cross_origin_template =
            v8::Local::new(scope, &self.cross_origin_window_global_template);
        Self::build(scope, window_template, cross_origin_template)
    }

    pub(crate) fn build(
        scope: &mut v8::PinScope<'_, '_, ()>,
        window_global_template: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin_window_global_template: v8::Local<'_, v8::ObjectTemplate>,
    ) -> Self {
        let reflectors = ReflectorTemplates::for_isolate(scope);

        Self {
            window_global_template: v8::Global::new(scope, window_global_template),
            cross_origin_window_global_template: v8::Global::new(
                scope,
                cross_origin_window_global_template,
            ),
            reflectors,
        }
    }

    pub(crate) fn window_global_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::ObjectTemplate> {
        v8::Local::new(scope, &self.window_global_template)
    }

    pub(super) fn instantiate_wrapper<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: BridgeHandle,
        reflector_id: ReflectorId,
    ) -> v8::Local<'s, v8::Object> {
        let prototype_name = prototype_name_for_handle(host_ptr, &handle);
        let wrapper_kind = wrapper_kind_for_handle(&handle);
        match wrapper_kind {
            WrapperKind::Node => {
                let template = self
                    .reflectors
                    .entries
                    .get(prototype_name)
                    .unwrap_or_else(|| {
                        panic!("missing native wrapper template for `{prototype_name}`")
                    });
                let wrapper = template
                    .instantiate(scope, Some(reflector_id))
                    .expect("native node wrapper should initialize");
                // The first reference may come from ownerDocument, without
                // ever reading Window.document. Detached documents keep null.
                if matches!(prototype_name, "HTMLDocument" | "Document" | "XMLDocument")
                    && let BridgeHandle::Node(handle) = handle
                {
                    let document = super::WindowEnvironmentSettings::for_current_realm(scope)
                        .map(|settings| settings.document_handle())
                        .unwrap_or_else(|| unsafe { &*host_ptr }.document_handle());
                    if handle == document {
                        let window = scope.get_current_context().global(scope);
                        crate::context_bootstrap::sync_document_location_runtime_state_from_window(
                            scope, wrapper, window,
                        );
                    }
                }
                wrapper
            }
            WrapperKind::Window => {
                // Window identity lives in the context's Window cache. No
                // consumer unwraps it as a DOM reflector.
                let wrapper = self.instantiate_window_shell(scope, host_ptr);
                window::sync_window_wrapper_function_identity(scope, wrapper);
                wrapper
            }
            WrapperKind::ClassList | WrapperKind::Dataset => {
                let (cell, (_, interface)) = self
                    .reflectors
                    .properties
                    .iter()
                    .zip(PROPERTY_REFLECTORS)
                    .find(|(_, (kind, _))| *kind == wrapper_kind)
                    .expect("property wrapper must have a factory");
                ReflectorFactory::get_or_init(cell, scope, interface)
                    .instantiate(scope, Some(reflector_id))
                    .expect("element property wrapper should initialize")
            }
            WrapperKind::Style | WrapperKind::ComputedStyle => {
                let wrapper = web_api_interfaces::CSSStyleProperties::DESCRIPTOR
                    .new_instance(scope)
                    .expect("CSSStyleProperties wrapper should initialize");
                let owner = moli_webapi::css_declarations::STYLE_PROPERTIES
                    .offset(wrapper)
                    .expect("CSS style fields");
                let id = v8::Number::new(scope, reflector_id.raw() as f64);
                assert!(wrapper.set_internal_field(owner + 1, id.into()));
                wrapper
            }
        }
    }

    pub(super) fn instantiate_window_shell<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
    ) -> v8::Local<'s, v8::Object> {
        let wrapper = window::window_wrapper_template(scope)
            .new_instance(scope)
            .expect("failed to instantiate synthetic Window wrapper");
        let host_external = v8::External::new(scope, host_ptr as *mut c_void);
        crate::util::set_window_wrapper_host(scope, wrapper, host_external);
        web_api_interfaces::Window::DESCRIPTOR
            .initialize(scope, wrapper)
            .expect("Window wrapper identity should initialize");
        set_named_constructor_prototype(scope, wrapper, "Window");
        wrapper
    }

    pub(super) fn instantiate_window_proxy_shell<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
    ) -> (v8::Local<'s, v8::Object>, v8::Global<v8::Context>) {
        // A cross-origin facade exposes a deliberately restricted Window
        // surface. It must not inherit the same-origin [Global] own
        // properties, especially non-configurable Window.location, before
        // its cross-origin accessors are installed.
        let global_template = v8::Local::new(scope, &self.cross_origin_window_global_template);
        let context = v8::Context::new(
            scope,
            v8::ContextOptions {
                global_template: Some(global_template),
                ..Default::default()
            },
        );
        // A facade has no LocalWindow identity. Its unique default token must
        // force every external access through the cross-origin handlers.
        let global = context.global(scope);
        (global, v8::Global::new(scope, context))
    }

    pub(super) fn attach_window_proxy_shell_to_facade<'s, 'i>(
        &self,
        scope: &mut v8::PinScope<'s, 'i, ()>,
        window_proxy: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Context>> {
        let global_template = v8::Local::new(scope, &self.cross_origin_window_global_template);
        let context = v8::Context::new(
            scope,
            v8::ContextOptions {
                global_template: Some(global_template),
                global_object: Some(window_proxy.into()),
                ..Default::default()
            },
        );
        context
            .global(scope)
            .strict_equals(window_proxy.into())
            .then_some(context)
    }
}

pub(super) fn set_named_constructor_prototype(
    scope: &mut v8::PinScope<'_, '_>,
    wrapper: v8::Local<'_, v8::Object>,
    constructor_name: &str,
) {
    // Wrapper identity is tied to the realm's trusted interface, not the
    // author-visible global property. The latter is configurable and may have
    // been replaced after lazy interface materialization.
    let prototype =
        crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, constructor_name)
            .unwrap_or_else(|error| {
                panic!("failed to materialize intrinsic `{constructor_name}` prototype: {error}")
            });
    let updated = wrapper
        .set_prototype(scope, prototype.into())
        .unwrap_or_else(|| panic!("failed to set `{constructor_name}` wrapper prototype"));
    assert!(
        updated,
        "V8 rejected the intrinsic `{constructor_name}` wrapper prototype"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;

    #[test]
    fn node_templates_are_lazy_and_reused_across_contexts_in_one_isolate() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let _assets = crate::context_bootstrap::ContextBootstrapAssets::build(scope).unwrap();
        let templates = ReflectorTemplates::for_isolate(scope);
        assert!(templates.properties.iter().all(|slot| slot.get().is_none()));
        assert!(
            templates
                .entries
                .values()
                .all(|slot| slot.factory.get().is_none())
        );
        for _ in 0..2 {
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let peer = ReflectorTemplates::for_isolate(scope);
            assert!(Rc::ptr_eq(&templates, &peer));
            for (slot, (_, descriptor)) in peer.properties.iter().zip(PROPERTY_REFLECTORS) {
                let factory = ReflectorFactory::get_or_init(slot, scope, descriptor);
                let instance = factory
                    .objects
                    .new_instance_with_handle(scope, Some(42))
                    .unwrap();
                assert_eq!(instance.get_creation_context(scope), Some(context));
                assert!(descriptor.is_instance(scope, instance));
                assert_eq!(
                    moli_webapi_declare::web_api_object_handle(scope, instance),
                    Some(42)
                );
                assert!(!web_api_interfaces::Node::is_instance(scope, instance));
            }
            let (owner, _) =
                IntrinsicInterface::constructor_template(scope, "HTMLFormElement").unwrap();
            let factory = peer.entries["HTMLFormElement"].factory(scope);
            let raw = v8::Local::new(scope, factory.objects.template())
                .new_instance(scope)
                .unwrap();
            assert!(moli_webapi_declare::web_api_object_type(scope, raw).is_none());
            let live = factory.objects.new_instance(scope).unwrap();
            assert_eq!(live.get_creation_context(scope), Some(context));
            assert!(owner.has_instance(live.into()));
            assert!(moli_webapi_declare::implements_interface(
                scope, live, "Node"
            ));
        }
        assert_eq!(
            templates
                .entries
                .values()
                .filter(|slot| slot.factory.get().is_some())
                .count(),
            1
        );
    }
}
