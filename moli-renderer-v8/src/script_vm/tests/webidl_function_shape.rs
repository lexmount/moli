//! WebIDL attribute accessors and operations are not constructors: no own
//! `prototype`, and `new` throws a TypeError. Walks every such function on the
//! main and a child Window realm; the expected offender list is empty.

use super::*;

const WALK_JS: &str = include_str!("webidl_function_shape.js");

fn offenders(vm: &mut StandaloneScriptVmHarness, realm_expression: &str) -> (u64, Vec<String>) {
    let source = format!("JSON.stringify(({WALK_JS})({realm_expression}))");
    let result = vm
        .eval(&source)
        .expect("function shape walk should evaluate");
    let value: serde_json::Value =
        serde_json::from_str(&result).unwrap_or_else(|error| panic!("{error}: {result}"));
    let checked = value["checked"].as_u64().expect("checked count");
    let offenders = value["offenders"]
        .as_array()
        .expect("offender list")
        .iter()
        .map(|item| item.as_str().expect("offender label").to_owned())
        .collect();
    (checked, offenders)
}

#[test]
fn dom_parser_and_media_stream_constructors_preserve_new_target_semantics() {
    let mut vm = new_storage_page_task_executor_test_vm("https://constructor-entry.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("constructor_entry.js")).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__uiEventResults.failed)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "40");
}

#[test]
fn every_platform_accessor_and_operation_is_a_non_constructor_without_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://webidl-function-shape.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    // The test harness (not the product) installs this trusted-key hook on
    // every test VM; remove it so the walk sees only what pages see.
    vm.eval("delete globalThis.__moliDispatchTrustedKey")
        .expect("test harness hook should be removable");
    for realm in ["window", "document.querySelector('iframe').contentWindow"] {
        let (checked, offenders) = offenders(&mut vm, realm);
        // Guard against a walk that silently stopped finding functions.
        assert!(checked > 2000, "{realm}: only {checked} functions walked");
        assert!(
            offenders.is_empty(),
            "{realm}: {} of {checked} functions are constructors or own `prototype`: {offenders:#?}",
            offenders.len()
        );
    }
}

#[test]
fn event_handler_accessors_match_builtin_function_shape() {
    let mut vm = new_parsed_test_vm(
        "https://webidl-function-shape-handlers.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
  const rows = [];
  for (const [label, target, key] of [
    ["Document.onmouseenter", Document.prototype, "onmouseenter"],
    ["Document.onreadystatechange", Document.prototype, "onreadystatechange"],
    ["HTMLElement.onclick", HTMLElement.prototype, "onclick"],
    ["Window.onclick", window, "onclick"],
    ["HTMLIFrameElement.align", HTMLIFrameElement.prototype, "align"],
    ["HTMLIFrameElement.name", HTMLIFrameElement.prototype, "name"],
  ]) {
    const { get, set } = Object.getOwnPropertyDescriptor(target, key);
    for (const fn of [get, set]) {
      let error = null;
      try { new fn(); } catch (caught) { error = caught; }
      rows.push([label, Object.getOwnPropertyNames(fn).join(","), error instanceof TypeError]);
    }
  }
  return JSON.stringify(rows);
})()"#
        )
        .expect("handler shape probe should evaluate"),
        concat!(
            r#"[["Document.onmouseenter","length,name",true],["Document.onmouseenter","length,name",true],"#,
            r#"["Document.onreadystatechange","length,name",true],["Document.onreadystatechange","length,name",true],"#,
            r#"["HTMLElement.onclick","length,name",true],["HTMLElement.onclick","length,name",true],"#,
            r#"["Window.onclick","length,name",true],["Window.onclick","length,name",true],"#,
            r#"["HTMLIFrameElement.align","length,name",true],["HTMLIFrameElement.align","length,name",true],"#,
            r#"["HTMLIFrameElement.name","length,name",true],["HTMLIFrameElement.name","length,name",true]]"#
        )
    );
}
