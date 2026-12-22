use super::NativeDomBridge;

impl NativeDomBridge {
    pub(crate) fn node_wrapper_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        interface: &'static str,
    ) -> Option<v8::Local<'s, v8::ObjectTemplate>> {
        self.bindings.node_wrapper_template(scope, interface)
    }

    pub(crate) fn collection_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        self.bindings.collection_wrapper_template()
    }

    pub(crate) fn static_handle_node_list_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        self.bindings.static_handle_node_list_wrapper_template()
    }

    pub(crate) fn live_collection_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        self.bindings.live_collection_wrapper_template()
    }

    pub(crate) fn named_node_map_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        self.bindings.named_node_map_wrapper_template()
    }

    pub(crate) fn node_iterator_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        self.bindings.node_iterator_wrapper_template()
    }

    pub(crate) fn tree_walker_wrapper_template(&mut self) -> &v8::ObjectTemplate {
        self.bindings.tree_walker_wrapper_template()
    }
}
