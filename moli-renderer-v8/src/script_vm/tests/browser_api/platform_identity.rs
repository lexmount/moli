use super::*;

#[test]
fn file_reader_abort_has_no_computable_total_but_an_empty_blob_does() {
    let mut vm = new_storage_page_task_executor_test_vm("https://file-reader-total.test/");
    vm.eval(
        r#"
        const results = [];
        const record = e => results.push([e.type, e.lengthComputable, e.loaded, e.total].join("/"));
        const reader = new FileReader();
        reader.onabort = reader.onload = reader.onloadend = record;
        reader.readAsText(new Blob(["abc"]));
        reader.abort();
        reader.readAsText(new Blob([]));
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("results.join(',')")
            .unwrap(),
        "abort/false/0/0,loadend/false/0/0,load/true/0/0,loadend/true/0/0"
    );
}

#[test]
fn file_reader_uses_intrinsic_progress_events_after_global_replacement() {
    let mut vm = new_storage_page_task_executor_test_vm("https://fallback-event-parent.test/");
    vm.eval(
        r#"
        // Remove the lazy property before replacing its descriptor.
        delete globalThis.ProgressEvent;
        Object.defineProperty(globalThis, 'ProgressEvent', {
          get() { throw new Error('the public constructor must not be consulted'); }
        });
        const reader = new FileReader();
        reader.addEventListener('load', event => {
          Event.prototype.stopImmediatePropagation.call(event);
          const proto = Object.getPrototypeOf(event);
          const loaded = Object.getOwnPropertyDescriptor(proto, 'loaded').get;
          const type = Object.getOwnPropertyDescriptor(Event.prototype, 'type').get;
          if (event.target !== reader || event.currentTarget !== reader ||
              !event.isTrusted || !event.lengthComputable || event.total !== 8 ||
              event.bubbles || event.cancelable || Object.hasOwn(event, 'loaded')) return;
          Object.setPrototypeOf(event, null);
          globalThis.readEvent = event;
          globalThis.readResult = type.call(event) + '/' + loaded.call(event);
        });
        reader.addEventListener('load', () => { globalThis.readResult = 'unexpected'; });
        reader.readAsText(new Blob(['identity']));
        "#,
    )
    .expect("start a FileReader read with a poisoned global");
    assert_eq!(
        vm.eval_after_selected_page_tasks("readResult").unwrap(),
        "load/8"
    );
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "readEvent").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let event = v8::Local::<v8::Object>::try_from(value).unwrap();
        assert_eq!(
            moli_webapi_declare::web_api_object_type(scope, event)
                .unwrap()
                .name(),
            "ProgressEvent"
        );
        assert!(moli_webapi_declare::implements_interface(
            scope, event, "Event"
        ));
        assert!(!moli_webapi_declare::implements_interface(
            scope,
            event,
            "EventTarget"
        ));
        assert_eq!(
            crate::context_bootstrap::exposed_interfaces::interface_template_build_count(
                scope,
                "ProgressEvent"
            ),
            1
        );
        Ok(())
    })
    .expect("the wrapper should retain its native ProgressEvent identity");
}

#[test]
fn native_receivers_survive_prototype_changes_and_reject_author_wrappers() {
    let mut vm = new_storage_test_vm("https://native-receiver-identity.test/");
    let result = vm.eval(r#"
      (() => {
        const width = Object.getOwnPropertyDescriptor(ImageData.prototype, 'width').get;
        const family = Object.getOwnPropertyDescriptor(FontFace.prototype, 'family').get;
        const hidden = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'hidden').get;
        const detached = document.implementation.createHTMLDocument('detached');
        const cases = [
          ['ImageData', new ImageData(2, 1), value => width.call(value) === 2],
          ['PerformanceEntry', new PerformanceMark('identity'), value => PerformanceEntry.prototype.toJSON.call(value).name === 'identity'],
          ['DOMMatrixReadOnly', new DOMMatrix(), value => DOMMatrixReadOnly.prototype.toFloat64Array.call(value).length === 16],
          ['FormData', new FormData(), value => FormData.prototype.has.call(value, 'x') === false],
          ['URLSearchParams', new URLSearchParams('x=1'), value => URLSearchParams.prototype.get.call(value, 'x') === '1'],
          ['Headers', new Headers({x: '1'}), value => Headers.prototype.get.call(value, 'x') === '1'],
          ['FontFace', new FontFace('Identity', 'local(Identity)'), value => family.call(value) === 'Identity'],
          ['EventTarget', new EventTarget(), value => EventTarget.prototype.dispatchEvent.call(value, new Event('test')) === true],
          ['HTMLElement', document.createElement('div'), value => hidden.call(value) === false],
          ['detached HTMLElement', detached.createElement('div'), value => hidden.call(value) === false],
        ];
        const failures = [];
        for (const [name, real, check] of cases) {
          const prototype = Object.getPrototypeOf(real);
          Object.setPrototypeOf(real, null);
          if (!check(real)) failures.push(`${name}:real`);
          for (const fake of [{}, Object.create(prototype), Object.create(real), new Proxy(real, {})]) {
            try { check(fake); failures.push(`${name}:accepted`); }
            catch (error) { if (error.name !== 'TypeError') failures.push(`${name}:${error.name}`); }
          }
        }
        return failures.join('|');
      })()
    "#).expect("native receiver identity matrix should evaluate");
    assert_eq!(result, "");
}

