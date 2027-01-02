use super::*;

fn constructor_materialization_count(vm: &mut ScriptVm, name: &str) -> usize {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        Ok(crate::context_bootstrap::lazy_constructor_materialization_count(scope, name))
    })
    .expect("lazy constructor diagnostics")
}

fn total_constructor_materializations(vm: &mut ScriptVm) -> usize {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        Ok(crate::context_bootstrap::lazy_storage_constructor_materialization_count(scope))
    })
    .expect("lazy constructor diagnostics")
}

fn navigator_storage_diagnostics(vm: &mut ScriptVm) -> (bool, bool) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        crate::context_bootstrap::navigator_storage_wrapper_diagnostics(scope)
            .ok_or_else(|| anyhow::anyhow!("Navigator diagnostics are unavailable"))
            .map(|diagnostics| {
                (
                    diagnostics.storage_manager_materialized,
                    diagnostics.storage_bucket_manager_materialized,
                )
            })
    })
    .expect("Navigator storage-wrapper diagnostics")
}

#[test]
fn web_storage_uses_lazy_intrinsics_in_each_window() {
    let mut vm = new_storage_html_test_vm("https://lazy-web-storage.test/");
    assert_eq!(
        vm.eval("'Storage' in window && Object.hasOwn(window, 'Storage')")
            .unwrap(),
        "true"
    );
    assert_eq!(constructor_materialization_count(&mut vm, "Storage"), 0);
    assert_eq!(
        vm.eval(
            r#"(() => {
            const fake = function Storage() {};
            window.Storage = fake;
            const proto = Object.getPrototypeOf(localStorage);
            return proto !== fake.prototype && Storage === fake &&
                proto.constructor.name === 'Storage' && proto.constructor.prototype === proto &&
                Object.getPrototypeOf(sessionStorage) === proto &&
                Object.prototype.toString.call(localStorage) === '[object Storage]' &&
                localStorage === window.localStorage && sessionStorage !== localStorage;
        })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(constructor_materialization_count(&mut vm, "Storage"), 1);
    assert_eq!(
        vm.eval(r#"(() => {
            const frame = document.createElement('iframe');
            document.documentElement.appendChild(frame);
            const child = frame.contentWindow;
            const storage = child.localStorage;
            return Object.getPrototypeOf(storage) === child.Storage.prototype &&
                Object.getPrototypeOf(storage) !== Object.getPrototypeOf(localStorage) &&
                Object.getPrototypeOf(child.Storage.prototype.getItem) === child.Function.prototype &&
                child.sessionStorage instanceof child.Storage && storage !== localStorage;
        })()"#).unwrap(),
        "true"
    );
}

