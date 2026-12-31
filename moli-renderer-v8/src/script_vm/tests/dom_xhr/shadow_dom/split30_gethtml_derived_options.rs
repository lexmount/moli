use super::*;
fn check_get_html_options(variant: &str) {
    let mut vm = new_parsed_test_vm(
        "https://get-html-options.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    materialize_single_child_default_realm_for_test(&mut vm, "getHTML options callee realm");
    let source = format!(
        "{}\ngetHtmlOptionsProbe({variant:?})",
        include_str!("../get_html_options.js")
    );
    assert_eq!(vm.eval(&source).expect("getHTML options probe"), "ok");
}

#[test]
fn get_html_dictionary_options_use_webidl_defaults_and_conversions() {
    check_get_html_options("dictionary");
}

#[test]
fn get_html_shadow_root_sequences_use_iterators_and_native_brands() {
    check_get_html_options("iterables");
}

#[test]
fn get_html_options_preserve_exceptions_and_stop_getter_evaluation() {
    check_get_html_options("exceptions");
}

#[test]
fn get_html_options_observe_reentrant_tree_mutations() {
    check_get_html_options("mutation");
}

#[test]
fn get_html_accepts_windowless_hosts_and_shadow_roots_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://get-html-borrowed.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    materialize_single_child_default_realm_for_test(&mut vm, "getHTML child realm");
    vm.eval(
        r#"globalThis.getHtmlNativeHost = document.implementation.createHTMLDocument('').createElement('div');
        getHtmlNativeHost.innerHTML = '<b>light</b>';
        globalThis.getHtmlNativeRoot = getHtmlNativeHost.attachShadow({mode:'open'});
        getHtmlNativeRoot.innerHTML = '<i>private</i>';
        true"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
              Object.setPrototypeOf(getHtmlNativeHost, null);
              Object.setPrototypeOf(getHtmlNativeRoot, null);
              const assert = (value, message) => { if (!value) throw Error(message); };
              const other = document.querySelector('iframe').contentWindow;
              let reads = 0, traps = 0;
              const options = {get shadowRoots() { reads++; return []; }};
              const handler = {
                get() { traps++; throw Error('author get'); },
                getPrototypeOf() { traps++; throw Error('author prototype'); }
              };
              for (const realm of [window, other]) {
                const html = realm.Element.prototype.getHTML.call(getHtmlNativeHost, {
                  shadowRoots: new Set([getHtmlNativeRoot])
                });
                assert(html === '<template shadowrootmode="open"><i>private</i></template><b>light</b>', 'prototype-less root sequence');
                assert(realm.ShadowRoot.prototype.getHTML.call(getHtmlNativeRoot) === '<i>private</i>', 'bare root receiver');
                for (const [method, real] of [
                  [realm.Element.prototype.getHTML, getHtmlNativeHost],
                  [realm.ShadowRoot.prototype.getHTML, getHtmlNativeRoot]
                ]) {
                  const revoked = Proxy.revocable(real, {}); revoked.revoke();
                  for (const receiver of [null, undefined, {}, Object.create(real), new Proxy(real, handler), revoked.proxy]) {
                    let error;
                    try { Reflect.apply(method, receiver, [options]); }
                    catch (caught) { error = caught; }
                    assert(error instanceof realm.TypeError, 'receiver TypeError belongs to callee');
                  }
                }
              }
              assert(reads === 0 && traps === 0, 'receiver checks precede getters and author traps');
              return 'ok';
            })()"#,
        )
        .unwrap(),
        "ok"
    );
}
