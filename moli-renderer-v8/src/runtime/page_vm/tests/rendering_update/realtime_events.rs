use super::realtime_environment::check_fixture;
use super::realtime_opportunity::run_opportunity;
use super::*;
use moli_page_types::LayoutPolicy;

#[test]
fn realtime_scroll_phase_orders_documents_and_snapshots_reentrant_batches() {
    // Chromium 145 matches the first and third rows. Its unfiltered later
    // animation-event drain also dispatches reentrant scroll before rAF.
    // Blink 157's stable EventTimingMatchingHTML path explicitly excludes
    // scroll there; like the HTML phase model, we defer the new batch.
    check_fixture(
        include_str!("../../../../../tests/fixtures/realtime-scroll-phases.js"),
        serde_json::json!([
            [
                "phases",
                [
                    ["resize", 480],
                    ["visual", 480],
                    ["scroll", 20],
                    ["scrollend", 20],
                    ["child-scroll", 15],
                    ["child-scrollend", 15],
                    ["media", true],
                    ["raf"]
                ]
            ],
            [
                "reentrant",
                [
                    ["scroll", 30],
                    ["microtask"],
                    ["scrollend", 40],
                    ["raf"],
                    ["scroll", 40],
                    ["scrollend", 40]
                ]
            ],
            [
                "element",
                [["element-scroll", 20], ["element-scrollend", 20], ["raf"]]
            ]
        ]),
    );
}

#[test]
fn realtime_element_scroll_drives_dom_and_further_scroll_without_polling() {
    check_fixture(
        include_str!("../../../../../tests/fixtures/realtime-scroll-driven-pane.js"),
        serde_json::json!([
            ["scroll", 40, false, false, true],
            ["scrollend", 80, false, false, true],
            ["scroll", 80, false, false, true],
            ["scrollend", 120, false, false, true],
            ["scroll", 120, false, false, true],
            ["scrollend", 120, false, false, true],
        ]),
    );
}

#[test]
fn realtime_autofocus_and_animation_scan_share_the_ordered_frame() {
    run_page_vm_large_stack_async_test("realtime-pre-animation", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-events").unwrap(),
        );
        let viewport = |width| crate::protocol_types::ViewportSurface {
            inner_width: width,
            inner_height: 600,
            ..Default::default()
        };
        page.vm_mut()
            .set_viewport_surface_for_bootstrap(Some(viewport(800)));
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval(r#"
            document.body.style.height='3000px';
            document.body.innerHTML='<input id=entry autofocus><div id=moving></div>';
            document.head.appendChild(document.createElement('style')).textContent=
              '@keyframes move {from {left:0px} to {left:10px}} #moving {position:relative;animation:move 1s linear}';
            globalThis.events=[];
            document.addEventListener('DOMContentLoaded',()=>{
              events.push('dcl');Promise.resolve().then(()=>events.push('dcl-microtask'));
            });
            entry.addEventListener('focus',()=>{
              events.push('focus');Promise.resolve().then(()=>events.push('focus-microtask'));
            });
            addEventListener('resize',()=>events.push('resize'));
            document.addEventListener('scroll',()=>{
              events.push('scroll');Promise.resolve().then(()=>events.push('scroll-microtask'));
            });
            document.addEventListener('scrollend',()=>events.push('scrollend'));
            matchMedia('(min-width:900px)').onchange=()=>events.push('media');
            moving.addEventListener('animationstart',()=>events.push('animation'));
            scrollTo(0,20);
            requestAnimationFrame(()=>events.push('raf'));
        "#).unwrap();
        dispatch_main_document_domcontentloaded_for_rendering_test(&mut page)
            .await
            .unwrap();
        page.vm_mut()
            .set_viewport_surface(Some(viewport(960)))
            .unwrap();
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "dcl|dcl-microtask"
        );
        let deadline = page
            .next_rendering_opportunity_deadline_for_test()
            .expect("events must retain their rendering opportunity");
        // A slow fixture setup can legitimately reach the frame deadline.
        // It must still select the shared frame, never a legacy event task.
        if let Some(claimed) = page
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
        {
            assert_eq!(
                claimed.rendering_update_owner_and_kind().unwrap().1,
                RendererPageRenderingUpdateTaskKind::FrameLifecycle,
                "no immediate legacy event task may bypass the deadline"
            );
            assert!(std::time::Instant::now() >= deadline);
            page.run_claimed_selected_page_task_for_test(claimed, &loader)
                .await
                .unwrap();
        } else {
            run_opportunity(&mut page, &loader).await.unwrap();
        }
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "dcl|dcl-microtask|focus|focus-microtask|resize|scroll|scroll-microtask|scrollend|media|animation|raf"
        );
        let end = page
            .next_rendering_opportunity_deadline_for_test()
            .expect("animationend needs one future opportunity");
        assert!(end > deadline + std::time::Duration::from_millis(500));
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::RenderingUpdate
            )
            .is_none()
        );
    });
}

