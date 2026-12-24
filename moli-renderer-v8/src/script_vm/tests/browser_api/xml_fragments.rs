use super::*;

#[test]
fn xml_fragments_preserve_native_context_and_reject_errors_before_mutation() {
    let mut vm = new_parsed_test_vm(
        "https://xml-fragments.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!("../../../../tests/fixtures/xml-fragments.js"))
        .expect("XML fragment matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "2970");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn xml_range_fragments_unwrap_only_top_level_xhtml_document_elements() {
    let mut vm = new_parsed_test_vm("https://xml-range.test/", "<!doctype html>");
    let result = vm
        .eval(
            r##"
            (() => {
              const html = "http://www.w3.org/1999/xhtml";
              const doc = new DOMParser().parseFromString(
                '<root xmlns="urn:example" xmlns:h="' + html + '"/>', 'application/xml');
              const range = doc.createRange();
              range.selectNodeContents(doc.documentElement);
              const markup = "left<h:html><h:head><h:title>title</h:title></h:head>" +
                "<h:html><h:body><!--note--><section><h:body/></section></h:body></h:html>" +
                "</h:html><h:body/><body/><h:Body/>right";
              const fragment = range.createContextualFragment(markup);
              const nodes = Array.from(fragment.childNodes);
              const names = nodes.map(node => node.nodeName);
              if (!nodes.every(node => node.ownerDocument === doc && node.parentNode === fragment))
                return "wrong owner or parent";
              const [left, title, note, section, foreign, cased, right] = nodes;
              if (names.join() !== "#text,h:title,#comment,section,body,h:Body,#text")
                return names.join();
              if (left.data !== "left" || right.data !== "right" || title.textContent !== "title" ||
                  note.data !== "note" || section.firstChild.namespaceURI !== html ||
                  section.firstChild.localName !== "body" || foreign.namespaceURI !== "urn:example" ||
                  cased.namespaceURI !== html) return "changed content or namespace";

              doc.documentElement.innerHTML = markup;
              return doc.documentElement.firstElementChild.nodeName;
            })()
            "##,
        )
        .unwrap();
    assert_eq!(result, "h:html");
}

#[test]
fn xml_fragments_support_shadow_roots_templates_and_native_trusted_html() {
    let mut vm = new_parsed_test_vm(
        "https://xml-fragment-special-contexts.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/xml-fragment-special-contexts.js"
        ))
        .expect("XML fragment special context matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "124");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}
