use super::*;

#[test]
fn scroll_promises_preserve_conversion_order_and_reject_with_the_original_error() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
    ] {
        let mut vm = new_storage_html_test_vm("https://scroll-dictionary.test/");
        vm.set_layout_policy(policy);
        vm.eval(&format!(
            "globalThis.scrollDictionaryResult='pending'; ({}).then(value=>scrollDictionaryResult=value,error=>scrollDictionaryResult=String(error.stack||error));",
            include_str!("../../../../tests/fixtures/scroll-options-dictionary.js"),
        )).unwrap();
        assert_eq!(vm.eval("String(scrollDictionaryResult)").unwrap(), "true");
    }
}

#[test]
fn native_scroll_uses_state_after_conversion_without_partial_updates() {
    let mut vm = new_storage_html_test_vm("https://scroll-native-conversion.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    assert_eq!(
        eval_with_layout_publications(
            &mut vm,
            include_str!("../../../../tests/fixtures/scroll-native-geometry.js"),
        )
        .unwrap(),
        "true"
    );
}
