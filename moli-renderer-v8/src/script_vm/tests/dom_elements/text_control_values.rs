use super::*;

#[tokio::test]
async fn text_control_values_preserve_utf16_across_document_realms() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://text-control-values.test/",
        &loader,
    );
    vm.eval(
        r#"
      if (!document.documentElement) document.appendChild(document.createElement('html'));
      if (!document.body) document.documentElement.appendChild(document.createElement('body'));
      const frame=document.body.appendChild(document.createElement('iframe'));
      frame.id='child'; frame.srcdoc='<body></body>'; void frame.contentWindow;
      'ready'
    "#,
    )
    .unwrap();
    assert!(
        vm.run_one_child_frame_task_executor_turn(
            ChildFrameSemanticTurnKind::RealmMaterialization,
            &loader,
        )
        .await
        .unwrap()
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(vm.eval(include_str!("text_control_values.js")).unwrap(), "true", "{}",
        vm.eval("JSON.stringify({errors:__uiEventResults.errors,failures:__uiEventResults.rows.filter(row=>Object.values(row.checks).some(value=>value!==true))})").unwrap());
}

#[test]
fn form_data_converts_utf16_control_values_at_the_submission_boundary() {
    let mut vm = new_storage_html_test_vm("https://form-value-utf16.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
      const form=document.body.appendChild(document.createElement('form'));
      for (const tag of ['input','textarea']) {
        const control=form.appendChild(document.createElement(tag));
        const name=tag+'-\uDC01',value='value-\uD800';
        control.name=name; control.value=value;
        if (control.name!==name || control.value!==value) return false;
      }
      const entries=Array.from(new FormData(form));
      return entries.length===2 && entries.every(([name,value],index)=>
        name===['input','textarea'][index]+'-\uFFFD' && value==='value-\uFFFD');
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn output_values_and_form_reset_preserve_utf16_and_mutation_records() {
    let mut vm = new_storage_html_test_vm("https://output-dom-string.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
  function check(condition, message) {
    if (!condition) throw new Error(message);
  }
  customElements.define('output-reset-child', class extends HTMLElement {
    disconnectedCallback() { this.onRemoved(); }
  });

  for (const doc of [document, document.implementation.createHTMLDocument('')]) {
    const form = doc.body.appendChild(doc.createElement('form'));
    const output = form.appendChild(doc.createElement('output'));
    const original = 'default-\uD800';
    const shown = '\uDC00-current';
    const override = '\uD801-override';
    output.appendChild(doc.createElement('span')).textContent = original;
    check(output.value === original && output.defaultValue === original, 'descendant text');

    output.value = shown;
    check(output.value === shown && output.textContent === shown, 'set value');
    check(output.defaultValue === original, 'preserve the original default');
    output.defaultValue = override;
    check(output.value === shown && output.defaultValue === override, 'set the default override');

    const input = form.appendChild(doc.createElement('input'));
    input.defaultValue = 'reset';
    input.value = 'edited';
    let removalObserved = false;
    if (doc === document) {
      const child = output.appendChild(doc.createElement('output-reset-child'));
      child.onRemoved = () => {
        removalObserved = output.value === override && input.value === 'reset';
        output.append(doc.createTextNode('!'));
      };
    }
    const oldChildren = [...output.childNodes];
    const observer = new MutationObserver(() => {});
    observer.observe(output, {childList: true});
    form.reset();
    if (doc === document) {
      check(removalObserved, 'disconnect reaction sees both controls reset');
    }
    const restored = doc === document ? override + '!' : override;
    check(output.value === restored && output.defaultValue === restored, 'reset and clear override');
    const records = observer.takeRecords();
    check(records.length === (doc === document ? 2 : 1), 'reset mutation records');
    const replacement = records[0];
    check(replacement.target === output && replacement.addedNodes.length === 1 &&
          replacement.addedNodes[0].data === override &&
          replacement.removedNodes.length === oldChildren.length &&
          oldChildren.every((child, index) => replacement.removedNodes[index] === child),
          'reset replaces all children and reports their identities');

    output.defaultValue = original;
    check(output.value === original && output.textContent === original, 'set default in default mode');
  }
  return true;
})()"#,
        )
        .expect("output DOMString and reset probe should evaluate"),
        "true"
    );
}
