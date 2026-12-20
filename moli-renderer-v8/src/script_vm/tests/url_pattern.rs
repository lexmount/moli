use super::*;

#[test]
fn compare_component_uses_native_parts_and_ignores_group_names() {
    let mut vm = new_storage_html_test_vm("https://urlpattern-component-order.test/");
    let result = vm.eval(r##"
        (() => {
            const compare = URLPattern.compareComponent;
            if (typeof compare !== 'function' || compare.length !== 3) return 'method';
            const path = pathname => new URLPattern({pathname});
            for (const [a,b,order] of [
              ['/foo/bar','/foo/:bar',1], ['/foo/:a','/foo/:b',0],
              ['/foo/*','/foo/:id',-1], ['/foo/a','/foo/b',-1],
              ['/foo/:id','/foo/:id?',1], ['/foo/:id(abc)','/foo/:id',1],
            ]) {
              const x = path(a), y = path(b);
              Object.defineProperty(x,'pathname',{get(){throw Error('getter');}});
              if (compare('pathname',x,y) !== order || compare('pathname',y,x) !== -order ||
                  compare('pathname',x,x) !== 0) return a + ':' + b;
            }
            const a = new URLPattern({hostname:'example.test'});
            const b = new URLPattern({hostname:':host.test'});
            if (compare('hostname',a,b) !== 1) return 'hostname';
            for (const args of [['invalid',a,b],['protocol',{},b],['hash',a]]) {
              try { compare(...args); return 'accepted'; } catch (e) { if (!(e instanceof TypeError)) return e.name; }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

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
