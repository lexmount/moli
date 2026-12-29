use super::realtime_opportunity::run_opportunity;
use super::*;
use moli_page_types::{DocumentActivity, LayoutPolicy};

const POLICIES: [LayoutPolicy; 3] = [
    LayoutPolicy::Mock,
    LayoutPolicy::Lazy,
    LayoutPolicy::Realtime,
];

pub(super) async fn run_rendering_update(
    page: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
) -> anyhow::Result<bool> {
    if page
        .next_rendering_opportunity_deadline_for_test()
        .is_none()
    {
        return Ok(false);
    }
    run_opportunity(page, loader).await?;
    Ok(true)
}

pub(super) async fn drain_rendering_updates(
    page: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
) {
    for _ in 0..4 {
        if !run_rendering_update(page, loader).await.unwrap() {
            return;
        }
    }
    panic!(
        "rendering events must settle: {:?}",
        page.vm().layout_policy()
    );
}

async fn document_events_page(
    loader: &crate::network::ResourceRequestClient,
    policy: LayoutPolicy,
) -> PageVm {
    let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
        loader,
        Url::parse("https://example.com/document-events").unwrap(),
    );
    page.vm_mut().set_layout_policy(policy);
    drain_rendering_updates(&mut page, loader).await;
    page
}

#[test]
fn fullscreen_pending_errors_survive_document_open() {
    run_page_vm_large_stack_async_test("fullscreen-pending-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            let retired = page.vm().current_main_document_task_owner().unwrap();
            page.vm_mut()
                .eval(
                    r#"
                const originalDocument = document;
                const requested = document.body.appendChild(document.createElement('div'));
                globalThis.events = [];
                document.onfullscreenerror = () => events.push('old handler');
                requested.requestFullscreen().catch(error => globalThis.rejection = error.name);
            "#,
                )
                .unwrap();
            assert_eq!(
                page.vm_mut()
                    .eval("[rejection, events.length].join('|')")
                    .unwrap(),
                "TypeError|0",
                "{policy:?}"
            );
            page.vm_mut()
                .eval(
                    r#"
                document.open();
                document.write('<!doctype html><body>replacement</body>');
                document.close();
                document.onfullscreenerror = event => {
                    events.push(event.target === originalDocument && !requested.isConnected
                        && event.isTrusted ? 'document' : 'unexpected');
                };
            "#,
                )
                .unwrap();
            assert_ne!(page.vm().current_main_document_task_owner(), Some(retired));
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "document",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn fullscreen_rebinding_keeps_first_request_order_and_deduplication() {
    run_page_vm_large_stack_async_test("fullscreen-repeat-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.events = [];
                const first = document.createElement('div');
                const second = document.createElement('span');
                const request = element => element.requestFullscreen().catch(() => {});
                const replace = () => {
                    document.open();
                    document.write('<!doctype html><body>replacement</body>');
                    document.close();
                };
                request(first);
                replace();
                request(second);
                request(first);
                replace();
                document.body.append(first, second);
                document.onfullscreenerror = e => events.push(e.target.localName);
                request(second);
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "div|span",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn fullscreen_error_batch_continues_after_handler_document_open() {
    run_page_vm_large_stack_async_test("fullscreen-handler-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval(
                    r#"
                const first = document.body.appendChild(document.createElement('div'));
                const second = document.body.appendChild(document.createElement('div'));
                const later = document.createElement('div');
                globalThis.events = [];
                document.onfullscreenerror = event => {
                    events.push(event.target === first ? 'first' : 'unexpected');
                    later.requestFullscreen().catch(() => {});
                    document.open();
                    document.write('<!doctype html><body>replacement</body>');
                    document.close();
                    document.body.appendChild(later);
                    document.onfullscreenerror = event => {
                        events.push(event.target === document ? 'document'
                            : event.target === later ? 'later' : 'unexpected');
                    };
                };
                first.requestFullscreen().catch(() => {});
                second.requestFullscreen().catch(() => {});
            "#,
                )
                .unwrap();
            assert!(run_rendering_update(&mut page, &loader).await.unwrap());
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "first|document",
                "{policy:?}"
            );
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "first|document|later",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn document_scroll_batch_survives_open_before_and_during_dispatch() {
    run_page_vm_large_stack_async_test("document-scroll-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.events = [];
                const original = document;
                const rewrite = () => {
                    document.open();
                    document.write('<!doctype html><body style="height:3000px"></body>');
                    document.close();
                };
                document.addEventListener('scroll', () => events.push('old'));
                scrollTo(0, 100);
                rewrite();
                document.addEventListener('scroll', event => {
                    events.push(event.target === original ? 'scroll' : 'wrong target');
                    rewrite();
                    document.addEventListener('scrollend', end => {
                        events.push(end.target === original ? 'scrollend' : 'wrong target');
                    });
                });
                scrollTo(0, 200);
            "#,
                )
                .unwrap();
            assert!(run_rendering_update(&mut page, &loader).await.unwrap());
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "scroll|scrollend",
                "{policy:?}"
            );
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.length").unwrap(),
                "2",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn scroll_checkpoint_can_rewrite_the_document_before_scrollend_in_every_policy() {
    run_page_vm_large_stack_async_test("scroll-checkpoint-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.log = [];
                const original = document;
                document.addEventListener('scrollend', () => log.push('stale'));
                document.addEventListener('scroll', () => {
                    log.push('scroll');
                    Promise.resolve().then(() => {
                        log.push('microtask');
                        document.open();
                        document.write('<!doctype html><body style="height:3000px"></body>');
                        document.close();
                        document.addEventListener('scrollend', e => {
                            log.push(e.target === original ? 'replacement' : 'wrong target');
                        });
                        requestAnimationFrame(() => log.push('raf'));
                    });
                });
                scrollTo(0, 100);
            "#,
                )
                .unwrap();
            assert!(run_rendering_update(&mut page, &loader).await.unwrap());
            assert_eq!(
                page.vm_mut().eval("log.join('|')").unwrap(),
                "scroll|microtask|replacement|raf",
                "{policy:?}"
            );
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(page.vm_mut().eval("log.length").unwrap(), "4", "{policy:?}");
        }
    });
}

#[test]
fn native_rendering_listeners_checkpoint_only_when_the_js_stack_empties() {
    run_page_vm_large_stack_async_test("rendering-listener-checkpoints", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.log = [];
                window.onerror = () => { log.push('error'); return true; };
                document.addEventListener('nested', () => {
                    log.push('nested-1');
                    Promise.resolve().then(() => log.push('nested-promise'));
                });
                document.addEventListener('nested', () => log.push('nested-2'));
                document.addEventListener('scroll', () => {
                    log.push('first');
                    queueMicrotask(() => log.push('first-job'));
                    document.dispatchEvent(new Event('nested'));
                    log.push('returned');
                });
                document.addEventListener('scroll', {
                    handleEvent() {
                        log.push('second');
                        Promise.resolve().then(() => log.push('second-job'));
                        throw new Error('test listener exception');
                    }
                });
                document.addEventListener('scroll', () => log.push('third'));
                document.addEventListener('scrollend', () => log.push('end'));
                scrollTo(0, 100);
            "#,
                )
                .unwrap();
            assert!(run_rendering_update(&mut page, &loader).await.unwrap());
            assert_eq!(
                page.vm_mut().eval("log.join('|')").unwrap(),
                "first|nested-1|nested-2|returned|first-job|nested-promise|second|error|second-job|third|end",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn rendering_listener_microtasks_obey_the_dispatch_watchdog() {
    use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};
    run_page_vm_large_stack_async_test("rendering-listener-timeout", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.calls = 0;
                document.addEventListener('scroll', () => {
                    queueMicrotask(() => { while (true) {} });
                }, {once: true});
                document.addEventListener('scroll', () => calls++);
                document.addEventListener('scrollend', () => calls++);
                scrollTo(0, 100);
            "#,
                )
                .unwrap();
            let budget = V8ExecutionWatchdog::override_timeout_for_test(
                V8ExecutionWatchdogKind::LifecycleEvent,
                std::time::Duration::from_millis(100),
            );
            let error = run_rendering_update(&mut page, &loader).await.unwrap_err();
            drop(budget);
            assert!(
                error.to_string().contains("exceeded 100ms"),
                "{policy:?}: {error}"
            );
            assert_eq!(
                page.vm_mut().eval("String(calls)").unwrap(),
                "0",
                "{policy:?}"
            );
            page.vm_mut().eval("scrollTo(0, 200)").unwrap();
            assert!(run_rendering_update(&mut page, &loader).await.unwrap());
            assert_eq!(
                page.vm_mut().eval("String(calls)").unwrap(),
                "2",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn element_scroll_keeps_the_detached_target_after_document_open() {
    run_page_vm_large_stack_async_test("element-scroll-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval(
                    r#"
                const scroller = document.body.appendChild(document.createElement('div'));
                scroller.style.cssText = 'width:100px;height:80px;overflow:auto';
                scroller.innerHTML = '<div style="height:400px"></div>';
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.events = [];
                scroller.scrollTop = 20;
                scroller.scrollTop = 40;
                document.open();
                document.write('<!doctype html><body>replacement</body>');
                document.close();
                for (const type of ['scroll', 'scrollend']) {
                    document.addEventListener(type, () => events.push('document'));
                    scroller.addEventListener(type, event => {
                        events.push(event.target === scroller && !scroller.isConnected
                            ? event.type : 'wrong target');
                    });
                }
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "scroll|scrollend",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn pending_child_scroll_follows_only_its_own_document_across_open() {
    run_page_vm_large_stack_async_test("child-scroll-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.innerHTML='<iframe id=child></iframe>'")
                .unwrap();
            materialize_child_realm_through_page_turn_for_test(&mut page, "child").unwrap();
            page.vm_mut()
                .eval("child.contentDocument.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.events = [];
                const doc = child.contentDocument;
                document.addEventListener('scroll', () => events.push('outer'));
                child.contentWindow.scrollTo(0, 100);
                doc.open();
                doc.write('<!doctype html><body style="height:3000px"></body>');
                doc.close();
                for (const type of ['scroll', 'scrollend']) {
                    doc.addEventListener(type, event => {
                        events.push(event.target === doc ? event.type : 'wrong target');
                    });
                }
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "scroll|scrollend",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn fullscreen_errors_run_after_animations_and_before_animation_frames_in_every_policy() {
    run_page_vm_large_stack_async_test("fullscreen-error-phases", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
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
        }
    });
}

#[test]
fn rendering_phases_checkpoint_each_callback_and_defer_reentrant_batches() {
    run_page_vm_large_stack_async_test("rendering-checkpoints", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut()
                .eval(
                    r#"
                globalThis.log = [];
                const mark = name => {
                    log.push(name);
                    queueMicrotask(() => log.push(name + '*'));
                };
                let scrolls = 0;
                document.addEventListener('scroll', () => {
                    mark('scroll');
                    if (++scrolls === 1) queueMicrotask(() => scrollTo(0, 200));
                });
                document.addEventListener('scrollend', () => mark('end'));
                document.onfullscreenerror = e => mark(e.target.id);
                const requests = [];
                for (const id of ['first', 'second']) {
                    const el = document.body.appendChild(document.createElement('div'));
                    el.id = id;
                    requests.push(el.requestFullscreen().catch(() => {}));
                }
                Promise.all(requests).then(() => {
                    requestAnimationFrame(() => {
                        mark('raf');
                        requestAnimationFrame(() => mark('next'));
                    });
                    scrollTo(0, 100);
                });
            "#,
                )
                .unwrap();
            let passes = page.vm().layout_pass_observability_for_test().1;
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("log.join('|')").unwrap(),
                "scroll|scroll*|end|end*|first|first*|second|second*|raf|raf*",
                "{policy:?}"
            );
            page.vm_mut().eval("log.length = 0").unwrap();
            // The reentrant scroll and next rAF must survive suspension together.
            page.vm_mut()
                .set_document_activity_for_bootstrap(DocumentActivity::new(false, false));
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none(),
                "{policy:?}"
            );
            page.vm_mut()
                .set_document_activity_for_bootstrap(DocumentActivity::default());
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("log.join('|')").unwrap(),
                "scroll|scroll*|end|end*|next|next*",
                "{policy:?}"
            );
            if !policy.is_realtime() {
                assert_eq!(
                    page.vm().layout_pass_observability_for_test().1,
                    passes,
                    "{policy:?}"
                );
            }
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none(),
                "{policy:?}"
            );
        }
    });
}

