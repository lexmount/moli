use crate::web_api_interfaces;
use std::{
    cell::{Cell, OnceCell},
    collections::HashMap,
    ffi::c_void,
    rc::Rc,
};

use moli_webapi_declare::WebApiObjectTemplate;

use super::super::context_bootstrap::bridge_descriptor::{
    BridgeDescriptor, WrapperKind, node_bridge_descriptors,
};
use super::{
    BridgeHandle, PageScriptHost, ReflectorId, collections, document, element, traversal, window,
};

mod native_template;
mod node_template;

use crate::context_bootstrap::IntrinsicInterface;
pub(crate) use native_template::native_bridge_template;
use node_template::install_node_wrapper_template;

/// Native Page ownership does not require V8 wrapper templates. The first
/// Window bootstrap initializes these while its isolate is entered.
pub(crate) struct NativeBridgeBindings {
    isolate_ptr: v8::UnsafeRawIsolatePtr,
    templates: Option<NativeBridgeTemplates>,
}

impl NativeBridgeBindings {
    pub(crate) fn deferred(isolate_ptr: v8::UnsafeRawIsolatePtr) -> Self {
        Self {
            isolate_ptr,
            templates: None,
        }
    }

    pub(crate) fn build(
        scope: &mut v8::PinScope<'_, '_, ()>,
        isolate_ptr: v8::UnsafeRawIsolatePtr,
        global: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin: v8::Local<'_, v8::ObjectTemplate>,
    ) -> Self {
        Self {
            isolate_ptr,
            templates: Some(NativeBridgeTemplates::build(
                scope,
                isolate_ptr,
                global,
                cross_origin,
            )),
        }
    }

