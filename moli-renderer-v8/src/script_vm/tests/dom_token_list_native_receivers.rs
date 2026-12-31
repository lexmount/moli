use super::*;

#[test]
fn iframe_sandbox_is_a_live_same_object_token_list_in_its_own_realm() {
    let mut vm = new_storage_html_test_vm("https://iframe-token-list.test/");
    let result = vm
        .eval(
            r#"
(() => {
    const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
    const parsed = new DOMParser().parseFromString('<iframe></iframe>', 'text/html');
    const {get, set} = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'sandbox');
    for (const [frame, realm] of [
        [document.createElement('iframe'), window],
        [parsed.querySelector('iframe'), window],
        [child.document.createElement('iframe'), child],
    ]) {
        const list = get.call(frame);
        if (list !== frame.sandbox || !(list instanceof realm.DOMTokenList) ||
            list.length !== 0 || frame.hasAttribute('sandbox')) return 'identity';
        frame.sandbox = 'allow-scripts  allow-modals allow-scripts';
        if (list.length !== 2 || list[0] !== 'allow-scripts' ||
            list.value !== 'allow-scripts  allow-modals allow-scripts') return 'value';
        list.remove('allow-modals');
        list.add('unknown');
        if (frame.getAttribute('sandbox') !== 'allow-scripts unknown' ||
            list.supports('unknown') || !list.supports('ALLOW-SCRIPTS') ||
            !list.supports('allow-same-origin') || list.supports('allow-ſcripts')) return 'tokens';
        frame.removeAttribute('sandbox');
        if (frame.sandbox !== list || list.value !== '') return 'remove';
        let forwarded;
        Object.defineProperty(frame, 'sandbox', {value:{set value(v) {forwarded=v;}}});
        set.call(frame, 42);
        if (forwarded !== 42) return 'PutForwards';
    }
    try { get.call(document.body); return 'brand'; }
    catch(e) { if (!(e instanceof TypeError)) throw e; }
    return 'ok';
})()
"#,
        )
        .expect("the sandbox token list should reflect its iframe");
    assert_eq!(result, "ok");
}

