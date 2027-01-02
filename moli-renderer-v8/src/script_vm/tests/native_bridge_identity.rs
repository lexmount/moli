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
        assert_eq!(native.internal_field_count(), 1);
        let field = native.get_internal_field(scope, 0).unwrap();
        assert!(v8::Local::<v8::Uint32>::try_from(field).is_err());
        assert!(crate::web_api_interfaces::HTMLDivElement::is_instance(
            scope, native
        ));
        let id = moli_webapi_declare::web_api_object_handle(scope, native).unwrap();
        let reflector = v8::Number::new(scope, id as f64);

        // Copying the payload does not give a private shell a Node brand.
        let shell = moli_webapi_declare::web_api_object(scope);
        assert!(shell.set_internal_field(0, field));
        assert!(NativeNodeReference::from_object(scope, shell).is_none());

        // Neither a boxed handle nor a legacy positive ID is a live node.
        let boxed = v8::Local::<v8::Number>::try_from(field)
            .unwrap()
            .to_object(scope)
            .unwrap();
        for invalid in [v8::Local::<v8::Data>::from(boxed), reflector.into()] {
            assert!(native.set_internal_field(0, invalid));
            assert!(node_runtime_and_handle_from_object(scope, native).is_err());
        }
        assert!(native.set_internal_field(0, field));
        assert_eq!(
            node_runtime_and_handle_from_object(scope, native).unwrap(),
            (owner, handle)
        );

        // The same numeric value in a collection's descriptor slot must
        // never resolve through the node reflector table, even with a host.
        let collection_template = moli_webapi_declare::web_api_object_template(scope, 3);
        let collection = collection_template.new_instance(scope).unwrap();
        crate::web_api_interfaces::HTMLCollection::DESCRIPTOR
            .initialize(scope, collection)
            .unwrap();
        assert!(collection.set_internal_field(1, reflector.into()));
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
            assert!(object.set_internal_field(1, reflector.into()));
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
            v8::Global::new(scope, v8::Object::new(scope))
        };
        let token = v8::Local::new(scope, token);
        assert!(unowned.set_internal_field(crate::native_bridge::WRAPPER_HOST_FIELD, token.into()));
        let node = NativeNodeReference::from_object(scope, unowned)
            .and_then(|node| node.tree_node())
            .unwrap();
        assert_eq!((node.runtime_ptr, node.handle), (owner, handle));

        // ToNumber would convert a boxed ID back to the genuine reflector.
        let boxed = reflector.to_object(scope).unwrap();
        assert!(unowned.set_internal_field(1, boxed.into()));
        assert!(NativeNodeReference::from_object(scope, unowned).is_none());
        assert!(unowned.set_internal_field(1, reflector.into()));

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

#[test]
fn attributes_need_no_type_or_reflector_field() {
    let mut vm = new_storage_test_vm("https://attribute-identity.test/");
    vm.eval(
        r#"(() => {
        const div = document.createElement('div');
        div.id = 'initial';
        globalThis.attr = div.getAttributeNode('id');
        const nodeType = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get;
        const nodeName = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeName').get;
        Object.setPrototypeOf(attr, null);
        if (nodeType.call(attr) !== 2 || nodeName.call(attr) !== 'id')
            throw new Error('wrong attribute');
        div.removeAttributeNode(attr);
        if (nodeType.call(attr) !== 2 || !Node.prototype.isSameNode.call(attr, attr))
            throw new Error('lost detached attribute');
    })()"#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "attr");
        let attr =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        assert_eq!(attr.internal_field_count(), 0);
        assert!(crate::web_api_interfaces::Node::is_instance(scope, attr));
        assert!(crate::web_api_interfaces::Attr::is_instance(scope, attr));
        assert!(!crate::web_api_interfaces::Element::is_instance(
            scope, attr
        ));
        assert!(moli_webapi_declare::web_api_object_handle(scope, attr).is_none());
        Ok(())
    })
    .unwrap();
}

#[test]
fn private_platform_objects_keep_their_templates_across_prototype_changes() {
    let mut vm = new_storage_test_vm("https://private-templates.test/");
    vm.eval(r#"(() => {
        const policy = trustedTypes.createPolicy('private-templates', {
            createHTML: s => s, createScript: s => s, createScriptURL: s => s
        });
        const html = policy.createHTML('content');
        const script = policy.createScript('1');
        const url = policy.createScriptURL('/content');
        class Marker extends Highlight {}
        const highlight = new Marker();
        const registry = CSS.highlights;
        registry.set('key', highlight);
        if (!(highlight instanceof Marker) || registry.get('key') !== highlight)
            throw new Error('lost Highlight subclass or entry');
        for (const name of ['__MoliHighlight', '__MoliHighlightRegistry']) {
            const d = Object.getOwnPropertyDescriptor(registry, name);
            if (!d || d.writable || d.enumerable || d.configurable)
                throw new Error('changed registry descriptor');
        }
        globalThis.samples = [webkitStorageInfo, trustedTypes, policy, html, script, url, registry, highlight];
        Object.setPrototypeOf(html, null);
        if (!trustedTypes.isHTML(html) || trustedTypes.isHTML(script) ||
            trustedTypes.isHTML(Object.create(html)) || trustedTypes.isHTML(new Proxy(html, {})))
            throw new Error('trusted type identity');
    })()"#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        use crate::web_api_interfaces as api;
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "samples");
        let samples =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        for (i, descriptor) in [
            api::DeprecatedStorageInfo::DESCRIPTOR,
            api::TrustedTypePolicyFactory::DESCRIPTOR,
            api::TrustedTypePolicy::DESCRIPTOR,
            api::TrustedHTML::DESCRIPTOR,
            api::TrustedScript::DESCRIPTOR,
            api::TrustedScriptURL::DESCRIPTOR,
            api::HighlightRegistry::DESCRIPTOR,
            api::Highlight::DESCRIPTOR,
        ]
        .into_iter()
        .enumerate()
        {
            let value =
                v8::Local::<v8::Object>::try_from(samples.get_index(scope, i as u32).unwrap())
                    .unwrap();
            assert_eq!(value.internal_field_count(), 0, "{}", descriptor.name());
            assert!(
                descriptor.is_instance(scope, value),
                "{}",
                descriptor.name()
            );
            assert_eq!(
                moli_webapi_declare::web_api_object_type(scope, value)
                    .unwrap()
                    .name(),
                descriptor.name()
            );
        }
        Ok(())
    })
    .unwrap();
}
