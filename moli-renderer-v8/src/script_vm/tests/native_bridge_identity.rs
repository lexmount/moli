use super::*;
use crate::native_bridge::{
    ComputedStyleDescriptor, ComputedStyleTargetKey, NativeNodeReference,
    node_runtime_and_handle_from_object,
};
use crate::util::{ContextHostLifecycle, install_context_host_pointer_slot};

#[test]
fn native_node_wrappers_use_arena_ids_without_consuming_reflector_ids() {
    let mut vm = new_storage_html_test_vm("https://native-node-ids.test/");
    vm.eval(
        r#"
        globalThis.first = document.body.classList;
        globalThis.form = document.createElement("form");
        globalThis.select = document.createElement("select");
        globalThis.div = document.createElement("div");
        globalThis.second = div.dataset;
        if (first !== document.body.classList || second !== div.dataset)
            throw new Error("lost non-node wrapper identity");
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let global = scope.get_current_context().global(scope);
        let mut previous = None;
        for (name, fields) in [
            ("first", 1),
            ("document", 1),
            ("form", 1),
            ("select", 1),
            ("div", 2),
            ("second", 1),
        ] {
            let key = v8::String::new(scope, name).unwrap();
            let wrapper =
                v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
            assert_eq!(wrapper.internal_field_count(), fields, "{name}");
            let field = wrapper.get_internal_field(scope, fields - 1).unwrap();
            let raw = v8::Local::<v8::Number>::try_from(field).unwrap().value();
            if matches!(name, "first" | "second") {
                assert!(raw > 0.0);
                if let Some(first) = previous {
                    assert_eq!(raw, first + 1.0);
                }
                previous = Some(raw);
                continue;
            }
            let (owner, node) = node_runtime_and_handle_from_object(scope, wrapper).unwrap();
            assert_eq!(owner, host_ptr);
            assert_eq!(raw, -f64::from(node.encoded()), "{name}");
            let cached = unsafe { &*host_ptr }
                .native_bridge()
                .cached_handle_wrapper(scope, node);
            assert_eq!(cached, Some(wrapper), "{name}");
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn cached_node_lookups_do_not_alias_another_pages_arena() {
    let other = new_storage_html_test_vm("https://other-node-cache.test/");
    let mut vm = new_storage_html_test_vm("https://node-cache.test/");
    vm.eval("document.body").unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let host = unsafe { &*host_ptr };
        let other = other._context_host.borrow();
        let body = host.dom_host().document_body_handle().unwrap();
        assert_eq!(other.dom_host().document_body_handle(), Some(body));
        assert!(
            host.native_bridge()
                .cached_handle_wrapper(scope, body)
                .is_some()
        );
        assert!(
            other
                .native_bridge()
                .cached_handle_wrapper(scope, body)
                .is_none()
        );
        Ok(())
    })
    .unwrap();
}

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
        let node_id = native.get_internal_field(scope, 1).unwrap();

        // This V8-only fixture has a real, colliding node ID but no host.
        // Looking up that ID in the caller's bridge would return nativeNode.
        let context = v8::Context::new(scope, Default::default());
        let unowned = {
            let scope = &mut v8::ContextScope::new(scope, context);
            let template = v8::ObjectTemplate::new(scope);
            template.set_internal_field_count(1);
            let object = template.new_instance(scope).unwrap();
            assert!(object.set_internal_field(0, node_id));
            crate::web_api_interfaces::Node::DESCRIPTOR
                .initialize(scope, object)
                .unwrap();
            v8::Global::new(scope, object)
        };
        let unowned = v8::Local::new(scope, &unowned);
        assert!(
            node_runtime_and_handle_from_object(scope, unowned).is_err(),
            "a node without its owning host must not borrow the caller's identity"
        );
        assert!(NativeNodeReference::from_object(scope, unowned).is_none());

        // Give the wrapper a separate producer realm whose host can retire
        // while the caller still has a valid bridge with the same node ID.
        let producer = v8::Context::new(scope, Default::default());
        let lifecycle = std::rc::Rc::new(std::cell::Cell::new(ContextHostLifecycle::Active));
        install_context_host_pointer_slot(producer, host_ptr, lifecycle.clone());
        let token = {
            let scope = &mut v8::ContextScope::new(scope, producer);
            v8::Global::new(scope, v8::Object::new(scope))
        };
        let token = v8::Local::new(scope, token);
        crate::util::set_private_value(scope, unowned, "__moliNativeBridgeOwner", token.into());
        let node = NativeNodeReference::from_object(scope, unowned)
            .and_then(|node| node.tree_node())
            .unwrap();
        assert_eq!((node.runtime_ptr, node.handle), (owner, handle));

        // ToNumber would convert a boxed ID back to the genuine node ID.
        let boxed = v8::Local::<v8::Number>::try_from(node_id)
            .unwrap()
            .to_object(scope)
            .unwrap();
        assert!(unowned.set_internal_field(0, boxed.into()));
        assert!(NativeNodeReference::from_object(scope, unowned).is_none());
        let missing = v8::Number::new(scope, -f64::from(u32::MAX));
        assert!(unowned.set_internal_field(0, missing.into()));
        assert!(NativeNodeReference::from_object(scope, unowned).is_none());
        assert!(unowned.set_internal_field(0, node_id));

        for state in [
            ContextHostLifecycle::Detached,
            ContextHostLifecycle::Destroyed,
        ] {
            lifecycle.set(state);
            assert!(NativeNodeReference::from_object(scope, unowned).is_none());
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
