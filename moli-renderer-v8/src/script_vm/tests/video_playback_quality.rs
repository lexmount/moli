use super::*;

#[test]
fn video_playback_quality_snapshots_and_receiver_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-playback-quality.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("video_playback_quality.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn video_playback_quality_native_snapshots_preserve_nonzero_uint32_counters() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-playback-native.test/");
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let first =
            crate::context_bootstrap::new_video_playback_quality(scope, 12.5, u32::MAX, 8, 3);
        let second = crate::context_bootstrap::new_video_playback_quality(scope, 13.75, 19, 2, 1);
        let global = scope.get_current_context().global(scope);
        for (name, value) in [("nativeQuality", first), ("laterQuality", second)] {
            let name = crate::util::v8str(scope, name);
            assert_eq!(
                global.create_data_property(scope, name.into(), value.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const p = VideoPlaybackQuality.prototype, getter = name => Object.getOwnPropertyDescriptor(p, name).get;
        const values = {creationTime:12.5,totalVideoFrames:2**32-1,droppedVideoFrames:8,corruptedVideoFrames:3};
        for (const [name, expected] of Object.entries(values)) {
          if (getter(name).call(nativeQuality) !== expected || nativeQuality[name] !== expected) throw Error(name);
        }
        if (laterQuality.totalVideoFrames !== 19 || nativeQuality.totalVideoFrames !== 2**32-1) throw Error('snapshot independence');
        let traps = 0, error;
        try {getter('totalVideoFrames').call(new Proxy(nativeQuality, {get() {traps++;}}));} catch (caught) {error = caught;}
        if (!(error instanceof TypeError) || traps !== 0) throw Error('author proxy');
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn video_playback_quality_uses_the_video_element_receiver() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-playback-proxy.test/");
    vm.eval("globalThis.realVideo = document.createElement('video')")
        .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        Object.setPrototypeOf(realVideo, null);
        const get = HTMLVideoElement.prototype.getVideoPlaybackQuality;
        if (!(get.call(realVideo) instanceof VideoPlaybackQuality)) throw Error('detached video element');
        let error, reads = 0;
        try {get.call(new Proxy(realVideo, {get() {reads++;}}));} catch (caught) {error = caught;}
        if (!(error instanceof TypeError) || reads !== 0) throw Error('author video proxy');
        return true;
    })()"#).unwrap(), "true");
}
