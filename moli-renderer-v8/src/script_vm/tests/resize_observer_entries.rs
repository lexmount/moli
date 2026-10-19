use super::*;

fn measurement_vm() -> StandaloneScriptVmHarness {
    let mut vm = new_storage_html_test_vm("https://resize-measurement.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(
        r#"
        for (const id of ['content', 'border', 'device']) {
            const target = document.createElement('div');
            target.id = id;
            target.style.cssText = 'width:80px;height:30px;padding:5px;border:2px solid;box-sizing:content-box';
            document.body.append(target);
        }
        window.deliveries=[];
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    vm
}

fn observe_in_current_turn<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let source = crate::util::v8str(
        scope,
        r#"
        window.observer = new ResizeObserver(entries => deliveries.push(entries.map(e =>
            [e.target.id, e.contentBoxSize[0].inlineSize, e.borderBoxSize[0].inlineSize]
        )));
        observer.observe(document.getElementById('content'));
        observer.observe(document.getElementById('border'), {box:'border-box'});
        observer.observe(document.getElementById('device'), {box:'device-pixel-content-box'});
        observer
        "#,
    );
    let value = v8::Script::compile(scope, source, None)
        .and_then(|script| crate::script_execution::execute_compiled_script(scope, script))
        .expect("register ResizeObserver without completing the current JS turn");
    v8::Local::<v8::Object>::try_from(value).unwrap()
}

#[test]
fn registered_resize_snapshots_preserve_box_arrays_and_dimensions() {
    let mut vm = measurement_vm();
    vm.eval(
        r###"
        globalThis.node = document.getElementById('content');
        const observer = new ResizeObserver(() => {});
        observer.observe(node);
        globalThis.record = observer.takeRecords()[0];
        globalThis.box = record.contentBoxSize[0];
        globalThis.entryView = new Proxy(record, {});
        void (globalThis.boxView = new Proxy(box, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["entryView", "boxView"]);
    let result = vm.eval(r###"(() => {
        node.style.width = '120px';
        if (entryView.target !== node || entryView.contentRect !== record.contentRect) return 'entry';
        if (entryView.contentBoxSize !== record.contentBoxSize || entryView.contentBoxSize[0] !== box) return 'identity';
        if (boxView.inlineSize !== 80 || boxView.blockSize !== 30) return 'size';
        if (entryView.borderBoxSize[0].inlineSize !== 94) return 'border';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn resize_observer_replaces_changed_boxes_at_the_end_and_ignores_duplicates() {
    let mut vm = measurement_vm();
    vm.eval(r#"
        const first = document.getElementById('content');
        const second = document.getElementById('border');
        const observer = new ResizeObserver(entries => deliveries.push(entries.map(e => e.target.id)));
        observer.observe(first);
        observer.observe(second);
        observer.observe(first, {box: 'border-box'});
        observer.observe(second, {box: 'content-box'});
    "#).unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(deliveries)").unwrap(),
        r#"[["border","content"]]"#
    );
    vm.eval("observer.observe(first, {box: 'border-box'})")
        .unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(deliveries)").unwrap(),
        r#"[["border","content"]]"#
    );
}

#[test]
fn resize_observer_sampling_does_not_consume_pending_delivery() {
    let mut vm = measurement_vm();
    let builds = vm.layout_pass_observability_for_test().1;
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let observer = observe_in_current_turn(scope);
        let expected = vec![(80.0, 30.0), (94.0, 44.0), (80.0, 30.0)];
        for _ in 0..2 {
            assert_eq!(
                crate::context_bootstrap::resize_observer_measurements_for_test(
                    scope,
                    observer,
                    &[],
                )?,
                expected,
                "gather must leave observations active until broadcast"
            );
        }
        Ok(())
    })
    .unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(deliveries)").unwrap(),
        r#"[[["content",80,94],["border",80,94],["device",80,94]]]"#,
        "native sampling must not consume the pending legacy callback"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    assert_eq!(vm.eval("observer.takeRecords().length").unwrap(), "0");
}

#[test]
fn resize_observer_reporting_commits_only_selected_measurements() {
    let mut vm = measurement_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let observer = observe_in_current_turn(scope);
        assert_eq!(
            crate::context_bootstrap::resize_observer_measurements_for_test(scope, observer, &[1])?,
            vec![(80.0, 30.0), (94.0, 44.0), (80.0, 30.0)]
        );
        assert_eq!(
            crate::context_bootstrap::resize_observer_measurements_for_test(scope, observer, &[])?,
            vec![(80.0, 30.0), (80.0, 30.0)],
            "unbroadcast observations must remain active"
        );
        Ok(())
    })
    .unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(deliveries)").unwrap(),
        r#"[[["content",80,94],["device",80,94]]]"#
    );
    assert_eq!(vm.eval("observer.takeRecords().length").unwrap(), "0");
}