#[test]
fn document_type_conversion_ignores_public_constructor_and_prototype_forgery() {
    let mut vm = new_storage_test_vm("https://document-type-identity.test/");
    let result = vm.eval(r#"
      (() => {
        const prototype = DocumentType.prototype;
        const real = document.implementation.createDocumentType('html', '', '');
        Object.setPrototypeOf(real, null);
        globalThis.DocumentType = function ForgedDocumentType() {};
        Object.defineProperty(DocumentType, Symbol.hasInstance, {value() { throw Error('must not run'); }});
        const created = document.implementation.createDocument(null, '', real);
        const outcomes = [created.doctype === real];
        for (const fake of [Object.create(prototype), Object.create(real), {nodeType: 10}, new Proxy(real, {})]) {
          try { document.implementation.createDocument(null, '', fake); outcomes.push('accepted'); }
          catch (error) { outcomes.push(error.name); }
        }
        return outcomes.join('|');
      })()
    "#).expect("DocumentType conversion should use native identity");
    assert_eq!(result, "true|TypeError|TypeError|TypeError|TypeError");
}

#[test]
fn an_installed_receiver_cannot_be_rebranded_by_a_late_extension() {
    let mut vm = new_storage_test_vm("https://closed-interface.test/");
    vm.eval("globalThis.existingBlob = new Blob(['x'])")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let rejected =
            moli_webapi_declare::register_web_api_interfaces(scope, [("LateBlob", Some("Blob"))]);
        assert!(rejected.is_err());
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "existingBlob");
        let object =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let instance = crate::web_api_interfaces::Blob::DESCRIPTOR
            .resolve_instance(scope, object)
            .unwrap();
        assert_eq!(instance.ty().name(), "Blob");
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("structuredClone(existingBlob).size").unwrap(), "1");
}

#[test]
fn platform_subtypes_do_not_implicitly_inherit_clone_or_transfer_codecs() {
    let mut vm = new_storage_page_task_executor_test_vm("https://primary-interface-codecs.test/");
    // Model an embedder that extends the catalog before the first native
    // signatures are installed. This keeps the two families open. Refine
    // the objects only after their base constructors have completed.
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        moli_webapi_declare::register_web_api_interfaces(
            scope,
            [
                ("FutureBlob", Some("Blob")),
                ("FutureWritableStream", Some("WritableStream")),
            ],
        )?;
        Ok(())
    })
    .expect("declare dynamic subinterfaces before materializing their bases");
    vm.eval(
        "globalThis.futureBlob = new Blob(['x']); globalThis.futureStream = new WritableStream();",
    )
    .expect("create native base payloads");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        for (key, interface) in [
            ("futureBlob", "FutureBlob"),
            ("futureStream", "FutureWritableStream"),
        ] {
            let key = v8::String::new(scope, key).unwrap();
            let value = global.get(scope, key.into()).unwrap();
            let object = v8::Local::<v8::Object>::try_from(value).unwrap();
            moli_webapi_declare::initialize_web_api_object(scope, object, interface)?;
        }
        Ok(())
    })
    .expect("model native subinterfaces with inherited state but no codecs");
    let result = vm.eval(r#"
      (() => {
        const probe = fn => { try { fn(); return 'accepted'; } catch (error) { return error.name; } };
        const size = Object.getOwnPropertyDescriptor(Blob.prototype, 'size').get.call(futureBlob);
        const locked = Object.getOwnPropertyDescriptor(WritableStream.prototype, 'locked').get;
        return [size, probe(() => structuredClone({value: futureBlob})),
          probe(() => structuredClone(futureStream, {transfer: [futureStream]})),
          probe(() => structuredClone({}, {transfer: [futureStream]})), locked.call(futureStream)].join('|');
      })()
    "#).expect("receiver inheritance must not grant serialization capability");
    assert_eq!(
        result,
        "1|DataCloneError|DataCloneError|DataCloneError|false"
    );
    vm.eval(
        r#"
      globalThis.futureStored = 'pending';
      const open = indexedDB.open('future-interface', 1);
      open.onupgradeneeded = () => {
        const store = open.result.createObjectStore('values');
        try { store.put({value: futureBlob}, 1); futureStored = 'accepted'; }
        catch (error) { futureStored = error.name; }
      };
    "#,
    )
    .expect("schedule future native interface storage");
    assert_eq!(
        vm.eval_after_selected_page_tasks("futureStored").unwrap(),
        "DataCloneError"
    );
}

