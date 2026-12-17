use super::*;

#[test]
fn audio_events_have_native_payloads_receivers_and_dispatch() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-event-interfaces.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__audioEventDone = value, error => globalThis.__audioEventDone = String(error));", include_str!("audio_event_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__audioEventResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__audioEventDone").unwrap(), "true");
}

#[test]
fn offline_completion_uses_the_default_fire_event_flags() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-complete-flags.test/");
    vm.eval(r#"(() => {
        const context = new OfflineAudioContext(1,8,8000);
        context.oncomplete = event => globalThis.__completeFlags = [event.bubbles,event.cancelable,event.composed,event.isTrusted,event instanceof OfflineAudioCompletionEvent].join('|');
        context.startRendering();
    })()"#).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("__completeFlags")
            .unwrap(),
        "false|false|false|true|true"
    );
}

#[test]
fn native_audio_processing_events_expose_the_render_block_in_place() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-process-payload.test/");
    vm.eval(
        r#"
        const options = {length: 256, sampleRate: 8000};
        globalThis.inputBlock = new AudioBuffer(options);
        globalThis.outputBlock = new AudioBuffer(options);
        inputBlock.getChannelData(0)[0] = 0.25;
    "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let [input, output] = ["inputBlock", "outputBlock"].map(|name| {
            let key = crate::util::v8str(scope, name);
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap()
        });
        let event =
            moli_webapi::events::audio::new_audio_processing_event(scope, input, output, 0.125)
                .unwrap();
        let key = crate::util::v8str(scope, "processing");
        assert_eq!(
            global.create_data_property(scope, key.into(), event.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    let result = vm.eval(r#"(() => {
        if (!(processing instanceof AudioProcessingEvent) || processing.type !== 'audioprocess')
            return 'interface';
        if (!processing.isTrusted || processing.bubbles || processing.cancelable || processing.composed)
            return 'flags';
        if (processing.playbackTime !== 0.125 || processing.inputBuffer !== inputBlock ||
            processing.outputBuffer !== outputBlock) return 'payload';
        processing.outputBuffer.getChannelData(0)[0] = -0.5;
        return outputBlock.getChannelData(0)[0] === -0.5 &&
            processing.inputBuffer.getChannelData(0)[0] === 0.25 ? 'ok' : 'samples';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
