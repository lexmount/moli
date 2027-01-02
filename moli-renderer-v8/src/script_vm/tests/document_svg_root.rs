use super::*;

#[test]
fn detached_svg_id_lookup_follows_duplicate_tree_order_after_reordering() {
    let mut vm = new_parsed_test_vm(
        "https://svg-duplicate-id-reordering.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const first = root.appendChild(document.createElementNS(root.namespaceURI, 'circle'));
  const second = root.appendChild(document.createElementNS(root.namespaceURI, 'rect'));
  first.id = 'a';
  second.id = 'a';
  const results = [root.getElementById('a') === first];
  root.insertBefore(second, first);
  results.push(root.getElementById('a') === second);
  second.id = 'b';
  results.push(root.getElementById('a') === first, root.getElementById('b') === second);
  first.remove();
  results.push(root.getElementById('a') === null);
  return results.join('|');
})()
"#,
        )
        .expect("update duplicate ID lookup after reordering detached SVG children");
    assert_eq!(result, "true|true|true|true|true");
}

#[test]
fn svg_id_lookup_visits_html_descendants_but_stops_at_shadow_roots() {
    let mut vm = new_parsed_test_vm(
        "https://svg-id-lookup-visits-html.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const svg = tag => document.createElementNS('http://www.w3.org/2000/svg', tag);
  const root = document.body.appendChild(svg('svg'));
  const foreign = root.appendChild(svg('foreignObject'));
  const host = foreign.appendChild(document.createElement('div'));
  host.id = 'inside';
  const shadow = host.attachShadow({mode: 'open'});
  const rect = shadow.appendChild(svg('rect'));
  rect.id = 'shape';
  const found = [root.getElementById('inside') === host, root.getElementById('shape') === null];
  host.append(rect);
  found.push(root.getElementById('shape') === rect);
  foreign.remove();
  found.push(root.getElementById('inside') === null, root.getElementById('shape') === null);
  return found.join('|');
})()
"#,
        )
        .expect("scope ID lookup across foreignObject and shadow trees");
    assert_eq!(result, "true|true|true|true|true");
}

#[test]
fn document_svg_root_tracks_native_document_root_across_realms_and_mutations() {
    let mut vm = new_storage_page_task_executor_test_vm("https://document-svg-root.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("document_svg_root.js")).unwrap();
    assert_eq!(
        vm.eval("__documentSvgRootResults.complete").unwrap(),
        "true"
    );
    assert_eq!(vm.eval("__documentSvgRootResults.total").unwrap(), "488");
    assert_eq!(
        vm.eval("JSON.stringify(__documentSvgRootResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_document_root_preserves_identity_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://document-svg-root-proxy.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        globalThis.svgDocument = childWindow.document.implementation.createDocument(
            'http://www.w3.org/2000/svg', 'svg');
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const original = svgDocument.documentElement;
            Object.setPrototypeOf(svgDocument, null);
            for (const realm of [window, childWindow]) {
                const get = Object.getOwnPropertyDescriptor(realm.Document.prototype, 'rootElement').get;
                if (get.call(svgDocument) !== original) throw Error('native root identity');
                let traps = 0;
                const author = new Proxy(svgDocument, {
                    get() {traps++; throw 1;}, getPrototypeOf() {traps++; throw 2;}
                });
                const revoked = Proxy.revocable(svgDocument, {}); revoked.revoke();
                for (const receiver of [author, revoked.proxy, Object.create(svgDocument)]) {
                    let error;
                    try {get.call(receiver);} catch (caught) {error = caught;}
                    if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype ||
                        traps !== 0) throw Error('author proxy root');
                }
                original.remove();
                if (get.call(svgDocument) !== null) throw Error('removed root');
                Node.prototype.appendChild.call(svgDocument, original);
            }
            return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[path = "svg_animated_number.rs"]
mod svg_animated_number;

#[test]
fn nested_svg_id_lookup_excludes_matching_outer_siblings() {
    let mut vm = new_parsed_test_vm(
        "https://svg.test/",
        r#"<!doctype html><body><svg><g id=same data-marker="outer"></g><svg><g id=same data-marker="inner"></g></svg></svg>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [root, child] = document.querySelectorAll('svg');
  const label = svg => svg.getElementById('same')?.getAttribute('data-marker');
  const values = [label(root), label(child)];
  child.firstElementChild.remove();
  return [...values, child.getElementById('same') === null, label(root)].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "outer|inner|true|outer");
}