#[test]
fn indexed_nodes_share_template_metadata_but_keep_distinct_native_identities() {
    let mut vm = new_storage_test_vm("https://node-wrapper-template.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const list = document.createElement('section');
            list.innerHTML = '<div></div><div></div><span></span>';
            const items = list.getElementsByTagName('*');
            const prototype = HTMLDivElement.prototype;
            const first = items[0];
            first.localValue = 42;
            Object.setPrototypeOf(first, null);
            delete globalThis.HTMLDivElement;
            Object.defineProperty(globalThis, 'HTMLDivElement', {
                get() { throw new Error('public constructor accessed'); }
            });
            const second = items[1];
            const third = items[2];
            globalThis.wrappers = [first, second, third];
            return items[0] === first && first !== second && second.localValue === undefined
                && Object.getPrototypeOf(second) === prototype && third instanceof HTMLSpanElement;
        })()
    "#,
        )
        .expect("reading fresh wrappers must use the realm's intrinsic prototypes");
    assert_eq!(result, "true");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "wrappers").unwrap();
        let objects =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        for (index, expected) in [
            (0, "HTMLDivElement"),
            (1, "HTMLDivElement"),
            (2, "HTMLSpanElement"),
        ] {
            let value = objects.get_index(scope, index).unwrap();
            let object = v8::Local::<v8::Object>::try_from(value).unwrap();
            assert_eq!(
                moli_webapi_declare::web_api_object_type(scope, object)
                    .unwrap()
                    .name(),
                expected
            );
            assert!(moli_webapi_declare::implements_interface(
                scope, object, "Node"
            ));
            assert!(
                moli_webapi_declare::initialize_web_api_object(scope, object, "Document").is_err()
            );
        }
        Ok(())
    })
    .expect("cached interface identities should preserve native brands");
}

#[test]
fn shared_node_templates_use_the_creation_realms_intrinsic_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://node-wrapper-template.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const outer = document.createElement('div');
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            const child = frame.contentWindow;
            const inner = child.document.createElement('div');
            const original = child.HTMLDivElement.prototype;
            if (original === HTMLDivElement.prototype ||
                Object.getPrototypeOf(inner) !== original) return false;
            Object.setPrototypeOf(inner, null);
            delete child.HTMLDivElement;
            Object.defineProperty(child, 'HTMLDivElement', {
                get() { throw new Error('consulted replaced interface'); }
            });
            const another = child.document.createElement('div');
            return Object.getPrototypeOf(another) === original &&
                another instanceof child.HTMLElement && !(another instanceof HTMLElement) &&
                Object.getPrototypeOf(outer) === HTMLDivElement.prototype &&
                Object.getPrototypeOf(document.createElement('div')) === HTMLDivElement.prototype;
        })()
    "#,
        )
        .expect("wrapper creation must use the creation realm");
    assert_eq!(result, "true");
}