#[test]
fn scroll_does_not_advance_a_pending_or_reentrant_animation_frame() {
    run_page_vm_large_stack_async_test("scroll-frame-budget", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval("document.body.style.height='3000px'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;

            let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
            let start = std::time::Instant::now();
            let interval = std::time::Duration::from_nanos(16_666_667);
            host.borrow().set_realtime_opportunity_clock_for_test(start);
            page.vm_mut()
                .eval(
                    r#"
                globalThis.log = [];
                document.addEventListener('scroll', () => log.push('scroll'));
                requestAnimationFrame(() => {
                    log.push('first');
                    scrollTo(0, 200);
                    requestAnimationFrame(() => log.push('next'));
                });
                requestAnimationFrame(() => log.push('second'));
            "#,
                )
                .unwrap();
            let first = page.next_rendering_opportunity_deadline_for_test().unwrap();
            assert_eq!(first, start + interval, "{policy:?}");
            page.vm_mut().eval("scrollTo(0, 100)").unwrap();
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(first),
                "{policy:?}"
            );

            host.borrow().set_realtime_opportunity_clock_for_test(first);
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("log.join('|')").unwrap(),
                "scroll|first|second",
                "{policy:?}"
            );
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(first + interval),
                "{policy:?}"
            );

            host.borrow()
                .set_realtime_opportunity_clock_for_test(first + interval);
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("log.join('|')").unwrap(),
                "scroll|first|second|scroll|next",
                "{policy:?}"
            );
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none(),
                "{policy:?}"
            );
        }
    });
}

