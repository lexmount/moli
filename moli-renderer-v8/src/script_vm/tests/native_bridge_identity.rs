use super::*;
use crate::native_bridge::{
    ComputedStyleDescriptor, ComputedStyleTargetKey, NativeNodeReference,
    node_runtime_and_handle_from_object,
};
use crate::util::{ContextHostLifecycle, install_context_host_pointer_slot};

#[test]
fn native_node_identity_requires_a_live_wrapper_or_explicit_owner_context() {
    let mut vm = new_storage_test_vm("https://native-bridge-owner.test/");
    vm.eval("globalThis.nativeNode = document.createElement('div')")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "nativeNode").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let native = v8::Local::<v8::Object>::try_from(value).unwrap();
        let (owner, handle) = node_runtime_and_handle_from_object(scope, native).unwrap();
        assert_eq!(owner, host_ptr);
        assert_eq!(native.internal_field_count(), 2);
        let type_field = native.get_internal_field(scope, 0).unwrap();
        assert!(v8::Local::<v8::Uint32>::try_from(type_field).is_ok());
        assert!(crate::web_api_interfaces::HTMLDivElement::is_instance(
            scope, native
        ));
        let reflector = native.get_internal_field(scope, 1).unwrap();

        // The same numeric value in a collection's descriptor slot must
        // never resolve through the node reflector table, even with a host.
        let collection_template = moli_webapi_declare::web_api_object_template(scope, 3);
        let collection = collection_template.new_instance(scope).unwrap();
        crate::web_api_interfaces::HTMLCollection::DESCRIPTOR
            .initialize(scope, collection)
            .unwrap();
        assert!(collection.set_internal_field(1, reflector));
        let token = v8::Object::new(scope);
        assert!(
            collection.set_internal_field(crate::native_bridge::WRAPPER_HOST_FIELD, token.into())
        );
        assert!(node_runtime_and_handle_from_object(scope, collection).is_err());

        // This V8-only fixture has a real, colliding reflector ID but no host.
        // Looking up that ID in the caller's bridge would return nativeNode.
        let context = v8::Context::new(scope, Default::default());
        let unowned = {
            let scope = &mut v8::ContextScope::new(scope, context);
            let template = moli_webapi_declare::web_api_object_template(scope, 3);
            let object = template.new_instance(scope).unwrap();
            assert!(object.set_internal_field(1, reflector));
            crate::web_api_interfaces::Node::DESCRIPTOR
                .initialize(scope, object)
                .unwrap();
            v8::Global::new(scope, object)
        };
        let unowned = v8::Local::new(scope, &unowned);
        assert!(
            node_runtime_and_handle_from_object(scope, unowned).is_err(),
            "a reflector without its owning host must not borrow the caller's identity"
        );
        assert!(NativeNodeReference::from_object(scope, unowned).is_none());

        // Give the wrapper a separate producer realm whose host can retire
        // while the caller still has a valid bridge with the same reflector.
        let producer = v8::Context::new(scope, Default::default());
        let lifecycle = std::rc::Rc::new(std::cell::Cell::new(ContextHostLifecycle::Active));
        install_context_host_pointer_slot(producer, host_ptr, lifecycle.clone());
        let token = {
            let scope = &mut v8::ContextScope::new(scope, producer);
            assert!(!moli_v8_util::js::is_stopping(scope));
            v8::Global::new(scope, v8::Object::new(scope))
        };
        let token = v8::Local::new(scope, token);
        assert!(unowned.set_internal_field(crate::native_bridge::WRAPPER_HOST_FIELD, token.into()));
        let node = NativeNodeReference::from_object(scope, unowned)
            .and_then(|node| node.tree_node())
            .unwrap();
        assert_eq!((node.runtime_ptr, node.handle), (owner, handle));

        // ToNumber would convert a boxed ID back to the genuine reflector.
        let boxed = v8::Local::<v8::Number>::try_from(reflector)
            .unwrap()
            .to_object(scope)
            .unwrap();
        assert!(unowned.set_internal_field(1, boxed.into()));
        assert!(NativeNodeReference::from_object(scope, unowned).is_none());
        assert!(unowned.set_internal_field(1, reflector));

        for state in [
            ContextHostLifecycle::Detached,
            ContextHostLifecycle::Destroyed,
        ] {
            lifecycle.set(state);
            assert!(NativeNodeReference::from_object(scope, unowned).is_none());
            let scope = &mut v8::ContextScope::new(scope, producer);
            assert!(moli_v8_util::js::is_stopping(scope));
        }
        assert_eq!(
            node_runtime_and_handle_from_object(scope, native).unwrap(),
            (owner, handle),
            "the genuine wrapper still resolves to its native identity"
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn retired_window_host_slot_blocks_the_common_runtime_fallback() {
    let mut vm = new_storage_test_vm("https://window-host-slot.test/");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        assert!(crate::util::context_host_ptr_from_global_bridge(scope).is_none());
        assert!(!crate::util::page_context_is_disconnected(context));

        let lifecycle = std::rc::Rc::new(std::cell::Cell::new(ContextHostLifecycle::Active));
        install_context_host_pointer_slot(context, host_ptr, lifecycle.clone());
        assert_eq!(
            crate::util::context_host_ptr_from_context_slot(context),
            Some(host_ptr)
        );
        assert_eq!(
            crate::util::context_host_ptr_from_global_bridge(scope),
            Some(host_ptr)
        );
        for state in [
            ContextHostLifecycle::Detached,
            ContextHostLifecycle::Destroyed,
        ] {
            lifecycle.set(state);
            assert!(crate::util::page_context_is_disconnected(context));
            assert!(crate::util::context_host_ptr_from_context_slot(context).is_none());
            assert!(crate::util::context_host_ptr_from_global_bridge(scope).is_none());
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn native_node_wrapper_materialization_requires_a_host_for_the_current_context() {
    let mut vm = new_storage_test_vm("https://native-bridge-context.test/");
    vm.eval("globalThis.nativeNode = document.createElement('div')")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "nativeNode").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let native = v8::Local::<v8::Object>::try_from(value).unwrap();
        let (_, handle) = node_runtime_and_handle_from_object(scope, native).unwrap();
        let descriptor = ComputedStyleDescriptor::new(
            moli_selector::GetComputedStylePseudoElement::OriginatingElement,
            ComputedStyleTargetKey::Dynamic,
        );

        let context = v8::Context::new(scope, Default::default());
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            assert!(
                unsafe { &mut *host_ptr }
                    .native_bridge_mut()
                    .wrap_handle(scope, host_ptr, handle)
                    .is_none(),
                "an unowned context must not receive a cached or newly created native wrapper"
            );
            assert!(
                unsafe { &mut *host_ptr }
                    .native_bridge_mut()
                    .create_computed_style(scope, host_ptr, handle, descriptor.clone())
                    .is_none(),
                "NewObject declarations also require an owning host"
            );
        }
        let wrapper = unsafe { &mut *host_ptr }
            .native_bridge_mut()
            .wrap_handle(scope, host_ptr, handle)
            .unwrap();
        assert_eq!(wrapper, native, "the owning context keeps wrapper identity");
        let first = unsafe { &mut *host_ptr }
            .native_bridge_mut()
            .create_computed_style(scope, host_ptr, handle, descriptor.clone())
            .unwrap();
        let second = unsafe { &mut *host_ptr }
            .native_bridge_mut()
            .create_computed_style(scope, host_ptr, handle, descriptor)
            .unwrap();
        assert_ne!(
            first, second,
            "computed style declarations remain NewObject"
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn window_registry_borrowing_preserves_constructor_ownership_and_promise_errors() {
    super::declarative_receivers::check_window_members(
        r#"
        const registry = other.customElements;
        const proto = realm.CustomElementRegistry.prototype;
        check(realm, registry, proto.define);
        check(realm, registry, proto.get);
        check(realm, registry, proto.whenDefined, true);
        const name = 'x-own-registry';
        class Entry extends other.HTMLElement {}
        Object.setPrototypeOf(registry, null);
        proto.define.call(registry, name, Entry);
        assert(proto.get.call(registry, name) === Entry, 'registry lookup');
        assert(proto.getName.call(registry, Entry) === name, 'registry name');
        assert(other.customElements === registry, 'registry identity');
        assert(other.document.createElement(name) instanceof Entry, 'element upgrade');
        "#,
    );
}