#[test]
fn canonical_factories_need_no_type_slot_for_native_identity() {
    let mut vm = new_storage_test_vm("https://factory-identity.test/");
    vm.eval(
        r#"(() => {
            const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
            const number = svg.createSVGNumber();
            number.value = 23;
            globalThis.factories = [menubar, number, svg.createSVGLength()];
            Object.defineProperty(SVGNumber, 'name', {value: 'SVGLength'});
            Object.setPrototypeOf(number, null);
            for (const object of factories) {
                let exception;
                try { structuredClone(object); } catch (e) { exception = e; }
                if (exception?.name !== 'DataCloneError') throw new Error('missing host identity');
            }
        })()"#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        use crate::web_api_interfaces as api;
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "factories");
        let values =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        for (index, descriptor) in [
            api::BarProp::DESCRIPTOR,
            api::SVGNumber::DESCRIPTOR,
            api::SVGLength::DESCRIPTOR,
        ]
        .into_iter()
        .enumerate()
        {
            let obj =
                v8::Local::<v8::Object>::try_from(values.get_index(scope, index as u32).unwrap())
                    .unwrap();
            assert_eq!(obj.internal_field_count(), 0, "{}", descriptor.name());
            assert!(descriptor.is_instance(scope, obj));
            let ty = moli_webapi_declare::web_api_object_type(scope, obj).unwrap();
            assert_eq!(ty.name(), descriptor.name());
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(
        r#"Object.getOwnPropertyDescriptor(SVGNumber.prototype, 'value').get.call(factories[1]) === 23"#
    ).unwrap(), "true");
}