// DOM mutations and rendering opportunities must see the same instant.
fn animation_test_clock(page: &PageVm, start: std::time::Instant) -> impl FnMut(u64) + use<> {
    let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
    let mut sample = None;
    move |ms| {
        drop(sample.take());
        let now = start + std::time::Duration::from_millis(ms);
        let host = host.borrow();
        host.set_realtime_opportunity_clock_for_test(now);
        sample = Some(host.common.animation_clock.enter_script_time(now));
    }
}

#[test]
fn realtime_css_iterations_share_the_animation_frame_budget() {
    use std::time::{Duration, Instant};

    run_page_vm_large_stack_async_test("css-iteration-frame-budget", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = document_events_page(&loader, LayoutPolicy::Realtime).await;
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        // Start the effect at time zero before imposing the 20 ms frame budget.
        host.borrow().set_realtime_max_fps(0);
        let start = Instant::now();
        let mut at = animation_test_clock(&page, start);
        at(0);
        page.vm_mut()
            .eval(
                r#"
            document.head.appendChild(document.createElement('style')).textContent =
                '@keyframes pulse {from {opacity:0} to {opacity:1}}';
            const item = document.body.appendChild(document.createElement('div'));
            const log = [];
            item.onanimationiteration = () => log.push('iteration');
            item.onanimationend = () => log.push('end');
            item.style.animation = 'pulse 8ms linear 4';
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        host.borrow().set_realtime_max_fps(50);
        let boundary = start + Duration::from_millis(8);
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(boundary)
        );

        // A boundary already scheduled on an idle page must not turn into
        // an early rAF. Canceling the callback restores the original wake.
        page.vm_mut()
            .eval("const id = requestAnimationFrame(() => log.push('canceled'))")
            .unwrap();
        let first = start + Duration::from_millis(20);
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(first)
        );
        page.vm_mut().eval("cancelAnimationFrame(id)").unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(boundary)
        );
        page.vm_mut()
            .eval(
                r#"
            requestAnimationFrame(() => {
                log.push('first');
                requestAnimationFrame(() => log.push('second'));
            });
        "#,
            )
            .unwrap();
        at(20);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("log.join('|')").unwrap(),
            "iteration|first"
        );
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(start + Duration::from_millis(40)),
            "a new CSS iteration must not pull the next callback forward"
        );
        at(40);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("log.join('|')").unwrap(),
            "iteration|first|end|second"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[cfg(feature = "molio")]