#[test]
fn borrowed_storage_operations_keep_their_area_after_conversion() {
    let mut vm = new_storage_html_test_vm("https://storage-native-area.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
        const frame = document.createElement('iframe');
        document.documentElement.appendChild(frame);
        const child = frame.contentWindow;
        const local = localStorage, session = sessionStorage;
        const get = child.Storage.prototype.getItem;
        const set = Storage.prototype.setItem;
        const length = Object.getOwnPropertyDescriptor(child.Storage.prototype, 'length').get;
        const remove = child.Storage.prototype.removeItem;
        const clear = Storage.prototype.clear;
        set.call(local, 'name', 'local');
        set.call(session, 'name', 'session');
        const other = child.sessionStorage;
        set.call(other, 'value', {toString() {
            set.call(child.localStorage, 'value', 'local only');
            Object.setPrototypeOf(other, null);
            return 'session only';
        }});
        if (get.call(session, 'value') !== 'session only' ||
            get.call(local, 'value') !== 'local only' ||
            get.call(other, 'name') !== 'session' || length.call(other) !== 2)
            throw Error('area identity');
        let reads = 0;
        for (const bad of [new Proxy(other, {}), Object.create(Storage.prototype), {}]) {
            try {
                set.call(bad, {toString() { ++reads; return 'x'; }}, 'wrong');
                throw Error('invalid Storage accepted');
            } catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        remove.call(other, 'value');
        clear.call(child.localStorage);
        return !reads && !length.call(local) && length.call(session) === 1 &&
            get.call(session, 'name') === 'session' && get.call(other, 'value') === null;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn blank_window_only_materializes_bootstrap_required_interface_objects() {
    let mut vm = new_storage_test_vm("https://lazy-blank-window.test/");
    let (materialized, ready_templates) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok((
                crate::context_bootstrap::lazy_materialized_constructor_names(scope),
                crate::context_bootstrap::lazy_ready_constructor_template_names(scope),
            ))
        })
        .expect("lazy interface diagnostics");

    // Window directly inherits the EventTarget constructor. Its instance
    // prototype chain reaches EventTarget.prototype through WindowProperties.
    assert_eq!(materialized, [("EventTarget", 1)]);
    let mut ready_templates = ready_templates;
    ready_templates.sort_unstable();
    assert_eq!(ready_templates, ["EventTarget", "Window"]);
    assert_eq!(
        vm.eval(
            "Object.getPrototypeOf(Window) === EventTarget && \
             Object.getPrototypeOf(Object.getPrototypeOf(Window.prototype)) === EventTarget.prototype"
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn lazy_history_navigation_and_entries_have_independent_first_uses() {
    let mut vm = new_storage_test_vm("https://lazy-history.test/");
    assert_eq!(
        vm.eval("typeof Object.getOwnPropertyDescriptor(History.prototype, 'state').get")
            .unwrap(),
        "function"
    );
    assert_eq!(
        vm.eval("history === window.history && history.state === null")
            .unwrap(),
        "true"
    );
    for name in [
        "Navigation",
        "NavigationHistoryEntry",
        "NavigationActivation",
    ] {
        assert_eq!(
            constructor_materialization_count(&mut vm, name),
            0,
            "{name}"
        );
    }
    assert_eq!(
        vm.eval("navigation === window.navigation && navigation.transition === null")
            .unwrap(),
        "true"
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "NavigationHistoryEntry"),
        0
    );
    assert_eq!(
        vm.eval("navigation.currentEntry === navigation.entries()[0]")
            .unwrap(),
        "true"
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "NavigationActivation"),
        0
    );

    let mut vm = new_storage_test_vm("https://lazy-entry.test/");
    assert_eq!(
        vm.eval("navigation.activation.entry === navigation.currentEntry && navigation.entries()[0] === navigation.currentEntry && navigation.currentEntry.index === 0")
            .unwrap(),
        "true"
    );
    assert_eq!(constructor_materialization_count(&mut vm, "History"), 0);
}

#[test]
fn restored_history_stays_native_until_read_and_refreshes_existing_caches() {
    let url = "https://lazy-restore.test/";
    let mut vm = new_storage_test_vm(url);
    let mut seed = moli_page_types::initial_navigation_history_seed(false, url);
    seed.entries[0].history_state = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            let state = v8::Object::new(scope);
            Ok(crate::structured_clone::serialize_history_state(
                scope,
                state.into(),
            ))
        })
        .unwrap();
    assert!(seed.entries[0].history_state.is_some());
    vm.install_navigation_bootstrap_entry(Some(seed));
    for name in [
        "History",
        "Navigation",
        "NavigationHistoryEntry",
        "NavigationActivation",
    ] {
        assert_eq!(
            constructor_materialization_count(&mut vm, name),
            0,
            "{name}"
        );
    }
    assert_eq!(
        vm.eval(
            r#"
            globalThis.firstHistory = history;
            globalThis.firstNavigation = navigation;
            globalThis.firstActivation = navigation.activation;
            firstActivation.entry === navigation.currentEntry &&
                history.state !== null && history.state === history.state
        "#
        )
        .unwrap(),
        "true"
    );
    vm.install_navigation_bootstrap_entry(Some(moli_page_types::initial_navigation_history_seed(
        false, url,
    )));
    assert_eq!(
        vm.eval(
            r#"
            history === firstHistory && history.state === null &&
                navigation === firstNavigation && navigation.activation !== firstActivation &&
                navigation.activation.entry === navigation.currentEntry &&
                navigation.currentEntry !== firstActivation.entry
        "#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn history_mutation_before_navigation_access_commits_the_current_entry() {
    let mut vm = new_storage_test_vm("https://lazy-push.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
        history.pushState({value: 42}, '', '#one');
        const current = navigation.currentEntry;
        return current === navigation.entries().at(-1) && current.url.endsWith('#one') &&
            history.state.value === 42 && navigation.activation.entry !== current;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn lazy_location_tracks_the_url_before_and_after_first_access() {
    let mut vm = new_storage_test_vm("https://lazy-location.test/start");
    vm.eval("void document; void performance.getEntriesByType('navigation');")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        crate::context_bootstrap::sync_global_location_runtime_state(
            scope,
            "https://lazy-location.test/before",
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(constructor_materialization_count(&mut vm, "Location"), 0);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const first = document.location;
        if (first !== location || first.pathname !== '/before') return false;
        history.replaceState(null, '', '/after');
        return first === window.location && first === document.location &&
            first.pathname === '/after' && new Document().location === null;
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(constructor_materialization_count(&mut vm, "Location"), 1);
}

#[test]
fn lazy_document_members_are_available_before_the_window_document() {
    let mut vm = new_storage_test_vm("https://lazy-document.test/");
    assert_eq!(vm.eval(r#"(() => {
        const proto = Document.prototype;
        const cookie = Object.getOwnPropertyDescriptor(proto, 'cookie');
        const parse = Object.getOwnPropertyDescriptor(Document, 'parseHTMLUnsafe');
        return typeof cookie.get === 'function' && typeof cookie.set === 'function' &&
            cookie.enumerable && cookie.configurable && parse.value.length === 1 &&
            parse.enumerable && parse.writable && parse.configurable &&
            typeof proto.exitFullscreen === 'function' && typeof proto.exitPointerLock === 'function';
    })()"#).unwrap(), "true");
    assert_eq!(
        constructor_materialization_count(&mut vm, "HTMLDocument"),
        0
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
        const detached = new Document();
        const doc = window.document;
        return detached.location === null && doc.location === window.location &&
            doc === window.document && doc instanceof HTMLDocument &&
            doc instanceof Document && doc instanceof Node &&
            Document.parseHTMLUnsafe('<b>test</b>').body.textContent === 'test';
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "HTMLDocument"),
        1
    );
}

#[test]
fn lazy_activation_retains_the_original_entry_across_history_mutations() {
    for method in ["pushState", "replaceState"] {
        let mut vm = new_storage_test_vm("https://lazy-activation.test/");
        vm.eval(&format!(
            "globalThis.original = navigation.currentEntry; history.{method}(null, '', '#next');"
        ))
        .unwrap();
        assert_eq!(
            constructor_materialization_count(&mut vm, "NavigationActivation"),
            0
        );
        assert_eq!(
            vm.eval(
                r#"(() => {
            const activation = navigation.activation;
            return activation === navigation.activation &&
                activation.entry === original && original !== navigation.currentEntry &&
                activation.navigationType === 'push' && activation.from === null;
        })()"#
            )
            .unwrap(),
            "true",
            "{method}"
        );
        assert_eq!(
            constructor_materialization_count(&mut vm, "NavigationActivation"),
            1
        );
    }
}

#[test]
fn lazy_window_interface_feature_detection_does_not_materialize_constructors() {
    let mut vm = new_storage_test_vm("https://lazy-window-feature-detection.test/");
    let (interface_names, before, ready_before) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok((
                crate::context_bootstrap::lazy_window_interface_names(scope),
                crate::context_bootstrap::lazy_materialized_constructor_names(scope),
                crate::context_bootstrap::lazy_ready_constructor_template_names(scope),
            ))
        })
        .expect("lazy Window interface diagnostics");
    let names_json = serde_json::to_string(&interface_names).expect("interface names JSON");

    let result = vm
        .eval(&format!(
            r#"
            (() => {{
              const names = {names_json};
              const enumerableNames = new Set(Object.keys(globalThis));
              return JSON.stringify({{
                present: names.every(name => name in globalThis),
                own: names.every(name => Object.hasOwn(globalThis, name)),
                enumerable: names.some(name => enumerableNames.has(name))
              }});
            }})()
            "#
        ))
        .expect("lazy Window feature detection should evaluate");
    assert_eq!(result, r#"{"present":true,"own":true,"enumerable":false}"#);

    let (after, ready_after) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok((
                crate::context_bootstrap::lazy_materialized_constructor_names(scope),
                crate::context_bootstrap::lazy_ready_constructor_template_names(scope),
            ))
        })
        .expect("post-feature-detection lazy interface diagnostics");
    assert_eq!(
        after, before,
        "feature detection must not materialize any additional constructor"
    );
    assert_eq!(
        ready_after, ready_before,
        "feature detection must not build any additional interface template"
    );
}

