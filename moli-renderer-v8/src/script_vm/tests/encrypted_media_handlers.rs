use super::*;

#[test]
fn encrypted_media_handlers_dispatch_on_audio_and_video_elements() {
    let mut vm = new_storage_page_task_executor_test_vm("https://encrypted-media-handlers.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("encrypted_media_handlers.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "120");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