    pub(crate) fn initialize_if_needed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        global: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin: v8::Local<'_, v8::ObjectTemplate>,
    ) {
        if self.templates.is_none() {
            *self = Self::build(scope, self.isolate_ptr, global, cross_origin);
        }
    }

    pub(crate) fn build_peer_in_scope(&self, scope: &mut v8::PinScope<'_, '_>) -> Self {
        Self {
            isolate_ptr: self.isolate_ptr,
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

// Node templates install native callbacks only. Pages in one isolate can
// share them, while prototypes and instances stay in their own contexts.
struct NodeWrapperTemplates {
    by_name: HashMap<&'static str, usize>,
    entries: Box<[NodeWrapperTemplate]>,
    inline_hints: [Cell<Option<(&'static str, usize)>>; 8],
}

impl NodeWrapperTemplates {
    fn for_isolate(scope: &mut v8::PinScope<'_, '_, ()>) -> Rc<Self> {
        if let Some(templates) = scope.get_slot::<Rc<Self>>() {
            return templates.clone();
        }
        let entries: Box<[_]> = node_bridge_descriptors()
            .iter()
            .enumerate()
            .map(|(index, descriptor)| NodeWrapperTemplate {
                index,
                descriptor,
                factory: OnceCell::new(),
            })
            .collect();
        let by_name = entries
            .iter()
            .map(|entry| (entry.descriptor.interface.name(), entry.index))
            .collect();
        let templates = Rc::new(Self {
            by_name,
            entries,
            inline_hints: [const { Cell::new(None) }; 8],
        });
        scope.set_slot(templates.clone());
        templates
    }

    fn get(&self, name: &str) -> Option<&NodeWrapperTemplate> {
        Some(&self.entries[*self.by_name.get(name)?])
    }

    /// Nested elements often alternate between a few interfaces.
    /// Only store successful template choices, never a realm or instance.
    #[inline]
    fn inline(&self, name: &'static str) -> Option<&NodeWrapperTemplate> {
        use crate::context_bootstrap::bridge_descriptor::InstanceCleanup;
        // Length just selects a bucket. Only the exact same static string
        // hits. Other names and equal strings at different addresses take
        // the ordinary lookup and eligibility checks below.
        let hint = &self.inline_hints[name.len() % self.inline_hints.len()];
        if let Some((cached, index)) = hint.get()
            && std::ptr::eq(cached, name)
        {
            return Some(&self.entries[index]);
        }
        let entry = self.get(name)?;
        if entry.has_interceptors()
            || !matches!(entry.descriptor.instance_cleanup, InstanceCleanup::None)
        {
            return None;
        }
        hint.set(Some((name, entry.index)));
        Some(entry)
    }
}

pub(super) struct NodeWrapperTemplate {
    index: usize,
    descriptor: &'static BridgeDescriptor,
    factory: OnceCell<NodeFactory>,
}

struct NodeFactory {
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
    let templates = NodeWrapperTemplates::for_isolate(scope);
    if let Some(slot) = templates.get(name) {
        let template = constructor.instance_template(scope);
        assert!(template.set_internal_field_count(2));
        install_node_wrapper_template(scope, template, slot.descriptor);
    }
}

impl NodeWrapperTemplate {
    // Interceptors use the intrinsic template too, but their wrappers
    // still need the full factory instead of cloning a plain instance.
    fn has_interceptors(&self) -> bool {
        matches!(
            self.descriptor.interface.name(),
            "HTMLDocument" | "HTMLFormElement" | "HTMLSelectElement"
        )
    }

    fn factory(&self, scope: &mut v8::PinScope<'_, '_>) -> &NodeFactory {
        self.factory.get_or_init(|| {
            v8::scope!(let scope, scope);
            let (template, interface) =
                IntrinsicInterface::template(scope, self.descriptor.interface.name())
                    .expect("node interface template must be available");
            NodeFactory {
                objects: WebApiObjectTemplate::new(
                    v8::Global::new(scope, template),
                    self.descriptor.interface,
                ),
                interface,
            }
        })
    }

    fn allocate<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        self.try_allocate(scope)
            .expect("native node wrapper should initialize")
    }

    fn try_allocate<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> anyhow::Result<v8::Local<'s, v8::Object>> {
        let factory = self.factory(scope);
        factory.interface.ensure_ready(scope)?;
        factory.objects.new_instance(scope).map_err(Into::into)
    }

    fn instantiate<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        reflector_id: Option<ReflectorId>,
    ) -> anyhow::Result<v8::Local<'s, v8::Object>> {
        let prototype_name = self.descriptor.interface.name();
        let wrapper = self.try_allocate(scope)?;
        if let Some(id) = reflector_id {
            set_reflector_id(scope, wrapper, id);
        }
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
    let templates = NodeWrapperTemplates::for_isolate(scope);
    templates.get(interface)?.instantiate(scope, None).ok()
}

// The owning host is already installed in every live V8 context. Only
// Window wrappers need a separate object-local host marker.
fn set_reflector_id(
    scope: &mut v8::PinScope<'_, '_>,
    wrapper: v8::Local<'_, v8::Object>,
    reflector_id: ReflectorId,
) {
    assert!(
        wrapper.set_internal_field(1, v8::Number::new(scope, reflector_id.raw() as f64).into()),
        "native wrapper must expose its reflector identity field"
    );
}

unsafe extern "C" {
    fn moli_clone_node_wrapper(
        isolate: v8::UnsafeRawIsolatePtr,
        boilerplate: &v8::Object,
    ) -> v8::SealedLocal<v8::Object>;
}

// The realm owns its unbound objects through V8 context slots. Rust keeps
// a graph ID, readiness bits and a weak realm identity. Retiring a realm does
// not leave its prototype chain rooted by the bridge.
struct ReadyNodeInterfaces {
    graph: u64,
    realm: v8::Weak<v8::Context>,
    entries: Box<[Cell<bool>]>,
}

pub(crate) struct NativeBridgeTemplates {
    ready_nodes: OnceCell<ReadyNodeInterfaces>,
    isolate_ptr: v8::UnsafeRawIsolatePtr,
    window_global_template: v8::Global<v8::ObjectTemplate>,
    cross_origin_window_global_template: v8::Global<v8::ObjectTemplate>,
    node_wrapper_templates: Rc<NodeWrapperTemplates>,
    collection_wrapper_template: v8::Global<v8::ObjectTemplate>,
    static_handle_node_list_wrapper_template: v8::Global<v8::ObjectTemplate>,
    live_collection_wrapper_template: v8::Global<v8::ObjectTemplate>,
    node_iterator_wrapper_template: v8::Global<v8::ObjectTemplate>,
    tree_walker_wrapper_template: v8::Global<v8::ObjectTemplate>,
    dom_string_map_wrapper_template: v8::Global<v8::ObjectTemplate>,
    named_node_map_wrapper_template: v8::Global<v8::ObjectTemplate>,
}

fn open_object_template<'a>(
    isolate_ptr: &mut v8::UnsafeRawIsolatePtr,
    template: &'a v8::Global<v8::ObjectTemplate>,
) -> &'a v8::ObjectTemplate {
    let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate_ptr) };
    // SAFETY: every template in NativeBridgeTemplates belongs to this isolate,
    // and these references are only exposed while its renderer thread owns and
    // has entered the isolate. The returned reference cannot outlive `template`.
    unsafe { template.open(isolate) }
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
        BridgeHandle::Node(id) => {
            let runtime = unsafe { &*host_ptr };
            runtime
                .dom_host()
                .node(*id)
                .map(|node| node_prototype_name(runtime, node))
                .unwrap_or("Node")
        }
    }
}

