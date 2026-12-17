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

#[test]
fn base_audio_context_getters_report_the_whole_last_render_quantum() {
    let mut vm = new_storage_test_vm("https://audio-context-clock.test/");
    vm.exec(
        r#"
        globalThis.renderResult = 'pending';
        (async () => {
            const proto = BaseAudioContext.prototype;
            const time = Object.getOwnPropertyDescriptor(proto, 'currentTime');
            const state = Object.getOwnPropertyDescriptor(proto, 'state');
            if (!time || !state || time.set || state.set) return 'prototype';
            const ctx = new OfflineAudioContext(1, 270, 8192);
            if (state.get.call(ctx) !== 'suspended' || time.get.call(ctx) !== 0) return 'initial';
            if (Object.hasOwn(ctx, 'currentTime') || Object.hasOwn(ctx, 'state')) return 'own';
            for (const getter of [time.get, state.get]) {
                try {
                    getter.call({});
                    return 'receiver';
                } catch (error) {
                    if (!(error instanceof TypeError)) return 'error';
                }
            }
            const buffer = await ctx.startRendering();
            if (buffer.length !== 270 || ctx.currentTime !== 384 / 8192 || ctx.state !== 'closed')
                return 'final quantum';
            const real = new AudioContext();
            await real.close();
            if (state.get.call(real) !== 'closed' || typeof time.get.call(real) !== 'number')
                return 'realtime close';
            return 'ok';
        })().then(value => renderResult = value, error => renderResult = String(error));
        "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("renderResult").unwrap(), "ok");
}
