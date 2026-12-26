use super::*;

#[test]
fn computed_map_counts_inherited_custom_keys_once_across_local_overrides() {
    let mut vm = new_parsed_test_vm(
        "https://computed-inherited-custom-keys.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body.appendChild(document.createElement('div'));
  parent.style.setProperty('--A', 'inherited');
  const child = parent.appendChild(document.createElement('b'));
  child.style.setProperty('--a', 'local');
  const map = child.computedStyleMap();
  const initial = map.size;
  function read() {
    const keys = [...map.keys()].filter(name => name.startsWith('--'));
    return [map.size - initial, ...keys, map.has('--A') ? String(map.get('--A')) : 'absent'].join();
  }
  const results = [read()];
  parent.style.setProperty('--B', 'new');
  results.push(read());
  child.style.setProperty('--A', 'override');
  parent.style.removeProperty('--A');
  results.push(read());
  child.style.removeProperty('--A');
  results.push(read());
  return results.join('|');
})()
"#,
        )
        .expect("track inherited custom property keys through local overrides");
    assert_eq!(
        result,
        "0,--A,--a,inherited|1,--A,--B,--a,inherited|1,--A,--B,--a,override|0,--B,--a,absent"
    );
}

#[test]
fn css_computed_map_enumeration_uses_native_declarations_across_all_iterators() {
    let mut vm = new_parsed_test_vm(
        "https://computed-map-enumeration.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_computed_map_enumeration.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn computed_map_entries_capture_keys_and_values_before_first_next() {
    let mut vm = new_parsed_test_vm(
        "https://computed-map-entry-snapshots.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement('div'));
  el.style.setProperty('--a', 'first');
  const map = el.computedStyleMap();
  const saved = map.entries();
  el.style.setProperty('--a', 'replaced');
  el.style.setProperty('--b', 'second');
  const read = iterator => [...iterator]
    .filter(([name]) => name.startsWith('--'))
    .map(([name, values]) => name + ':' + values.join()).join();
  return [read(saved), read(map.entries()), saved.next().done].join('|');
})()
"#,
        )
        .expect("snapshot computed style entries before the first next call");
    assert_eq!(result, "--a:first|--a:replaced,--b:second|true");
}

#[test]
fn css_computed_map_custom_names_follow_unicode_code_point_order() {
    let mut vm = new_parsed_test_vm(
        "https://computed-map-unicode.test/",
        "<!doctype html><body>",
    );
    // The specification and css-houdini-drafts#700 require U+F900 before
    // U+1F4A9. The upstream iterable WPT currently asserts the opposite,
    // UTF-16 code-unit order; do not adopt that ordering to pass the test.
    assert_eq!(
        vm.eval(
            r#"(() => {
            const el = document.createElement('div');
            el.style.cssText = '--💩: astral; --豈: bmp; --z: z; --A: A; --a: a;';
            document.body.append(el);
            const names = [...el.computedStyleMap().keys()].filter(name => name.startsWith('--'));
            el.remove();
            return JSON.stringify(names);
        })()"#
        )
        .unwrap(),
        r#"["--A","--a","--z","--豈","--💩"]"#
    );
}

#[test]
fn registered_style_map_uses_the_same_live_properties_for_reads_and_iteration() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const el = document.createElement('div');
        document.body.appendChild(el);
        el.style.color = 'red';
        const map = el.computedStyleMap();
        globalThis.mapView = new Proxy(map, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["mapView"]);
    let result = vm.eval(r###"(() => {
        if (mapView.size !== map.size || mapView.size === 0 || !mapView.has('color')) return 'shape';
        if (String(mapView.get('color')) !== String(map.get('color')) || mapView.getAll('color').length !== 1) return 'value';
        const before = String(mapView.get('color'));
        el.style.color = 'blue';
        if (String(mapView.get('color')) === before || String(mapView.get('color')) !== String(map.get('color'))) return 'live';
        if (Array.from(mapView.keys()).join() !== Array.from(map.keys()).join()) return 'keys';
        try { mapView.get('invalid !!!'); return 'invalid'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_map_presence_tracks_empty_and_non_inheriting_properties() {
    let mut vm = new_parsed_test_vm(
        "https://computed-map-presence.test/",
        "<!doctype html><body><div id='el' style='--empty:; --inherited: green'></div>",
    );
    let result = vm.eval(r#"
        CSS.registerProperty({name: '--local', syntax: '<length>', inherits: false, initialValue: '3px'});
        const map = el.computedStyleMap();
        const check = () => ['color', 'margin', '--empty', '--local', '--inherited', '--missing']
            .map(key => map.has(key) === (map.get(key) !== undefined) ? +map.has(key) : 'error').join('');
        const before = check();
        el.style.removeProperty('--empty');
        el.style.removeProperty('--inherited');
        [before, check()].join('/');
    "#).unwrap();
    assert_eq!(result, "111110/110100");
}

#[test]
fn style_map_size_tracks_compact_all_rules_and_animated_custom_names() {
    let mut vm = new_parsed_test_vm(
        "https://style-map-count.test/",
        "<!doctype html><style>p { all: initial; --rule: yes }</style><p></p>",
    );
    let result = vm
        .eval(
            r#"
(() => {
    const el = document.querySelector('p');
    const rule = document.styleSheets[0].cssRules[0];
    const inline = el.attributeStyleMap, declared = rule.styleMap, computed = el.computedStyleMap();
    function check(map, expected) {
        const size = map.size;
        const keys = [...map.keys()];
        if (size !== keys.length || size !== expected) throw Error([size, keys.length, expected]);
    }
    el.style.cssText = 'all: unset; --x: 1';
    check(inline, el.style.length);
    check(declared, rule.style.length);
    rule.style.cssText = 'margin-top: 1px';
    check(declared, 1);
    inline.clear();
    check(inline, 0);
    const initial = computed.size;
    const animation = el.animate({'--animated': ['a', 'b']}, 1000);
    animation.pause();
    animation.currentTime = 500;
    check(computed, initial + 1);
    animation.cancel();
    check(computed, initial);
    return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}