#[test]
fn realtime_css_animation_waits_for_the_next_display_tick() {
    use std::time::{Duration, Instant};

    run_page_vm_large_stack_async_test("css-animation-display-tick", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = document_events_page(&loader, LayoutPolicy::Realtime).await;
        let (requests, demand) = tokio::sync::watch::channel(None);
        page.vm().set_viewport_display_clock(Some((1, requests)));
        let start = Instant::now();
        let mut at = animation_test_clock(&page, start);
        at(0);
        page.vm_mut()
            .eval(
                r#"
            document.head.appendChild(document.createElement('style')).textContent =
                '@keyframes fade {from {opacity:1} to {opacity:0}}';
            const log = [];
            document.body.onanimationend = () => log.push('end');
            document.body.style.animation = 'fade 8ms linear';
            requestAnimationFrame(() => requestAnimationFrame(() => log.push('frame')));
        "#,
            )
            .unwrap();
        assert_eq!(*demand.borrow(), Some(1));
        assert!(page.vm().accept_viewport_display_tick(start));
        run_opportunity(&mut page, &loader).await.unwrap();

        let next = start + Duration::from_millis(16);
        assert!(page.next_rendering_opportunity_deadline_for_test().unwrap() > next);
        at(16);
        assert!(page.vm().accept_viewport_display_tick(next));
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(next)
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("log.join('|')").unwrap(), "end|frame");
    });
}