#[test]
fn window_wrapper_template_is_deferred_until_the_first_popup() {
    fn cached_template(vm: &mut ScriptVm) -> Option<v8::Global<v8::ObjectTemplate>> {
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            Ok(crate::native_bridge::cached_window_wrapper_template(scope)
                .map(|template| v8::Global::new(scope, template)))
        })
        .unwrap()
    }

    let mut vm = new_storage_test_vm("https://window-wrapper.test/");
    vm.eval("void window.document; void Window.prototype;")
        .unwrap();
    assert!(cached_template(&mut vm).is_none());
    vm.eval("globalThis.first = open('about:blank#first');")
        .unwrap();
    let first_template = cached_template(&mut vm).expect("first popup should build its template");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "first");
        let first =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let handler = v8::Object::new(scope);
        let proxy = v8::Proxy::new(scope, first, handler).unwrap();
        assert_eq!(first.internal_field_count(), 0);
        assert_eq!(global.internal_field_count(), 0);
        let host = crate::util::context_host_ptr_from_global_bridge(scope).unwrap();
        for window in [global, first] {
            assert_eq!(
                crate::util::context_host_ptr_from_window_object(scope, window),
                Some(host)
            );
            assert!(crate::web_api_interfaces::Window::is_instance(
                scope, window
            ));
        }
        assert!(crate::util::context_host_ptr_from_window_object(scope, proxy.into()).is_none());
        // Other wrappers can carry the same external pointer in their own layout.
        let template = v8::ObjectTemplate::new(scope);
        assert!(template.set_internal_field_count(3));
        let other = template.new_instance(scope).unwrap();
        let external = v8::External::new(scope, host.cast());
        assert!(
            other.set_internal_field(crate::native_bridge::WRAPPER_HOST_FIELD, external.into())
        );
        assert!(crate::util::context_host_ptr_from_window_object(scope, other).is_none());
        assert!(crate::web_api_interfaces::EventTarget::is_instance(
            scope, global
        ));
        assert!(!crate::web_api_interfaces::Window::is_instance(
            scope,
            proxy.into()
        ));
        for name in ["Window", "EventTarget"] {
            let (template, _) =
                crate::context_bootstrap::IntrinsicInterface::constructor_template(scope, name)?;
            assert!(
                template.has_instance(first.into()),
                "popup must implement {name}"
            );
            assert!(
                template.has_instance(global.into()),
                "global must implement {name}"
            );
            assert!(
                !template.has_instance(proxy.into()),
                "a JavaScript Proxy must not inherit the popup's {name} identity"
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const second = open('about:blank#second');
            return Object.hasOwn(first, 'location') &&
                first !== second && first.opener === window && second.opener === window &&
                first.location.hash === '#first' && second.location.hash === '#second';
        })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(cached_template(&mut vm).unwrap(), first_template);
}