#[test]
fn realtime_playback_finish_uses_the_frame_before_raf() {
    run_page_vm_large_stack_async_test("realtime-playback-finish", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-playback").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval(
                r#"
            globalThis.events = [];
            const animation = document.body.animate({opacity: [0, 1]}, 1000);
            animation.onfinish = event => events.push([event.type, event.currentTime, event.isTrusted]);
            animation.finish();
            requestAnimationFrame(() => events.push("raf"));
        "#,
            )
            .unwrap();
        assert_eq!(page.vm_mut().eval("JSON.stringify(events)").unwrap(), "[]");
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(events)").unwrap(),
            r#"[["finish",1000,true],"raf"]"#
        );
    });
}

#[test]
fn realtime_document_open_finishes_the_playback_batch_before_raf() {
    run_page_vm_large_stack_async_test("realtime-playback-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-playback-document-open").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval(
                r#"
                window.events = [];
                const first = new Animation(new KeyframeEffect(null, [], 1000));
                const second = new Animation(new KeyframeEffect(null, [], 2000));
                const later = new Animation(new KeyframeEffect(null, [], 3000));
                first.onfinish = event => {
                    events.push(event.currentTime);
                    document.open();
                    document.write('<!doctype html><body>replacement</body>');
                    document.close();
                    later.finish();
                    requestAnimationFrame(() => events.push('raf'));
                };
                second.onfinish = event => events.push(event.currentTime);
                later.onfinish = event => events.push(event.currentTime);
                first.finish();
                second.finish();
                "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(events)").unwrap(),
            r#"[1000,2000,"raf"]"#
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(events)").unwrap(),
            r#"[1000,2000,"raf",3000]"#
        );
    });
}

#[test]
fn realtime_document_open_during_ready_resolution_keeps_the_notification_batch() {
    run_page_vm_large_stack_async_test("realtime-playback-ready-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-playback-ready-document-open").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval(
                r#"
                window.events = [];
                let readyCount = 0;
                let opened = false;
                const motions = [0, 1].map(() => new Animation(new KeyframeEffect(null, [], 1000)));
                for (const motion of motions) {
                    motion.play();
                    motion.ready.then(() => { readyCount++; });
                }
                for (const motion of motions) {
                    Object.defineProperty(motion, 'then', {
                        get() {
                            if (!opened) {
                                opened = true;
                                events.push(['open', readyCount]);
                                document.open();
                                document.write('<!doctype html><body>replacement</body>');
                                document.close();
                                requestAnimationFrame(() => {
                                    events.push(['raf', readyCount, motions.map(a => a.pending)]);
                                });
                            }
                            return undefined;
                        }
                    });
                }
                "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(events)").unwrap(),
            r#"[["open",0],["raf",2,[false,false]]]"#
        );
    });
}

