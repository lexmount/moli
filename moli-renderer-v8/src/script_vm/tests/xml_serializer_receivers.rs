use super::*;

#[test]
fn xml_serialization_keeps_sibling_namespace_scopes_and_generated_prefix_order() {
    let mut vm = new_storage_html_test_vm("https://xml-sibling-scopes.test/");
    assert_eq!(vm.eval(r#"(() => {
        const fragment = document.createDocumentFragment();
        for (const [elementNS, attributeNS] of [['urn:first','urn:a'], ['urn:second','urn:b']]) {
            const element = document.createElementNS(elementNS, 'p:item');
            element.setAttributeNS(attributeNS, 'value', '<&"\n');
            element.append(document.createTextNode('<&>'), document.createComment('comment'));
            fragment.append(element);
        }
        const xml = new XMLSerializer().serializeToString(fragment);
        if (!xml.includes('xmlns:ns1="urn:a"') || !xml.includes('xmlns:ns2="urn:b"'))
            throw Error('generated prefix order: '+xml);
        const parsed = new DOMParser().parseFromString('<root>'+xml+'</root>', 'application/xml');
        if (parsed.getElementsByTagName('parsererror').length) throw Error(xml);
        const children = parsed.documentElement.children;
        for (let i=0; i<2; i++) {
            const ns = i ? 'urn:second' : 'urn:first', attributeNS = i ? 'urn:b' : 'urn:a';
            if (children[i].namespaceURI !== ns || children[i].getAttributeNS(attributeNS,'value') !== '<&"\n' ||
                children[i].textContent !== '<&>' || children[i].lastChild.nodeType !== 8)
                throw Error('scope or character data');
        }
        return new XMLSerializer().serializeToString(fragment) === xml;
    })()"#).unwrap(), "true");
}

#[test]
#[ignore = "manual XML serialization scaling benchmark"]
fn xml_runtime_scaling_microbenchmark() {
    let mut vm = new_storage_html_test_vm("https://xml-scaling-bench.test/");
    for depth in [16, 64, 256] {
        vm.eval(&format!(r#"(() => {{
            const doc = document.implementation.createDocument('urn:bench', 'n');
            let node = doc.documentElement;
            for (let i=1; i<{depth}; i++) {{ const child=doc.createElementNS('urn:bench','n');node.append(child);node=child; }}
            node.append(doc.createTextNode('x'.repeat(64*1024)));
            globalThis.benchXmlRoot=doc.documentElement;
            globalThis.benchXmlSerializer=new XMLSerializer();
            return true;
        }})()"#)).unwrap();
        let expression = "benchXmlSerializer.serializeToString(benchXmlRoot).length";
        let length = vm.eval(expression).unwrap();
        let mut samples = Vec::new();
        for _ in 0..7 {
            let started = std::time::Instant::now();
            for _ in 0..8 {
                assert_eq!(vm.eval(expression).unwrap(), length);
            }
            samples.push(started.elapsed().as_nanos() / 8);
        }
        println!("{{\"benchmark\":\"xml_chain_64k\",\"size\":{depth},\"samples_ns\":{samples:?}}}");
    }
}