#[test]
fn css_animation_end_dismisses_a_shadow_widget_after_a_click() {
    run_page_vm_large_stack_async_test("shadow-animation-end", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut().eval(r#"
                const root = document.body.appendChild(document.createElement('div'))
                    .attachShadow({mode: 'open'});
                const events = [];
                document.addEventListener('animationend', () => events.push('escaped'));
                root.addEventListener('animationend', e => {
                    events.push([e instanceof AnimationEvent, e.isTrusted, e.animationName,
                        e.elapsedTime, e.target === widget, e.bubbles, e.cancelable,
                        e.composed, e.pseudoElement].join('|'));
                    if (e.target === widget && e.animationName === 'slideOut') widget.remove();
                });
                root.innerHTML = '<style></style><section><button>Allow</button></section>';
                const sheet = root.querySelector('style').sheet;
                sheet.insertRule('@keyframes slideOut {from{transform:translateX(0)}to{transform:translateX(-100%)}}');
                sheet.insertRule('.closing {animation: slideOut 250ms ease-out 125ms 2 forwards}');
                const widget = root.querySelector('section');
                widget.querySelector('button').onclick = () => widget.classList.add('closing');
            "#).unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            let start = std::time::Instant::now();
            let mut at = animation_test_clock(&page, start);
            at(0);
            page.vm_mut()
                .eval("widget.querySelector('button').click()")
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            for ms in [125, 375] {
                assert_eq!(
                    page.next_rendering_opportunity_deadline_for_test(),
                    Some(start + std::time::Duration::from_millis(ms)),
                    "{policy:?}, animation boundary at {ms}ms",
                );
                at(ms);
                run_opportunity(&mut page, &loader).await.unwrap();
                assert_eq!(
                    page.vm_mut()
                        .eval("events.length + ':' + widget.isConnected")
                        .unwrap(),
                    "0:true"
                );
            }
            let end = start + std::time::Duration::from_millis(625);
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(end),
                "{policy:?}"
            );
            at(500);
            page.vm_mut().eval("widget.classList.add('other')").unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut()
                    .eval("events.length + ':' + widget.isConnected")
                    .unwrap(),
                "0:true"
            );
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(end)
            );
            at(625);
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut()
                    .eval("events.join(',') + ':' + widget.isConnected")
                    .unwrap(),
                "true|true|slideOut|0.5|true|true|false|false|:false",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn css_animation_end_respects_cancellation_pause_and_replacement() {
    run_page_vm_large_stack_async_test("animation-end-lifetime", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = document_events_page(&loader, LayoutPolicy::Lazy).await;
        let start = std::time::Instant::now();
        let mut at = animation_test_clock(&page, start);
        at(0);
        page.vm_mut()
            .eval(
                r#"
            document.head.appendChild(document.createElement('style')).textContent =
                '@keyframes a {to {opacity:0}} @keyframes b {to {opacity:1}}';
            const item = document.body.appendChild(document.createElement('div'));
            const events = [];
            item.onanimationend = e => events.push(e.animationName + ':' + e.elapsedTime);
            item.style.animation = 'missing 1s, a 1s infinite, b 1s paused';
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("events.length").unwrap(), "0");
        at(1000);
        page.vm_mut()
            .eval("item.style.animation = 'b 1s -250ms'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(start + std::time::Duration::from_millis(1750))
        );
        at(1250);
        page.vm_mut()
            .eval("item.style.animationPlayState = 'paused'")
            .unwrap();
        drain_rendering_updates(&mut page, &loader).await;
        at(2000);
        page.vm_mut()
            .eval("item.style.animationPlayState = 'running'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(start + std::time::Duration::from_millis(2500))
        );
        at(2250);
        page.vm_mut()
            .eval("item.style.animation = 'a 250ms'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        at(2500);
        drain_rendering_updates(&mut page, &loader).await;
        page.vm_mut().eval("item.style.color = 'red'").unwrap();
        drain_rendering_updates(&mut page, &loader).await;
        page.vm_mut().eval("item.style.animation = 'b 1s'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval("item.remove()").unwrap();
        drain_rendering_updates(&mut page, &loader).await;
        assert_eq!(page.vm_mut().eval("events.join(',')").unwrap(), "a:0.25");
    });
}

#[test]
fn css_animation_end_only_fires_for_rendered_elements_and_restarts_after_display_none() {
    run_page_vm_large_stack_async_test("animation-end-display", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = document_events_page(&loader, LayoutPolicy::Lazy).await;
        page.vm_mut()
            .eval(
                r#"
            const events = [];
            window.addEventListener("animationend", e => events.push(e.animationName));
            document.body.innerHTML = `<style>@keyframes done {to {opacity:0}}</style>
                <div id=outer style="display:none"><div style="animation:done 0s"></div></div>`;
            const outerEl = document.getElementById("outer");
        "#,
            )
            .unwrap();
        drain_rendering_updates(&mut page, &loader).await;
        assert_eq!(page.vm_mut().eval("events.length").unwrap(), "0");
        for display in ["block", "none", "block"] {
            page.vm_mut()
                .eval(&format!("outerEl.style.display = '{display}'"))
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
        }
        assert_eq!(page.vm_mut().eval("events.join(',')").unwrap(), "done,done");
    });
}

