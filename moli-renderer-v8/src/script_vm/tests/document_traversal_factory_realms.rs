use super::*;

#[test]
fn document_traversal_factory_realms() {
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
            const iterator = caller.Document.prototype.createNodeIterator.call(doc,doc);
            const walker = caller.Document.prototype.createTreeWalker.call(doc,doc);
            assert(Object.getPrototypeOf(iterator) === owner.NodeIterator.prototype,'NodeIterator realm');
            assert(Object.getPrototypeOf(walker) === owner.TreeWalker.prototype,'TreeWalker realm');
            assert(iterator.root === doc && walker.root === doc,'traversal roots');
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn borrowed_tree_walker_shares_a_filtered_cursor() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const root = document.createElement('div');
        root.innerHTML = '<span></span><i></i><b></b>';
        const filter = node => node.localName === 'i' ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, filter);
        const proto = Object.getPrototypeOf(walker);
        if (Reflect.get(proto, 'root', walker) !== root || Reflect.get(proto, 'filter', walker) !== filter ||
            Reflect.get(proto, 'whatToShow', walker) !== NodeFilter.SHOW_ELEMENT) return 'metadata';
        if (proto.firstChild.call(walker) !== root.firstChild || walker.currentNode !== root.firstChild)
            return 'first';
        if (proto.nextSibling.call(walker) !== root.lastChild || walker.previousNode() !== root.firstChild)
            return 'filtered';
        Reflect.set(proto, 'currentNode', root.lastChild, walker);
        if (walker.currentNode !== root.lastChild || proto.parentNode.call(walker) !== root) return 'cursor';
        try {
            TreeWalker.prototype.nextNode.call(document.createNodeIterator(root));
            return 'incompatible receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
