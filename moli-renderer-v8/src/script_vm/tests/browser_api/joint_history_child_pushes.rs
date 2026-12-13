use super::*;

#[test]
fn joint_history_refresh_and_resync_prune_disconnected_frames_only() {
    for resync in [false, true] {
        for disconnected in [false, true] {
            let mut vm = new_storage_test_vm("https://joint-history.test/");
            assert_eq!(
                vm.eval(
                    r#"
                const frame = document.createElement('iframe');
                document.appendChild(frame);
                // pushState replaces the entry of an initial about:blank document.
                const doc = frame.contentDocument;
                doc.open(); doc.write('<body>child'); doc.close();
                frame.contentWindow.history.pushState('child', '');
                history.length
            "#
                )
                .unwrap(),
                "2"
            );
            let document = vm.document_runtime.document_handle();
            let frame = vm
                ._context_host
                .borrow()
                .child_browsing_context_handles_in_document_order()[0];
            // Bypass JS mutation follow-ups to exercise both registry fallbacks.
            let _disabled = if disconnected {
                assert!(
                    vm.document_runtime
                        .dom_host_mut()
                        .remove_child(document, frame)
                );
                None
            } else {
                Some(
                    vm._context_host
                        .borrow()
                        .disable_subframe_loading_for_document_subtree(document),
                )
            };
            vm.with_default_context_scope(|scope, host_ptr| {
                let host = unsafe { &mut *host_ptr };
                if resync {
                    host.resync_child_browsing_contexts(scope);
                } else {
                    host.refresh_child_browsing_context_and_queue_ready_work(scope, frame, false);
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(
                vm.eval("history.length").unwrap(),
                if disconnected { "1" } else { "2" },
                "resync={resync}, disconnected={disconnected}"
            );
        }
    }
}

#[tokio::test]
async fn joint_history_removal_rebases_a_queued_back_to_the_surviving_step() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for load_documents in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://joint-history.test/",
            &loader,
        );
        vm.eval(&format!("const loadDocuments = {load_documents};"))
            .unwrap();
        assert_eq!(
            vm.eval(
                r#"
            const container = document.createElement('div');
            const frame = document.createElement('iframe');
            const sibling = document.createElement('iframe');
            container.append(frame);
            (document.body || document.documentElement || document).append(container, sibling);
            function loadChild(child) {
                const doc = child.contentDocument;
                doc.open(); doc.write('<body>child'); doc.close();
            }
            if (loadDocuments) loadChild(frame);
            if (loadDocuments) loadChild(sibling);
            const nested = frame.contentDocument.createElement('iframe');
            frame.contentDocument.body.append(nested);
            if (loadDocuments) loadChild(nested);
            history.replaceState('start', '');
            frame.contentWindow.history.pushState('child', '');
            sibling.contentWindow.history.pushState('sibling', '');
            nested.contentWindow.history.pushState('nested', '');
            history.pushState('end', '');
            globalThis.pops = [];
            onpopstate = e => pops.push(e.state);
            const before = history.length;
            history.back();
            container.remove();
            [before, history.length, sibling.contentWindow.history.length].join('|')
        "#
            )
            .unwrap(),
            // Initial about:blank pushes replace their entries. Only the top
            // window adds a step, which the surviving sibling also sees.
            if load_documents { "5|3|3" } else { "2|2|2" }
        );
        vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("[history.state, sibling.contentWindow.history.state, pops].join('|')")
                .unwrap(),
            "start|sibling|start"
        );
        vm.eval("history.forward()").unwrap();
        vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("[history.state, history.length, pops].join('|')")
                .unwrap(),
            if load_documents {
                "end|3|start,end"
            } else {
                "end|2|start,end"
            }
        );
    }
}

#[test]
fn joint_history_popup_child_removal_leaves_opener_untouched() {
    for load_documents in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm("https://joint-history.test/opener");
        vm.eval(&format!("const loadDocuments = {load_documents};"))
            .unwrap();
        let result = vm
            .eval(
                r#"
        history.pushState('opener', '');
        const popup = window.open('about:blank');
        function loadDocument(doc) {
            doc.open(); doc.write('<body>'); doc.close();
        }
        if (loadDocuments) loadDocument(popup.document);
        const frame = popup.document.createElement('iframe');
        popup.document.body.append(frame);
        if (loadDocuments) loadDocument(frame.contentDocument);
        frame.contentWindow.history.pushState('popup-child', '');
        const before = [history.length, popup.history.length];
        frame.remove();
        const after = [history.length, popup.history.length, history.state];
        popup.close();
        [...before, ...after].join('|')
    "#,
            )
            .unwrap();
        assert_eq!(
            result,
            if load_documents {
                "2|2|2|1|opener"
            } else {
                "2|1|2|1|opener"
            }
        );
    }
}

#[test]
fn child_joint_history_pushes_drop_steps_from_removed_frames() {
    let mut vm = new_storage_test_vm("https://joint-child-length.test/page.html");

    vm.exec(
        r#"
const first = document.createElement('iframe');
first.srcdoc = '<p>first</p>';
(document.body || document.documentElement || document).appendChild(first);
globalThis.__firstJointLengthFrame = first;
"#,
        None,
    )
    .expect("first child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const child = __firstJointLengthFrame.contentWindow;
  const before = history.length;
  child.history.pushState(null, '', child.location.href + '#first');
  return [before, history.length, child.history.length].join('|');
})()
"#,
        )
        .expect("first child history push should evaluate"),
        "1|2|2"
    );

    vm.exec(
        r#"
__firstJointLengthFrame.remove();
const second = document.createElement('iframe');
second.srcdoc = '<p>second</p>';
(document.body || document.documentElement || document).appendChild(second);
globalThis.__secondJointLengthFrame = second;
"#,
        None,
    )
    .expect("second child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const child = __secondJointLengthFrame.contentWindow;
  const before = history.length;
  child.history.pushState(null, '', child.location.href + '#second');
  return [before, history.length, child.history.length].join('|');
})()
"#,
        )
        .expect("second child history push should evaluate"),
        "1|2|2"
    );
}