#[test]
fn css_animation_tick_shares_a_style_context_for_new_siblings() {
    use crate::style_engine::take_style_resolution_context_count_for_test;

    run_page_vm_large_stack_async_test("animation-batch", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = document_events_page(&loader, LayoutPolicy::Lazy).await;
        page.vm_mut()
            .eval(
                r#"
            const events = [];
            document.addEventListener('animationend', e => events.push(e.animationName));
            document.body.innerHTML = `<style>
               @keyframes done { to { opacity:0 } }
               i:last-child { animation:done 0s }
            </style><section>${'<i></i>'.repeat(128)}</section>`;
        "#,
            )
            .unwrap();
        take_style_resolution_context_count_for_test();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(take_style_resolution_context_count_for_test(), 1);
        drain_rendering_updates(&mut page, &loader).await;
        assert_eq!(page.vm_mut().eval("events.join()").unwrap(), "done");
    });
}

#[test]
fn css_animation_reconciliation_follows_restyled_targets_after_synchronous_reads() {
    run_page_vm_large_stack_async_test("animation-restyle-targets", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval(
                    r#"
                const events = [];
                document.body.innerHTML = `<style>
                    .never { transition:opacity 1s }
                    .paint { background:red }
                    @keyframes done { to { opacity:0 } }
                    .start + section > div { animation:done 0s }
                </style><div id=probe></div><section><div id=target></div></section>
                <aside>${'<span></span>'.repeat(1000)}</aside>`;
                const probeEl = document.querySelector('#probe');
                document.addEventListener('animationend', e => events.push(e.target.id));
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
            let visits = || {
                host.borrow()
                    .animation_service()
                    .reconciled_elements
                    .replace(0)
            };
            assert!(visits() >= 1000, "{policy:?}");
            page.vm_mut()
                .eval("probeEl.className = 'paint'; getComputedStyle(probeEl).backgroundColor")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(visits(), 1, "{policy:?}");

            // Non-inherited changes at an ancestor are also local.
            page.vm_mut()
                .eval("document.body.className = 'paint'")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(visits(), 1, "{policy:?}");

            // Reading the trigger drains Stylo invalidations before the
            // animation phase. The actual target is in a sibling subtree.
            page.vm_mut()
                .eval("probeEl.className = 'start'; probeEl.offsetWidth")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join()").unwrap(),
                "target",
                "{policy:?}"
            );
            let local = visits();
            assert!((1..=3).contains(&local), "{policy:?}: {local} targets");
        }
    });
}

