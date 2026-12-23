use super::*;

#[test]
fn audio_buffers_use_native_channel_storage_and_webidl_bindings() {
    let mut vm = new_storage_page_task_executor_test_vm("https://audio-buffers.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__audioBufferDone = value, error => globalThis.__audioBufferDone = String(error));", include_str!("audio_buffer_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__audioBufferDone").unwrap(), "true");
}

#[test]
fn registered_audio_buffer_shares_channel_views_and_copy_bounds() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const buffer = ctx.createBuffer(2, 8, 48000);
        globalThis.wrappedBuffer = new Proxy(buffer, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["wrappedBuffer"]);
    let result = vm
        .eval(
            r###"(() => {
        if (wrappedBuffer.length !== 8 || wrappedBuffer.sampleRate !== 48000 ||
            wrappedBuffer.numberOfChannels !== 2 || wrappedBuffer.duration !== buffer.duration)
            return 'metadata';
        const view = buffer.getChannelData(1);
        if (wrappedBuffer.getChannelData(1) !== view) return 'view';
        wrappedBuffer.copyToChannel(new Float32Array([1, 2, 3]), 1, 6);
        if (view[6] !== 1 || view[7] !== 2 || buffer.getChannelData(0)[6] !== 0) return 'copy to';
        const out = new Float32Array(3);
        wrappedBuffer.copyFromChannel(out, 1, 6);
        if (out.join() !== '1,2,0') return 'copy from';
        try { wrappedBuffer.getChannelData(2); return 'channel'; }
        catch (e) { if (e.name !== 'IndexSizeError') throw e; }
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
