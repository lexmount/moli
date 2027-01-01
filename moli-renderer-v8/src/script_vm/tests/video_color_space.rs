use super::*;

#[test]
fn video_color_space_preserves_conversion_native_brands_and_json_dictionaries() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-color-space.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("video_color_space.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn video_color_space_keeps_its_snapshot_without_a_public_prototype() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-color-space.test/");
    vm.eval("globalThis.nativeColorSpace = new VideoColorSpace({primaries:'smpte432', transfer:'iec61966-2-1', matrix:'rgb', fullRange:true})").unwrap();
    assert_eq!(
        vm.eval(
            r#"
            Object.setPrototypeOf(nativeColorSpace, null);
            ['primaries', 'transfer', 'matrix', 'fullRange']
                .map(key => Reflect.get(VideoColorSpace.prototype, key, nativeColorSpace)).join('|')
        "#
        )
        .unwrap(),
        "smpte432|iec61966-2-1|rgb|true"
    );
    assert_eq!(
        vm.eval("JSON.stringify(VideoColorSpace.prototype.toJSON.call(nativeColorSpace))")
            .unwrap(),
        r#"{"fullRange":true,"matrix":"rgb","primaries":"smpte432","transfer":"iec61966-2-1"}"#
    );
    assert_eq!(vm.eval("try { VideoColorSpace.prototype.toJSON.call(new Proxy(nativeColorSpace, {})); 'accepted' } catch(error) { error.name }").unwrap(), "TypeError");
}

#[tokio::test]
async fn video_color_space_clone_rejection_preserves_message_ports_and_indexed_db_transactions() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://video-color-space-storage.test/",
        &loader,
    );
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!(
        "globalThis.__videoColorSpaceStorageRun = {};",
        include_str!("video_color_space_storage.js")
    ))
    .unwrap();
    let completion = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while vm.eval("__uiEventResults.complete")? != "true" {
            wait_for_one_selected_page_task_executor_test_turn(&mut vm, &loader).await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    let progress = vm.eval("JSON.stringify(__uiEventResults)").unwrap();
    assert!(
        matches!(completion, Ok(Ok(()))),
        "{completion:?}; {progress}"
    );
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "8");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn video_color_space_to_json_returns_independent_ordered_snapshots() {
    let mut vm = new_storage_html_test_vm("https://video-color-snapshot.test/");
    let result = vm.eval(r##"
        (() => {
            const other = document.body.appendChild(document.createElement('iframe')).contentWindow;
            const color = new VideoColorSpace({ fullRange: false, primaries: 'bt709' });
            const serialize = other.VideoColorSpace.prototype.toJSON;
            const first = serialize.call(color);
            first.fullRange = true;
            delete first.primaries;
            Object.freeze(first);
            const second = serialize.call(color);
            if (first === second || second.fullRange !== false || second.primaries !== 'bt709') return 'alias';
            if (second.matrix !== null || second.transfer !== null) return 'defaults';
            if (color.fullRange !== false || color.primaries !== 'bt709') return 'native state';
            if (Object.keys(second).join() !== 'fullRange,matrix,primaries,transfer') return 'order';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
