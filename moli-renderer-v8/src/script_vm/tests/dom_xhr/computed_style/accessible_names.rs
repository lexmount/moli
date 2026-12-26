use super::*;
use moli_dom::accessibility::{AccessibilityRequest, computed_accessible_name};

fn check_name(vm: &ScriptVm, id: &str, expected: &str) {
    let target = element_handle_by_id(vm, id);
    let name = vm
        ._context_host
        .borrow()
        .with_accessibility_input(target, |doc, input| {
            computed_accessible_name(doc, input, target)
        });
    assert_eq!(name.as_deref(), Some(expected), "computed name for {id}");
    let tree = vm
        .accessibility_nodes(
            vm.document_runtime.dom_host().document_node_id(),
            AccessibilityRequest::Tree { max_depth: None },
            &mut |node| u32::try_from(node.index() + 1).ok(),
        )
        .expect("accessibility tree");
    let node = tree
        .iter()
        .find(|node| {
            node.backend_node_id
                .is_some_and(|backend| backend.get() as usize == target.index() + 1)
        })
        .expect("target in accessibility tree");
    assert_eq!(
        node.name.as_deref().unwrap_or_default(),
        expected,
        "tree name for {id}"
    );
}

#[test]
fn labelledby_follows_live_shadow_reference_targets_in_all_reference_sources() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/label-reference-target.html",
        r#"<!doctype html>
        <span id=first>First</span><div id=relay></div><span id=last>Last</span>
        <button id=attribute aria-labelledby="first relay last">own</button>
        <button id=explicit aria-label="Fallback">own</button>
        <x-labelled id=internals role=button></x-labelled>"#,
    );
    let reflected = vm
        .eval(
            r#"
            (() => {
              const relay = document.getElementById('relay');
              const outer = relay.attachShadow({mode: 'closed', referenceTarget: 'inner'});
              outer.innerHTML = '<span>Outside</span><div id="inner"></div>';
              window.labelRoot = outer.getElementById('inner').attachShadow({
                mode: 'open', referenceTarget: 'label'
              });
              labelRoot.innerHTML = '<span id="label">Name</span><span id="empty"></span>';
              const button = document.getElementById('explicit');
              button.ariaLabelledByElements = [relay];
              customElements.define('x-labelled', class extends HTMLElement {
                constructor() {
                  super();
                  this.attachInternals().ariaLabelledByElements = [relay];
                }
              });
              return button.ariaLabelledByElements[0] === relay;
            })()
            "#,
        )
        .unwrap();
    assert_eq!(reflected, "true");
    check_name(&vm, "attribute", "First Name Last");
    check_name(&vm, "explicit", "Name");
    check_name(&vm, "internals", "Name");

    vm.eval("labelRoot.referenceTarget = 'empty'").unwrap();
    check_name(&vm, "explicit", "");
    vm.eval("labelRoot.getElementById('empty').remove()")
        .unwrap();
    check_name(&vm, "attribute", "First Last");
    check_name(&vm, "explicit", "Fallback");
    vm.eval("labelRoot.referenceTarget = null").unwrap();
    check_name(&vm, "explicit", "Name");
}

#[test]
fn generated_text_wraps_contents_without_implicit_spaces_or_overriding_labels() {
    let vm = new_parsed_test_vm(
        "https://example.test/ax-pseudo.html",
        r#"<!doctype html>
        <style>
          .wrap::before { content: "[" }
          .wrap::after { content: "]" }
          #target span::before { content: "in" "side" }
          #target span::after { content: "!" }
          #only::before { content: "Save" }
          #only::after { content: "  now" }
        </style>
        <button id=target class=wrap>Buy <span> now</span></button>
        <button id=only title="fallback"></button>
        <button id=explicit class=wrap aria-label="Chosen">text</button>
        <span id=label class=wrap>Referenced</span>
        <button id=ref class=wrap aria-labelledby=label>own</button>"#,
    );
    let passes = vm.layout_pass_observability_for_test().1;
    check_name(&vm, "target", "[Buy inside now!]");
    check_name(&vm, "only", "Save now");
    check_name(&vm, "explicit", "Chosen");
    check_name(&vm, "ref", "[Referenced]");
    assert_eq!(vm.layout_pass_observability_for_test().1, passes);
}

#[test]
fn generated_alternative_text_tracks_attribute_and_rule_changes() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/ax-pseudo-alt.html",
        r#"<!doctype html>
        <style>
          button::before { content: "visual" / "Open " attr(data-label) " " }
          button::after { content: "decoration" / "" }
        </style>
        <button id=target data-label="new">tab</button>"#,
    );
    check_name(&vm, "target", "Open new tab");
    vm.eval("document.getElementById('target').setAttribute('data-label', 'another')")
        .unwrap();
    check_name(&vm, "target", "Open another tab");
    vm.eval(r#"document.styleSheets[0].cssRules[0].style.content = '"Close "'"#)
        .unwrap();
    check_name(&vm, "target", "Close tab");
}

#[test]
fn generated_text_omits_suppressed_and_invisible_pseudos() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/ax-pseudo-hidden.html",
        r#"<!doctype html>
        <style>
          button::before { content: "Show "; display: none }
          button::after { content: " details"; visibility: hidden }
          button.active::before { display: inline }
          button.active::after { visibility: visible }
        </style>
        <button id=target>more</button>"#,
    );
    check_name(&vm, "target", "more");
    vm.eval("document.getElementById('target').className = 'active'")
        .unwrap();
    check_name(&vm, "target", "Show more details");
}

#[test]
fn atomic_inline_names_separate_contributions_but_keep_inner_text_contiguous() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/ax-inline.html",
        r#"<!doctype html>
        <style>
          #target.atomic > span { display: inline-block }
          #others span:first-child { display: inline-flex }
          #others span:last-child { display: inline-grid }
        </style>
        <button id=target>A<span><i>one</i><i>two</i></span><span>three</span>B</button>
        <button id=others>X<span>one</span><span>two</span>Y</button>"#,
    );
    let passes = vm.layout_pass_observability_for_test().1;
    check_name(&vm, "target", "AonetwothreeB");
    vm.eval("document.getElementById('target').className = 'atomic'")
        .unwrap();
    check_name(&vm, "target", "A onetwo three B");
    check_name(&vm, "others", "X one two Y");
    assert_eq!(vm.layout_pass_observability_for_test().1, passes);
}

#[test]
fn atomic_inline_without_accessible_content_does_not_split_a_word() {
    let vm = new_parsed_test_vm(
        "https://example.test/ax-inline-empty.html",
        r#"<!doctype html>
        <style>
          span { display: inline-block }
          .hidden { visibility: hidden }
          .generated::after { content: "more" }
        </style>
        <button id=empty>A<span></span>B<span class=hidden>no</span>C</button>
        <button id=pseudo>A<span class=generated></span>B</button>"#,
    );
    check_name(&vm, "empty", "ABC");
    check_name(&vm, "pseudo", "A more B");
}