#[test]
fn private_bridge_methods_materialize_once_per_realm_on_first_use() {
    fn cached_bridge<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        let global = scope.get_current_context().global(scope);
        crate::util::get_private_object(scope, global, crate::util::NATIVE_BRIDGE_SLOT)
    }

    let mut vm = new_parsed_test_vm(
        "https://lazy-bridge.test/",
        "<body><iframe></iframe></body>",
    );
    vm.eval(
        r#"
        Object.defineProperty(window, '__moliNativeBridge', {
            get() { throw Error('public bridge lookup'); }
        });
        document.createElement('div');
        window.onclick = () => {};
        // Native constructors no longer need a bridge. Exercise an actual
        // private bridge method in the child before touching the parent's.
        new Document();
        globalThis.childDocument = window[0].document.implementation.createHTMLDocument();
    "#,
    )
    .unwrap();
    let child_bridge = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            assert!(cached_bridge(scope).is_none());
            let global = scope.get_current_context().global(scope);
            let key = v8::String::new(scope, "childDocument").unwrap();
            let child =
                v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
            let context = child.get_creation_context(scope).unwrap();
            let scope = &mut v8::ContextScope::new(scope, context);
            let bridge = cached_bridge(scope).expect("child should have its own bridge");
            Ok(v8::Global::new(scope, bridge))
        })
        .unwrap();

    vm.eval("document.implementation.createHTMLDocument()")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let bridge = cached_bridge(scope).expect("parent should now have a bridge");
        assert_ne!(bridge, v8::Local::new(scope, &child_bridge));
        assert_eq!(bridge, crate::util::global_bridge_object(scope).unwrap());
        Ok(())
    })
    .unwrap();
}

#[test]
fn first_public_read_builds_one_interface_template_once() {
    let mut vm = new_storage_test_vm("https://lazy-template-first-read.test/");
    let before = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok(
                crate::context_bootstrap::lazy_constructor_template_build_count(
                    scope,
                    "HTMLAreaElement",
                ),
            )
        })
        .expect("pre-read template diagnostics");
    assert_eq!(before, 0);

    assert_eq!(
        vm.eval("typeof HTMLAreaElement + ':' + (HTMLAreaElement === HTMLAreaElement)")
            .expect("HTMLAreaElement public read"),
        "function:true"
    );
    let (build_count, materialization_count) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok((
                crate::context_bootstrap::lazy_constructor_template_build_count(
                    scope,
                    "HTMLAreaElement",
                ),
                crate::context_bootstrap::lazy_constructor_materialization_count(
                    scope,
                    "HTMLAreaElement",
                ),
            ))
        })
        .expect("post-read template diagnostics");
    assert_eq!(build_count, 1);
    assert_eq!(materialization_count, 1);
}

#[test]
fn first_internal_wrapper_builds_template_without_public_constructor_lookup() {
    let mut vm = new_storage_test_vm("https://lazy-template-internal-wrapper.test/");
    assert_eq!(
        vm.eval(
            r#"
            Object.defineProperty(globalThis, "HTMLAreaElement", {
              value: 17,
              writable: true,
              configurable: true
            });
            document.createElement("area");
            String(HTMLAreaElement)
            "#,
        )
        .expect("internal HTMLAreaElement wrapper creation"),
        "17"
    );
    let (build_count, materialization_count) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok((
                crate::context_bootstrap::lazy_constructor_template_build_count(
                    scope,
                    "HTMLAreaElement",
                ),
                crate::context_bootstrap::lazy_constructor_materialization_count(
                    scope,
                    "HTMLAreaElement",
                ),
            ))
        })
        .expect("internal wrapper template diagnostics");
    assert_eq!(build_count, 1);
    assert_eq!(materialization_count, 1);
}

#[test]
fn script_supports_is_installed_on_the_first_intrinsic_constructor() {
    let mut vm = new_storage_test_vm("https://lazy-script-supports.test/");
    vm.eval(
        r#"
        delete globalThis.HTMLScriptElement;
        Object.defineProperty(globalThis, "HTMLScriptElement", {
            get() { throw Error("public constructor lookup"); }
        });
        document.createElement('div');
        "#,
    )
    .unwrap();
    assert_eq!(
        constructor_materialization_count(&mut vm, "HTMLScriptElement"),
        0
    );
    for _ in 0..2 {
        assert_eq!(
            vm.eval(
                r#"(() => {
                const script = document.createElement('script');
                const ctor = Object.getPrototypeOf(script).constructor;
                const supports = ctor.supports;
                return supports('module') && !supports('invalid') &&
                    Object.hasOwn(ctor, 'supports') && !('supports' in script);
            })()"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            constructor_materialization_count(&mut vm, "HTMLScriptElement"),
            1
        );
    }
}

#[test]
fn detached_prototypes_are_created_independently_on_first_use() {
    for (name, create) in [
        (
            "DocumentType",
            "document.implementation.createDocumentType('note', '', '')",
        ),
        (
            "XMLDocument",
            "document.implementation.createDocument(null, 'root')",
        ),
        ("DocumentFragment", "document.createDocumentFragment()"),
        (
            "ShadowRoot",
            "document.implementation.createHTMLDocument('').createElement('div').attachShadow({mode:'open'})",
        ),
    ] {
        let mut vm = new_storage_test_vm("https://lazy-detached-prototypes.test/");
        assert_eq!(constructor_materialization_count(&mut vm, name), 0);
        let result = vm
            .eval(&format!(
                r#"(() => {{
            delete globalThis.{name};
            Object.defineProperty(globalThis, '{name}', {{
                get() {{ throw Error('public constructor lookup'); }}
            }});
            const first = {create};
            const second = {create};
            return first !== second && first.constructor.name === '{name}' &&
                Object.getPrototypeOf(first) === Object.getPrototypeOf(second) &&
                first.hasChildNodes === second.hasChildNodes &&
                typeof first.hasChildNodes() === 'boolean';
        }})()"#
            ))
            .unwrap();
        assert_eq!(result, "true", "{name}");
        assert_eq!(
            constructor_materialization_count(&mut vm, name),
            1,
            "{name}"
        );
        assert_eq!(
            constructor_materialization_count(&mut vm, "ShadowRoot"),
            usize::from(name == "ShadowRoot"),
            "{name}"
        );
        assert_eq!(
            constructor_materialization_count(&mut vm, "XMLDocument"),
            usize::from(name == "XMLDocument"),
            "{name}"
        );
    }
}

