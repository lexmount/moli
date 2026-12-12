use super::realtime_opportunity::run_opportunity;
use super::*;
use moli_page_types::{DocumentActivity, LayoutPolicy};

fn realtime_page(loader: &crate::network::ResourceRequestClient) -> PageVm {
    let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
        loader,
        Url::parse("https://example.com/realtime-raf").unwrap(),
    );
    page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
    page
}

#[test]
fn realtime_fullscreen_errors_run_after_animations_and_before_animation_frames() {
    run_page_vm_large_stack_async_test("realtime-fullscreen-error", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval(
                r#"
            globalThis.order = [];
            document.onfullscreenerror = () => {
                order.push('fullscreen');
                setTimeout(() => order.push('timer'), 0);
                requestAnimationFrame(() => order.push('frame'));
            };
            requestAnimationFrame(() => {
                document.createElement('div').requestFullscreen()
                    .catch(error => order.push(error.name));
                document.head.appendChild(document.createElement('style')).textContent =
                    '@keyframes move {from {left:0px} to {left:10px}} #moving {position:relative;animation:move 1s linear}';
                document.body.innerHTML = '<div id="moving"></div>';
                document.getElementById('moving')
                    .addEventListener('animationstart', () => order.push('animation'));
            });
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("order.join('|')").unwrap(), "TypeError");
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "TypeError|animation|fullscreen|frame"
        );
        assert!(page.vm().next_timeout_deadline().is_some());
    });
}