#[test]
fn platform_wrappers_distinguish_native_node_handles_from_type_fields() {
    let mut vm = new_storage_test_vm("https://field-zero.test/");
    vm.eval(r#"(() => {
        const a = document.createElement('div');
        a.innerHTML = '<span></span><span></span>';
        const b = document.createElement('div');
        const range = document.createRange();
        range.selectNodeContents(a);
        const rect = new DOMRect(2, 3, 4, 5);
        rect.x = 17;
        const xhr = new XMLHttpRequest();
        class SubHighlight extends Highlight {}
        const highlight = new SubHighlight(range);
        if (!(highlight instanceof SubHighlight && highlight.has(range))) throw new Error('subclass');
        const selection = getSelection();
        selection.removeAllRanges();
        globalThis.fields = [
            a, a.children, a.childNodes, b.children, b.childNodes,
            a.querySelectorAll('span'), a.getElementsByTagName('span'),
            a.classList, a.dataset, a.style, a.attributes, document, document.createElement('form'),
            document.createNodeIterator(a), document.createTreeWalker(a),
            range, rect, xhr, new Event('work'), new Headers(), new Request('https://a.test/'),
            new Response('ok'), new URL('https://example.org/'), new DOMParser().parseFromString('<i></i>','text/html').querySelectorAll('i'),
            localStorage, new Highlight().values(), new DOMParser().parseFromString('<x/>','application/xml').documentElement,
            globalThis, highlight, CSS.highlights, selection
        ];
    })()"#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "fields");
        let values =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        for index in 0..values.length() {
            let value =
                v8::Local::<v8::Object>::try_from(values.get_index(scope, index).unwrap()).unwrap();
            let instance = moli_webapi_declare::WebApiInstance::from_object(scope, value)
                .unwrap_or_else(|| panic!("missing identity at {index}"));
            let target = instance.target();
            let name = instance.ty().name();
            if matches!(index, 28 | 29) {
                assert_eq!(
                    name,
                    if index == 28 {
                        "Highlight"
                    } else {
                        "HighlightRegistry"
                    }
                );
                assert_eq!(target.internal_field_count(), 0, "{name}");
                continue;
            }
            if matches!(
                name,
                "Event" | "Window" | "Headers" | "Request" | "Response" | "URL"
            ) {
                assert_eq!(target.internal_field_count(), 0);
                continue;
            }
            let id = target
                .get_internal_field(scope, 0)
                .unwrap_or_else(|| panic!("missing field on {name} at {index}"));
            if name == "DOMRect" {
                assert_eq!(v8::Local::<v8::Number>::try_from(id).unwrap().value(), 17.0);
            }
            if name == "Storage" {
                assert!(
                    v8::Local::<v8::String>::try_from(
                        v8::Local::<v8::Value>::try_from(id).unwrap()
                    )
                    .is_ok()
                );
            }
            if matches!(name, "TreeWalker" | "NodeIterator") {
                assert!(v8::Local::<v8::Uint32>::try_from(id).unwrap().value() > 0);
                let host = target.get_internal_field(scope, 1).unwrap();
                assert!(v8::Local::<v8::External>::try_from(host).is_ok());
            }
            if name == "XMLHttpRequest" {
                let state = v8::Local::<v8::Object>::try_from(id).unwrap();
                let field = target.get_internal_field(scope, 1).unwrap();
                let upload = v8::Local::<v8::Object>::try_from(field).unwrap();
                assert_ne!(state, upload);
                assert!(
                    crate::web_api_interfaces::XMLHttpRequestUpload::is_instance(scope, upload)
                );
            }
            if name == "Range" {
                let lifetime = v8::Local::<v8::BigInt>::try_from(id).unwrap();
                assert!(lifetime.u64_value().0 > 0);
                let record = target.get_internal_field(scope, 1).unwrap();
                assert!(v8::Local::<v8::BigInt>::try_from(record).is_ok());
            }
            if name == "Selection" {
                assert!(v8::Local::<v8::BigInt>::try_from(id).is_ok());
            }
            if name == "NamedNodeMap" {
                let owner = v8::Local::<v8::Object>::try_from(id).unwrap();
                assert_eq!(owner, values.get_index(scope, 0).unwrap());
            }
            if name == "CSSStyleProperties" {
                assert!(v8::Local::<v8::Value>::try_from(id).unwrap().is_undefined());
                let field = target.get_internal_field(scope, 1).unwrap();
                assert!(v8::Local::<v8::Number>::try_from(field).unwrap().value() > 0.);
            }
            let payload_width = match name {
                "CSSStyleProperties" => Some(2),
                "NamedNodeMap" | "Selection" => Some(1),
                "NodeList" | "HTMLCollection" => Some(if matches!(index, 5 | 23) { 3 } else { 2 }),
                "DOMRect" => Some(4),
                "Storage" | "TreeWalker" | "NodeIterator" | "XMLHttpRequest" | "Range" => Some(2),
                _ => None,
            };
            if let Some(width) = payload_width {
                // Clearing a business value must not erase the template's
                // identity, even if that value happens to be a Uint32.
                assert_eq!(target.internal_field_count(), width, "{name} at {index}");
                assert!(target.set_internal_field(0, v8::undefined(scope).into()));
                assert_eq!(
                    moli_webapi_declare::web_api_object_type(scope, value)
                        .unwrap()
                        .name(),
                    name
                );
                assert!(target.set_internal_field(0, id));
                continue;
            }
            if matches!(name, "DOMTokenList" | "DOMStringMap") {
                assert_eq!(target.internal_field_count(), 1, "{name}");
                assert!(moli_webapi_declare::web_api_object_handle(scope, target).is_some());
                assert!(!instance.implements(scope, crate::web_api_interfaces::Node::DESCRIPTOR));
            } else if matches!(index, 0 | 11 | 12 | 26) {
                assert_eq!(target.internal_field_count(), 1, "{name} at {index}");
                assert!(instance.implements(scope, crate::web_api_interfaces::Node::DESCRIPTOR));
                assert!(v8::Local::<v8::Uint32>::try_from(id).is_err());
            } else {
                assert!(
                    v8::Local::<v8::Uint32>::try_from(id).is_ok(),
                    "{name} at {index}"
                );
            }
            assert!(target.set_internal_field(0, v8::undefined(scope).into()));
            assert!(
                moli_webapi_declare::web_api_object_type(scope, value).is_none(),
                "duplicate brand on {name} at {index}"
            );
            assert!(target.set_internal_field(0, id));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"fields[1][0] === fields[0].firstChild &&
        fields[5].length === 2 && fields[6].item(1) === fields[0].lastChild &&
        fields[15].endOffset === 2 && fields[16].x === 17 && fields[16].bottom === 8 &&
        fields[17].readyState === 0 && fields[23].length === 1"#
        )
        .unwrap(),
        "true"
    );
}
#[test]
fn event_wrappers_keep_their_native_identity_without_a_type_slot() {
    let mut vm = new_storage_test_vm("https://event-identity.test/");
    vm.eval(r#"(() => {
        const target = new EventTarget();
        const event = new Event("a");
        class Click extends MouseEvent {}
        const click = new Click("b");
        const custom = Reflect.construct(CustomEvent, ["c", {detail: 12}], MouseEvent);
        const pointer = new PointerEvent("d");
        globalThis.events = [target, event, click, custom, pointer];
        const type = Object.getOwnPropertyDescriptor(Event.prototype, "type").get;
        const detail = Object.getOwnPropertyDescriptor(CustomEvent.prototype, "detail").get;
        const x = Object.getOwnPropertyDescriptor(MouseEvent.prototype, "clientX").get;
        const {addEventListener, dispatchEvent} = EventTarget.prototype;
        const seen = [];
        addEventListener.call(target, "c", e => seen.push(detail.call(e)));
        Object.defineProperty(CustomEvent, "name", {value: "MouseEvent"});
        for (const object of events) Object.setPrototypeOf(object, null);
        dispatchEvent.call(target, custom);
        if (seen.join() !== "12" || type.call(pointer) !== "d" || type.call(click) !== "b")
            throw new Error("lost event state");
        for (const [getter, object] of [
            [type, target], [type, Object.create(event)], [type, new Proxy(click, {})],
            [x, custom], [detail, pointer], [detail, event]
        ]) {
            let exception;
            try { getter.call(object); } catch (e) { exception = e; }
            if (!(exception instanceof TypeError)) throw new Error("accepted the wrong event");
        }
        const sentinel = {};
        let failure;
        try {
            new Event({ toString() { dispatchEvent.call(target, custom); throw sentinel; } });
        } catch (e) { failure = e; }
        if (failure !== sentinel || seen.join() !== "12,12") throw new Error("lost conversion state");
    })()"#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        use crate::web_api_interfaces as api;
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "events");
        let values =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        for (index, descriptor) in [
            api::EventTarget::DESCRIPTOR,
            api::Event::DESCRIPTOR,
            api::MouseEvent::DESCRIPTOR,
            api::CustomEvent::DESCRIPTOR,
            api::PointerEvent::DESCRIPTOR,
        ]
        .into_iter()
        .enumerate()
        {
            let obj =
                v8::Local::<v8::Object>::try_from(values.get_index(scope, index as u32).unwrap())
                    .unwrap();
            assert_eq!(obj.internal_field_count(), 0, "{}", descriptor.name());
            assert!(descriptor.is_instance(scope, obj));
            assert_eq!(api::Event::DESCRIPTOR.is_instance(scope, obj), index > 0);
            let ty = moli_webapi_declare::web_api_object_type(scope, obj).unwrap();
            assert_eq!(ty.name(), descriptor.name());
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn constructed_interfaces_keep_immutable_native_identity_during_conversion() {
    let mut vm = new_storage_test_vm("https://canonical-construction.test/");
    vm.eval(r#"(() => {
        const signal = {};
        const bad = { toString() { throw signal; } };
        for (const construct of [
            () => new URL(bad),
            () => new URLSearchParams([[bad, 'value']]),
            () => new ReadableStream({start(controller) {
                if (controller.desiredSize !== 1) throw new Error('incomplete source');
                throw signal;
            }}),
            () => new WritableStream({start() { throw signal; }}),
            () => new TransformStream({start() { throw signal; }}),
        ]) {
            let thrown;
            try { construct(); } catch (error) { thrown = error; }
            if (thrown !== signal) throw new Error('lost exception from ' + construct);
        }
        class Address extends URL {}
        const address = new Address('https://example.org/?a=1');
        const params = address.searchParams;
        params.set('a', '2');
        if (address.search !== '?a=2') throw new Error('lost search params owner');
        Object.setPrototypeOf(address, null);
        const href = Object.getOwnPropertyDescriptor(URL.prototype, 'href').get;
        if (href.call(address) !== 'https://example.org/?a=2') throw new Error('changed identity');
        let controller;
        const stream = new ReadableStream({start(c) { controller = c; c.enqueue(4); }});
        const reader = stream.getReader();
        if (!stream.locked || controller.desiredSize !== 0) throw new Error('stream state');
        globalThis.constructed = [address, params, new URLPattern({pathname: '/a'}), new FormData(),
            new ImageData(2, 1), stream, reader, controller,
            new WritableStream(), new TransformStream(), new CountQueuingStrategy({highWaterMark: 2})];
    })()"#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        use crate::web_api_interfaces as api;
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "constructed");
        let values =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        for (index, descriptor) in [
            api::URL::DESCRIPTOR,
            api::URLSearchParams::DESCRIPTOR,
            api::URLPattern::DESCRIPTOR,
            api::FormData::DESCRIPTOR,
            api::ImageData::DESCRIPTOR,
            api::ReadableStream::DESCRIPTOR,
            api::ReadableStreamDefaultReader::DESCRIPTOR,
            api::ReadableStreamDefaultController::DESCRIPTOR,
            api::WritableStream::DESCRIPTOR,
            api::TransformStream::DESCRIPTOR,
            api::CountQueuingStrategy::DESCRIPTOR,
        ]
        .into_iter()
        .enumerate()
        {
            let obj =
                v8::Local::<v8::Object>::try_from(values.get_index(scope, index as u32).unwrap())
                    .unwrap();
            assert_eq!(obj.internal_field_count(), 0, "{}", descriptor.name());
            let instance = descriptor.resolve_instance(scope, obj).unwrap();
            assert_eq!(instance.ty().name(), descriptor.name());
        }
        Ok(())
    })
    .unwrap();
}