#[test]
fn detached_character_data_wrappers_materialize_only_the_owner_realm_intrinsics() {
    for (interface, method, arguments) in [
        ("Text", "createTextNode", "'text'"),
        ("Comment", "createComment", "'comment'"),
        (
            "ProcessingInstruction",
            "createProcessingInstruction",
            "'target', 'data'",
        ),
        ("CDATASection", "createCDATASection", "'cdata'"),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://lazy-node-owner-realm.test/",
            "<!doctype html><iframe id=child></iframe>",
        );
        vm.eval(
            r#"
            const other = document.getElementById('child').contentWindow;
            globalThis.lazyNodeOwner = other.document.implementation.createDocument(null, 'root');
            true;
            "#,
        )
        .expect("windowless owner realm should initialize without CharacterData wrappers");
        assert_eq!(
            node_factory_realm_readiness(&mut vm, interface),
            ((false, false), (false, false)),
            "{interface}",
        );
        for _ in 0..2 {
            assert_eq!(
                vm.eval(&format!(
                    r#"(() => {{
                      const node = Document.prototype.{method}.call(lazyNodeOwner, {arguments});
                      return node.ownerDocument === lazyNodeOwner &&
                        !Object.hasOwn(node, Symbol.toStringTag) &&
                        Object.getPrototypeOf(node).constructor.name === '{interface}';
                    }})()"#
                ))
                .expect("borrowed factory should use owner realm intrinsics"),
                "true",
                "{interface}",
            );
            assert_eq!(
                node_factory_realm_readiness(&mut vm, interface),
                ((false, false), (true, true)),
                "{interface}",
            );
        }
    }
}

fn node_factory_realm_readiness(
    vm: &mut ScriptVm,
    interface: &str,
) -> ((bool, bool), (bool, bool)) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let local = (
            crate::context_bootstrap::realm_interface_is_materialized(scope, interface),
            crate::context_bootstrap::realm_interface_is_materialized(scope, "CharacterData"),
        );
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "lazyNodeOwner").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let owner = v8::Local::<v8::Object>::try_from(value).unwrap();
        let context = owner.get_creation_context(scope).unwrap();
        let scope = &mut v8::ContextScope::new(scope, context);
        Ok((
            local,
            (
                crate::context_bootstrap::realm_interface_is_materialized(scope, interface),
                crate::context_bootstrap::realm_interface_is_materialized(scope, "CharacterData"),
            ),
        ))
    })
    .expect("node realm materialization diagnostics")
}

#[test]
fn every_declared_lazy_window_interface_materializes_with_data_property_shape() {
    let mut vm = new_storage_test_vm("https://lazy-all-window-interfaces.test/");
    let interface_names = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            Ok(crate::context_bootstrap::lazy_window_interface_names(scope))
        })
        .expect("lazy Window interface names");
    assert!(
        !interface_names.is_empty(),
        "the exposed-interface registry must contain lazy Window interfaces"
    );
    let names_json = serde_json::to_string(&interface_names).expect("interface names JSON");

    let result = vm
        .eval(&format!(
            r#"
            (() => {{
              const failures = [];
              for (const name of {names_json}) {{
                try {{
                  const first = globalThis[name];
                  const second = globalThis[name];
                  const descriptor =
                    Object.getOwnPropertyDescriptor(globalThis, name);
                  if (typeof first !== "function") {{
                    failures.push(`${{name}}:type:${{typeof first}}`);
                  }} else if (first !== second) {{
                    failures.push(`${{name}}:identity`);
                  }} else if (
                    !descriptor ||
                    descriptor.value !== first ||
                    descriptor.enumerable !== false ||
                    descriptor.writable !== true ||
                    descriptor.configurable !== true
                  ) {{
                    failures.push(`${{name}}:descriptor`);
                  }} else if (
                    (typeof first.prototype !== "object" ||
                      first.prototype === null)
                  ) {{
                    failures.push(`${{name}}:prototype`);
                  }}
                }} catch (error) {{
                  failures.push(
                    `${{name}}:throw:${{error && error.name}}:${{
                      error && error.message
                    }}`
                  );
                }}
              }}
              return JSON.stringify(failures);
            }})()
            "#
        ))
        .expect("all declared lazy Window interfaces should materialize");

    assert_eq!(result, "[]");
    for name in interface_names {
        assert_eq!(
            constructor_materialization_count(&mut vm, name),
            1,
            "{name} should materialize exactly once in one Window realm"
        );
    }
}

