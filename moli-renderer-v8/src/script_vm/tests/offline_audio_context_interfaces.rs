use super::*;

#[test]
fn bounded_offline_audio_constructors_convert_overloads_and_render_size_in_each_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offline-constructor.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!(
        "({}).then(value => globalThis.__offlineConstructorDone = value, error => globalThis.__offlineConstructorDone = String(error));",
        include_str!("offline_audio_context_interfaces.js")
    ))
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__offlineConstructorDone").unwrap(), "true");
}

#[test]
fn retired_child_document_closes_its_offline_audio_contexts() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offline-audio-retirement.test/");
    vm.eval(
        r#"
globalThis.offlineRetirementResult = 'pending';
(async () => {
    const frame = document.body.appendChild(document.createElement('iframe'));
    const child = frame.contentWindow;
    const idle = new child.OfflineAudioContext(1, 128, 48000);
    const rendering = new child.OfflineAudioContext(1, 128, 48000);
    const parent = new OfflineAudioContext(1, 128, 48000);
    let completionEvents = 0;
    rendering.oncomplete = () => { ++completionEvents; };
    const pending = rendering.startRendering();
    frame.remove();
    let errorName = null;
    try { await idle.startRendering(); } catch (error) { errorName = error.name; }
    await pending;
    const parentWasSuspended = parent.state === 'suspended';
    const buffer = await parent.startRendering();
    return JSON.stringify([idle.state, rendering.state, errorName, completionEvents, parentWasSuspended, buffer.length]);
})().then(value => { globalThis.offlineRetirementResult = value; }, error => {
    globalThis.offlineRetirementResult = String(error);
});
"#,
    )
    .expect("offline context retirement should evaluate");
    assert_eq!(
        vm.eval_after_selected_page_tasks("offlineRetirementResult")
            .unwrap(),
        r#"["closed","closed","InvalidStateError",0,true,128]"#,
    );
}

#[tokio::test]
async fn offline_audio_suspends_at_quantum_boundaries_and_continues_the_same_render() {
    assert_audio_render_fixture(
        "https://offline-suspension.test/",
        include_str!("offline_audio_suspend.js"),
    )
    .await;
}

#[tokio::test]
async fn offline_audio_chunks_preserve_filter_history_and_timeline() {
    assert_audio_render_fixture(
        "https://offline-chunks.test/",
        include_str!("offline_audio_chunks.js"),
    )
    .await;
}

#[tokio::test]
async fn offline_audio_document_unload_closes_contexts_and_rejects_pending_work() {
    assert_audio_render_fixture(
        "https://offline-unload.test/",
        include_str!("offline_audio_unload.js"),
    )
    .await;
}

#[tokio::test]
async fn web_audio_decodes_resampled_pcm_and_rejects_on_document_unload() {
    assert_audio_render_fixture(
        "https://decode-audio.test/",
        include_str!("decode_audio_data.js"),
    )
    .await;
}
