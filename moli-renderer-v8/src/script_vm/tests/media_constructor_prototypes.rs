use super::*;

#[test]
fn media_constructors_resolve_explicit_prototypes_and_reentrant_new_targets() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://media-constructor-prototypes.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("media_constructor_prototypes.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.rows.length").unwrap(), "126");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.ok).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
