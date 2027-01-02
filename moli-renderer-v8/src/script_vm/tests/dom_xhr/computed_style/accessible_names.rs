use super::*;
use moli_dom::accessibility::AccessibilityRequest;

fn check_name(vm: &ScriptVm, id: &str, expected: &str) {
    let target = element_handle_by_id(vm, id);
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
fn labelledby_follows_live_shadow_reference_targets() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/label-reference-target.html",
        r#"<!doctype html>
        <span id=first>First</span><div id=relay></div><span id=last>Last</span>
        <button id=attribute aria-labelledby="first relay last">own</button>
        <button id=explicit aria-labelledby=relay aria-label="Fallback">own</button>"#,
    );
    vm.eval(
        r#"
            (() => {
              const relay = document.getElementById('relay');
              const outer = relay.attachShadow({mode: 'closed', referenceTarget: 'inner'});
              outer.innerHTML = '<span>Outside</span><div id="inner"></div>';
              window.labelRoot = outer.getElementById('inner').attachShadow({
                mode: 'open', referenceTarget: 'label'
              });
              labelRoot.innerHTML = '<span id="label">Name</span><span id="empty"></span>';
            })()
            "#,
    )
    .unwrap();
    check_name(&vm, "attribute", "First Name Last");
    check_name(&vm, "explicit", "Name");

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
fn native_labels_follow_shadow_targets_in_shadow_including_tree_order() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/shadow-control-labels.html",
        r#"<!doctype html>
        <label id=first for=outer>A</label>
        <div id=outer></div>
        <label for=outer>F</label>
        <label for=field>Outside</label>"#,
    );
    let reflected = vm
        .eval(
            r#"
            (() => {
              const host = document.getElementById('outer');
              const root = host.attachShadow({mode: 'closed', referenceTarget: 'inner'});
              root.innerHTML = '<label for="inner">B</label><div id="inner"></div><label for="inner">E</label>';
              window.controls = root.getElementById('inner').attachShadow({
                mode: 'open', referenceTarget: 'field'
              });
              controls.innerHTML = '<label for="field">C</label><input id="field"><label for="field">D</label><input id="other">';
              window.fieldLabels = controls.getElementById('field').labels;
              return [document.getElementById('first').control === host,
                      Array.from(fieldLabels, label => label.textContent).join('')].join('|');
            })()
            "#,
        )
        .unwrap();
    assert_eq!(reflected, "true|ABCDEF");
    check_name(&vm, "field", "A B C D E F");
    check_name(&vm, "other", "");

    vm.eval("controls.referenceTarget = 'other'").unwrap();
    assert_eq!(vm.eval("fieldLabels.length").unwrap(), "2");
    check_name(&vm, "field", "C D");
    check_name(&vm, "other", "A B E F");
    vm.eval("controls.referenceTarget = 'missing'").unwrap();
    check_name(&vm, "other", "");
}

#[test]
fn implicit_labels_follow_light_dom_children_of_shadow_hosts() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/implicit-slotted-label.html",
        r#"<!doctype html>
        <label id=caption>Choose<x-control id=host><input id=field></x-control><input id=next></label>"#,
    );
    vm.eval(
        r#"
        const root = document.getElementById('host').attachShadow({mode: 'open'});
        root.innerHTML = '<input id="inner"><slot></slot>';
        const label = document.getElementById('caption');
        const field = document.getElementById('field');
        const labels = field.labels;
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("label.control === field && labels[0] === label")
            .unwrap(),
        "true"
    );
    check_name(&vm, "inner", "");
    check_name(&vm, "field", "Choose");
    check_name(&vm, "next", "");

    vm.eval("field.remove()").unwrap();
    assert_eq!(vm.eval("labels.length").unwrap(), "0");
    check_name(&vm, "next", "Choose");
}

#[test]
fn implicit_labels_use_the_first_labelable_shadow_target() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/implicit-shadow-label.html",
        r#"<!doctype html>
        <label>Choose<input type=hidden><span><x-control id=host></x-control></span><input id=next></label>"#,
    );
    vm.eval(
        r#"
        window.controlRoot = document.getElementById('host').attachShadow({
          mode: 'open', referenceTarget: 'choice'
        });
        controlRoot.innerHTML = '<input id="choice">';
        "#,
    )
    .unwrap();
    check_name(&vm, "choice", "Choose");
    check_name(&vm, "next", "");

    vm.eval("controlRoot.referenceTarget = null").unwrap();
    check_name(&vm, "choice", "");
    check_name(&vm, "next", "Choose");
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
fn custom_controls_use_explicit_and_implicit_labels_after_upgrade() {
    let mut vm = new_parsed_test_vm(
        "https://custom-labels.test/",
        r#"<!doctype html>
        <label for=one>First</label><x-control id=one role=checkbox></x-control>
        <label>Second <x-control id=two role=checkbox></x-control></label>
        <label for=plain>Ignore</label><x-plain id=plain role=checkbox></x-plain>"#,
    );
    check_name(&vm, "one", "");
    vm.eval(
        r#"
        customElements.define("x-control", class extends HTMLElement {
            static formAssociated = true;
        });
        customElements.define("x-plain", class extends HTMLElement {});
    "#,
    )
    .unwrap();
    check_name(&vm, "one", "First");
    check_name(&vm, "two", "Second");
    check_name(&vm, "plain", "");
    vm.eval("document.querySelector('label').htmlFor = 'two'")
        .unwrap();
    check_name(&vm, "one", "");
    check_name(&vm, "two", "First Second");
}