#[test]
fn inline_transition_sources_follow_shadow_mutations_and_detachment() {
    run_page_vm_large_stack_async_test("inline-transition-sources", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
            let has_inline = || {
                let host = host.borrow();
                crate::native_bridge::animation::css::document_has_inline_css_lifecycle(
                    &host,
                    host.document_handle(),
                )
            };
            assert!(!has_inline());
            page.vm_mut()
                .eval(
                    r#"
                const container = document.createElement('div');
                const root = container.attachShadow({mode:'open'});
                const events = [];
                root.innerHTML = '<div style="transition:opacity 60s"></div>';
                const box = root.firstChild;
                box.ontransitionrun = () => events.push('run');
                box.ontransitioncancel = () => events.push('cancel');
            "#,
                )
                .unwrap();
            assert!(!has_inline(), "detached shadow content, {policy:?}");
            page.vm_mut()
                .eval("document.body.appendChild(container)")
                .unwrap();
            assert!(has_inline(), "{policy:?}");
            drain_rendering_updates(&mut page, &loader).await;
            page.vm_mut().eval("box.style.opacity = '0'").unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("events.join()").unwrap(),
                "run",
                "{policy:?}"
            );
            page.vm_mut().eval("container.remove()").unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert!(!has_inline(), "{policy:?}");
            assert_eq!(
                page.vm_mut().eval("events.join()").unwrap(),
                "run,cancel",
                "{policy:?}"
            );
            page.vm_mut()
                .eval("document.body.appendChild(container)")
                .unwrap();
            assert!(has_inline());
            page.vm_mut().eval("box.removeAttribute('style')").unwrap();
            assert!(!has_inline());
            page.vm_mut()
                .eval("box.style.transition = 'color 1s'")
                .unwrap();
            assert!(has_inline());
            page.vm_mut()
                .eval("box.style.removeProperty('transition')")
                .unwrap();
            assert!(!has_inline());
        }
    });
}

#[test]
fn scoped_animation_queries_leave_all_pending_events_for_the_rendering_update() {
    run_page_vm_large_stack_async_test("animation-query-tick", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval(
                    r#"
                document.body.innerHTML = `<style>
                    @keyframes fade {to {opacity:0}}
                    span, .active {animation:fade 60s paused}
                </style><main><span id=light></span></main><aside id=sibling></aside>`;
                const container = document.querySelector('main');
                const shadow = container.attachShadow({mode:'open'});
                shadow.innerHTML = '<div hidden><slot></slot></div>';
                const events = [];
                document.addEventListener('animationstart', e => events.push(e.target.id));
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut()
                    .eval(
                        r#"JSON.stringify((() => {
                    const query = () => container.getAnimations({subtree:true});
                    const before = query().length;
                    sibling.className = 'active';
                    shadow.firstChild.hidden = false;
                    const [a] = query();
                    return [before, a.effect.target.id, query()[0] === a, events.length];
                })())"#
                    )
                    .unwrap(),
                r#"[0,"light",true,0]"#,
                "{policy:?}"
            );
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join()").unwrap(),
                "light,sibling",
                "{policy:?}"
            );
            assert_eq!(
                page.vm_mut()
                    .eval(
                        r#"
                    shadow.firstChild.hidden = true;
                    container.getAnimations({subtree:true}).length
                "#
                    )
                    .unwrap(),
                "0",
                "{policy:?}"
            );
        }
    });
}

#[test]
fn css_animation_restyle_reaches_light_children_of_a_hidden_slot() {
    run_page_vm_large_stack_async_test("animation-slot-restyle", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in POLICIES {
            let mut page = document_events_page(&loader, policy).await;
            page.vm_mut()
                .eval(
                    r#"
                document.body.innerHTML = `<style>
                    @keyframes done {to {opacity:0}}
                    span { animation:done 0s }
                </style><div><span></span></div>`;
                const root = document.querySelector('div').attachShadow({mode:'open'});
                root.innerHTML = '<div hidden><slot></slot></div>';
                const events = [];
                document.addEventListener('animationend', e => events.push(e.animationName));
            "#,
                )
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.length").unwrap(),
                "0",
                "{policy:?}"
            );
            page.vm_mut()
                .eval("root.firstChild.hidden = false")
                .unwrap();
            drain_rendering_updates(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join()").unwrap(),
                "done",
                "{policy:?}"
            );
        }
    });
}