#[test]
fn realtime_ready_resolution_survives_reentrant_cancel_and_replay() {
    run_page_vm_large_stack_async_test("realtime-playback-ready-reentry", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-playback-ready-reentry").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval(
                r#"
                window.firstFrame = null;
                const motions = [0, 1, 2].map(() => new Animation(new KeyframeEffect(null, [], 1000)));
                const states = motions.map(() => 'pending');
                let cancelled, replayed, replacementState = 'pending', newPromise;
                const originalReady = motions.map((motion, i) => {
                    motion.play();
                    const ready = motion.ready;
                    ready.then(() => { states[i] = 'fulfilled'; }, error => { states[i] = error.name; });
                    return ready;
                });
                motions.forEach((motion, index) => {
                    Object.defineProperty(motion, 'then', {
                        get() {
                            if (!cancelled) {
                                cancelled = motions[(index + 1) % motions.length];
                                replayed = motions[(index + 2) % motions.length];
                                cancelled.cancel();
                                replayed.cancel();
                                replayed.play();
                                const ready = replayed.ready;
                                newPromise = ready !== originalReady[(index + 2) % motions.length];
                                ready.then(() => { replacementState = 'fulfilled'; });
                            }
                            return undefined;
                        }
                    });
                });
                requestAnimationFrame(() => {
                    firstFrame = [states.slice(), cancelled.pending, replayed.pending, newPromise, replacementState];
                });
                "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(firstFrame)").unwrap(),
            r#"[["fulfilled","fulfilled","fulfilled"],false,true,true,"pending"]"#
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("replacementState").unwrap(), "fulfilled");
    });
}

#[test]
fn realtime_natural_finish_dispatches_in_scheduled_order_before_raf() {
    use std::time::Instant;

    run_page_vm_large_stack_async_test("realtime-natural-finish", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-natural-finish").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let start = Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        {
            let _sample = page.vm().enter_animation_task_time(true);
            page.vm_mut()
                .eval(
                    r#"
                globalThis.events = [];
                const slow = document.body.animate({opacity:[0,1]}, 80);
                const fast = document.body.animate({opacity:[0,1]}, 20);
                const timelineTime = document.timeline.currentTime;
                slow.startTime = fast.startTime = timelineTime;
                slow.onfinish = () => events.push('slow');
                fast.onfinish = () => events.push('fast');
                fast.finished.then(() => {
                    events.push('promise');
                    requestAnimationFrame(() => events.push('raf'));
                });
            "#,
                )
                .unwrap();
        }
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("JSON.stringify(events)").unwrap(), "[]");

        // One rendering opportunity observes both natural boundaries.
        {
            let runtime = host.borrow();
            runtime.set_realtime_opportunity_clock_for_test(start + Duration::from_millis(100));
            let owner = runtime
                .current_window_document_task_target_for_dispatch_scope(
                    crate::native_bridge::OwnerDispatchScope::Top,
                )
                .unwrap();
            runtime.queue_animation_timeline_tick_for_owner(owner);
        }
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(events)").unwrap(),
            r#"["promise","fast","slow","raf"]"#,
        );
    });
}

#[test]
fn realtime_animation_created_in_an_iframe_finishes_in_its_timing_document() {
    use std::time::Instant;

    run_page_vm_large_stack_async_test("realtime-cross-document-finish", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-cross-document-finish").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let start = Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        {
            let _sample = page.vm().enter_animation_task_time(true);
            page.vm_mut()
                .eval(
                    r#"
                    globalThis.events = [];
                    const frame = document.body.appendChild(document.createElement('iframe'));
                    const creator = frame.contentWindow;
                    const effect = new creator.KeyframeEffect(document.body, { opacity: [0, 1] }, 100);
                    const animation = new creator.Animation(effect, document.timeline);
                    animation.onfinish = () => events.push('finish');
                    animation.finished.then(() => {
                        events.push('promise');
                        requestAnimationFrame(() => events.push('raf'));
                    });
                    animation.play();
                    "#,
                )
                .unwrap();
        }
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("JSON.stringify(events)").unwrap(), "[]");
        {
            let runtime = host.borrow();
            runtime.set_realtime_opportunity_clock_for_test(start + Duration::from_millis(150));
            let documents = runtime.rendering_documents_in_order();
            assert_eq!(documents.len(), 2);
            for document in documents {
                runtime.queue_animation_timeline_tick_for_owner(document);
            }
        }
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(events)").unwrap(),
            r#"["promise","finish","raf"]"#,
        );
    });
}