#[test]
fn native_attribute_serialization_does_not_consult_author_properties() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            const frame = document.body.appendChild(document.createElement('iframe'));
            const doc = frame.contentDocument;
            const el = doc.createElement('div');
            const detached = doc.createAttribute('title');
            detached.value = 'a<"&\n\ud800b';
            const xml = new XMLSerializer();
            if (xml.serializeToString(detached) !== 'a&lt;&quot;&amp;&#10;\ud800b') return 'isolated code unit';
            const attr = doc.createAttribute('title');
            attr.value = 'a<"&\n📚b';
            const expected = 'a&lt;&quot;&amp;&#10;📚b';
            const fail = () => { throw new Error('unexpected property read'); };
            for (const name of ['value','nodeValue','nodeType','textContent']) {
                Object.defineProperty(attr, name, {get: fail});
            }
            if (xml.serializeToString(attr) !== expected) return 'detached';
            el.setAttributeNode(attr);
            if (xml.serializeToString(attr) !== expected) return 'attached';
            el.removeAttributeNode(attr);
            return xml.serializeToString(attr) === expected;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn xml_serialization_resolves_namespace_declaration_conflicts() {
    let mut vm = new_storage_html_test_vm("https://xml-namespace-conflicts.test/");
    assert_eq!(vm.eval(r#"(() => {
        const xmlns = 'http://www.w3.org/2000/xmlns/';
        const serializer = new XMLSerializer();
        const parser = new DOMParser();
        const signature = element => [element.namespaceURI, element.localName,
            Array.from(element.attributes).filter(attr => attr.namespaceURI !== xmlns &&
                attr.name !== 'xmlns' && !attr.name.startsWith('xmlns:'))
                .map(attr => [attr.namespaceURI, attr.localName, attr.value]).sort(),
            Array.from(element.children).map(signature)];
        const roots = [];
        const defaultConflict = document.createElementNS('urn:a', 'root');
        defaultConflict.setAttributeNS(xmlns, 'xmlns', 'urn:b');
        defaultConflict.append(document.createElementNS('urn:b', 'child'), document.createElementNS(null, 'empty'));
        roots.push(defaultConflict);
        const prefixConflict = document.createElementNS('urn:a', 'p:root');
        prefixConflict.setAttributeNS(xmlns, 'xmlns:p', 'urn:b');
        prefixConflict.setAttributeNS('urn:b', 'p:value', 'b');
        roots.push(prefixConflict);
        const attributeConflict = document.createElementNS('urn:a', 'p:root');
        attributeConflict.setAttributeNS('urn:b', 'p:first', 'b');
        attributeConflict.setAttributeNS('urn:c', 'p:second', 'c');
        attributeConflict.setAttributeNS(xmlns, 'xmlns:reserved', 'urn:reserved');
        attributeConflict.setAttributeNS('urn:d', 'fourth', 'd');
        roots.push(attributeConflict);
        for (const root of roots) {
            const before = JSON.stringify(signature(root));
            const serialized = serializer.serializeToString(root);
            const parsed = parser.parseFromString(serialized, 'application/xml');
            if (parsed.getElementsByTagName('parsererror').length ||
                JSON.stringify(signature(parsed.documentElement)) !== before)
                throw Error('namespace round trip: ' + serialized);
            if (JSON.stringify(signature(root)) !== before) throw Error('serializer mutated source');
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn xml_serialization_tracks_effective_prefix_bindings() {
    let mut vm = new_storage_html_test_vm("https://xml-effective-prefixes.test/");
    assert_eq!(vm.eval(r#"(() => {
        const xmlns = 'http://www.w3.org/2000/xmlns/';
        const serializer = new XMLSerializer();
        const signature = element => [element.namespaceURI, element.localName,
            Array.from(element.attributes).filter(attr => attr.namespaceURI !== xmlns)
                .map(attr => [attr.namespaceURI, attr.localName, attr.value]).sort(),
            Array.from(element.children).map(signature)];
        for (const doc of [document, document.implementation.createDocument(null, 'doc')]) {
            const root = doc.createElementNS(null, 'root');
            root.setAttributeNS(xmlns, 'xmlns:p', 'urn:one');
            root.setAttributeNS(xmlns, 'xmlns:q', 'urn:one');
            const child = doc.createElementNS(null, 'child');
            child.setAttributeNS(xmlns, 'xmlns:p', 'urn:two');
            child.setAttributeNS('urn:one', 'p:id', 'child');
            child.setAttributeNS('urn:two', 'p:other', 'two');
            const grandchild = doc.createElementNS(null, 'grandchild');
            grandchild.setAttributeNS(xmlns, 'xmlns:p', 'urn:one');
            grandchild.setAttributeNS('urn:two', 'p:id', 'grandchild');
            child.appendChild(grandchild);
            const sibling = doc.createElementNS(null, 'sibling');
            sibling.setAttributeNS('urn:one', 'p:id', 'sibling');
            const prefixed = doc.createElementNS('urn:one', 'p:element');
            prefixed.setAttributeNS(xmlns, 'xmlns:p', 'urn:two');
            root.append(child, sibling, prefixed);
            const before = JSON.stringify(signature(root));
            const xml = serializer.serializeToString(root);
            const parsed = new DOMParser().parseFromString(xml, 'application/xml');
            if (parsed.getElementsByTagName('parsererror').length ||
                JSON.stringify(signature(parsed.documentElement)) !== before)
                throw Error('shadowed namespace round trip: ' + xml);
            if (parsed.documentElement.children[0].getAttributeNodeNS('urn:one', 'id').prefix !== 'q' ||
                parsed.documentElement.children[1].getAttributeNodeNS('urn:one', 'id').prefix !== 'p')
                throw Error('effective candidate ordering or sibling scope: ' + xml);
            if (JSON.stringify(signature(root)) !== before || serializer.serializeToString(root) !== xml)
                throw Error('serializer changed source or prefix order');
            root.removeAttributeNS(xmlns, 'q');
            const withoutAlternative = serializer.serializeToString(root);
            const reparsed = new DOMParser().parseFromString(withoutAlternative, 'application/xml');
            if (reparsed.getElementsByTagName('parsererror').length ||
                JSON.stringify(signature(reparsed.documentElement)) !== before)
                throw Error('generated fallback round trip: ' + withoutAlternative);
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn xml_serializer_preserves_attribute_whitespace_through_import() {
    let mut vm = new_parsed_test_vm(
        "https://xml-serializer-preserves-attribute-whitespace.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.implementation.createDocument('urn:doc', 'record');
  const value = 'a\tb\nc\rd"<&>😀';
  source.documentElement.setAttribute('payload', value);
  const target = document.implementation.createDocument(null, 'target');
  const copy = target.importNode(source.documentElement, true);
  const text = new XMLSerializer().serializeToString(copy);
  const restored = new DOMParser().parseFromString(text, 'application/xml').documentElement;
  return [copy !== source.documentElement, copy.ownerDocument === target,
          restored.namespaceURI, restored.getAttribute('payload') === value].join('|');
})()
"#,
        )
        .expect("round-trip attribute whitespace after importing a subtree");
    assert_eq!(result, "true|true|urn:doc|true");
}

#[test]
fn xml_serialization_preserves_conflicting_attribute_namespaces_on_round_trip() {
    let mut vm = new_parsed_test_vm(
        "https://xml-serialization-preserves-conflicting-attribute-namespaces.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const doc = document.implementation.createDocument(null, "root");
                const root = doc.documentElement;
                const value = "a\tb\nc&d";
                root.setAttributeNS("urn:a", "p:a", value);
                root.setAttributeNS("urn:b", "p:b", value);
                const attr = root.getAttributeNodeNS("urn:b", "b");
                const xml = new child.XMLSerializer().serializeToString(root);
                const copy = new DOMParser().parseFromString(xml, "application/xml").documentElement;
                check(copy.localName === "root" && copy.getAttributeNS("urn:a", "a") === value, "first binding");
                check(copy.getAttributeNS("urn:b", "b") === value, "second binding");
                check(copy.getAttributeNodeNS("urn:a", "a").prefix !== copy.getAttributeNodeNS("urn:b", "b").prefix,
                      "distinct serialized bindings");
                check(root.getAttributeNodeNS("urn:b", "b") === attr && attr.prefix === "p", "source intact");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn xml_serialization_uses_one_attribute_prefix_allocator() {
    let mut vm = new_storage_html_test_vm("https://xml-attribute-prefixes.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
        const xmlns = 'http://www.w3.org/2000/xmlns/';
        const serializer = new XMLSerializer();
        for (const namespace of ['urn:value', 'http://www.w3.org/1999/xlink']) {
            const free = document.createElementNS(null, 'root');
            free.setAttributeNS(namespace, 'p:name', 'test');
            const expected = '<root xmlns:p="' + namespace + '" p:name="test"/>';
            if (serializer.serializeToString(free) !== expected)
                throw Error('preserve explicit prefix: ' + serializer.serializeToString(free));
            for (const declarationFirst of [false, true]) {
                const root = document.createElementNS(null, 'root');
                if (declarationFirst) root.setAttributeNS(xmlns, 'xmlns:p', 'urn:reserved');
                root.setAttributeNS(namespace, 'p:name', 'test');
                if (!declarationFirst) root.setAttributeNS(xmlns, 'xmlns:p', 'urn:reserved');
                root.setAttributeNS('urn:second', 'p:second', 'two');
                const xml = serializer.serializeToString(root);
                const parsed = new DOMParser().parseFromString(xml, 'application/xml');
                if (parsed.getElementsByTagName('parsererror').length ||
                    parsed.documentElement.getAttributeNS(namespace, 'name') !== 'test' ||
                    parsed.documentElement.getAttributeNS('urn:second', 'second') !== 'two' ||
                    parsed.documentElement.lookupNamespaceURI('p') !== 'urn:reserved')
                    throw Error('local prefix conflict: ' + xml);
                if (root.getAttributeNodeNS(namespace, 'name').prefix !== 'p')
                    throw Error('serializer changed original attribute');
            }
            const root = document.createElementNS('urn:element', 'p:root');
            root.setAttributeNS(namespace, 'p:name', 'test');
            const xml = serializer.serializeToString(root);
            const parsed = new DOMParser().parseFromString(xml, 'application/xml');
            if (parsed.getElementsByTagName('parsererror').length ||
                parsed.documentElement.namespaceURI !== 'urn:element' ||
                parsed.documentElement.getAttributeNS(namespace, 'name') !== 'test')
                throw Error('element prefix reservation: ' + xml);
        }
        return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn xml_serialization_preserves_ordinary_xmlns_spelling_and_generated_prefix_collisions() {
    let mut vm = new_storage_html_test_vm("https://xml-namespace-collisions.test/");
    let result = vm
        .eval(
            r#"(() => {
        const xmlns = 'http://www.w3.org/2000/xmlns/';
        const plain = document.createElementNS('urn:a', 'p:root');
        plain.setAttribute('xmlns:p', 'urn:b');
        const generated = document.createElementNS(null, 'root');
        generated.setAttributeNS(xmlns, 'xmlns:ns1', 'urn:reserved');
        generated.setAttributeNS('urn:b', 'value', 'b');
        const roots = [plain, generated];
        const snapshot = root => JSON.stringify(Array.from(root.attributes,
            attr => [attr.namespaceURI, attr.prefix, attr.localName, attr.value]));
        const before = roots.map(snapshot);
        const serializer = new XMLSerializer();
        const serialized = roots.map(root => serializer.serializeToString(root));
        for (let i = 0; i < roots.length; ++i) {
            if (snapshot(roots[i]) !== before[i]) throw Error('serializer mutated source');
            const parsed = new DOMParser().parseFromString(serialized[i], 'application/xml');
            const hasError = parsed.getElementsByTagName('parsererror').length !== 0;
            if (hasError !== (i === 1)) throw Error('unexpected namespace collision result');
        }
        return JSON.stringify(serialized);
    })()"#,
        )
        .unwrap();
    // The literal prefix is reserved for the ordinary attribute. The generated
    // attribute case still follows the nsN counter from DOM Parsing issue #44.
    assert_eq!(
        result,
        r#"["<ns1:root xmlns:ns1=\"urn:a\" xmlns:p=\"urn:b\"/>","<root xmlns:ns1=\"urn:reserved\" xmlns:ns1=\"urn:b\" ns1:value=\"b\"/>"]"#
    );
}

#[test]
fn xml_serializer_native_receivers_reject_forgery_and_author_proxies_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://xml-serializer-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const serializer = new XMLSerializer();
        const node = document.createElement('div');
        let traps = 0;
        const author = new Proxy(serializer, {
            get() { traps++; throw new Error('unexpected get trap'); },
            getPrototypeOf() { traps++; throw new Error('unexpected prototype trap'); }
        });
        const revoked = Proxy.revocable(serializer, {}); revoked.revoke();
        for (const realm of [window, other]) {
            const serialize = realm.XMLSerializer.prototype.serializeToString;
            if (serialize.call(serializer, node) !== serialize.call(new realm.XMLSerializer(), node))
                throw new Error('genuine cross-realm serializer');
            for (const receiver of [null, undefined, {}, Object.create(serializer),
                                    Object.create(XMLSerializer.prototype), author, revoked.proxy]) {
                let error;
                try { serialize.call(receiver, node); } catch (caught) { error = caught; }
                if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                    throw new Error('invalid receiver must throw the callee TypeError');
            }
        }
        if (traps !== 0) throw new Error('receiver validation invoked an author Proxy trap');
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn xml_serializer_derived_node_arguments_reject_invalid_roots_without_author_access() {
    let mut vm = new_storage_html_test_vm("https://xml-serializer-node-arguments.test/");
    assert_eq!(vm.eval(r#"(() => {
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const root = document.createElement('p');
        root.textContent = 'hello & goodbye';
        const foreign = other.document.createElement('p');
        foreign.textContent = root.textContent;
        let traps = 0;
        const author = new Proxy(root, {
            get() { traps++; throw Error('get trap'); },
            getPrototypeOf() { traps++; throw Error('prototype trap'); }
        });
        const revoked = Proxy.revocable(root, {}); revoked.revoke();
        const shaped = {get nodeType() {traps++; throw Error('nodeType getter');}};
        for (const realm of [window, other]) {
            const serializer = new realm.XMLSerializer();
            const serialize = realm.XMLSerializer.prototype.serializeToString;
            const expected = '<p xmlns="http://www.w3.org/1999/xhtml">hello &amp; goodbye</p>';
            for (const node of [root, foreign]) {
                if (serialize.call(serializer, node) !== expected) throw Error('genuine Node serialization');
            }
            const fragment = document.createDocumentFragment();
            fragment.appendChild(document.createTextNode('a < b'));
            if (serialize.call(serializer, fragment) !== 'a &lt; b') throw Error('fragment');
            for (const args of [[], [undefined], [null], [1], ['text'], [shaped],
                                [Object.create(root)], [Object.create(Node.prototype)],
                                [author], [revoked.proxy]]) {
                let error;
                try { Reflect.apply(serialize, serializer, args); } catch (caught) { error = caught; }
                if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                    throw Error('invalid Node must throw callee TypeError');
            }
        }
        if (traps !== 0) throw Error('argument conversion invoked author access');
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn xml_serialization_avoids_conflicting_ordinary_prefix_declarations() {
    let mut vm = new_storage_html_test_vm("https://xml-ordinary-prefix.test/");
    let result = vm
        .eval(
            r#"(() => {
                const node = document.createElementNS("urn:element", "p:item");
                node.setAttribute("xmlns:p", "urn:ordinary");
                node.append(document.createElementNS("urn:ordinary", "p:child"));
                const xml = new XMLSerializer().serializeToString(node);
                const parsed = new DOMParser().parseFromString(xml, "application/xml");
                const root = parsed.documentElement;
                return [node.getAttributeNS(null, "xmlns:p"), root.namespaceURI,
                    root.firstElementChild?.namespaceURI, (xml.match(/xmlns:p=/g) || []).length].join("|");
              })()"#,
        )
        .expect("XML prefix reservation probe should evaluate");
    assert_eq!(result, "urn:ordinary|urn:element|urn:ordinary|1");
}

#[test]
fn xml_serialization_preserves_a_declared_prefix_used_by_descendants() {
    let mut vm = new_storage_html_test_vm("https://xml-ordinary-prefix.test/");
    let result = vm
        .eval(
            r#"(() => {
                const xmlns = "http://www.w3.org/2000/xmlns/";
                const node = document.createElementNS("urn:element", "p:item");
                node.setAttributeNS(xmlns, "xmlns:p", "urn:child");
                node.append(document.createElementNS("urn:child", "p:child"));
                const xml = new XMLSerializer().serializeToString(node);
                const parsed = new DOMParser().parseFromString(xml, "application/xml");
                const root = parsed.documentElement;
                return [node.getAttributeNS(xmlns, "p"), root.namespaceURI,
                    root.firstElementChild?.namespaceURI, (xml.match(/xmlns:p=/g) || []).length].join("|");
              })()"#,
        )
        .expect("XML prefix reservation probe should evaluate");
    assert_eq!(result, "urn:child|urn:element|urn:child|1");
}
