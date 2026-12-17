use super::*;

#[test]
fn element_event_handler_honors_document_parent_node_unscopables() {
    let mut vm = new_storage_test_vm("https://event-handler-unscopables.test/");

    let result = vm
        .eval(
            r#"
(() => {
  window.prepend = "global prepend";
  window.append = "global append";
  const element = document.createElement("div");
  element.setAttribute("onclick", `
    window.__unscopablesResult = [
      typeof prepend,
      typeof append,
      typeof this.prepend,
      typeof this.append
    ].join("|");
  `);
  element.dispatchEvent(new Event("click"));
  return window.__unscopablesResult;
})()
"#,
        )
        .expect("event handler unscopables probe should evaluate");

    assert_eq!(result, "string|string|function|function");
}
#[test]
fn anchor_click_to_identical_url_dispatches_replace_navigate_event() {
    let mut vm = new_storage_test_vm("https://anchor-same-url.test/page.html");

    let result = vm
        .eval(
            r#"
const root = document.body || document.documentElement || document;
const link = document.createElement('a');
link.href = '/page.html';
root.appendChild(link);
let seen = [];
navigation.onnavigate = e => {
  seen.push([
    e.navigationType,
    e.destination.url,
    e.sourceElement === link
  ].join(','));
  e.intercept({ handler: () => {} });
};
link.click();
seen.join('|')
"#,
        )
        .expect("same-url anchor click should dispatch navigate");

    assert_eq!(
        result,
        "replace,https://anchor-same-url.test/page.html,true"
    );
}

#[test]
fn svg_and_mathml_focus_methods_belong_to_their_own_interfaces() {
    let mut vm = new_storage_html_test_vm("https://foreign-focus.test/");
    let result = vm.eval(r##"
        (() => {
            const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
            document.body.append(svg);
            for (const [ns, tag, Ctor] of [['http://www.w3.org/2000/svg', 'rect', SVGElement], ['http://www.w3.org/1998/Math/MathML', 'math', MathMLElement]]) {
              const node = document.createElementNS(ns, tag);
              node.setAttribute('tabindex', '0');
              (tag === 'rect' ? svg : document.body).append(node);
              for (const name of ['focus','blur']) {
                const d = Object.getOwnPropertyDescriptor(Ctor.prototype, name);
                if (!d || !d.enumerable || !d.writable || !d.configurable || d.value.length !== 0) return tag + name;
                try { d.value.call(document.body); return 'wrong receiver'; }
                catch (e) { if (!(e instanceof TypeError)) return 'brand'; }
              }
              node.focus({preventScroll: true});
              if (document.activeElement !== node) return tag+' inactive';
              node.blur();
              if (document.activeElement === node) return tag+' active';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