fn node_prototype_name(host: &PageScriptHost, node: &crate::dom::native::Node) -> &'static str {
    match node.data() {
        crate::dom::native::NodeData::Document(document) => document.interface_name(),
        _ if node.is_document_fragment() && host.dom_host().is_shadow_root(node.id()) => {
            "ShadowRoot"
        }
        _ if node
            .local_name()
            .is_some_and(crate::custom_elements::is_valid_custom_element_name)
            && host
                .custom_elements_for_node_handle(node.id())
                .is_some_and(|store| store.is_failed_construction_handle(node.id())) =>
        {
            "HTMLUnknownElement"
        }
        _ => node.wrapper_prototype_name(),
    }
}

impl NativeBridgeTemplates {
    pub(super) fn allocate_primary_node<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'_, v8::Context>,
        template: &NodeWrapperTemplate,
        graph: u64,
        marker: impl FnOnce(&mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Symbol>,
    ) -> v8::Local<'s, v8::Object> {
        debug_assert_eq!(scope.get_current_context(), context);
        let ready = self.ready_nodes.get_or_init(|| ReadyNodeInterfaces {
            graph,
            realm: v8::Weak::new(scope, context),
            entries: vec![Cell::new(false); node_bridge_descriptors().len()].into_boxed_slice(),
        });
        // Clone the immutable type and the private graph marker together.
        // The marker selects a graph, never a node. The source stays unbound
        // and every clone gets a new traced edge before publication.
        let allocate = |scope: &mut v8::PinScope<'s, '_>| {
            let object = template.allocate(scope);
            assert!(object.set_internal_field(1, marker(scope).into()));
            object
        };
        if ready.graph != graph || ready.realm != context {
            return allocate(scope);
        }
        let initialized = &ready.entries[template.index];
        let slot = moli_v8_util::context_slots::node_wrapper_template(template.index);
        let boilerplate = if initialized.get() {
            let object = context
                .get_embedder_data(scope, slot)
                .expect("initialized Node template");
            v8::Local::<v8::Object>::try_from(object).expect("Node template is an object")
        } else {
            // Never expose the source to script or bind it to a native record.
            let object = allocate(scope);
            context.set_embedder_data(slot, object.into());
            initialized.set(true);
            object
        };
        // SAFETY: The caller verified this host and the active main realm.
        // The source and clone are rooted in the current handle scope.
        // Only plain interface templates with no instance cleanup reach
        // here. Each clone receives its own native binding after return.
        unsafe { scope.unseal(moli_clone_node_wrapper(self.isolate_ptr, &boilerplate)) }
    }

    /// Resolve the template during the native borrow. Only ordinary
    /// interface instances can be published directly after allocation.
    /// Documents, interceptors and instance cleanup use the full factory.
    pub(super) fn inline_node_template(
        &self,
        host: &PageScriptHost,
        node: crate::dom::native::NodeRef<'_>,
    ) -> Option<&NodeWrapperTemplate> {
        use crate::dom::native::NodeData;
        let prototype = match node.data() {
            NodeData::Document(_) => return None,
            NodeData::Text(_) => "Text",
            // Fresh parser elements with no handle have never run custom
            // construction. Other kinds keep document and registry checks.
            NodeData::Element(element) if node.existing_id().is_none() => {
                element.wrapper_prototype_name()
            }
            _ => node_prototype_name(host, node.value()),
        };
        self.node_wrapper_templates.inline(prototype)
    }

    pub(crate) fn build_peer_in_scope(&self, scope: &mut v8::PinScope<'_, '_>) -> Self {
        let window_template = v8::Local::new(scope, &self.window_global_template);
        let cross_origin_template =
            v8::Local::new(scope, &self.cross_origin_window_global_template);
        Self::build(
            scope,
            self.isolate_ptr,
            window_template,
            cross_origin_template,
        )
    }

    pub(crate) fn build(
        scope: &mut v8::PinScope<'_, '_, ()>,
        isolate_ptr: v8::UnsafeRawIsolatePtr,
        window_global_template: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin_window_global_template: v8::Local<'_, v8::ObjectTemplate>,
    ) -> Self {
        let node_wrapper_templates = NodeWrapperTemplates::for_isolate(scope);
        let collection_wrapper_template = collections::build_collection_wrapper_template(scope);
        let static_handle_node_list_wrapper_template =
            collections::build_static_handle_node_list_wrapper_template(scope);
        let live_collection_wrapper_template =
            collections::build_live_collection_wrapper_template(scope);
        let node_iterator_wrapper_template = traversal::build_node_iterator_wrapper_template(scope);
        let tree_walker_wrapper_template = traversal::build_tree_walker_wrapper_template(scope);
        let dom_string_map_wrapper_template = element::build_dom_string_map_wrapper_template(scope);
        let named_node_map_wrapper_template =
            document::build_named_node_map_wrapper_template(scope);

        Self {
            ready_nodes: OnceCell::new(),
            isolate_ptr,
            window_global_template: v8::Global::new(scope, window_global_template),
            cross_origin_window_global_template: v8::Global::new(
                scope,
                cross_origin_window_global_template,
            ),
            node_wrapper_templates,
            collection_wrapper_template: v8::Global::new(scope, collection_wrapper_template),
            static_handle_node_list_wrapper_template: v8::Global::new(
                scope,
                static_handle_node_list_wrapper_template,
            ),
            live_collection_wrapper_template: v8::Global::new(
                scope,
                live_collection_wrapper_template,
            ),
            node_iterator_wrapper_template: v8::Global::new(scope, node_iterator_wrapper_template),
            tree_walker_wrapper_template: v8::Global::new(scope, tree_walker_wrapper_template),
            dom_string_map_wrapper_template: v8::Global::new(
                scope,
                dom_string_map_wrapper_template,
            ),
            named_node_map_wrapper_template: v8::Global::new(
                scope,
                named_node_map_wrapper_template,
            ),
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
        let wrapper = match wrapper_kind {
            WrapperKind::Node => {
                let template = self
                    .node_wrapper_templates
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
                return wrapper;
            }
            WrapperKind::Window => window::window_wrapper_template(scope).new_instance(scope),
            WrapperKind::ClassList => {
                let wrapper = web_api_interfaces::DOMTokenList::DESCRIPTOR
                    .new_instance(scope)
                    .expect("DOMTokenList wrapper should initialize");
                set_reflector_id(scope, wrapper, reflector_id);
                return wrapper;
            }
            WrapperKind::Dataset => self.dom_string_map_wrapper_template().new_instance(scope),
            WrapperKind::Style | WrapperKind::ComputedStyle => {
                let wrapper = web_api_interfaces::CSSStyleProperties::DESCRIPTOR
                    .new_instance(scope)
                    .expect("CSSStyleProperties wrapper should initialize");
                set_reflector_id(scope, wrapper, reflector_id);
                return wrapper;
            }
        }
        .unwrap_or_else(|| panic!("failed to instantiate `{prototype_name}` wrapper"));
        if matches!(wrapper_kind, WrapperKind::Window) {
            // Window brand checks can cross realm boundaries, so the small
            // number of Window wrappers retain their object-local host marker.
            let host_external = v8::External::new(scope, host_ptr as *mut c_void);
            assert!(
                wrapper.set_internal_field(super::WRAPPER_HOST_FIELD, host_external.into()),
                "Window wrapper must expose its runtime field"
            );
            assert!(
                wrapper.set_internal_field(
                    1,
                    v8::Number::new(scope, reflector_id.raw() as f64).into(),
                ),
                "Window wrapper must expose its reflector identity field"
            );
        } else {
            set_reflector_id(scope, wrapper, reflector_id);
        }
        web_api_interfaces::initialize(scope, wrapper, prototype_name)
            .expect("native wrapper identity should initialize");
        set_named_constructor_prototype(scope, wrapper, prototype_name);
        if matches!(wrapper_kind, WrapperKind::Window) {
            window::sync_window_wrapper_function_identity(scope, wrapper);
        }
        wrapper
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
        assert!(
            wrapper.set_internal_field(super::WRAPPER_HOST_FIELD, host_external.into()),
            "synthetic Window wrapper must expose its runtime field"
        );
        assert!(
            wrapper.set_internal_field(1, v8::Number::new(scope, 0.0).into()),
            "synthetic Window wrapper must expose its shell marker"
        );
        web_api_interfaces::Window::DESCRIPTOR
            .initialize(scope, wrapper)
            .expect("synthetic Window identity should initialize");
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

    pub(super) fn collection_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        open_object_template(&mut self.isolate_ptr, &self.collection_wrapper_template)
    }

    pub(super) fn new_static_node_list<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Object> {
        v8::Local::new(scope, &self.static_handle_node_list_wrapper_template)
            .new_instance(scope)
            .expect("static NodeList template must produce an API wrapper")
    }

    pub(super) fn live_collection_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        open_object_template(
            &mut self.isolate_ptr,
            &self.live_collection_wrapper_template,
        )
    }

    pub(super) fn node_iterator_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        open_object_template(&mut self.isolate_ptr, &self.node_iterator_wrapper_template)
    }

    pub(super) fn tree_walker_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        open_object_template(&mut self.isolate_ptr, &self.tree_walker_wrapper_template)
    }

    fn dom_string_map_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        open_object_template(&mut self.isolate_ptr, &self.dom_string_map_wrapper_template)
    }

    pub(super) fn named_node_map_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        open_object_template(&mut self.isolate_ptr, &self.named_node_map_wrapper_template)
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
        let templates = NodeWrapperTemplates::for_isolate(scope);
        assert!(
            templates
                .entries
                .iter()
                .all(|slot| slot.factory.get().is_none())
        );
        // Span and head share a bucket with body (instance cleanup)
        // and form (interceptors), both excluded from inline allocation.
        // Replacements must preserve both identity and eligibility.
        for name in [
            "HTMLElement",
            "HTMLElement",
            "Text",
            "HTMLSpanElement",
            "HTMLHeadElement",
            "HTMLSpanElement",
            "HTMLElement",
        ] {
            let template = templates.inline(name).unwrap_or_else(|| panic!("{name}"));
            assert!(std::ptr::eq(template, templates.get(name).unwrap()));
            for excluded in [
                "HTMLBodyElement",
                "HTMLFormElement",
                "HTMLSelectElement",
                "HTMLDocument",
                "Unknown",
            ] {
                assert!(templates.inline(excluded).is_none(), "{excluded}");
            }
        }
        for _ in 0..2 {
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let peer = NodeWrapperTemplates::for_isolate(scope);
            assert!(Rc::ptr_eq(&templates, &peer));
            let (owner, _) =
                IntrinsicInterface::constructor_template(scope, "HTMLFormElement").unwrap();
            let factory = peer.get("HTMLFormElement").unwrap().factory(scope);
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
                .iter()
                .filter(|slot| slot.factory.get().is_some())
                .count(),
            1
        );
    }
}
