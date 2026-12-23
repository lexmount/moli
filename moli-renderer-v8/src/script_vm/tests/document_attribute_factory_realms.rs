use super::*;

#[test]
fn materialized_attributes_keep_distinct_prototypes_after_round_trip_adoption() {
    let mut vm = new_parsed_test_vm(
        "https://adopt-attributes-round-trip.test/base.html",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.querySelector('iframe').contentWindow;
  const el = child.document.createElement('i');
  el.setAttribute('a', 'old');
  const a = el.getAttributeNode('a');
  document.adoptNode(el);
  const moved = a.ownerDocument === document;
  const b = document.createAttribute('b');
  el.setAttributeNode(b);
  child.document.adoptNode(el);
  return [
    moved, el.getAttributeNode('a') === a, a.ownerDocument === child.document,
    a instanceof child.Attr, el.getAttributeNode('b') === b,
    b.ownerDocument === child.document, b instanceof Attr,
  ].join('|');
})()
"#,
        )
        .expect("track attributes from both realms through round-trip adoption");
    assert_eq!(result, "true|true|true|true|true|true|true");
}

#[test]
fn document_attribute_factory_realms() {
    let mut vm = new_parsed_test_vm(
        "https://factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const assert = (ok,label) => { if (!ok) throw Error(label); };
        const frame = document.body.appendChild(document.createElement('iframe'));
        const child = frame.contentWindow;

        for (const [owner,caller] of [[window,child],[child,window]]) {
            const doc = owner.document;
            const attribute = caller.Document.prototype.createAttribute.call(doc,'data-value');
            const ns = caller.Document.prototype.createAttributeNS.call(doc,'urn:test','p:value');
            for (const value of [attribute,ns]) {
                assert(Object.getPrototypeOf(value) === owner.Attr.prototype,'Attr owner prototype');
                assert(value.ownerDocument === doc,'Attr ownerDocument');
            }
            assert(ns.namespaceURI === 'urn:test' && ns.prefix === 'p','namespace data');
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn detached_document_attribute_factories_allocate_in_the_document_realm() {
    let mut vm = new_parsed_test_vm(
        "https://detached-attribute-factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const assert = (ok, label) => { if (!ok) throw Error(label); };
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const [owner, caller] of [[window, child], [child, window]]) {
            const documents = [
                new owner.Document(),
                owner.document.implementation.createHTMLDocument('detached'),
                owner.document.implementation.createDocument('urn:root', 'root', null),
            ];
            for (const doc of documents) {
                let conversions = 0;
                const attribute = caller.Document.prototype.createAttribute.call(doc, {
                    toString() { conversions++; return 'DATA-X'; }
                });
                const namespaced = caller.Document.prototype.createAttributeNS.call(doc, {
                    toString() { conversions++; return 'urn:test'; }
                }, { toString() { conversions++; return 'p:value'; } });
                assert(conversions === 3, 'argument conversion count');
                for (const attr of [attribute, namespaced]) {
                    assert(attr.ownerDocument === doc, 'ownerDocument');
                    assert(Object.getPrototypeOf(attr) === owner.Attr.prototype, 'detached Attr prototype');
                    assert(attr instanceof owner.Attr && !(attr instanceof caller.Attr), 'detached Attr instanceof');
                }
                assert(attribute.name === (doc.contentType === 'text/html' ? 'data-x' : 'DATA-X'), 'name case');
                assert(namespaced.namespaceURI === 'urn:test' && namespaced.prefix === 'p' && namespaced.localName === 'value', 'namespace identity');
                let error;
                try { caller.Document.prototype.createAttribute.call(doc, 'bad name'); } catch (caught) { error = caught; }
                assert(error instanceof caller.DOMException && !(error instanceof owner.DOMException), 'validation stays in method realm');
                error = undefined;
                try { caller.Document.prototype.createAttributeNS.call(doc, null, 'p:x'); } catch (caught) { error = caught; }
                assert(error instanceof caller.DOMException && !(error instanceof owner.DOMException), 'namespace validation realm');
            }
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn adopted_attributes_keep_the_realm_of_each_addition_until_removal() {
    let mut vm = new_parsed_test_vm(
        "https://attribute-adoption.test/",
        "<!doctype html><body><iframe></iframe><iframe></iframe></body>",
    );
    let result = vm.eval(r#"(() => {
        const [source, last] = Array.from(document.querySelectorAll('iframe'), f => f.contentWindow);
        const el = source.document.createElement('div');
        el.setAttribute('first', 'old');
        el.setAttribute('again', 'old');
        el.setAttributeNS('urn:one', 'p:key', 'first');
        document.body.append(el);
        el.setAttribute('first', 'changed');
        el.removeAttribute('again');
        el.setAttribute('again', 'new');
        el.setAttributeNS('urn:two', 'p:key', 'second');
        el.style.color = 'red';
        last.document.adoptNode(el);
        el.toggleAttribute('third');

        // Delay all Attr reads until after both adoptions.
        const failures = [];
        function check(attr, realm, name) {
            if (Object.getPrototypeOf(attr) !== realm.Attr.prototype ||
                attr.ownerElement !== el || attr.ownerDocument !== last.document ||
                attr !== el.attributes.getNamedItemNS(attr.namespaceURI, attr.localName)) {
                failures.push(name);
            }
        }
        check(el.attributes[0], source, 'first');
        check(el.getAttributeNode('again'), window, 'again');
        check(el.getAttributeNodeNS('urn:one', 'key'), source, 'first namespace');
        check(el.attributes.getNamedItemNS('urn:two', 'key'), window, 'second namespace');
        check(el.getAttributeNode('style'), window, 'style');
        check(el.getAttributeNode('third'), last, 'third');
        return failures.join(',');
    })()"#).unwrap();
    assert_eq!(result, "");
}

#[test]
fn window_named_node_map_keeps_named_and_indexed_handlers() {
    super::declarative_receivers::check_window_members(
        r#"
        const el = other.document.createElement('div');
        el.setAttribute('title', 'hello');
        el.setAttribute('class', 'x');
        const map = el.attributes;
        const proto = realm.NamedNodeMap.prototype;
        const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
        check(realm, map, length);
        check(realm, map, proto.item);
        check(realm, map, proto.getNamedItem);
        Object.setPrototypeOf(map, null);
        const title = el.getAttributeNode('title');
        assert(length.call(map) === 2 && map[0] === title && map.title === title, 'attributes: handlers');
        assert(proto.removeNamedItem.call(map, 'title') === title, 'attributes: removal');
        assert(map.title === undefined && map[0] === el.getAttributeNode('class'), 'attributes: live');
        assert(proto.setNamedItem.call(map, title) === null, 'attributes: reinsert');
        assert(proto.item.call(map, 1) === title && map.title === title, 'attributes: readback');
        assert(el.attributes === map && Object.getPrototypeOf(map) === null, 'attributes: identity');
        "#,
    );
}
