use super::*;

#[test]
fn shadow_root_foreign_getters_ignore_shadowed_public_properties() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-root-foreign-getters-ignore-shadowed.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const proto = child.ShadowRoot.prototype;
                const hostGetter = Object.getOwnPropertyDescriptor(proto, "host").get;
                const modeGetter = Object.getOwnPropertyDescriptor(proto, "mode").get;
                for (const mode of ["open", "closed"]) {
                    const host = document.createElement("section");
                    const root = host.attachShadow({mode});
                    let reads = 0;
                    for (const name of ["host", "mode", "ownerDocument", "nodeType", "parentNode"]) {
                        Object.defineProperty(root, name, {get() { reads++; throw Error(name); }});
                    }
                    check(hostGetter.call(root) === host && modeGetter.call(root) === mode, mode);
                    check(!reads, "native values");
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn shadow_root_init_converts_once_before_attaching_live_or_detached_roots() {
    let mut vm = new_storage_html_test_vm("https://shadow-root-init.test/");
    assert_eq!(vm.eval(r#"(() => {
        const members = ['clonable', 'customElementRegistry', 'delegatesFocus', 'mode',
            'referenceTarget', 'serializable', 'slotAssignment'];
        const sentinel = {sentinel: true};
        for (const owner of [document, document.implementation.createHTMLDocument('detached')]) {
            for (const member of members) {
                const host = owner.createElement('div');
                owner.body.appendChild(host);
                const reads = [];
                const init = new Proxy({mode: 'open'}, {get(target, key) {
                    reads.push(key);
                    if (key === member) throw sentinel;
                    return target[key];
                }});
                let caught;
                try {host.attachShadow(init);} catch (error) {caught = error;}
                if (caught !== sentinel || host.shadowRoot !== null ||
                    reads.join(',') !== members.slice(0, members.indexOf(member) + 1).join(','))
                    throw Error('failed conversion mutated a host or read later members: ' + member);
                if (!host.attachShadow({mode:'open'})) throw Error('host was not reusable');
            }
            const host = owner.createElement('div');
            const reads = [];
            const root = host.attachShadow(new Proxy({mode:'closed', clonable:true,
                serializable:true, delegatesFocus:true, slotAssignment:'manual',
                referenceTarget:'target', customElementRegistry:null}, {get(target,key) {
                    reads.push(key); return target[key];
                }}));
            if (reads.join(',') !== members.join(',') || root.mode !== 'closed' ||
                !root.clonable || !root.serializable || !root.delegatesFocus ||
                root.slotAssignment !== 'manual' || root.referenceTarget !== 'target')
                throw Error('converted state');
            for (const init of [undefined, null, 1, true, 'open', {}, {mode:'invalid'},
                {mode:'open',slotAssignment:'invalid'}, {mode:'open',customElementRegistry:{}}]) {
                const invalidHost = owner.createElement('div');
                let error;
                try {invalidHost.attachShadow(init);} catch (caught) {error=caught;}
                if (!(error instanceof TypeError) || invalidHost.shadowRoot !== null)
                    throw Error('invalid dictionary accepted');
            }
            const invalidHost = owner.createElement('div');
            let error;
            try {
                invalidHost.attachShadow({mode: 'open', customElementRegistry: {},
                    get delegatesFocus() { throw sentinel; }});
            } catch (caught) { error = caught; }
            if (!(error instanceof TypeError) || invalidHost.shadowRoot !== null)
                throw Error('registry validation must run before delegatesFocus');
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn shadow_root_members_accept_registered_native_proxies_without_author_traps() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-root-native-proxies.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    vm.eval(
        r#"
        globalThis.shadowProxyRecords = [];
        globalThis.shadowProxyTraps = 0;
        const other = document.querySelector('#child').contentWindow;
        for (const owner of [globalThis, other]) for (const flavor of ['live', 'html', 'xml']) {
          const doc = flavor === 'live' ? owner.document : flavor === 'html' ?
            owner.document.implementation.createHTMLDocument('shadow') :
            owner.document.implementation.createDocument(null, 'r');
          for (const mode of ['open', 'closed']) {
            const host = doc.createElementNS('http://www.w3.org/1999/xhtml', 'div');
            const root = host.attachShadow({mode, delegatesFocus: true, clonable: true, serializable: true});
            const text = host.appendChild(doc.createTextNode('text'));
            const slot = root.appendChild(doc.createElementNS('http://www.w3.org/1999/xhtml', 'slot'));
            (doc.body || doc.documentElement).appendChild(host);
            for (const kind of ['ShadowRoot', 'Text']) shadowProxyRecords.push({
              owner, doc, host, root, text, slot, mode, kind, target: kind === 'Text' ? text : root,
              callee: owner === globalThis ? other : globalThis,
              handler: {
                get() {shadowProxyTraps++; throw Error('get trap');},
                getPrototypeOf() {shadowProxyTraps++; throw Error('prototype trap');}
              }
            });
          }
        }
        true;
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "shadowProxyRecords").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let records = v8::Local::<v8::Array>::try_from(value).unwrap();
        assert_eq!(records.length(), 24);
        for index in 0..records.length() {
            let value = records.get_index(scope, index).unwrap();
            let record = v8::Local::<v8::Object>::try_from(value).unwrap();
            let key = v8::String::new(scope, "target").unwrap();
            let value = record.get(scope, key.into()).unwrap();
            let target = v8::Local::<v8::Object>::try_from(value).unwrap();
            let target = moli_webapi_declare::web_api_object_target(scope, target).unwrap();
            let context = target.get_creation_context(scope).unwrap();
            let key = v8::String::new(scope, "handler").unwrap();
            let value = record.get(scope, key.into()).unwrap();
            let handler = v8::Local::<v8::Object>::try_from(value).unwrap();
            let proxy = {
                let scope = &mut v8::ContextScope::new(scope, context);
                let proxy = v8::Proxy::new(scope, target, handler).unwrap();
                moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
                proxy
            };
            assert_eq!(
                crate::web_api_interfaces::ShadowRoot::is_instance(scope, proxy.into()),
                index % 2 == 0,
            );
            assert_eq!(
                crate::web_api_interfaces::Text::is_instance(scope, proxy.into()),
                index % 2 != 0,
            );
            let key = v8::String::new(scope, "proxy").unwrap();
            assert!(record.set(scope, key.into(), proxy.into()).unwrap());
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
      for (const [index, record] of shadowProxyRecords.entries()) {
        const {callee, target, proxy, kind, root, host, mode, slot} = record;
        const check = (passed, name) => {if (!passed) throw Error(`${index}/${kind}: ${name}`);};
        const proto = callee[kind].prototype;
        const descriptor = name => Object.getOwnPropertyDescriptor(proto, name);
        const typeError = body => {
          try {body(); return false;}
          catch (error) {return Object.getPrototypeOf(error) === callee.TypeError.prototype;}
        };
        const author = new Proxy(proxy, {});
        if (kind === 'Text') {
          check(descriptor('assignedSlot').get.call(proxy) === (mode === 'open' ? slot : null), 'native slot');
          check(typeError(() => descriptor('assignedSlot').get.call(author)), 'author Text proxy');
        } else {
          for (const name of ['host', 'mode', 'delegatesFocus', 'slotAssignment', 'clonable',
            'serializable', 'activeElement', 'innerHTML', 'styleSheets', 'adoptedStyleSheets', 'onslotchange']) {
            const get = descriptor(name).get;
            check(get.call(proxy) === get.call(target), 'native getter ' + name);
            check(typeError(() => get.call(author)), 'author root proxy ' + name);
          }
          check(descriptor('host').get.call(proxy) === host && descriptor('mode').get.call(proxy) === mode,
            'native shadow state');
          let conversions = 0;
          const poison = {toString() {conversions++; return '';},
            get [Symbol.iterator]() {conversions++; throw 1;},
            get serializableShadowRoots() {conversions++; throw 1;}};
          check(typeError(() => descriptor('innerHTML').set.call(author, poison)) &&
            typeError(() => descriptor('adoptedStyleSheets').set.call(author, poison)) &&
            typeError(() => proto.getHTML.call(author, poison)) &&
            typeError(() => proto.setHTMLUnsafe.call(author, poison)) && conversions === 0,
            'author proxy before conversion');
          let calls = 0;
          const handler = () => calls++;
          descriptor('onslotchange').set.call(proxy, handler);
          callee.EventTarget.prototype.dispatchEvent.call(proxy, new callee.Event('slotchange'));
          check(calls === 1 && descriptor('onslotchange').get.call(target) === handler, 'native event handler');
          descriptor('onslotchange').set.call(proxy, null);
          descriptor('adoptedStyleSheets').set.call(proxy, []);
          check(descriptor('adoptedStyleSheets').get.call(root).length === 0, 'native stylesheet setter');
          check(proto.getHTML.call(proxy) === proto.getHTML.call(target), 'native serialization');
          check(proto.getSelection.call(proxy) === proto.getSelection.call(target), 'native selection');
        }
        check(shadowProxyTraps === 0, 'no author traps');
      }
      return true;
    })()"#).unwrap(), "true");
}
