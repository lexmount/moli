use super::*;

#[test]
fn mathml_anchor_uses_its_own_interface_in_live_and_detached_documents() {
    let mut vm = new_parsed_test_vm(
        "https://math.test/books/page",
        r#"<!doctype html><math><a id="link" href="intro?q=1">Go</a></math>"#,
    );
    let result = vm.eval(r#"
    (() => {
        const ns = 'http://www.w3.org/1998/Math/MathML';
        const other = document.implementation.createHTMLDocument('');
        const parsed = document.getElementById('link');
        const detached = other.createElementNS(ns, 'm:a');
        for (const a of [parsed, document.createElementNS(ns, 'a'), detached]) {
            if (!(a instanceof MathMLAnchorElement) || !(a instanceof MathMLElement) ||
                Object.prototype.toString.call(a) !== '[object MathMLAnchorElement]') return 'prototype';
        }
        if (document.createElementNS(ns, 'A') instanceof MathMLAnchorElement) return 'case';
        if (parsed.href !== 'https://math.test/books/intro?q=1' || parsed.search !== '?q=1') return 'base';
        if (detached.href !== '' || detached.origin !== '') return 'missing';
        detached.href = 'https://math.test/chapter?id=2';
        if (detached.pathname !== '/chapter' || detached.origin !== 'https://math.test') return 'detached';
        document.adoptNode(detached);
        detached.hash = { toString() { detached.href = 'https://math.test/replaced'; return 'part'; } };
        if (detached.getAttribute('href') !== 'https://math.test/replaced#part') return 'conversion';
        let converted = false;
        for (const property of ['href', 'host', 'type', 'relList']) {
            const setter = Object.getOwnPropertyDescriptor(MathMLAnchorElement.prototype, property).set;
            for (const node of [document.createElement('a'), document.createElementNS(ns, 'math')]) {
                try {
                    setter.call(node, { toString() { converted = true; return 'x'; } });
                    return 'receiver ' + property;
                } catch (e) {
                    if (!(e instanceof TypeError) || converted) return 'order ' + property;
                }
            }
        }
        return 'ok';
    })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn mathml_anchor_reflects_metadata_and_keeps_a_live_rel_list() {
    let mut vm = new_parsed_test_vm(
        "https://math.test/",
        r#"<!doctype html><math><a id="link" hreflang="en" rel="external">Go</a></math>"#,
    );
    let result = vm.eval(r#"
    (() => {
        const a = document.getElementById('link');
        if (a.hreflang !== 'en' || a.type !== '' || a.target !== '') return 'initial';
        for (const name of ['target', 'type', 'hreflang', 'rel']) {
            for (const [initial, replacement] of [['a🟠', 'b🟢'], ['a\uD800', 'b\uDC00']]) {
                a[name] = initial;
                if (a.getAttribute(name) !== initial) return 'set ' + name;
                a.setAttribute(name, replacement);
                if (a[name] !== replacement) return 'get ' + name;
            }
        }
        const list = a.relList;
        a.relList = 'noopener  external noopener';
        if (!(list instanceof DOMTokenList) || list !== a.relList ||
            Array.from(list).join() !== 'noopener,external' || list.value !== a.rel) return 'forward';
        list.remove('external');
        list.add('noreferrer');
        if (a.getAttribute('rel') !== 'noopener noreferrer') return 'tokens';
        if (!list.supports('noopener') || list.supports('external')) return 'support';
        a.removeAttribute('rel');
        if (list.length !== 0 || a.rel !== '') return 'remove';
        return 'ok';
    })()
    "#).unwrap();
    assert_eq!(result, "ok");
}
