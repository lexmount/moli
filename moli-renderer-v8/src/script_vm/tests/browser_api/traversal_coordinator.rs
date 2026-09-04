use super::*;

#[tokio::test]
async fn history_traversal_aborted_during_dispatch_preserves_successor() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://example.com/base", &loader);
    vm.eval(
        r##"
        history.pushState(1, '', '#1');
        globalThis.events = [];
        globalThis.traversalResult = null;
        globalThis.successorResult = null;
        globalThis.successorEvent = null;
        globalThis.releaseSuccessor = null;
        navigation.onnavigateerror = event => events.push(['error', event.error.name, location.hash]);
        navigation.addEventListener('navigate', event => {
            event.signal.addEventListener('abort', () => {
                events.push(['abort', event.signal.reason.name, location.hash]);
            });
            event.intercept({precommitHandler() {
                events.push(['precommit']);
                return new Promise(() => {});
            }});
            navigation.addEventListener('navigate', event => {
                successorEvent = event;
                event.intercept({
                    scroll: 'manual',
                    handler: () => new Promise(resolve => releaseSuccessor = resolve),
                });
            }, {once: true});
            navigation.navigate('#2').finished.then(
                entry => successorResult = new URL(entry.url).hash
            );
        }, {once: true});
        const traversal = navigation.back();
        Promise.all([traversal.committed, traversal.finished].map(promise =>
            promise.then(() => 'committed', error => error.name)
        )).then(value => traversalResult = value);
        "##,
    )
    .unwrap();
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    vm.eval("successorEvent.scroll(); releaseSuccessor();")
        .expect("the replacement should still own its interception state");
    assert_eq!(
        vm.eval("JSON.stringify([location.hash, events, traversalResult, successorResult])")
            .unwrap(),
        r##"["#2",[["abort","AbortError","#1"],["error","AbortError","#1"]],["AbortError","AbortError"],"#2"]"##
    );
}

#[tokio::test]
async fn history_traversal_retirement_reentry_preserves_reattached_frame_and_sibling_state() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://example.com/base", &loader);
    vm.eval(r#"
        globalThis.frame = document.createElement('iframe');
        globalThis.sibling = document.createElement('iframe');
        const container = document.body || document.documentElement || document;
        container.appendChild(frame); container.appendChild(sibling);
        globalThis.oldChild = frame.contentWindow;
        // The retiring child and the sibling pushing during cancellation both
        // need non-initial documents for pushState to add steps.
        for (const doc of [oldChild.document, sibling.contentDocument]) {
            doc.open(); doc.write('<body>child'); doc.close();
        }
        history.replaceState(0, ''); oldChild.history.replaceState(0, '');
        history.pushState(1, ''); oldChild.history.pushState(1, '');
        globalThis.log = [];
        navigation.onnavigate = event => {
            event.signal.addEventListener('abort', () => {
                sibling.contentWindow.history.pushState('from-abort', '');
                log.push('abort');
            });
            event.intercept({precommitHandler: () => new Promise(resolve => globalThis.release = resolve)});
        };
        navigation.addEventListener('navigateerror', () => {
            log.push('error');
            sibling.contentWindow.history.pushState('from-error', '');
            container.appendChild(frame);
            frame.contentWindow.history.replaceState('successor', '');
            release();
        }, {once:true});
        const result = navigation.back();
        result.committed.catch(error => log.push('committed:' + error.name));
        result.finished.catch(error => log.push('finished:' + error.name));
    "#).unwrap();
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    // Detach during a Promise reaction also exercises retirement discovered
    // during a checkpoint, not only the outer script body's retirement batch.
    vm.eval("Promise.resolve().then(() => frame.remove());")
        .unwrap();
    let snapshot = r#"JSON.stringify([
        history.state, sibling.contentWindow.history.state,
        frame.isConnected, frame.contentWindow.history.state, history.length, log
    ])"#;
    let expected = r#"[1,"from-error",true,"successor",4,["abort","error","committed:AbortError","finished:AbortError"]]"#;
    assert_eq!(vm.eval(snapshot).unwrap(), expected);
    assert!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .is_empty()
    );
    vm.eval("release();").unwrap();
    assert_eq!(vm.eval(snapshot).unwrap(), expected);
    assert!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .is_empty()
    );
    assert_eq!(
        vm.eval("frame.contentWindow.document.readyState").unwrap(),
        "complete"
    );
}

