use super::*;

#[test]
fn document_implementation_realm() {
    let mut vm = new_parsed_test_vm(
        "https://factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const assert = (ok,label) => { if (!ok) throw Error(label); };
        const frame = document.body.appendChild(document.createElement('iframe'));
        const child = frame.contentWindow;

        for (const [owner,caller] of [[window,child],[child,window]]) {
            const getter = Object.getOwnPropertyDescriptor(caller.Document.prototype,'implementation').get;
            const detached = owner.document.implementation.createHTMLDocument('detached');
            for (const doc of [owner.document,detached]) {
                const implementation = getter.call(doc);
                assert(Object.getPrototypeOf(implementation) === owner.DOMImplementation.prototype,'implementation realm');
                assert(getter.call(doc) === implementation && doc.implementation === implementation,'SameObject');
                const type = implementation.createDocumentType('html','','');
                assert(owner.DocumentType.prototype.isPrototypeOf(type) &&
                    !caller.DocumentType.prototype.isPrototypeOf(type),'created DocumentType realm');
                assert(type.ownerDocument === doc,'created DocumentType owner');
            }
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn ordinary_xmlns_attributes_keep_identity_across_clone_and_import() {
    let mut vm = new_parsed_test_vm(
        "https://ordinary-xmlns-attributes-keep-identity-across.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const source = document.implementation.createDocument(null, "root");
                const target = child.document.implementation.createDocument(null, "dest");
                const root = source.documentElement;
                root.setAttribute("xmlns", "urn:ordinary");
                const attr = root.getAttributeNodeNS(null, "xmlns");
                const clone = root.cloneNode(true);
                const imported = target.importNode(root, true);
                attr.value = "updated";
                check(root.getAttributeNodeNS(null, "xmlns") === attr && attr.ownerElement === root, "owner");
                const serializer = new XMLSerializer();
                check(serializer.serializeToString(root) === '<root xmlns="updated"/>', "serialization");
                for (const node of [clone, imported]) {
                    const copy = node.getAttributeNodeNS(null, "xmlns");
                    check(copy !== attr && copy.value === "urn:ordinary" && copy.ownerElement === node, "copy");
                    check(serializer.serializeToString(node) === '<root xmlns="urn:ordinary"/>', "copy markup");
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
fn create_html_document_preserves_title_argument_and_omission() {
    let mut vm = new_storage_html_test_vm("https://html-document-title.test/");
    let result = vm.eval(r##"
        (() => {
            const impl = document.implementation;
            for (const args of [[], [undefined]]) {
                if (impl.createHTMLDocument(...args).querySelector('title')) return 'absent title';
            }
            let reads = 0;
            const raw = '  \ud800A\u0000B\udfff\n';
            const d = impl.createHTMLDocument({toString() { ++reads; return raw; }});
            const title = d.head.querySelector('title');
            if (reads !== 1 || !title || title.childNodes.length !== 1 ||
                title.firstChild.ownerDocument !== d || title.firstChild.data !== raw) return 'initial text';
            if (!impl.createHTMLDocument('').head.querySelector('title')) return 'empty title';
            if (impl.createHTMLDocument(null).head.querySelector('title').textContent !== 'null')
                return 'null conversion';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn window_dom_implementation_is_bound_to_the_document_and_its_realm() {
    super::declarative_receivers::check_window_members(
        r#"
        const proto = realm.DOMImplementation.prototype;
        const read = Object.getOwnPropertyDescriptor(realm.Document.prototype, "implementation").get;
        const first = other.document.implementation;
        const html = first.createHTMLDocument("detached");
        const xml = new other.DOMParser().parseFromString("<r/>", "application/xml");
        const seen = new Set();
        for (const doc of [other.document, html, xml]) {
            const binding = read.call(doc);
            assert(!seen.has(binding), "per-document identity");
            seen.add(binding);
            assert(Object.getPrototypeOf(binding) === other.DOMImplementation.prototype, "prototype");
            check(realm, binding, proto.hasFeature);
            check(realm, binding, proto.createDocumentType);
            Object.setPrototypeOf(binding, null);
            const type = proto.createDocumentType.call(binding, "root", "", "");
            assert(type.ownerDocument === doc, "owner");
            assert(read.call(doc) === binding && proto.hasFeature.call(binding), "cache");
        }
        "#,
    );
}