#[test]
fn many_unused_child_realms_keep_storage_surfaces_unmaterialized() {
    const CHILD_COUNT: usize = 16;

    let mut vm = new_storage_html_test_vm("https://lazy-unused-child-realms.test/");
    assert_eq!(
        vm.eval(&format!(
            r#"
            (() => {{
              const host = document.body || document.documentElement || document;
              globalThis.__lazyUnusedFrames = [];
              for (let index = 0; index < {CHILD_COUNT}; index += 1) {{
                const frame = document.createElement("iframe");
                host.appendChild(frame);
                const child = frame.contentWindow;
                if (!child || child.Object === Object) {{
                  throw new Error("child realm did not materialize");
                }}
                globalThis.__lazyUnusedFrames.push(frame);
              }}
              return String(globalThis.__lazyUnusedFrames.length);
            }})()
            "#
        ))
        .expect("unused child realms should materialize"),
        CHILD_COUNT.to_string()
    );
    while vm
        .run_child_realm_materialization_body_for_test()
        .expect("child realm materialization should succeed")
    {}
    assert_eq!(
        vm.live_child_default_runtime_realm_inventory().len(),
        CHILD_COUNT
    );

    assert_eq!(
        total_constructor_materializations(&mut vm),
        0,
        "creating and entering child realms must not read any Storage/OPFS interface object"
    );
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(!storage_materialized);
    assert!(!storage_buckets_materialized);
    assert!(
        !vm._context_host.borrow().has_storage_task_state(),
        "unused child realms must not allocate shared Window OPFS owner state"
    );
}

#[test]
fn child_and_parent_realms_materialize_storage_surfaces_independently() {
    let mut vm = new_storage_test_vm("https://lazy-child-parent-realms.test/");
    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const frame = document.createElement("iframe");
              (document.body || document.documentElement || document).appendChild(frame);
              globalThis.__lazyStorageFrame = frame;
              return String(frame.contentWindow !== null);
            })()
            "#
        )
        .expect("child frame should be created"),
        "true"
    );
    materialize_single_child_default_realm_for_test(&mut vm, "lazy storage child realm");

    assert_eq!(total_constructor_materializations(&mut vm), 0);
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(!storage_materialized);
    assert!(!storage_buckets_materialized);

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const child = __lazyStorageFrame.contentWindow;
              const storage = child.navigator.storage;
              globalThis.__lazyChildStorage = storage;
              return JSON.stringify({
                same: storage === child.navigator.storage,
                instance: storage instanceof child.StorageManager,
                prototype:
                  Object.getPrototypeOf(storage) === child.StorageManager.prototype
              });
            })()
            "#
        )
        .expect("child StorageManager should materialize"),
        r#"{"same":true,"instance":true,"prototype":true}"#
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageManager"),
        1
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageBucketManager"),
        0
    );
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(
        !storage_materialized,
        "child navigator access must not fill the parent Navigator backing slot"
    );
    assert!(!storage_buckets_materialized);

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const child = __lazyStorageFrame.contentWindow;
              const directory = child.FileSystemDirectoryHandle;
              return [
                directory === child.FileSystemDirectoryHandle,
                Object.getPrototypeOf(directory) === child.FileSystemHandle,
                Object.getPrototypeOf(directory.prototype) ===
                  child.FileSystemHandle.prototype
              ].join("|");
            })()
            "#
        )
        .expect("child OPFS constructors should materialize"),
        "true|true|true"
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "FileSystemHandle"),
        1
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "FileSystemDirectoryHandle"),
        1
    );

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const child = __lazyStorageFrame.contentWindow;
              const buckets = child.navigator.storageBuckets;
              const bucketConstructor = child.StorageBucket;
              globalThis.__lazyChildStorageBuckets = buckets;
              globalThis.__lazyChildStorageBucketConstructor = bucketConstructor;
              return String(
                buckets === child.navigator.storageBuckets &&
                buckets instanceof child.StorageBucketManager &&
                typeof bucketConstructor === "function" &&
                bucketConstructor === child.StorageBucket
              );
            })()
            "#
        )
        .expect("child StorageBucketManager should materialize"),
        "true"
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageBucketManager"),
        1
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageBucket"),
        1
    );
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(!storage_materialized);
    assert!(!storage_buckets_materialized);

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const child = __lazyStorageFrame.contentWindow;
              const base = FileSystemHandle;
              const directory = FileSystemDirectoryHandle;
              const storage = navigator.storage;
              const buckets = navigator.storageBuckets;
              const bucketConstructor = StorageBucket;
              return JSON.stringify({
                storageSame: storage === navigator.storage,
                bucketsSame: buckets === navigator.storageBuckets,
                storageDistinct: storage !== __lazyChildStorage,
                bucketsDistinct: buckets !== __lazyChildStorageBuckets,
                storageConstructorDistinct:
                  StorageManager !== child.StorageManager,
                bucketConstructorDistinct:
                  bucketConstructor !== __lazyChildStorageBucketConstructor,
                directoryConstructorDistinct:
                  directory !== child.FileSystemDirectoryHandle,
                parentInheritance:
                  Object.getPrototypeOf(directory) === base &&
                  Object.getPrototypeOf(directory.prototype) === base.prototype
              });
            })()
            "#
        )
        .expect("parent Storage/OPFS surfaces should materialize"),
        r#"{"storageSame":true,"bucketsSame":true,"storageDistinct":true,"bucketsDistinct":true,"storageConstructorDistinct":true,"bucketConstructorDistinct":true,"directoryConstructorDistinct":true,"parentInheritance":true}"#
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageManager"),
        2
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageBucketManager"),
        2
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageBucket"),
        2
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "FileSystemHandle"),
        2
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "FileSystemDirectoryHandle"),
        2
    );
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(storage_materialized);
    assert!(storage_buckets_materialized);
    assert!(
        !vm._context_host.borrow().has_storage_task_state(),
        "constructors and Navigator wrappers alone must not create OPFS task/handle state"
    );
}

