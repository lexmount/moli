use super::*;

#[test]
fn media_session_members_validate_conversion_receivers_and_promise_boundaries() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-session.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("media_session_members.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "214");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__uiEventResults.captureResults.length === 12 && __uiEventResults.captureResults.every(row => row.outcome.error === 'NotSupportedError')")
            .unwrap(),
        "true"
    );
}

#[test]
fn media_session_capture_shim_rejects_inactive_receiver_document_in_callee_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-session-retired.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        const frame = document.querySelector('iframe');
        const other = frame.contentWindow;
        const session = other.navigator.mediaSession;
        const capture = other.MediaSession.prototype.setCameraActive;
        const OtherPromise = other.Promise, OtherDOMException = other.DOMException;
        frame.remove();
        const result = capture.call(session, false);
        globalThis.captureIsPromise = result instanceof OtherPromise;
        result.catch(error => {
            globalThis.captureFailure = [error.name,
                error instanceof OtherDOMException, !(error instanceof DOMException)];
        }); 'queued'
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("captureIsPromise").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(captureFailure)").unwrap(),
        r#"["InvalidStateError",true,true]"#
    );
}

#[test]
fn media_metadata_conversion_snapshots_and_native_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-metadata.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("media_metadata.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn media_metadata_and_session_support_borrowed_members() {
    let mut vm = new_storage_page_task_executor_test_vm("https://media-metadata-proxy.test/");
    vm.eval("globalThis.nativeMetadata = new MediaMetadata({title: 'initial'}); globalThis.nativeSession = navigator.mediaSession;")
        .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const title = Object.getOwnPropertyDescriptor(MediaMetadata.prototype, 'title');
        const metadata = Object.getOwnPropertyDescriptor(MediaSession.prototype, 'metadata');
        title.set.call(nativeMetadata, 'changed');
        metadata.set.call(nativeSession, nativeMetadata);
        if (title.get.call(nativeMetadata) !== 'changed' || nativeMetadata.title !== 'changed') throw Error('borrowed metadata property');
        if (metadata.get.call(nativeSession) !== nativeMetadata) throw Error('native session proxy');
        const playback = Object.getOwnPropertyDescriptor(MediaSession.prototype, 'playbackState');
        playback.set.call(nativeSession, 'playing');
        if (playback.get.call(nativeSession) !== 'playing' || nativeSession.playbackState !== 'playing') throw Error('native playback proxy');
        MediaSession.prototype.setActionHandler.call(nativeSession, 'play', () => {});
        MediaSession.prototype.setActionHandler.call(nativeSession, 'play', null);
        MediaSession.prototype.setPositionState.call(nativeSession, {duration: 2, position: 1});
        let reads = 0, error;
        try { metadata.set.call(nativeSession, new Proxy(nativeMetadata, {get() {reads++;}})); } catch (caught) { error = caught; }
        if (!(error instanceof TypeError) || reads !== 0 || nativeSession.metadata !== nativeMetadata) throw Error('author proxy');
        return true;
    })()"#).unwrap(), "true");
}
