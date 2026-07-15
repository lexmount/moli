use super::*;
use crate::dom::native::DomStringValue;
use crate::native_bridge::element::{
    TrustedAttributeSetter, remove_live_element_attribute_ns_appending_to_current_reaction_queue,
    set_live_element_attribute_appending_to_current_reaction_queue,
    set_live_element_attribute_ns_appending_to_current_reaction_queue,
    trusted_attribute_string_value,
};
use crate::native_bridge::node::reference::TreeNodeReference;
use crate::util::v8_string_from_utf16_units;

impl<'s> AttrReference<'s> {
    pub fn adopt_into_document(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        document: v8::Local<'s, v8::Object>,
    ) {
        let owner = self.owner_element_from_state(scope);
        self.detach(scope);
        let _ = self
            .state
            .set(scope, v8str(scope, "ownerDocument").into(), document.into());
        let Some(owner) = owner else {
            return;
        };
        let Some(node) = TreeNodeReference::from_object(scope, owner) else {
            return;
        };
        let Some(context) = owner.get_creation_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        // The Attr must already be detached and adopted when removal reactions run.
        custom_elements::with_custom_element_reaction_scope(scope, node.runtime_ptr, |scope| {
            if detached_native_handle_for_runtime(scope, node.runtime_ptr, owner).is_some() {
                remove_detached_native_attribute_ns_appending_to_current_reaction_queue(
                    scope,
                    owner,
                    self.namespace.as_deref(),
                    &self.local_name,
                );
            } else {
                remove_live_element_attribute_ns_appending_to_current_reaction_queue(
                    scope,
                    node.runtime_ptr,
                    node.handle,
                    self.namespace.as_deref(),
                    &self.local_name,
                );
            }
        });
    }

    pub fn set_value(&self, scope: &mut v8::PinScope<'s, '_>, value: DomStringValue) {
        let Some(owner) = self.owner_element_from_state(scope) else {
            self.store_value(scope, &value);
            return;
        };
        let original_node = self.owner(scope);
        let Some(verified_value) = trusted_attribute_string_value(
            scope,
            original_node.map(|node| (node.runtime_ptr, node.handle)),
            self.namespace.as_deref(),
            &self.local_name,
            value.as_str_lossy(),
            TrustedAttributeSetter::AttrValue,
        ) else {
            return;
        };
        let value = if verified_value == value.as_str_lossy() {
            value
        } else {
            DomStringValue::from(verified_value)
        };
        let Some(current_owner) = self.owner_element(scope) else {
            self.store_value(scope, &value);
            return;
        };
        if !current_owner.strict_equals(owner.into()) {
            return;
        }
        // The policy may adopt the same owner into another native runtime.
        let Some(node) = self.owner(scope) else {
            return;
        };
        let Some(name) = self.name(scope) else {
            return;
        };
        let prefix = self.prefix(scope);
        self.store_value(scope, &value);
        let Some(context) = owner.get_creation_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let detached = detached_native_handle_for_runtime(scope, node.runtime_ptr, owner).is_some();
        let normalized_name = unsafe { &*node.runtime_ptr }
            .dom_host()
            .dom()
            .normalized_attribute_name(node.handle, &name);
        custom_elements::with_custom_element_reaction_scope(scope, node.runtime_ptr, |scope| {
            if detached {
                if self.namespace.is_none() && normalized_name.as_deref() == Some(name.as_str()) {
                    write_detached_native_attribute_appending_to_current_reaction_queue(
                        scope,
                        owner,
                        &name,
                        value.as_str_lossy(),
                    );
                } else {
                    write_detached_native_attribute_ns_appending_to_current_reaction_queue(
                        scope,
                        owner,
                        self.namespace.as_deref(),
                        prefix.as_deref(),
                        &name,
                        &self.local_name,
                        value.as_str_lossy(),
                    );
                }
            } else if self.namespace.is_none() && normalized_name.as_deref() == Some(name.as_str())
            {
                set_live_element_attribute_appending_to_current_reaction_queue(
                    scope,
                    node.runtime_ptr,
                    node.handle,
                    &name,
                    value.as_str_lossy(),
                );
            } else {
                set_live_element_attribute_ns_appending_to_current_reaction_queue(
                    scope,
                    node.runtime_ptr,
                    node.handle,
                    self.namespace.as_deref(),
                    prefix.as_deref(),
                    &self.local_name,
                    &name,
                    value.as_str_lossy(),
                );
            }
        });
    }

    fn store_value(&self, scope: &mut v8::PinScope<'s, '_>, value: &DomStringValue) {
        if let Some(value) = v8_string_from_utf16_units(scope, &value.utf16_units()) {
            let _ = self
                .state
                .set(scope, v8str(scope, "value").into(), value.into());
        }
    }
}
