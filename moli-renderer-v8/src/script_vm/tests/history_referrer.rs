use super::*;

#[tokio::test]
async fn child_history_updates_document_and_base_urls_in_frame_owner() {
    let server = StaticHttpServer::spawn(1).await;
    let base = server.base_url();
    let loader = static_http_loader([]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        base.join("parent").unwrap().as_str(),
        &loader,
    );
    vm.eval(
        r#"
          globalThis.frame = document.createElement('iframe');
          globalThis.frameLoaded = false;
          frame.onload = () => { frameLoaded = true; };
          frame.src = '/initial';
          document.body.append(frame);
        "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(frameLoaded)",
        "true",
        "initial child history document",
    )
    .await;
    assert_eq!(server.finish_targets().await, ["/initial"]);
    let child_handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handles_in_document_order()[0];
    vm.eval(
        r#"
          frame.contentWindow.eval(`
            globalThis.committedUrls = [];
            navigation.oncurrententrychange = () => {
              committedUrls = [document.URL, document.baseURI];
            };
          `);
        "#,
    )
    .unwrap();
    for (script, expected_document, expected_base) in [
        (
            "history.pushState(null, '', '/changed/push?q=1#fragment')",
            "changed/push?q=1#fragment",
            "changed/push?q=1#fragment",
        ),
        (
            "const base=document.createElement('base');base.href='/assets/';document.head.append(base);history.replaceState(null, '', '/changed/replace')",
            "changed/replace",
            "assets/",
        ),
    ] {
        vm.eval(&format!(
            "frame.contentWindow.eval({})",
            serde_json::to_string(script).unwrap()
        ))
        .unwrap();
        let expected_document = base.join(expected_document).unwrap();
        let expected_base = base.join(expected_base).unwrap();
        let child = vm
            ._context_host
            .borrow()
            .frame_owner_current_child_snapshot(child_handle)
            .unwrap();
        assert_eq!(child.document_url, expected_document);
        assert_eq!(child.document_base_url, expected_base);
        assert_eq!(
            vm.eval("frame.contentWindow.committedUrls.join('|')")
                .unwrap(),
            format!("{expected_document}|{expected_base}"),
        );
    }
}
