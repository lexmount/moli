use crate::web_api_interfaces;
use std::ffi::c_void;

use crate::{
    document_runtime::DomHandle,
    native_bridge::{NativeDomBridge, PageScriptHost},
};
use moli_webapi_declare::WebApiFunctionTemplate;

use super::filters::TraversalFilter;
use super::identity::{HOST, STATE_ID, TRAVERSAL_FIELDS};
use super::{
    node_iterator_detach_callback, node_iterator_filter_getter, node_iterator_next_node_callback,
    node_iterator_pointer_before_reference_node_getter, node_iterator_previous_node_callback,
    node_iterator_reference_node_getter, node_iterator_root_getter,
    node_iterator_what_to_show_getter, tree_walker_current_node_getter,
    tree_walker_current_node_setter, tree_walker_filter_getter, tree_walker_first_child_callback,
    tree_walker_last_child_callback, tree_walker_next_node_callback,
    tree_walker_next_sibling_callback, tree_walker_parent_node_callback,
    tree_walker_previous_node_callback, tree_walker_previous_sibling_callback,
    tree_walker_root_getter, tree_walker_what_to_show_getter,
};
use crate::webidl::WebIdlCallbackInterface;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::NodeIterator, enumerable, signature)]
struct NodeIteratorPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = node_iterator_root_getter)]
    root: (),
    #[webapi(accessor_property, resolved_getter = node_iterator_what_to_show_getter)]
    what_to_show: (),
    #[webapi(accessor_property, resolved_getter = node_iterator_filter_getter)]
    filter: (),
    #[webapi(accessor_property, resolved_getter = node_iterator_reference_node_getter)]
    reference_node: (),
    #[webapi(accessor_property, resolved_getter = node_iterator_pointer_before_reference_node_getter)]
    pointer_before_reference_node: (),
    #[webapi(method, length = 0, resolved_callback = node_iterator_next_node_callback)]
    next_node: (),
    #[webapi(method, length = 0, resolved_callback = node_iterator_previous_node_callback)]
    previous_node: (),
    #[webapi(method, length = 0, callback = node_iterator_detach_callback)]
    detach: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TreeWalker, enumerable, signature)]
struct TreeWalkerPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = tree_walker_root_getter)]
    root: (),
    #[webapi(accessor_property, resolved_getter = tree_walker_what_to_show_getter)]
    what_to_show: (),
    #[webapi(accessor_property, resolved_getter = tree_walker_filter_getter)]
    filter: (),
    #[webapi(
        accessor_property,
        resolved_getter = tree_walker_current_node_getter,
        resolved_setter = tree_walker_current_node_setter
    )]
    current_node: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_parent_node_callback)]
    parent_node: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_first_child_callback)]
    first_child: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_last_child_callback)]
    last_child: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_next_sibling_callback)]
    next_sibling: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_previous_sibling_callback)]
    previous_sibling: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_next_node_callback)]
    next_node: (),
    #[webapi(method, length = 0, resolved_callback = tree_walker_previous_node_callback)]
    previous_node: (),
}

pub(crate) fn install_traversal_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let interface = match interface_name {
        "NodeIterator" => web_api_interfaces::NodeIterator::DESCRIPTOR,
        "TreeWalker" => web_api_interfaces::TreeWalker::DESCRIPTOR,
        _ => return,
    };
    TRAVERSAL_FIELDS
        .install(scope, interface, template)
        .expect("traversal fields");
    let prototype = template.prototype_template(scope);
    if interface_name == "NodeIterator" {
        NodeIteratorPrototypeDeclaration::initialize_prototype_template(scope, prototype);
    } else {
        TreeWalkerPrototypeDeclaration::initialize_prototype_template(scope, prototype);
    }
}

fn bind_traversal(
    scope: &mut v8::PinScope<'_, '_>,
    wrapper: v8::Local<'_, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    id: u32,
) {
    let offset = TRAVERSAL_FIELDS.offset(wrapper).expect("traversal fields");
    let runtime = v8::External::new(scope, runtime_ptr as *mut c_void);
    let id = v8::Integer::new_from_unsigned(scope, id);
    assert!(wrapper.set_internal_field(offset + HOST, runtime.into()));
    assert!(wrapper.set_internal_field(offset + STATE_ID, id.into()));
}

pub(in crate::native_bridge) fn build_node_iterator_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    bridge: &mut NativeDomBridge,
    root: DomHandle,
    what_to_show: u32,
    filter: Option<WebIdlCallbackInterface>,
) -> v8::Local<'s, v8::Object> {
    let wrapper = web_api_interfaces::NodeIterator::DESCRIPTOR
        .new_instance(scope)
        .expect("failed to instantiate NodeIterator wrapper");
    let filter = filter.map(|filter| TraversalFilter::new(scope, runtime_ptr, wrapper, filter));
    let id = bridge.register_node_iterator(root, what_to_show, filter);
    bind_traversal(scope, wrapper, runtime_ptr, id);
    wrapper
}

pub(in crate::native_bridge) fn build_tree_walker_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    bridge: &mut NativeDomBridge,
    root: DomHandle,
    what_to_show: u32,
    filter: Option<WebIdlCallbackInterface>,
) -> v8::Local<'s, v8::Object> {
    let wrapper = web_api_interfaces::TreeWalker::DESCRIPTOR
        .new_instance(scope)
        .expect("failed to instantiate TreeWalker wrapper");
    let filter = filter.map(|filter| TraversalFilter::new(scope, runtime_ptr, wrapper, filter));
    let id = bridge.register_tree_walker(root, what_to_show, filter);
    bind_traversal(scope, wrapper, runtime_ptr, id);
    wrapper
}