#[test]
fn realtime_scroll_survives_explicit_document_open_before_and_during_delivery() {
    run_page_vm_large_stack_async_test("realtime-scroll-document-open", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-scroll-open").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval("document.body.style.height='3000px'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut().eval(r#"
            globalThis.events=[];
            scrollTo(0,100);
            document.open();document.write('<!doctype html><body style="height:3000px"></body>');document.close();
            document.addEventListener('scroll',()=>events.push('scroll:'+scrollY));
            document.addEventListener('scrollend',()=>events.push('scrollend:'+scrollY));
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "scroll:100|scrollend:100"
        );
        page.vm_mut().eval(r#"
            events=[];
            document.addEventListener('scroll',()=>{
              document.open();document.write('<!doctype html><body style="height:3000px"></body>');document.close();
              document.addEventListener('scrollend',()=>events.push('current-end:'+scrollY));
              Promise.resolve().then(()=>events.push('microtask'));
            },{once:true});
            scrollTo(0,200);
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "scroll:200|microtask|current-end:200"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_scroll_skips_detached_child_and_keeps_later_child_phase_runnable() {
    run_page_vm_large_stack_async_test("realtime-scroll-child-owner", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-scroll-child").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval(
                r#"
            document.body.style.height='3000px';
            for (const id of ['retired','current']) {
              const f=document.createElement('iframe');f.id=id;document.body.append(f);
              f.contentDocument.body.style.height='2000px';
            }
            globalThis.events=[];
            globalThis.retiredFrame=document.getElementById('retired');
            globalThis.currentFrame=document.getElementById('current');
            retiredFrame.contentDocument.addEventListener('scroll',()=>events.push('retired'));
            currentFrame.contentDocument.addEventListener('scroll',()=>events.push('current'));
            document.addEventListener('scroll',()=>{
              events.push('root');
              retiredFrame.remove();
              currentFrame.contentWindow.scrollTo(0,40);
            });
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval("retiredFrame.contentWindow.scrollTo(0,20);scrollTo(0,30)")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "root|current"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_focus_fixup_runs_after_animation_and_resize_callbacks() {
    run_page_vm_large_stack_async_test("realtime-focus-fixup", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for in_child in [false, true] {
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/realtime-focus-fixup").unwrap(),
            );
            page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
            run_opportunity(&mut page, &loader).await.unwrap();
            page.vm_mut()
                .eval(if in_child {
                    "const focusWindow = document.body.appendChild(document.createElement('iframe')).contentWindow;"
                } else {
                    "const focusWindow = window;"
                })
                .unwrap();
            page.vm_mut()
                .eval(
                    r#"
const focusDocument = focusWindow.document;
focusDocument.body.innerHTML = '<button id="target">focus</button><section inert></section>';
const button = focusDocument.getElementById('target');
const trace = [];
const active = () => focusDocument.activeElement.id || focusDocument.activeElement.tagName;
button.addEventListener('blur', event => trace.push('blur:' + event.isTrusted));
button.focus();
focusDocument.querySelector('section').moveBefore(button, null);
trace.push('sync:' + active());
focusWindow.requestAnimationFrame(() => {
  trace.push('raf:' + active());
  focusWindow.requestAnimationFrame(() => trace.push('next:' + active()));
});
const observer = new focusWindow.ResizeObserver(() => {
  trace.push('resize:' + active());
  observer.disconnect();
});
observer.observe(focusDocument.body);
"#,
                )
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("trace.join('|')").unwrap(),
                "sync:target|raf:target|resize:target|blur:true",
                "in_child={in_child}"
            );
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(page.vm_mut().eval("trace.at(-1)").unwrap(), "next:BODY");

            page.vm_mut()
                .eval("focusDocument.body.moveBefore(button, null); button.focus(); button.disabled = true;")
                .unwrap();
            assert_eq!(page.vm_mut().eval("active()").unwrap(), "target");
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_some()
            );
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(page.vm_mut().eval("active()").unwrap(), "BODY");
        }
    });
}

#[test]
fn realtime_focus_fixup_revalidates_focusability_after_attribute_changes() {
    run_page_vm_large_stack_async_test("realtime-focus-attributes", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-focus-fixup").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        for (markup, change) in [
            (
                "<div tabindex=0>focus</div>",
                "target.removeAttribute('tabindex')",
            ),
            (
                "<div contenteditable>focus</div>",
                "target.contentEditable = false",
            ),
        ] {
            let script = format!(
                "document.body.innerHTML = '{markup}'; window.target = document.querySelector('div'); target.focus(); {change}; document.activeElement === target"
            );
            assert_eq!(page.vm_mut().eval(&script).unwrap(), "true", "{markup}");
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut()
                    .eval("document.activeElement.tagName")
                    .unwrap(),
                "BODY",
                "{markup}"
            );
        }
    });
}