#[test]
fn realtime_ro_sampling_does_not_treat_missing_snapshot_as_removed_boxes() {
    let mut vm = measurement_vm();
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval("void document.getElementById('content').offsetWidth")
        .unwrap();
    vm.with_default_context_scope(|scope, host_ptr| {
        let observer = observe_in_current_turn(scope);
        let host = unsafe { &*host_ptr };
        let sources = ["content", "border", "device"]
            .into_iter()
            .map(|id| host.dom_host().element_handle_by_id(id).unwrap())
            .collect();
        let _sampling =
            crate::observer_runtime::begin_realtime_resize_observer_sampling(host, sources)?;
        assert_eq!(
            crate::context_bootstrap::resize_observer_measurements_for_test(scope, observer, &[])?,
            vec![(80.0, 30.0), (94.0, 44.0), (80.0, 30.0)]
        );
        host.reset_document_layout_state();
        assert!(matches!(
            crate::context_bootstrap::resize_observer_measurements_for_test(scope, observer, &[]),
            Err(moli_layout::LayoutError::NoLayoutSnapshot)
        ));
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("JSON.stringify(deliveries)").unwrap(), "[]");
}

// These projection tests isolate sampling from the rendering task's layout
// publication. Only already-published geometry may be queried by a broadcast.
fn broadcast_published_resize_observations(vm: &mut StandaloneScriptVmHarness) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let host = unsafe { &*host_ptr };
        let dispatch = crate::native_bridge::OwnerDispatchScope::Top;
        let target = host
            .current_window_document_task_target_for_dispatch_scope(dispatch)
            .unwrap();
        let owner = host
            .current_window_execution_context_owner(dispatch)
            .unwrap();
        crate::context_bootstrap::broadcast_document_resize_observers(
            scope, host_ptr, target, owner, 0,
        )?;
        Ok(())
    })
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn resize_observer_entries_preserve_webidl_snapshots_and_callback_realms() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://resize-entries.test/");
    let count: usize = vm
        .eval(include_str!(
            "../../../tests/fixtures/resize-observer-entry-webidl.js"
        ))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(count, 12);
    for index in 0..count {
        let name = vm
            .eval(&format!("__resizeEntryChecks.start({index})"))
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(__resizeEntryChecks.result !== null)",
            "true",
            &name,
        )
        .await;
        let result = vm.eval("__resizeEntryChecks.result").unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(result["total"].as_u64().unwrap() > 0, "{name}");
        assert_eq!(result["failures"], serde_json::json!([]), "{name}");
    }
}

#[test]
fn ondemand_ro_uses_published_css_box_axes_and_unzoomed_dimensions() {
    let mut vm = new_storage_html_test_vm("https://resize-published-axis.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r#"
        document.body.innerHTML='<div id=target style="display:block;width:50px;height:100px;padding:0;border:2px solid;box-sizing:content-box;writing-mode:vertical-lr;zoom:2"></div>';
        window.samples=[];
    "#).unwrap();
    refresh_layout_for_test(&mut vm);
    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval(
        r#"
        window.observer=new ResizeObserver(entries=>samples.push(...entries.map(e=>[
            e.contentRect.width,e.contentRect.height,
            e.contentBoxSize[0].inlineSize,e.contentBoxSize[0].blockSize,
            e.borderBoxSize[0].inlineSize,e.borderBoxSize[0].blockSize
        ])));
        observer.observe(target);
    "#,
    )
    .unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(samples)").unwrap(),
        "[[50,100,100,50,104,54]]"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);

    vm.eval("target.style.writingMode='horizontal-tb'").unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(samples)").unwrap(),
        "[[50,100,100,50,104,54]]",
        "Lazy must continue sampling the axes frozen with its previous layout"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    refresh_layout_for_test(&mut vm);
    let builds = vm.layout_pass_observability_for_test().1;
    // Publishing a snapshot is not itself a legacy RO scheduling operation.
    // This mutation schedules its existing check without requesting layout.
    vm.eval("target.setAttribute('data-resample','yes')")
        .unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(samples)").unwrap(),
        "[[50,100,100,50,104,54],[50,100,50,100,54,104]]"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    assert_eq!(
        vm.layout_pass_observability_for_test()
            .3
            .unwrap()
            .paint_operation_count,
        0
    );
}

