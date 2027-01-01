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
fn audio_buffer_members_preserve_channel_views_and_copy_bounds() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const buffer = ctx.createBuffer(2, 8, 48000);
        const proto = Object.getPrototypeOf(buffer);
        if (Reflect.get(proto, 'length', buffer) !== 8 || Reflect.get(proto, 'sampleRate', buffer) !== 48000 ||
            Reflect.get(proto, 'numberOfChannels', buffer) !== 2 || Reflect.get(proto, 'duration', buffer) !== buffer.duration)
            return 'metadata';
        const view = buffer.getChannelData(1);
        if (proto.getChannelData.call(buffer, 1) !== view) return 'view';
        proto.copyToChannel.call(buffer, new Float32Array([1, 2, 3]), 1, 6);
        if (view[6] !== 1 || view[7] !== 2 || buffer.getChannelData(0)[6] !== 0) return 'copy to';
        const out = new Float32Array(3);
        proto.copyFromChannel.call(buffer, out, 1, 6);
        if (out.join() !== '1,2,0') return 'copy from';
        try { proto.getChannelData.call(buffer, 2); return 'channel'; }
        catch (e) { if (e.name !== 'IndexSizeError') throw e; }
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
}
