use super::*;

#[test]
fn url_pattern_preserves_native_matching_conversion_and_realm_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://url-pattern.test/",
        "<!doctype html><html><body></body></html>",
    );
    let fixture = include_str!("../../../tests/fixtures/urlpattern-native.js");
    assert_eq!(
        vm.eval(&format!(
            "(() => {{ const child = document.body.appendChild(document.createElement('iframe')).contentWindow; const check = ({fixture}); check(globalThis); check(child); return 'ok'; }})()"
        ))
        .expect("URLPattern native semantics in Window and child realms"),
        "ok"
    );
}

#[test]
fn registered_url_patterns_match_and_generate_from_the_same_parts() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(r###"
        const pattern = new URLPattern({protocol:'https',hostname:'example.test',pathname:'/product/:id'});
        globalThis.patternView = new Proxy(pattern, {});
    "###).unwrap();
    register_test_web_api_proxies(&mut vm, &["patternView"]);
    let result = vm.eval(r###"(() => {
        const url = 'https://example.test/product/7';
        if (patternView.pathname !== pattern.pathname || patternView.hostname !== 'example.test') return 'components';
        if (patternView.hasRegExpGroups !== pattern.hasRegExpGroups || !patternView.test(url)) return 'test';
        if (patternView.exec(url).pathname.groups.id !== '7') return 'match';
        if (patternView.exec('https://example.test/cart') !== null) return 'miss';
        if (patternView.generate('pathname',{id:'42'}) !== '/product/42') return 'generate';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