#[test]
fn lazy_child_inheritance_uses_intrinsic_parent_after_public_override() {
    let mut vm = new_storage_test_vm("https://lazy-intrinsic-parent.test/");
    assert_eq!(
        vm.eval(
            r#"
            (() => {
              function FakeFileSystemHandle() {}
              globalThis.FileSystemHandle = FakeFileSystemHandle;

              const directory = FileSystemDirectoryHandle;
              const intrinsicParent = Object.getPrototypeOf(directory);
              const intrinsicParentPrototype =
                Object.getPrototypeOf(directory.prototype);
              return JSON.stringify({
                publicOverridePreserved:
                  globalThis.FileSystemHandle === FakeFileSystemHandle,
                constructorParentIsIntrinsic:
                  intrinsicParent !== FakeFileSystemHandle &&
                  intrinsicParent.name === "FileSystemHandle",
                prototypeParentIsIntrinsic:
                  intrinsicParentPrototype !== FakeFileSystemHandle.prototype &&
                  intrinsicParentPrototype.constructor === intrinsicParent,
                childStable:
                  directory === FileSystemDirectoryHandle
              });
            })()
            "#
        )
        .expect("child constructor should use the hidden intrinsic parent"),
        r#"{"publicOverridePreserved":true,"constructorParentIsIntrinsic":true,"prototypeParentIsIntrinsic":true,"childStable":true}"#
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "FileSystemHandle"),
        1,
        "the hidden parent must materialize exactly once"
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "FileSystemDirectoryHandle"),
        1
    );
}

#[test]
fn lazy_dom_exception_uses_original_error_prototype_after_public_override() {
    let mut vm = new_storage_test_vm("https://lazy-dom-exception-intrinsic.test/");
    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const OriginalError = Error;
              function FakeError() {}
              globalThis.Error = FakeError;

              const constructor = DOMException;
              const exception = new constructor("message", "DataError");
              return JSON.stringify({
                publicOverridePreserved: globalThis.Error === FakeError,
                prototypeUsesOriginalError:
                  Object.getPrototypeOf(constructor.prototype) ===
                    OriginalError.prototype,
                prototypeRejectsFakeError:
                  Object.getPrototypeOf(constructor.prototype) !==
                    FakeError.prototype,
                instancePrototype:
                  Object.getPrototypeOf(exception) === constructor.prototype,
                stable: constructor === DOMException
              });
            })()
            "#,
        )
        .expect("DOMException should use the captured Error intrinsic"),
        r#"{"publicOverridePreserved":true,"prototypeUsesOriginalError":true,"prototypeRejectsFakeError":true,"instancePrototype":true,"stable":true}"#
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "DOMException"),
        1
    );
}

#[test]
fn native_dom_exception_uses_registered_prototype_after_public_override() {
    let mut vm = new_storage_test_vm("https://native-dom-exception-intrinsic.test/");
    vm.eval("void DOMException; globalThis.DOMException = function FakeDOMException() {}")
        .expect("DOMException override should evaluate");

    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let context = scope.get_current_context();
        let intrinsic =
            crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "DOMException")
                .expect("DOMException intrinsic should be registered");
        let exception = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "native exception",
            "DataError",
        );
        let exception = v8::Local::<v8::Object>::try_from(exception)
            .expect("native DOMException should be an object");
        let prototype = exception
            .get_prototype(scope)
            .expect("native DOMException should have a prototype");
        assert!(prototype.strict_equals(intrinsic.into()));
        assert_eq!(exception.get_creation_context(scope), Some(context));
        Ok(())
    })
    .expect("native exception should use the realm registry");
}

#[test]
fn native_dom_exception_materializes_without_reading_the_public_constructor() {
    let mut vm = new_storage_test_vm("https://native-dom-exception-lazy.test/");
    vm.eval(
        r#"
        globalThis.exceptionConstructorReads = 0;
        delete globalThis.DOMException;
        Object.defineProperty(globalThis, 'DOMException', {
          configurable: true,
          get() {
            ++exceptionConstructorReads;
            throw new Error('the public constructor must not be read');
          }
        });
        "#,
    )
    .expect("public constructor override should evaluate");
    assert_eq!(
        constructor_materialization_count(&mut vm, "DOMException"),
        0
    );

    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let exception = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "native security failure",
            "SecurityError",
        );
        let exception = v8::Local::<v8::Object>::try_from(exception).unwrap();
        let intrinsic =
            crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "DOMException")?;
        assert!(
            exception
                .get_prototype(scope)
                .unwrap()
                .strict_equals(intrinsic.into())
        );
        Ok(())
    })
    .expect("native exception should materialize through its realm registry");
    assert_eq!(vm.eval("exceptionConstructorReads").unwrap(), "0");
    assert_eq!(
        constructor_materialization_count(&mut vm, "DOMException"),
        1
    );
}