#[test]
fn realtime_raf_batches_callbacks_and_checkpoints_without_timer_or_extra_layout() {
    run_page_vm_large_stack_async_test("realtime-raf-batch", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        let passes = page.vm().layout_pass_observability_for_test().1;
        page.vm_mut()
            .eval(
                r#"
            window.order = []; window.timestamps = [];
            requestAnimationFrame(t => {
                order.push('first'); timestamps.push(t);
                cancelAnimationFrame(cancelled);
                requestAnimationFrame(() => order.push('nested'));
                Promise.resolve().then(() => {
                    order.push('microtask'); cancelAnimationFrame(microCancelled);
                    requestAnimationFrame(() => order.push('micro-nested'));
                });
            });
            window.cancelled = requestAnimationFrame(() => order.push('cancelled'));
            window.microCancelled = requestAnimationFrame(() => order.push('micro-cancelled'));
            requestAnimationFrame(t => { order.push('last'); timestamps.push(t); });
        "#,
            )
            .unwrap();
        assert!(page.vm().next_timeout_deadline().is_none());
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("JSON.stringify([order,timestamps[0]===timestamps[1],Number.isFinite(timestamps[0])])").unwrap(), "[[\"first\",\"microtask\",\"last\"],true,true]");
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "first|microtask|last|nested|micro-nested"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_writes_and_microtasks_are_consumed_by_the_same_layout_phase() {
    run_page_vm_large_stack_async_test("realtime-raf-layout", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<div id=target style=width:100px;height:10px></div>'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let passes = page.vm().layout_pass_observability_for_test().1;
        page.vm_mut().eval("requestAnimationFrame(()=>{target.style.width='200px';Promise.resolve().then(()=>target.style.width='300px')})").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "300"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        assert_eq!(
            page.vm()
                .layout_pass_observability_for_test()
                .3
                .unwrap()
                .paint_operation_count,
            0
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut().eval("requestAnimationFrame(()=>{target.style.width='400px';window.inCallback=target.offsetWidth})").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(inCallback)").unwrap(), "400");
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 2);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_cancellation_preserves_source_demand_and_timer_namespaces() {
    run_page_vm_large_stack_async_test("realtime-raf-cancel", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval("window.calls=0;window.timer=setTimeout(()=>calls+=100,5000);window.raf=requestAnimationFrame(()=>calls++);cancelAnimationFrame(raf)").unwrap();
        assert!(
            page.vm().next_timeout_deadline().is_some(),
            "rAF cancellation cannot remove a Window timer"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut().eval("clearTimeout(timer);window.raf=requestAnimationFrame(()=>calls++);clearTimeout(raf)").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "1");
        page.vm_mut().eval("document.body.style.width='250px';const id=requestAnimationFrame(()=>calls++);cancelAnimationFrame(id)").unwrap();
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_some(),
            "cancelling the final callback must preserve unconsumed source changes"
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([calls,document.body.offsetWidth])")
                .unwrap(),
            "[1,250]"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_uses_native_time_origin_and_reports_exceptions_before_continuing() {
    run_page_vm_large_stack_async_test("realtime-raf-errors-clock", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval(r#"
            window.order=[]; window.times=[];
            window.onerror=() => { order.push('error'); return true; };
            Object.defineProperty(window,'performance',{configurable:true,get(){throw Error('public performance was read')}});
            Date.now=()=>{throw Error('Date.now was read')};
            requestAnimationFrame(t=>{times.push(t); order.push('throw');Promise.resolve().then(()=>order.push('microtask'));throw Error('frame failure')});
            requestAnimationFrame(t=>{times.push(t); order.push('next')});
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("JSON.stringify([order,times.length,times[0]===times[1],Number.isFinite(times[0])])").unwrap(), "[[\"throw\",\"error\",\"microtask\",\"next\"],2,true,true]");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_child_stage_uses_document_order_and_target_window_time() {
    run_page_vm_large_stack_async_test("realtime-raf-child-order", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval("document.body.innerHTML='<iframe id=first></iframe><iframe id=second></iframe>';window.order=[];window.epochs=[]").unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "first").unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "second").unwrap();
        page.vm_mut().eval(r#"
            window.child=first.contentWindow; window.other=second.contentWindow;
            window.parentOrigin=performance.timeOrigin; window.childOrigin=child.performance.timeOrigin;
            child.requestAnimationFrame(child.Function('t',"parent.order.push('child');parent.epochs.push(t+performance.timeOrigin);requestAnimationFrame(()=>parent.order.push('child-nested'))"));
            other.requestAnimationFrame(other.Function('t',"parent.order.push('other')"));
            requestAnimationFrame(t=>{
                order.push('parent'); epochs.push(t+parentOrigin);
                child.requestAnimationFrame(function(t){order.push(this===window?'borrowed-parent-realm':'wrong-realm');epochs.push(t+childOrigin)});
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "parent|child|borrowed-parent-realm|other"
        );
        assert_eq!(
            page.vm_mut()
                .eval("String(Math.max(...epochs)-Math.min(...epochs)<0.11)")
                .unwrap(),
            "true"
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "parent|child|borrowed-parent-realm|other|child-nested"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_retirement_removes_target_and_callback_realms() {
    run_page_vm_large_stack_async_test("realtime-raf-retirement", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<iframe id=frame></iframe>';window.order=[]")
            .unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut()
            .eval(
                r#"
            window.child=frame.contentWindow;
            requestAnimationFrame(child.Function("parent.order.push('retired-callback-realm')"));
            child.requestAnimationFrame(()=>order.push('retired-target'));
            requestAnimationFrame(()=>order.push('live'));
            frame.remove();
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("order.join('|')").unwrap(), "live");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_document_open_keeps_cancellation_and_defers_new_callbacks() {
    run_page_vm_large_stack_async_test("realtime-raf-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            window.order=[];
            requestAnimationFrame(()=>{
                order.push('old-first');
                Promise.resolve().then(()=>{
                    document.open();document.write('<!doctype html><body>new</body>');document.close();
                    window.newHandle=requestAnimationFrame(()=>order.push('new'));
                    cancelAnimationFrame(oldHandle);
                });
            });
            window.oldHandle=requestAnimationFrame(()=>order.push('old-second'));
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("order.join('|')").unwrap(), "old-first");
        assert_eq!(
            page.vm_mut().eval("String(newHandle>oldHandle)").unwrap(),
            "true"
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "old-first|new"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_handle_conversion_can_rewrite_the_same_document_and_cancel_a_new_callback() {
    run_page_vm_large_stack_async_test("realtime-raf-receiver", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval(
                r#"
            window.order=[];
            requestAnimationFrame(()=>order.push('old'));
            cancelAnimationFrame({valueOf(){
                document.open();document.write('<!doctype html><body>new</body>');document.close();
                return requestAnimationFrame(()=>order.push('new'));
            }});
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("order.join('|')").unwrap(), "old");
        assert_eq!(
            page.vm_mut()
                .eval("try{requestAnimationFrame.call({},()=>{});'wrong'}catch(e){e.name}")
                .unwrap(),
            "TypeError"
        );
        assert_eq!(
            page.vm_mut()
                .eval("try{cancelAnimationFrame();'wrong'}catch(e){e.name}")
                .unwrap(),
            "TypeError"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_hidden_or_script_disabled_page_keeps_demand_without_polling() {
    run_page_vm_large_stack_async_test("realtime-raf-suspended", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval("window.calls=0;requestAnimationFrame(()=>calls++)")
            .unwrap();
        page.vm_mut()
            .set_document_activity_for_bootstrap(DocumentActivity::new(false, false));
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut()
            .eval("document.body.style.width='190px';requestAnimationFrame(()=>calls++)")
            .unwrap();
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut()
            .set_document_activity_for_bootstrap(DocumentActivity::default());
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([calls,document.body.offsetWidth])")
                .unwrap(),
            "[2,190]"
        );
        page.vm_mut()
            .eval("requestAnimationFrame(()=>calls++)")
            .unwrap();
        page.vm_mut().set_script_execution_disabled(true);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut().set_script_execution_disabled(false);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "3");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_watchdog_failure_settles_running_state_and_allows_explicit_recovery() {
    run_page_vm_large_stack_async_test("realtime-raf-watchdog", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval("window.calls=0;requestAnimationFrame(()=>{while(true){}});requestAnimationFrame(()=>calls++)").unwrap();
        let budget = crate::v8_execution_watchdog::V8ExecutionWatchdog::override_timeout_for_test(
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::LifecycleEvent,
            Duration::from_millis(100),
        );
        let error = run_opportunity(&mut page, &loader).await.unwrap_err();
        drop(budget);
        assert!(
            error
                .to_string()
                .contains("animation frame callback exceeded 100ms and was terminated"),
            "{error}"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut()
            .eval("requestAnimationFrame(()=>calls++)")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "2");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn legacy_raf_keeps_its_timer_registration_and_cancellation_routes() {
    run_page_vm_large_stack_async_test("legacy-raf-timers", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/legacy-raf").unwrap(),
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut()
                .eval("window.raf=requestAnimationFrame(()=>{})")
                .unwrap();
            assert!(page.vm().next_timeout_deadline().is_some());
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
            page.vm_mut().eval("cancelAnimationFrame(raf)").unwrap();
            assert!(page.vm().next_timeout_deadline().is_none());
        }
    });
}

#[test]
fn realtime_raf_document_replacement_cannot_reenter_a_running_opportunity() {
    run_page_vm_large_stack_async_test("realtime-raf-no-reentry", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        let task = page.current_realtime_rendering_opportunity().unwrap();
        let target = task.owner().target().generation().unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert!(
            host.borrow()
                .begin_realtime_rendering_opportunity(task.task_id(), target)
                .unwrap()
        );
        page.vm_mut().eval("document.open();document.write('<!doctype html><body>new</body>');document.close();window.called=false;requestAnimationFrame(()=>called=true)").unwrap();
        assert!(
            page.current_realtime_rendering_opportunity().is_none(),
            "new owner must wait for the old body to unwind"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        host.borrow()
            .finish_realtime_rendering_opportunity(task.task_id(), target, true);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(called)").unwrap(), "true");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_hidden_child_document_open_preserves_callbacks_without_polling() {
    run_page_vm_large_stack_async_test("realtime-raf-hidden-rewrite", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<iframe id=frame></iframe>';window.order=[]")
            .unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .set_document_activity_for_bootstrap(DocumentActivity::new(false, false));
        page.vm_mut().eval("window.child=frame.contentWindow;child.requestAnimationFrame(()=>order.push('first'));child.requestAnimationFrame(()=>order.push('second'))").unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 2);
        page.vm_mut().eval("child.document.open();child.document.write('<!doctype html><body>new</body>');child.document.close()").unwrap();
        assert_eq!(
            host.borrow().realtime_animation_frame_count_for_test(),
            2,
            "document.open preserves the associated Document's callback map"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut()
            .set_document_activity_for_bootstrap(DocumentActivity::default());
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "first|second"
        );
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 0);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[cfg(feature = "devtools")]
#[test]
fn realtime_raf_isolated_realm_retirement_preserves_default_world_callbacks() {
    run_page_vm_large_stack_async_test("realtime-raf-isolated-retirement", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        let session = moli_page_types::DevToolsSessionKey::from_wire_session_id(Some(
            "realtime-raf-isolated",
        ));
        let context = page
            .vm_mut()
            .ensure_isolated_world_for_owner(Some(&session), "raf-realm", false)
            .unwrap();
        page.vm_mut()
            .exec_in_execution_context(
                context,
                "requestAnimationFrame(()=>document.body.dataset.retired='called')",
            )
            .unwrap();
        page.vm_mut()
            .eval("window.called=false;requestAnimationFrame(()=>called=true)")
            .unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 2);
        assert!(
            page.vm_mut()
                .detach_runtime_inspector_session(Some("realtime-raf-isolated"))
        );
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 1);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([called,document.body.dataset.retired===undefined])")
                .unwrap(),
            "[true,true]"
        );
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 0);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_reports_to_callback_realm_instead_of_target_window() {
    run_page_vm_large_stack_async_test("realtime-raf-child-error", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<iframe id=frame></iframe>';window.order=[]")
            .unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        // Settle the initial child viewport notifications before testing rAF.
        page.vm_mut()
            .eval("frame.contentWindow.innerWidth")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval(r#"
            window.child=frame.contentWindow;
            window.onerror=()=>{order.push('wrong-parent-error');return true};
            child.onerror=child.Function("parent.order.push('child-error');return true");
            requestAnimationFrame(child.Function("parent.order.push('throw');Promise.resolve().then(()=>parent.order.push('child-microtask'));throw Error('child frame failure')"));
            requestAnimationFrame(()=>order.push('next'));
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("order.join('|')").unwrap(),
            "throw|child-error|child-microtask|next"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[cfg(feature = "devtools")]
#[test]
fn realtime_raf_from_isolated_child_uses_its_window_and_becomes_idle() {
    run_page_vm_large_stack_async_test("realtime-raf-isolated-child", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<iframe id=frame></iframe>'")
            .unwrap();
        let child = page.vm().element_handle_by_id_for_test("frame").unwrap();
        let frame_id = page
            .vm()
            .child_browsing_context_frame_id_by_owner_node_id(child)
            .unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let child_scope = crate::native_bridge::OwnerDispatchScope::Child(child);
        assert!(
            host.borrow()
                .current_registered_window_execution_context_identity(child_scope)
                .is_none()
        );
        let context = page
            .create_isolated_world_for_frame(&frame_id, "raf-only-child", false)
            .unwrap();
        // Isolated bootstrap shares History with the default Window and
        // materializes its binding even before the first isolated script.
        // rAF must nevertheless retain and invoke the isolated callback Realm.
        let default_identity = host
            .borrow()
            .current_registered_window_execution_context_identity(child_scope)
            .expect("isolated bootstrap installs the default Window binding");
        page.vm_mut()
            .exec_in_execution_context(
                context,
                r#"
            window.frameTimes=[];
            window.callbackThis=[];
            requestAnimationFrame(t=>{
                frameTimes.push(t);
                callbackThis.push(this===window);
                document.body.dataset.raf='ran';
                requestAnimationFrame(t=>frameTimes.push(t));
            });
        "#,
            )
            .unwrap();
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 1);
        run_opportunity(&mut page, &loader).await.unwrap();
        let first = page
            .evaluate_expression_in_execution_context_with_await(
                context,
                "JSON.stringify([frameTimes.length,Number.isFinite(frameTimes[0]),document.body.dataset.raf,callbackThis[0]])",
                false,
            )
            .unwrap();
        assert_eq!(first["value"], serde_json::json!("[1,true,\"ran\",true]"));
        run_opportunity(&mut page, &loader).await.unwrap();
        let second = page
            .evaluate_expression_in_execution_context_with_await(
                context,
                "JSON.stringify([frameTimes.length,frameTimes[1]>=frameTimes[0]])",
                false,
            )
            .unwrap();
        assert_eq!(second["value"], serde_json::json!("[2,true]"));
        assert_eq!(
            host.borrow()
                .current_registered_window_execution_context_identity(child_scope),
            Some(default_identity),
            "running isolated callbacks must retain the same default Window binding"
        );
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 0);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_document_open_preserves_the_current_batch_and_published_layout() {
    run_page_vm_large_stack_async_test("realtime-raf-document-open-batch", || async move {
        for from_microtask in [false, true] {
            let loader =
                crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
            let mut page = realtime_page(&loader);
            run_opportunity(&mut page, &loader).await.unwrap();
            let builds = page.vm().layout_pass_observability_for_test().1;
            page.vm_mut().eval(&format!(r#"
                window.order=[];window.times=[];
                requestAnimationFrame(t=>{{
                    order.push('first');times.push(t);
                    function rewrite(){{
                        document.open();
                        document.write('<!doctype html><body><div id=target style="width:240px;height:10px"></div></body>');
                        document.close();
                        window.newHandle=requestAnimationFrame(t=>{{order.push('nested');times.push(t)}});
                    }}
                    if({from_microtask}) Promise.resolve().then(rewrite); else rewrite();
                }});
                window.oldHandle=requestAnimationFrame(t=>{{order.push('registered');times.push(t)}});
            "#)).unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm().layout_pass_observability_for_test().1,
                builds + 1,
                "the rewritten document must finish layout in this frame before any follow-up getter"
            );
            assert_eq!(
                page.vm_mut().eval("JSON.stringify([order,times[0]===times[1],newHandle>oldHandle,target.offsetWidth])").unwrap(),
                r#"[["first","registered"],true,true,240]"#,
                "document.open preserves its Window's current keys and timestamp; microtask={from_microtask}"
            );
            assert_eq!(page.vm().layout_pass_observability_for_test().1, builds + 1);
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut()
                    .eval("JSON.stringify([order,times[2]>=times[1]])")
                    .unwrap(),
                r#"[["first","registered","nested"],true]"#
            );
            assert_eq!(page.vm().layout_pass_observability_for_test().1, builds + 1);
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
        }
    });
}

#[test]
fn realtime_raf_child_rewrite_before_and_during_its_stage_preserves_the_batch() {
    run_page_vm_large_stack_async_test("realtime-raf-child-rewrite-batch", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval("document.body.innerHTML='<iframe id=frame></iframe>';window.order=[];window.times=[]").unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut().eval(r#"
            window.child=frame.contentWindow;
            child.requestAnimationFrame(t=>{
                order.push('child-first');times.push(t);
                child.document.open();child.document.write('<!doctype html><body>twice</body>');child.document.close();
                child.requestAnimationFrame(t=>{order.push('nested');times.push(t)});
            });
            child.requestAnimationFrame(t=>{order.push('child-second');times.push(t)});
            requestAnimationFrame(()=>{
                order.push('parent');
                child.document.open();child.document.write('<!doctype html><body>once</body>');child.document.close();
                child.requestAnimationFrame(t=>{order.push('before-child-stage');times.push(t)});
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([order,times[0]===times[1]&&times[1]===times[2]])")
                .unwrap(),
            r#"[["parent","child-first","child-second","before-child-stage"],true]"#
        );
        let builds = page.vm().layout_pass_observability_for_test().1;
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([order,times[3]>=times[2]])")
                .unwrap(),
            r#"[["parent","child-first","child-second","before-child-stage","nested"],true]"#
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_hidden_child_detach_releases_target_and_callback_roots() {
    run_page_vm_large_stack_async_test("realtime-raf-hidden-detach", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<iframe id=frame></iframe>';window.order=[]")
            .unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .set_document_activity_for_bootstrap(DocumentActivity::new(false, false));
        page.vm_mut()
            .eval(
                r#"
            window.child=frame.contentWindow;
            child.requestAnimationFrame(()=>order.push('retired-target'));
            requestAnimationFrame(child.Function("parent.order.push('retired-realm')"));
        "#,
            )
            .unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert_eq!(host.borrow().realtime_animation_frame_count_for_test(), 2);
        page.vm_mut().eval("frame.remove()").unwrap();
        assert_eq!(
            host.borrow().realtime_animation_frame_count_for_test(),
            0,
            "retired Window roots must not wait for a visible frame to be released"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut()
            .set_document_activity_for_bootstrap(DocumentActivity::default());
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(order.length)").unwrap(), "0");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_handle_conversion_cannot_redirect_a_retired_window_receiver() {
    run_page_vm_large_stack_async_test("realtime-raf-retired-receiver", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval("document.body.innerHTML='<iframe id=frame></iframe>';window.order=[]")
            .unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut()
            .eval(
                r#"
            window.child=frame.contentWindow;
            child.requestAnimationFrame(()=>order.push('retired'));
            child.cancelAnimationFrame({valueOf(){
                frame.remove();
                return requestAnimationFrame(()=>order.push('parent'));
            }});
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("order.join('|')").unwrap(), "parent");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_raf_document_open_preserves_isolated_realm_callbacks_and_followups() {
    run_page_vm_large_stack_async_test("realtime-raf-rewrite-isolated", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        let session =
            moli_page_types::DevToolsSessionKey::from_wire_session_id(Some("raf-rewrite-isolated"));
        let context = page
            .vm_mut()
            .ensure_isolated_world_for_owner(Some(&session), "raf-rewrite-world", false)
            .unwrap();
        page.vm_mut().eval("requestAnimationFrame(()=>{document.open();document.write('<!doctype html><body>new</body>');document.close()})").unwrap();
        page.vm_mut()
            .exec_in_execution_context(
                context,
                r#"
            globalThis.calls=0;
            requestAnimationFrame(()=>{
                document.body.dataset.isolated=String(++calls);
                requestAnimationFrame(()=>{document.body.dataset.isolated=String(++calls)});
            });
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("document.body.dataset.isolated")
                .unwrap(),
            "1"
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("document.body.dataset.isolated")
                .unwrap(),
            "2"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}