#[test]
fn html_rel_members_require_their_declaring_interface_before_conversion() {
    let mut vm = new_storage_html_test_vm("https://rel-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const child = document.querySelector('iframe').contentWindow;
        const tags = ['a', 'area', 'form', 'link'];
        const value = { toString() { throw Error('unexpected conversion'); } };
        for (const tag of tags) {
            const el = document.createElement(tag);
            const other = child.document.createElement(tag);
            for (const name of ['rel', 'relList']) {
                const proto = Object.getPrototypeOf(other);
                const {get, set} = Object.getOwnPropertyDescriptor(proto, name);
                set.call(el, 'first second');
                if (get.call(el) !== el[name] || el.rel !== 'first second')
                    throw Error(tag + '.' + name + ' lost cross-realm state');
                const wrong = document.createElement(tag === 'a' ? 'area' : 'a');
                Object.defineProperty(wrong, 'relList', {get() { throw Error('unexpected lookup'); }});
                for (const receiver of [proto, wrong, null, Object.create(el)]) {
                    for (const access of [get, set]) {
                        let error;
                        try { access.call(receiver, value); } catch (e) { error = e; }
                        if (!(error instanceof child.TypeError)) throw Error(tag + '.' + name);
                    }
                }
            }
        }
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dom_token_list_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://dom-token-list-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const element = document.createElement('div'); const tokens = element.classList;
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["DOMTokenList", "length", "get", tokens, [], [poison]],
            ["DOMTokenList", "value", "get", tokens, [], [poison]],
            ["DOMTokenList", "value", "set", tokens, ['alpha beta'], [poison]],
            ["DOMTokenList", "contains", "method", tokens, ['alpha'], [poison]],
            ["DOMTokenList", "add", "method", tokens, ['gamma'], [poison]],
            ["DOMTokenList", "remove", "method", tokens, ['gamma'], [poison]],
            ["DOMTokenList", "toggle", "method", tokens, ['delta', false], [poison]],
        ];
        for (const realm of [window, other]) {
            for (const [interfaceName, name, kind, value, validArgs, invalidArgs] of cases) {
                const prototype = realm[interfaceName].prototype;
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                const operation = kind === 'method' ? prototype[name] : descriptor && descriptor[kind];
                if (typeof operation !== 'function')
                    throw new Error(interfaceName + '.' + name + ': missing prototype member');
                const result = Reflect.apply(operation, value, validArgs);
                if (kind === 'get' && result === undefined)
                    throw new Error(interfaceName + '.' + name + ': genuine receiver lost native state');
                const author = new Proxy(value, {
                    get() { traps++; throw new Error('unexpected receiver get'); },
                    getPrototypeOf() { traps++; throw new Error('unexpected receiver prototype'); }
                });
                const revoked = Proxy.revocable(value, {}); revoked.revoke();
                for (const receiver of [null, undefined, {}, Object.create(value),
                                        Object.create(prototype), author, revoked.proxy]) {
                    let error;
                    try { Reflect.apply(operation, receiver, invalidArgs); }
                    catch (caught) { error = caught; }
                    if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                        throw new Error(interfaceName + '.' + name + ': expected callee TypeError');
                }
            }
        }
        if (conversions !== 0 || traps !== 0)
            throw new Error('receiver validation ran author code before rejection');
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn rel_list_forwards_the_original_value_through_observable_accessors() {
    let mut vm = new_storage_html_test_vm("https://rel-forwarding.test/");
    let result = vm.eval(r#"
        for (const el of [
            ...['a', 'area', 'form', 'link'].map(tag => document.createElement(tag)),
            document.createElementNS('http://www.w3.org/2000/svg', 'a'),
            document.createElementNS('http://www.w3.org/1998/Math/MathML', 'a'),
        ]) {
            const {set} = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'relList');
            const original = el.relList;
            const value = { toString() { throw Error('early conversion'); } };
            let received;
            const target = { set value(v) { received = v; } };
            Object.defineProperty(el, 'relList', {configurable: true, get() { return target; }, set});
            el.relList = value;
            if (received !== value || original.value !== '') throw Error('forwarded to wrong list');

            const sentinel = {};
            for (const get of [() => { throw sentinel; }, () => ({set value(v) { throw sentinel; }})]) {
                Object.defineProperty(el, 'relList', {configurable: true, get});
                let error;
                try { set.call(el, value); } catch (e) { error = e; }
                if (error !== sentinel) throw Error('lost exception');
            }
        }
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_anchor_rel_list_tracks_tokens_and_rejects_invalid_batches() {
    let mut vm = new_parsed_test_vm(
        "https://svg-anchor-rel-list-tracks-tokens.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const anchor = svg("a");
                anchor.rel = "one one two";
                const list = anchor.relList;
                check(list.length === 2 && list[0] === "one" && list[1] === "two", "ordered set");
                list.add("three");
                list.remove("one");
                list.toggle("four", true);
                list.replace("two", "five");
                check(anchor.rel === "five three four" && anchor.relList === list, "live reflection");
                const error = caught(() => list.add("six", "has space"));
                check(error?.name === "InvalidCharacterError" && !list.contains("six"), "atomic validation");
                check(anchor.rel === "five three four", "unchanged serialization");
                check(["noopener", "noreferrer", "opener"].every(token => list.supports(token)) &&
                      !list.supports("stylesheet"), "link relation vocabulary");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn token_list_forwarding_preserves_original_values_and_observable_property_reads() {
    let mut vm = new_parsed_test_vm(
        "https://token-list-put-forwards.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  for (const [tag, key] of [
    ['div', 'classList'], ['span', 'part'], ['link', 'sizes'],
    ['output', 'htmlFor'],
  ]) {
    const el = document.createElement(tag);
    const original = el[key];
    let proto = Object.getPrototypeOf(el);
    while (!Object.hasOwn(proto, key)) proto = Object.getPrototypeOf(proto);
    const {set} = Object.getOwnPropertyDescriptor(proto, key);
    let seen;
    const incoming = {toString() { throw Error('early conversion'); }};
    Object.defineProperty(el, key, {
      configurable: true, get() { return {set value(v) { seen = v; }}; },
    });
    set.call(el, incoming);
    if (seen !== incoming || original.value !== '') return key;
    delete el[key];
    set.call(el, 'a b');
    if (el[key] !== original || original.value !== 'a b') return 'native ' + key;
  }
  return 'ok';
})()
"##,
        )
        .expect("bind relList to its owners and forward token list writes");
    assert_eq!(result, "ok");
}

