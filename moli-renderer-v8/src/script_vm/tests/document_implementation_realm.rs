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