#[test]
fn real_ro_css_box_projection_excludes_non_replaced_inline_fragments() {
    let mut vm = new_storage_html_test_vm("https://resize-css-box-kind.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r#"
        document.body.innerHTML='<span id=inline style="padding:0;border:2px solid">text</span><span id=atomic style="display:inline-block;width:50px;height:100px;padding:0;border:2px solid;box-sizing:content-box;writing-mode:vertical-lr"></span>';
        window.samples=[];
    "#).unwrap();
    refresh_layout_for_test(&mut vm);
    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval(
        r#"
        window.observer=new ResizeObserver(entries=>samples.push(...entries.map(e=>[
            e.target.id,e.contentRect.width,e.contentRect.height,
            e.contentBoxSize[0].inlineSize,e.contentBoxSize[0].blockSize,
            e.borderBoxSize[0].inlineSize,e.borderBoxSize[0].blockSize
        ])));
        observer.observe(document.getElementById('inline'));
        observer.observe(document.getElementById('atomic'));
    "#,
    )
    .unwrap();
    broadcast_published_resize_observations(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(samples)").unwrap(),
        r#"[["inline",0,0,0,0,0,0],["atomic",50,100,100,50,104,54]]"#,
        "a non-replaced inline's CSSOM fragment union is not an RO CSS box"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
}

#[test]
fn registered_resize_observer_uses_the_same_observed_and_pending_targets() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const item = document.body.appendChild(document.createElement('div'));
        const observer = new ResizeObserver(() => {});
        globalThis.resizeView = new Proxy(observer, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["resizeView"]);
    let result = vm
        .eval(
            r###"(() => {
        resizeView.observe(item);
        observer.observe(item, {box: 'border-box'});
        resizeView.unobserve(item);
        if (observer.takeRecords().length !== 0) return 'unobserve';
        observer.observe(item);
        resizeView.disconnect();
        if (resizeView.takeRecords().length !== 0 || observer.takeRecords().length !== 0)
            return 'disconnect';
        try {
            ResizeObserver.prototype.observe.call({}, item);
            return 'incompatible receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test(flavor = "current_thread")]
async fn resize_observer_uses_constructor_order_and_disconnect_cancels_active_delivery() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://resize-registration-order.test/");
    vm.eval(
        r#"
const target = document.body.appendChild(document.createElement('div'));
target.style.cssText = 'width:10px;height:10px';
globalThis.log = [];
const first = new ResizeObserver(() => {
  log.push('first');
  last.disconnect();
  first.disconnect();
});
const second = new ResizeObserver(() => {
  log.push('second');
  second.disconnect();
});
const last = new ResizeObserver(() => log.push('last'));
last.observe(target);
second.observe(target);
first.observe(target);
first.disconnect();
first.observe(target);
"#,
    )
    .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("log.join('|')").unwrap(), "first|second");
}

#[tokio::test(flavor = "current_thread")]
async fn resize_observers_keep_constructor_order_across_cancellation_and_reentry() {
    use moli_page_types::LayoutPolicy;
    for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = new_storage_page_task_executor_test_vm("https://resize-rendering-order.test/");
        vm.set_layout_policy(policy);
        vm.eval(
            r#"
            const target = document.body.appendChild(document.createElement('div'));
            target.style.cssText = 'width:10px;height:10px';
            const log = [];
            let reentered = false;
            const first = new ResizeObserver(() => {
                log.push('first');
                first.disconnect();
                if (!reentered) { reentered = true; first.observe(target); }
            });
            const second = new ResizeObserver(() => log.push('second'));
            const last = new ResizeObserver(() => log.push('last'));
        "#,
        )
        .unwrap();
        if policy.uses_real_layout() {
            vm.publish_layout_for_test().unwrap();
        }
        vm.eval(
            r#"
            second.observe(target);
            Promise.resolve().then(() => log.push('gap'));
            first.observe(target);
            first.disconnect();
            first.observe(target);
            Promise.resolve().then(() => log.push('end'));
        "#,
        )
        .unwrap();
        assert_eq!(vm.eval("log.join('|')").unwrap(), "gap|end");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("log.join('|')").unwrap(),
            "gap|end|first|second|first",
            "{policy:?}"
        );
        vm.eval(
            r#"
            log.length = 0;
            second.disconnect();
            second.observe(target);
            second.unobserve(target);
            Promise.resolve().then(() => log.push('gap'));
            last.observe(target);
        "#,
        )
        .unwrap();
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(vm.eval("log.join('|')").unwrap(), "gap|last", "{policy:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn resize_observers_keep_an_active_wrapper_alive_until_the_last_unobserve() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://resize-observer-lifetime.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let common = std::rc::Rc::clone(&vm._context_host.borrow().common);
    vm.eval(
        r#"
        const target = document.body.appendChild(document.createElement('div'));
        target.style.cssText = 'width:80px;height:30px';
        const deliveries = [];
        new ResizeObserver(([entry], self) => {
            deliveries.push(entry.contentRect.width);
            if (deliveries.length === 2) self.unobserve(target);
        }).observe(target);
    "#,
    )
    .unwrap();
    vm.renderer_document_isolate_ops()
        .collect_renderer_document_isolate_garbage()
        .unwrap();
    assert_eq!(common.callbacks.len(), 1);
    vm.publish_layout_for_test().unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    vm.eval("target.style.width = '120px'").unwrap();
    vm.publish_layout_for_test().unwrap();
    vm.eval("target.setAttribute('data-resample','yes')")
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("deliveries.join('|')").unwrap(), "80|120");
    vm.renderer_document_isolate_ops()
        .collect_renderer_document_isolate_garbage()
        .unwrap();
    assert_eq!(common.callbacks.len(), 0);
}