#[tokio::test]
async fn history_traversal_retirement_error_can_start_successor_admission() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://example.com/base", &loader);
    vm.eval(
        r#"
        globalThis.frame = document.createElement('iframe');
        (document.body || document.documentElement || document).appendChild(frame);
        frame.contentDocument.open(); frame.contentDocument.write('<body>child'); frame.contentDocument.close();
        history.replaceState(0, ''); frame.contentWindow.history.replaceState(0, '');
        history.pushState(1, ''); frame.contentWindow.history.pushState(1, '');
        globalThis.gates = []; globalThis.log = [];
        navigation.onnavigate = event => {
            if (event.navigationType === 'traverse') event.intercept({
                precommitHandler: () => new Promise(resolve => gates.push(resolve))
            });
        };
        navigation.addEventListener('navigateerror', () => {
            history.pushState(2, '');
            const next = navigation.back();
            next.committed.then(() => log.push('newCommitted'));
            next.finished.then(() => log.push('newFinished'));
        }, {once:true});
        const result = navigation.back();
        result.committed.catch(error => log.push('oldCommitted:' + error.name));
        result.finished.catch(error => log.push('oldFinished:' + error.name));
    "#,
    )
    .unwrap();
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval("frame.remove();").unwrap();
    assert!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .is_empty()
    );
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval("gates[0]();").unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([history.state, log])").unwrap(),
        r#"[2,["oldCommitted:AbortError","oldFinished:AbortError"]]"#
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval("gates[1]();").unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([history.state, log])").unwrap(),
        r#"[1,["oldCommitted:AbortError","oldFinished:AbortError","newCommitted","newFinished"]]"#
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .is_empty()
    );
}

#[tokio::test]
async fn history_traversal_canceled_precommit_callback_cannot_complete_successor() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://example.com/base", &loader);
    vm.eval(r#"
        history.replaceState(0, ''); history.pushState(1, '');
        globalThis.gates = []; globalThis.log = [];
        navigation.onnavigate = event => {
            if (event.navigationType === 'traverse') {
                event.intercept({precommitHandler: () => new Promise(resolve => gates.push(resolve))});
            }
        };
        const first = navigation.back();
        first.committed.catch(error => log.push('oldCommitted:' + error.name));
        first.finished.catch(error => log.push('oldFinished:' + error.name));
    "#).unwrap();
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval(
        r#"
        stop();
        const second = navigation.back();
        second.committed.then(() => log.push('newCommitted'));
        second.finished.then(() => log.push('newFinished'));
    "#,
    )
    .unwrap();
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        0
    );
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval("gates[0]();").unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([history.state, log])").unwrap(),
        r#"[1,["oldCommitted:AbortError","oldFinished:AbortError"]]"#
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval("gates[1]();").unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([history.state, log])").unwrap(),
        r#"[0,["oldCommitted:AbortError","oldFinished:AbortError","newCommitted","newFinished"]]"#
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        0
    );
}

#[tokio::test]
async fn history_traversal_detach_releases_pending_admission_and_ignores_late_callback() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://example.com/base", &loader);
    vm.eval(
        r#"
        globalThis.frame = document.createElement('iframe');
        (document.body || document.documentElement || document).appendChild(frame);
        globalThis.child = frame.contentWindow;
        child.document.open(); child.document.write('<body>child'); child.document.close();
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "child.document.readyState",
        "complete",
        "child document completion before traversal",
    )
    .await;
    vm.eval(
        r#"
        globalThis.log = [];
        child.history.replaceState(0, ''); history.replaceState(0, '');
        history.pushState(1, ''); child.history.pushState(1, '');
        navigation.onnavigate = event => event.intercept({
            precommitHandler: () => new Promise(resolve => globalThis.release = resolve)
        });
        const result = navigation.back();
        result.committed.catch(error => log.push('committed:' + error.name));
        result.finished.catch(error => log.push('finished:' + error.name));
    "#,
    )
    .unwrap();
    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        1
    );
    vm.eval("frame.remove();").unwrap();
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        0
    );
    assert_eq!(
        vm.eval("JSON.stringify(log)").unwrap(),
        r#"["committed:AbortError","finished:AbortError"]"#
    );
    vm.eval("release();").unwrap();
    assert_eq!(vm.eval("history.state").unwrap(), "1");
    assert_eq!(
        vm.eval("JSON.stringify(log)").unwrap(),
        r#"["committed:AbortError","finished:AbortError"]"#
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_history_traversal_admissions
            .len(),
        0
    );
}
