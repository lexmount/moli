use super::*;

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
        let reads = 0, error;
        try { metadata.set.call(nativeSession, new Proxy(nativeMetadata, {get() {reads++;}})); } catch (caught) { error = caught; }
        if (!(error instanceof TypeError) || reads !== 0 || nativeSession.metadata !== nativeMetadata) throw Error('author proxy');
        return true;
    })()"#).unwrap(), "true");
}