#[test]
fn native_dom_exception_materializes_in_a_detached_realm() {
    let mut vm = new_storage_test_vm("https://native-dom-exception-detached.test/");
    assert_eq!(
        constructor_materialization_count(&mut vm, "DOMException"),
        0
    );
    let isolate = vm.renderer_document_isolate.clone();
    let context = vm.current_main_world().unwrap().context.clone();
    drop(vm);
    isolate.with_renderer_document_isolate_mut(|isolate| {
        let scope = std::pin::pin!(v8::HandleScope::new(isolate));
        let scope = &mut scope.init();
        let context = v8::Local::new(scope, &context);
        context.detach_global();
        let scope = &mut v8::ContextScope::new(scope, context);
        let exception = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "native security failure",
            "SecurityError",
        );
        let exception = v8::Local::<v8::Object>::try_from(exception).unwrap();
        let intrinsic =
            crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "DOMException")
                .expect("detached realm must retain its intrinsic registry");
        assert!(
            exception
                .get_prototype(scope)
                .unwrap()
                .strict_equals(intrinsic.into())
        );
        assert_eq!(exception.get_creation_context(scope), Some(context));
        assert_eq!(
            exception
                .get(scope, crate::util::v8str(scope, "name").into())
                .unwrap()
                .to_rust_string_lossy(scope),
            "SecurityError"
        );
    });
}

#[test]
fn illegal_storage_receivers_do_not_materialize_wrappers_or_opfs_state() {
    let mut vm = new_storage_test_vm("https://lazy-illegal-storage-receivers.test/");
    vm.exec(
        r#"
        globalThis.__lazyIllegalReceiverResult = "pending";
        Promise.all([
          (async () => {
            try {
              await StorageManager.prototype.getDirectory.call({});
              return "getDirectory:fulfilled";
            } catch (error) {
              return "getDirectory:" + error.name;
            }
          })(),
          (async () => {
            try {
              await StorageBucketManager.prototype.keys.call({});
              return "keys:fulfilled";
            } catch (error) {
              return "keys:" + error.name;
            }
          })()
        ]).then(results => {
          globalThis.__lazyIllegalReceiverResult = results.join("|");
        });
        "#,
        None,
    )
    .expect("illegal receiver probes should schedule");
    assert_eq!(
        vm.eval("String(__lazyIllegalReceiverResult)")
            .expect("illegal receiver probes should settle"),
        "getDirectory:TypeError|keys:TypeError"
    );

    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageManager"),
        1
    );
    assert_eq!(
        constructor_materialization_count(&mut vm, "StorageBucketManager"),
        1
    );
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(!storage_materialized);
    assert!(!storage_buckets_materialized);
    assert!(
        !vm._context_host.borrow().has_storage_task_state(),
        "brand-check failures must happen before allocating OPFS owner state"
    );
}

#[test]
fn insecure_context_exposure_filter_does_not_invoke_lazy_constructors() {
    let mut vm = new_storage_test_vm("http://lazy-insecure-storage.test/");
    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const frame = document.createElement("iframe");
              (document.body || document.documentElement || document).appendChild(frame);
              const child = frame.contentWindow;
              const names = [
                "StorageManager",
                "StorageEstimate",
                "StorageBucketManager",
                "StorageBucket",
                "FileSystemHandle",
                "FileSystemFileHandle",
                "FileSystemDirectoryHandle",
                "FileSystemWritableFileStream"
              ];
              return String(
                isSecureContext === false &&
                names.every(name => !(name in globalThis)) &&
                names.every(name => !(name in child)) &&
                !("storage" in navigator) &&
                !("storageBuckets" in navigator) &&
                !("storage" in child.navigator) &&
                !("storageBuckets" in child.navigator)
              );
            })()
            "#
        )
        .expect("insecure storage exposure should evaluate"),
        "true"
    );

    assert_eq!(
        total_constructor_materializations(&mut vm),
        0,
        "removing secure-context-only interfaces must not invoke their lazy getters"
    );
    let (storage_materialized, storage_buckets_materialized) =
        navigator_storage_diagnostics(&mut vm);
    assert!(!storage_materialized);
    assert!(!storage_buckets_materialized);
    assert!(!vm._context_host.borrow().has_storage_task_state());
}

#[test]
fn window_storage_keeps_instance_interceptors_and_its_backing_area() {
    super::declarative_receivers::check_window_members(
        r#"
        const proto = realm.Storage.prototype;
        const length = Object.getOwnPropertyDescriptor(proto, "length").get;
        const entries = [other.localStorage, other.sessionStorage];
        const key = 'benchTestKey';
        for (const storage of entries) {
            check(realm, storage, length);
            check(realm, storage, proto.getItem);
            check(realm, storage, proto.setItem);
            const old = length.call(storage);
            Object.setPrototypeOf(storage, null);
            proto.setItem.call(storage, key, "first");
            storage[45] = "second";
            assert(length.call(storage) === old + 2 && storage[key] === "first", "named");
            assert(proto.getItem.call(storage, "45") === "second", "indexed");
            assert(proto.getItem.call(entries[storage === entries[0] ? 1 : 0], key) === null, "separate");
            delete storage[key];
            proto.removeItem.call(storage, "45");
            assert(length.call(storage) === old, "removal");
        }
        "#,
    );
}
