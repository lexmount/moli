use super::*;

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