#[test]
fn token_list_raw_value_keeps_whitespace_and_duplicates_live() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {
        for (const [tag, attr, member] of [['div', 'class', 'classList'], ['a', 'rel', 'relList'],
                                           ['link', 'sizes', 'sizes'], ['output', 'for', 'htmlFor']]) {
            const node = document.createElement(tag);
            const list = node[member];
            node.setAttributeNS('urn:test', attr, 'other');
            if (list.value !== '' || String(list) !== '') return tag + ' missing';
            const raw = '  x  x\n\u{1f600}\t';
            node.setAttributeNS(null, attr, raw);
            if (list.length !== 2 || list.value !== raw || String(list) !== raw) return tag + ' raw';
            node.removeAttributeNS(null, attr);
            if (list.value !== '' || list.length) return tag + ' stale';
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn ordered_token_lists_preserve_non_separators_and_atomic_updates() {
    let mut vm = new_storage_html_test_vm("https://ordered-token-mutations.test/");
    let result = vm.eval(r##"
        (() => {
            const html = document.createElement('div');
            const svg = document.createElementNS('http://www.w3.org/2000/svg','g');
            const link = document.createElement('a');
            for (const [el, name, key] of [[html,'class','classList'],[svg,'class','classList'],
                                           [html,'part','part'],[link,'rel','relList']]) {
                const list = el[key];
                const raw = '  prefix\tfoo\u000bbar  a\u0000b a\u00a0b \ud83d\ude80  prefix ';
                el.setAttribute(name, raw);
                const expected = ['prefix','foo\u000bbar','a\u0000b','a\u00a0b','\ud83d\ude80'];
                if (list.length !== expected.length ||
                    !expected.every((t,i) => list[i] === t && list.item(i) === t && list.contains(t))) return key + ' tokens';
                if (!list.toggle('prefix', true) || el.getAttribute(name) !== raw) return key + ' rewrite';
                for (const method of ['add','remove']) {
                    try { list[method]('prefix','extra','bad\ftoken'); return key + ' accepted ' + method; }
                    catch (e) { if (e.name !== 'InvalidCharacterError') return e.name; }
                    if (el.getAttribute(name) !== raw) return key + ' partial ' + method;
                }
                if (!list.replace('prefix', expected[3])) return key + ' replace';
                const merged = [expected[3],expected[1],expected[2],expected[4]];
                if (el.getAttribute(name) !== merged.join(' ') || [...list].join() !== merged.join()) return key + ' order';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn token_lists_use_the_intrinsic_indexed_template_across_documents() {
    let mut vm = new_storage_html_test_vm("https://token-template.test/");
    let result = vm.eval(r#"
        (() => {
            const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
            const parentProto = DOMTokenList.prototype;
            const get = Object.getOwnPropertyDescriptor(parentProto, 'length').get;
            const childProto = child.DOMTokenList.prototype;
            const parsed = new child.DOMParser().parseFromString('<link rel="a b">', 'text/html');
            child.DOMTokenList = class Replacement {};
            for (const [node, key] of [[parsed.querySelector('link'), 'relList'],
                [child.document.createElement('div'), 'classList'],
                [child.document.implementation.createHTMLDocument('').createElement('output'), 'htmlFor']]) {
                const list = node[key];
                if (Object.getPrototypeOf(list) !== childProto || node[key] !== list) return 'realm';
                list.value = 'a b';
                if (get.call(list) !== 2 || list[1] !== 'b' ||
                    !Object.hasOwn(list, '1') || Reflect.deleteProperty(list, '0')) return 'index';
                Object.setPrototypeOf(list, null);
                parentProto.add.call(list, 'c');
                if (list[2] !== 'c' || get.call(list) !== 3) return 'borrow';
                try { get.call(new Proxy(list, {})); return 'proxy'; }
                catch (error) { if (!(error instanceof TypeError)) throw error; }
            }
            return 'ok';
        })()
    "#).expect("DOMTokenList indexed wrappers");
    assert_eq!(result, "ok");
}
