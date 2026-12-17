use super::*;
use moli_page_types::LayoutPolicy;

pub(super) async fn run_opportunity(
    page: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
) -> anyhow::Result<()> {
    finish_initial_document_reveals_for_rendering_test(page, loader).await?;
    let deadline = page
        .next_rendering_opportunity_deadline_for_test()
        .expect("pending opportunity");
    page.admit_rendering_opportunity_at_for_test(deadline);
    let claimed = page
        .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
        .expect("due rendering task");
    assert_eq!(
        claimed.rendering_update_owner_and_kind().unwrap().1,
        RendererPageRenderingUpdateTaskKind::FrameLifecycle
    );
    page.run_claimed_selected_page_task_for_test(claimed, loader)
        .await?;
    Ok(())
}

#[test]
fn realtime_child_publication_preserves_the_main_retained_scroll_update() {
    run_page_vm_large_stack_async_test("realtime-child-publication-scroll", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for synchronous in [true, false] {
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/retained-scroll").unwrap(),
            );
            page.layout_configuration.policy = LayoutPolicy::Realtime;
            page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
            page.vm_mut().eval(r#"
                document.body.style.margin = '0';
                document.body.innerHTML = `
                    <div id=scroller style="width:120px;height:60px;overflow:auto">
                        <div id=marker style="height:240px"></div>
                    </div>
                    <iframe id=frame style="display:block;width:160px;height:50px;border:0"></iframe>
                    <div id=other style="width:100px;height:10px"></div>`;
            "#).unwrap();
            materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
            page.vm_mut()
                .eval(
                    r#"
                frame.contentDocument.body.innerHTML =
                    '<div id=target style="width:80px;height:20px">child</div>';
                window.childTarget = frame.contentDocument.getElementById('target');
            "#,
                )
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
            let (main, child) = {
                let host = host.borrow();
                let frame = host.dom_host().element_handle_by_id("frame").unwrap();
                (
                    host.document_handle(),
                    host.child_browsing_context_document_handle(frame).unwrap(),
                )
            };
            let read =
                "JSON.stringify([childTarget.offsetWidth,marker.getBoundingClientRect().top])";
            assert_eq!(page.vm_mut().eval(read).unwrap(), "[80,0]");

            page.vm_mut()
                .eval("scroller.scrollTop = 50; childTarget.style.width = '95px'")
                .unwrap();
            if !synchronous {
                run_opportunity(&mut page, &loader).await.unwrap();
            }
            assert_eq!(page.vm_mut().eval(read).unwrap(), "[95,-50]");
            assert_eq!(
                host.borrow().last_realtime_layout_documents_for_test(),
                std::collections::HashSet::from([child]),
                "publication should solve only the dirty child"
            );

            page.vm_mut().eval("other.style.width = '200px'").unwrap();
            if !synchronous {
                run_opportunity(&mut page, &loader).await.unwrap();
            }
            let builds = page.vm().layout_pass_observability_for_test().1;
            assert_eq!(
                page.vm_mut()
                    .eval("JSON.stringify([marker.getBoundingClientRect().top,scroller.scrollTop,other.offsetWidth])")
                    .unwrap(),
                "[-50,50,200]",
                "synchronous={synchronous}"
            );
            if !synchronous {
                assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
            }
            let host = host.borrow();
            assert_eq!(
                host.last_realtime_layout_documents_for_test(),
                std::collections::HashSet::from([main])
            );
            let metrics = host
                .realtime_layout_working_set_metrics_for_test(main)
                .unwrap();
            assert!(metrics.retained_box_count > 0, "{metrics:?}");
            assert_eq!(host.dom_host().tracked_layout_targets(main), Some(vec![]));
        }
    });
}

#[cfg(feature = "molio")]
#[test]
fn realtime_viewport_requests_display_ticks_until_it_is_idle() {
    use crate::runtime::RendererViewportSubscription;
    use std::{sync::Arc, time::Instant};
    use tokio::sync::{Notify, watch};

    run_page_vm_large_stack_async_test("realtime-viewport-display-demand", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/viewport").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let (updates, _frames) = watch::channel(None);
        let (display_tick_requests, mut requests) = watch::channel(None);
        page.subscribe_viewport_frames(RendererViewportSubscription {
            surface: Default::default(),
            viewport_revision: 4,
            initial_pointer_position: None,
            updates,
            cursor: watch::Sender::new(None),
            display_tick_requests,
            mouse_moves: Default::default(),
            resource_wake: Arc::new(Notify::new()),
        })
        .unwrap();
        assert_eq!(*requests.borrow_and_update(), Some(4));
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(*requests.borrow_and_update(), None);

        let now = Instant::now();
        page.accept_viewport_display_tick(4, now);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        assert!(!requests.has_changed().unwrap());

        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        host.borrow().set_realtime_opportunity_clock_for_test(now);
        for script in [
            "requestAnimationFrame(() => {})",
            "document.body.style.background = 'red'",
        ] {
            page.vm_mut().eval(script).unwrap();
            assert_eq!(*requests.borrow_and_update(), Some(4));
            let fallback = page.next_rendering_opportunity_deadline_for_test().unwrap();
            assert!(fallback > now);
            page.accept_viewport_display_tick(3, now);
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(fallback)
            );
            page.accept_viewport_display_tick(4, now);
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(now)
            );
            assert!(
                !requests.has_changed().unwrap(),
                "rescheduling keeps demand active"
            );

            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(*requests.borrow_and_update(), None);
        }
    });
}

#[cfg(feature = "molio")]
#[test]
fn realtime_viewport_exposes_drag_samples_once_per_move() {
    use crate::runtime::{
        RendererViewportMouseMoves, RendererViewportPointerInput, RendererViewportSubscription,
    };
    use std::{sync::Arc, time::Instant};
    use tokio::sync::watch;

    run_page_vm_large_stack_async_test("viewport-drag-samples", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/viewport").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let page_id = page.page_id;
        page.vm_mut().bind_page_command_output_for_test(page_id);
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = '<div style="width:200px;height:120px"></div>';
            window.moves = [];
            document.addEventListener('pointercancel', () => window.cancelled = true);
            for (const type of ['pointerrawupdate', 'pointermove', 'mousemove']) {
                document.addEventListener(type, e => {
                    const samples = e.getCoalescedEvents?.() || [];
                    const valid = samples.every((s, i) =>
                        s !== e && s === e.getCoalescedEvents()[i] && s.type === e.type &&
                        s.target === e.target && s.pointerId === e.pointerId &&
                        s.isTrusted && s.buttons === e.buttons && !s.bubbles && !s.cancelable &&
                        !s.getCoalescedEvents().length && s.timeStamp <= e.timeStamp &&
                        (!i || s.timeStamp >= samples[i-1].timeStamp));
                    moves.push([e.type, e.movementX, e.movementY, valid,
                        samples.map(s => [s.clientX, s.clientY, s.movementX, s.movementY])]);
                });
            }
        "#,
            )
            .unwrap();
        let mouse_moves = Arc::new(RendererViewportMouseMoves::default());
        let (updates, _frames) = watch::channel(None);
        page.subscribe_viewport_frames(RendererViewportSubscription {
            surface: Default::default(),
            viewport_revision: 1,
            initial_pointer_position: None,
            updates: updates.clone(),
            cursor: watch::Sender::new(None),
            display_tick_requests: watch::Sender::new(None),
            mouse_moves: Arc::clone(&mouse_moves),
            resource_wake: Default::default(),
        })
        .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let press = RendererViewportPointerInput {
            document: page.document_lifecycle.identity(),
            viewport_revision: 1,
            position: (20., 25.),
            event: "mousedown",
            button: 0,
            buttons: 1,
            click_count: 1,
            modifiers: 0,
        };
        page.dispatch_viewport_pointer(press, vec![])
            .unwrap()
            .unwrap();
        let drag = RendererViewportPointerInput {
            event: "mousemove",
            button: -1,
            click_count: 0,
            position: (32., 22.),
            ..press
        };
        page.vm_mut()
            .eval("requestAnimationFrame(() => window.movesAtFrame = moves.length)")
            .unwrap();
        for (i, position) in [(26., 20.), (38., 28.), drag.position]
            .into_iter()
            .enumerate()
        {
            let first = mouse_moves.push(
                RendererViewportPointerInput { position, ..drag },
                Instant::now(),
            );
            assert_eq!(first, i == 0);
        }
        assert_eq!(page.vm_mut().eval("moves.length").unwrap(), "0");
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("window.movesAtFrame").unwrap(), "3");
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify(moves.splice(0))")
                .unwrap(),
            concat!(
                r#"[["pointerrawupdate",12,-3,true,[[26,20,6,-5],[38,28,12,8],[32,22,-6,-6]]],"#,
                r#"["pointermove",12,-3,true,[[26,20,6,-5],[38,28,12,8],[32,22,-6,-6]]],"#,
                r#"["mousemove",12,-3,true,[]]]"#
            )
        );

        let next = RendererViewportPointerInput {
            position: (31., 30.),
            ..drag
        };
        assert!(mouse_moves.push(next, Instant::now()));
        page.wake_viewport_frames();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify(moves.splice(0)[1])")
                .unwrap(),
            r#"["pointermove",-1,8,true,[[31,30,-1,8]]]"#
        );
        // A release can arrive while a viewport has no usable geometry.
        // It still has to retire both capture and the previous mouse position.
        let frame = updates.send_replace(None);
        let release = RendererViewportPointerInput {
            event: "mouseup",
            buttons: 0,
            ..press
        };
        assert!(
            page.dispatch_viewport_pointer(release, vec![])
                .unwrap()
                .is_none()
        );
        assert_eq!(page.vm_mut().eval("window.cancelled").unwrap(), "true");
        updates.send_replace(frame);
        page.dispatch_viewport_pointer(drag, vec![])
            .unwrap()
            .unwrap();
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(moves[1])").unwrap(),
            r#"["pointermove",0,0,true,[[32,22,0,0]]]"#
        );
    });
}

#[cfg(feature = "molio")]
#[test]
fn realtime_viewport_repositions_a_stationary_mouse_without_a_dom_move() {
    use crate::runtime::{RendererViewportPointerInput, RendererViewportSubscription};
    use tokio::sync::watch;

    async fn assert_hover_settles(
        page: &mut PageVm,
        loader: &crate::network::ResourceRequestClient,
        target: &str,
        y: i32,
    ) {
        run_opportunity(page, loader).await.unwrap();
        // A :hover style change can request one more frame.
        if page
            .next_rendering_opportunity_deadline_for_test()
            .is_some()
        {
            run_opportunity(page, loader).await.unwrap();
        }
        assert_eq!(
            page.vm_mut().eval("events.splice(0).join(' ')").unwrap(),
            format!("pointerover@{target}:{y} mouseover@{target}:{y}")
        );
        assert_eq!(
            page.vm_mut()
                .eval("document.querySelector('div:hover').id")
                .unwrap(),
            target
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    }

    run_page_vm_large_stack_async_test("viewport-stationary-mouse", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/viewport").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<style>body{margin:0}div{height:80px}
                div:hover{background:red}</style><div id=a></div><div id=b></div>`;
            window.events = [];
            for (const type of ['pointerover', 'mouseover', 'pointermove', 'mousemove',
                                'pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
                document.addEventListener(type, e => events.push(e.type + '@' + e.target.id + ':' + e.clientY));
            }
        "#).unwrap();
        let subscribe = |page: &mut PageVm, viewport_revision, initial_pointer_position| {
            let (updates, frames) = watch::channel(None);
            page.subscribe_viewport_frames(RendererViewportSubscription {
                surface: crate::protocol_types::ViewportSurface {
                    inner_width: 320,
                    inner_height: 200,
                    ..Default::default()
                },
                viewport_revision,
                initial_pointer_position,
                updates,
                cursor: watch::Sender::new(None),
                display_tick_requests: watch::Sender::new(None),
                mouse_moves: Default::default(),
                resource_wake: Default::default(),
            })
            .unwrap();
            frames
        };
        let _frames = subscribe(&mut page, 1, Some((20., 100.)));
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("events.length").unwrap(), "0");

        let input = RendererViewportPointerInput {
            document: page.document_lifecycle.identity(),
            viewport_revision: 1,
            position: (20., 20.),
            event: "mousemove",
            button: -1,
            buttons: 0,
            click_count: 0,
            modifiers: 0,
        };
        assert!(
            page.dispatch_viewport_pointer(input, vec![])
                .unwrap()
                .is_some()
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("events.splice(0).at(-1)").unwrap(),
            "mousemove@a:20"
        );

        page.set_viewport_pointer_position(1, Some((20., 100.)))
            .unwrap();
        assert_hover_settles(&mut page, &loader, "b", 100).await;

        let _resized = subscribe(&mut page, 2, Some((20., 20.)));
        // A late position from the old surface must not overwrite the new one.
        page.set_viewport_pointer_position(1, Some((20., 100.)))
            .unwrap();
        assert_hover_settles(&mut page, &loader, "a", 20).await;

        page.set_overlay_inspect_mode(None, Some([[0; 4]; 4]));
        page.set_viewport_pointer_position(2, Some((20., 100.)))
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("events.length").unwrap(), "0");
        page.set_overlay_inspect_mode(None, None);
        assert_hover_settles(&mut page, &loader, "b", 100).await;

        let page_id = page.page_id;
        page.vm_mut().bind_page_command_output_for_test(page_id);
        let dispatch = |page: &mut PageVm, event, y, button, buttons| {
            let input = RendererViewportPointerInput {
                viewport_revision: 2,
                position: (20., y),
                event,
                button,
                buttons,
                click_count: i32::from(button == 0),
                ..input
            };
            assert!(
                page.dispatch_viewport_pointer(input, vec![])
                    .unwrap()
                    .is_some()
            );
        };
        for frame_before_release in [true, false] {
            dispatch(&mut page, "mousemove", 20., -1, 0);
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("events.splice(0).at(-1)").unwrap(),
                "mousemove@a:20"
            );

            page.set_overlay_inspect_mode(None, Some([[0; 4]; 4]));
            dispatch(&mut page, "mousemove", 100., -1, 0);
            dispatch(&mut page, "mousedown", 100., 0, 1);
            if frame_before_release {
                run_opportunity(&mut page, &loader).await.unwrap();
                assert_eq!(
                    page.vm_mut()
                        .eval("document.querySelector('div:hover').id")
                        .unwrap(),
                    "a"
                );
                assert!(
                    page.next_rendering_opportunity_deadline_for_test()
                        .is_none()
                );
            }
            // A pick consumes the release even when there is no position change.
            dispatch(&mut page, "mouseup", 100., 0, 0);
            assert_hover_settles(&mut page, &loader, "b", 100).await;
        }
    });
}

#[cfg(feature = "molio")]
#[test]
fn realtime_history_push_state_leaves_frame_scheduler_idle() {
    run_page_vm_large_stack_async_test("realtime-history-state", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/static").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );

        page.vm_mut()
            .eval("history.pushState(null, '', '/pushed')")
            .unwrap();
        let navigation = page.vm().viewport_navigation();
        assert_eq!(navigation.url.path(), "/pushed");
        assert!(navigation.can_go_back);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_lazy_iframe_retains_the_latest_target_until_revealed_or_made_eager() {
    run_page_vm_large_stack_async_test("realtime-lazy-iframe", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for (reveal, needs_frame) in [
            ("frame.scrollIntoView()", true),
            ("frame.loading = 'eager'", false),
            ("frame.removeAttribute('loading')", false),
        ] {
            let (base, server) = spawn_path_response_http_server(vec![(
                "/parent/second",
                "HTTP/1.1 200 OK",
                "<!doctype html><p>Second</p>".to_owned(),
                Duration::ZERO,
            )])
            .await;
            let (mut page, mut queue, mut wake) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse(&format!("{base}/parent/")).unwrap(),
            );
            page.layout_configuration.policy = LayoutPolicy::Realtime;
            page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
            page.vm_mut()
                .eval(
                    r#"
                document.body.innerHTML = '<div style="height:10000px"></div>';
                const frame = document.createElement('iframe');
                frame.id = 'child';
                frame.loading = 'LaZy';
                frame.src = 'first';
                window.loads = 0;
                frame.onload = () => loads++;
                document.body.append(frame);
                frame.src = 'second';
                const base = document.createElement('base');
                base.href = '/elsewhere/';
                document.head.append(base);
                frame.name = 'renamed';
            "#,
                )
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert!(!page.vm().has_pending_child_navigation_commit_for_test());
            assert_eq!(
                page.vm_mut()
                    .eval("JSON.stringify([loads, frame.contentDocument.URL])")
                    .unwrap(),
                r#"[0,"about:blank"]"#
            );
            page.vm_mut().eval(reveal).unwrap();
            if needs_frame {
                run_opportunity(&mut page, &loader).await.unwrap();
            }
            assert!(
                page.vm().has_pending_child_navigation_commit_for_test(),
                "{reveal}"
            );
            run_expected_child_frame_task_source_after_realm_prerequisite_for_wait(
                &mut page,
                ChildFrameSemanticTurnKind::NavigationCommit,
                "revealed lazy iframe",
            )
            .await;
            super::super::child_document_completion::wait_for_page_resource_completion(
                &mut queue,
                &mut wake,
                "lazy iframe",
            )
            .await;
            page.apply_one_page_resource_terminal_owner_admission_for_test(&mut queue)
                .unwrap()
                .unwrap();
            assert_eq!(
                page.vm_mut()
                    .eval("frame.contentDocument.body.textContent")
                    .unwrap(),
                "Second"
            );
            server.await.unwrap();
            page.vm_mut().eval("frame.name = 'after_commit'").unwrap();
            assert!(
                !page.vm().has_pending_child_navigation_commit_for_test(),
                "changing name must not reload the frame relative to the new base URL"
            );
        }
    });
}

#[test]
fn realtime_lazy_iframe_fragment_navigation_cancels_the_deferred_source() {
    run_page_vm_large_stack_async_test("realtime-lazy-iframe-fragment", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/parent/").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = `
                <iframe id=child name=target srcdoc="original" loading=lazy hidden></iframe>
                <a href="about:blank#fragment" target=target>fragment</a>`;
            document.querySelector("a").click();
            child.hidden = false;
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("child.contentWindow.location.href")
                .unwrap(),
            "about:blank#fragment"
        );
        assert!(!page.vm().has_pending_child_navigation_commit_for_test());
        page.vm_mut().eval("child.loading = 'eager'").unwrap();
        assert!(!page.vm().has_pending_child_navigation_commit_for_test());
    });
}

#[test]
fn realtime_lazy_image_csp_reports_after_the_frame_and_recovers_from_timeout() {
    run_page_vm_large_stack_async_test("realtime-lazy-image-csp-budget", || async move {
        use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};

        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for report_only_first in [false, true] {
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/realtime-lazy-image-budget").unwrap(),
            );
            page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
            page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
                inner_width: 800,
                inner_height: 600,
                device_pixel_ratio: 1.0,
                ..Default::default()
            }))
            .unwrap();
            if report_only_first {
                page.vm_mut()
                    .set_response_content_security_report_only_policies(&["img-src 'none'".into()]);
            }
            page.vm_mut()
                .eval(
                    r#"
                window.trace = [];
                const frame = document.createElement('iframe');
                document.body.append(frame);
                const child = frame.contentDocument;
                const policy = child.createElement('meta');
                policy.httpEquiv = 'Content-Security-Policy';
                policy.content = "img-src 'none'";
                child.head.append(policy);
                child.addEventListener('securitypolicyviolation', event => {
                    trace.push(event.disposition + ':' + event.effectiveDirective);
                    const end = performance.now() + 600;
                    while (performance.now() < end) {}
                    trace.push('listener finished');
                }, {once:true});
                child.addEventListener('securitypolicyviolation', () => trace.push('next listener'));
            "#,
                )
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();

            page.vm_mut()
                .eval(
                    r#"
                requestAnimationFrame(() => {
                    const image = child.createElement('img');
                    image.loading = 'lazy';
                    image.width = image.height = 32;
                    image.src = '/fixture.png';
                    child.body.append(image);
                    trace.push('rAF finished');
                });
            "#,
                )
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("trace.join('|')").unwrap(),
                "rAF finished"
            );

            let budget = V8ExecutionWatchdog::override_timeout_for_test(
                V8ExecutionWatchdogKind::LifecycleEvent,
                Duration::from_millis(100),
            );
            let error = page
                .run_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::ContentSecurityPolicyViolation,
                    &loader,
                )
                .await
                .unwrap_err();
            drop(budget);
            assert!(
                error.to_string().contains(
                    "Content Security Policy violation event exceeded 100ms and was terminated"
                ),
                "{error}"
            );
            let disposition = if report_only_first {
                "report"
            } else {
                "enforce"
            };
            let interrupted_trace = format!("rAF finished|{disposition}:img-src");
            assert_eq!(
                page.vm_mut().eval("trace.join('|')").unwrap(),
                interrupted_trace
            );
            let expected = if report_only_first {
                assert!(
                    page.run_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::ContentSecurityPolicyViolation,
                        &loader,
                    )
                    .await
                    .unwrap()
                );
                format!("{interrupted_trace}|next listener")
            } else {
                interrupted_trace
            };
            // The failed lazy image schedules a frame to paint its fallback.
            run_opportunity(&mut page, &loader).await.unwrap();
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );

            page.vm_mut()
                .eval("requestAnimationFrame(() => trace.push('recovered'))")
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.vm_mut().eval("trace.join('|')").unwrap(),
                format!("{expected}|recovered")
            );
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
        }
    });
}

#[test]
fn realtime_opportunity_keeps_cadence_skips_missed_ticks_and_stops_when_idle() {
    run_page_vm_large_stack_async_test("realtime-opportunity-cadence", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-cadence").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let interval = std::time::Duration::from_nanos(16_666_667);
        let work = std::time::Duration::from_millis(4);
        let start = std::time::Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        page.vm_mut()
            .eval("window.calls=0;requestAnimationFrame(function frame(){if(++calls<3)requestAnimationFrame(frame)})")
            .unwrap();
        let first = page.next_rendering_opportunity_deadline_for_test().unwrap();
        assert_eq!(first, start + interval);

        // Finish four milliseconds after the nominal first tick. Callback
        // work consumes the current interval instead of adding to it.
        host.borrow()
            .set_realtime_opportunity_clock_for_test(first + work);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "1");
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(first + interval),
            "callback and layout work must not add a whole wait interval"
        );

        // A delayed frame still calls the callback once. Skip the elapsed
        // ticks and preserve the cadence for the next available opportunity.
        host.borrow()
            .set_realtime_opportunity_clock_for_test(first + interval * 10 + work);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "2");
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(first + interval * 11)
        );
        host.borrow()
            .set_realtime_opportunity_clock_for_test(first + interval * 11);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "3");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );

        // A canceled last request leaves no scheduled work, and a new burst
        // starts from its own clock sample rather than a canceled future tick.
        let resumed = first + interval * 100;
        host.borrow()
            .set_realtime_opportunity_clock_for_test(resumed);
        page.vm_mut()
            .eval("window.raf=requestAnimationFrame(()=>calls++)")
            .unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(resumed + interval)
        );
        page.vm_mut().eval("cancelAnimationFrame(raf)").unwrap();
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        host.borrow()
            .set_realtime_opportunity_clock_for_test(resumed + work);
        page.vm_mut()
            .eval("requestAnimationFrame(()=>calls++)")
            .unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(resumed + work + interval)
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "4");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn realtime_opportunity_consumes_successive_video_demands() {
    run_page_vm_large_stack_async_test("realtime-video-cadence", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-video-cadence").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();

        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let period = std::time::Duration::from_nanos(16_666_667);
        let start = std::time::Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        page.vm_mut()
            .eval("requestAnimationFrame(() => {})")
            .unwrap();
        let mut last = start + period;
        host.borrow().set_realtime_opportunity_clock_for_test(last);
        run_opportunity(&mut page, &loader).await.unwrap();

        for delay in [10, 10, 20] {
            let now = last + std::time::Duration::from_millis(delay);
            host.borrow().set_realtime_opportunity_clock_for_test(now);
            host.borrow().request_realtime_video_frame();
            let expected = now.max(last + period);
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(expected)
            );
            host.borrow()
                .set_realtime_opportunity_clock_for_test(expected);
            run_opportunity(&mut page, &loader).await.unwrap();
            assert!(host.borrow().realtime_frame_is_idle_for_test());
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
            last = expected;
        }

        let now = last + std::time::Duration::from_millis(5);
        host.borrow().set_realtime_opportunity_clock_for_test(now);
        page.vm_mut()
            .eval("requestAnimationFrame(() => {})")
            .unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(now + period)
        );
        host.borrow()
            .set_realtime_opportunity_clock_for_test(now + period);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert!(host.borrow().realtime_frame_is_idle_for_test());
    });
}

#[test]
fn realtime_opportunity_coalesces_changes_and_updates_layout_without_capture() {
    run_page_vm_large_stack_async_test("realtime-opportunity-coalesce", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval("document.body.innerHTML='<div id=target style=width:100px;height:10px></div>'")
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let first = page.current_rendering_opportunity().unwrap();
        let deadline = page.next_rendering_opportunity_deadline_for_test();
        page.vm_mut()
            .eval("for(let i=0;i<512;i++) target.style.width=(i+1)+'px'")
            .unwrap();
        assert_eq!(page.current_rendering_opportunity(), Some(first));
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            deadline,
            "repeated writes cannot postpone an armed opportunity"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
        assert!(
            page.vm().next_timeout_deadline().is_none(),
            "frames are not Window timers"
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm().layout_pass_observability_for_test().1, 1);
        let metrics = page.vm().layout_pass_observability_for_test().3.unwrap();
        assert_eq!(
            metrics.reason,
            moli_layout::LayoutFlushReason::RenderingOpportunity
        );
        assert_eq!(metrics.paint_operation_count, 0);
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "512"
        );
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            1,
            "getter reuses the frame result"
        );
        assert!(page.current_rendering_opportunity().is_none());
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::RenderingUpdate
            )
            .is_none()
        );
    });
}

#[test]
fn realtime_geometry_reuses_layout_after_detached_dom_mutations() {
    run_page_vm_large_stack_async_test("realtime-detached-dom", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
document.body.innerHTML = '<div id="probe" style="width:120px"><div style="height:10px"></div></div>';
globalThis.detached = document.createElement('div');
detached.style.cssText = 'width:240px;height:8px;overflow:hidden';
globalThis.detachedText = detached.appendChild(document.createTextNode('initial'));
globalThis.scratch = document.createDocumentFragment();
globalThis.otherDocument = document.implementation.createHTMLDocument('inactive');
"#,
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetHeight)").unwrap(),
            "10"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;

        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"(() => {
    for (let i = 0; i < 12; ++i) {
        detached.setAttribute('data-revision', String(i));
        detached.style.width = (229 + i) + 'px';
        detachedText.data = String(i);
        scratch.replaceChildren(document.createElement('span'));
        otherDocument.body.setAttribute('data-revision', String(i));
        if (probe.offsetWidth !== 120) throw new Error('unexpected probe width');
    }
    return [detached.isConnected, otherDocument.body.isConnected, probe.offsetHeight].join('|');
})()"#,
                )
                .unwrap(),
            "false|true|10"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);

        assert_eq!(
            page.vm_mut()
                .eval("probe.appendChild(detached); [detached.offsetWidth, probe.offsetHeight].join('|')")
                .unwrap(),
            "240|18"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);

        assert_eq!(
            page.vm_mut()
                .eval("scratch.appendChild(detached); String(probe.offsetHeight)")
                .unwrap(),
            "10"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 2);
    });
}

#[test]
fn realtime_geometry_uses_data_attribute_style_invalidation() {
    run_page_vm_large_stack_async_test("realtime-data-attributes", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
document.body.innerHTML = `
  <style>
    #probe { width: 120px }
    #probe:has(> [data-wide]) { width: 200px }
    #attributeValue { width: attr(data-width type(<length>), 60px) }
  </style>
  <div id="probe"><span id="child"></span></div><div id="attributeValue"></div>`;
"#,
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"(() => {
                for (let i = 0; i < 12; ++i) {
                    child.dataset.unused = i;
                    if (probe.offsetWidth !== 120) throw new Error('unexpected width');
                }
                return child.dataset.unused;
            })()"#
                )
                .unwrap(),
            "11",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"
child.dataset.wide = '';
getComputedStyle(probe).color;
String(probe.offsetWidth)
"#
                )
                .unwrap(),
            "200",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"
child.removeAttribute('data-wide');
attributeValue.dataset.width = '180px';
[probe.offsetWidth, attributeValue.offsetWidth].join('|')
"#
                )
                .unwrap(),
            "120|180",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 2);
    });
}

#[test]
fn realtime_geometry_compares_styles_to_the_screen_publication() {
    use style::servo::restyle_damage::ServoRestyleDamage;

    run_page_vm_large_stack_async_test("realtime-equivalent-style", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
document.body.innerHTML = `
  <style>
    .sameA { width: 120px }
    .sameB { width: 120px }
    .repaint { width: 120px; color: red; background-color: blue }
    .grow { width: 200px }
    .pseudo { width: 200px }
    .pseudo::before { content: "x"; display: block; height: 24px }
  </style>
  <div id="probe" class="sameA">
    <div style="display:contents"><div style="height:10px"></div></div>
  </div>
  <div id="neighbor" class="sameA"></div>`;
"#,
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval("probe.className = 'sameB'; String(probe.offsetWidth)")
                .unwrap(),
            "120",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let probe = page
            .vm()
            .document_runtime
            .get_element_by_id("probe")
            .unwrap();
        let neighbor = page
            .vm()
            .document_runtime
            .get_element_by_id("neighbor")
            .unwrap();

        assert_eq!(
            page.vm_mut()
                .eval("probe.className = 'repaint'; getComputedStyle(probe).color")
                .unwrap(),
            "rgb(255, 0, 0)",
        );
        assert_eq!(
            host.borrow().observed_screen_style_damage_for_test(),
            ServoRestyleDamage::REPAINT,
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        assert!(
            host.borrow()
                .observed_screen_style_damage_for_test()
                .is_empty()
        );

        page.vm_mut()
            .eval(
                "probe.className = 'grow'; neighbor.className = 'repaint'; \
                 getComputedStyle(probe).color; getComputedStyle(neighbor).color",
            )
            .unwrap();
        assert!(
            host.borrow()
                .screen_style_damage_for_node_for_test(probe)
                .unwrap()
                .contains(ServoRestyleDamage::RELAYOUT)
        );
        assert_eq!(
            host.borrow()
                .screen_style_damage_for_node_for_test(neighbor),
            Some(ServoRestyleDamage::REPAINT),
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "200",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 2);
        assert_eq!(
            host.borrow().screen_style_damage_for_node_for_test(probe),
            None
        );
        assert_eq!(
            host.borrow()
                .screen_style_damage_for_node_for_test(neighbor),
            None
        );

        page.vm_mut()
            .eval("probe.className = 'pseudo'; getComputedStyle(probe).color")
            .unwrap();
        assert_eq!(
            host.borrow().observed_screen_style_damage_for_test(),
            ServoRestyleDamage::reconstruct(),
        );
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetHeight)").unwrap(),
            "34",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 3);
    });
}

#[test]
fn realtime_equivalent_parent_styles_only_resolve_affected_elements() {
    run_page_vm_large_stack_async_test("realtime-exact-style-targets", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
document.body.innerHTML = `
  <style>
    #parent.sameA, #parent.sameB { width: 120px; font-size: 10px }
    #parent.inherit { font-size: 20px }
    #parent .item { width: 2em; height: 1px }
    #parent.wide #child { width: 60px }
  </style>
  <div id="parent" class="sameA"><div id="child" class="item"></div></div>`;
const probe = document.getElementById('parent');
probe.insertAdjacentHTML('beforeend', '<div class="item"></div>'.repeat(799));
"#,
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(child.offsetWidth)").unwrap(),
            "20"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let resolutions = host.borrow().element_style_resolutions_for_test();
        assert_eq!(
            page.vm_mut()
                .eval("probe.className = 'sameB'; String(child.offsetWidth)")
                .unwrap(),
            "20",
        );
        assert_eq!(
            host.borrow().element_style_resolutions_for_test(),
            resolutions + 1
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);

        assert_eq!(
            page.vm_mut()
                .eval("probe.className = 'sameB wide'; String(child.offsetWidth)")
                .unwrap(),
            "60",
        );
        assert_eq!(
            page.vm_mut()
                .eval(
                    "probe.className = 'sameB wide inherit'; \
                     getComputedStyle(probe).fontSize; String(child.nextElementSibling.offsetWidth)",
                )
                .unwrap(),
            "40",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 2);
    });
}

#[test]
fn cssom_equivalent_parent_style_reuses_cached_descendant_styles_in_all_layout_modes() {
    run_page_vm_large_stack_async_test("cssom-exact-style-targets", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for policy in [
            LayoutPolicy::Mock,
            LayoutPolicy::Lazy,
            LayoutPolicy::Realtime,
        ] {
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/cssom").unwrap(),
            );
            page.vm_mut().set_layout_policy(policy);
            assert_eq!(
                page.vm_mut().eval(r#"
document.body.innerHTML = '<style>.one, .two { color: blue }</style><div id="root" class="one"></div>';
root.innerHTML = '<span></span>'.repeat(800);
function allBlue() {
  return String(Array.from(root.children).every(el => getComputedStyle(el).color === 'rgb(0, 0, 255)'));
}
allBlue()
"#).unwrap(),
                "true",
            );
            let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
            let resolutions = host.borrow().element_style_resolutions_for_test();
            let passes = page.vm().layout_pass_observability_for_test().1;
            assert_eq!(
                page.vm_mut()
                    .eval("root.className = 'two'; allBlue()")
                    .unwrap(),
                "true",
            );
            assert_eq!(
                host.borrow().element_style_resolutions_for_test(),
                resolutions + 1,
                "{policy:?}"
            );
            assert_eq!(
                page.vm().layout_pass_observability_for_test().1,
                passes,
                "{policy:?}"
            );
        }
    });
}

#[test]
fn realtime_style_reuse_preserves_lazy_pseudo_coverage() {
    run_page_vm_large_stack_async_test("realtime-lazy-pseudo-coverage", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
document.body.innerHTML = `
  <style>
    .sameA, .sameB { width: 120px }
    li::marker { color: blue; content: attr(data-label) ' ' }
    li.red::marker { color: red }
  </style>
  <div id="probe" class="sameA"><ol><li id="item" data-label="A">Item</li></ol></div>`;
"#,
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval("probe.className = 'sameB'; String(probe.offsetWidth)")
                .unwrap(),
            "120",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);

        // The equivalent parent update leaves the child's lazy pseudo cache
        // subject to the canonical style path's inherited invalidation.
        page.vm_mut().eval("getComputedStyle(item).color").unwrap();
        assert_eq!(
            page.vm_mut()
                .eval(
                    "item.dataset.label = 'B'; probe.offsetWidth; \
                 String(getComputedStyle(item, '::marker').content.includes('B'))",
                )
                .unwrap(),
            "true",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        assert_eq!(
            page.vm_mut()
                .eval(
                    "item.className = 'red'; getComputedStyle(item).color; \
                 probe.offsetWidth; getComputedStyle(item, '::marker').color",
                )
                .unwrap(),
            "rgb(255, 0, 0)",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 2);
    });
}

#[test]
fn realtime_style_reuse_expires_when_canonical_styles_are_lost() {
    run_page_vm_large_stack_async_test("realtime-style-cache-loss", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval("document.body.innerHTML='<style>.sameA,.sameB{width:120px}</style><div id=probe class=sameA></div>'")
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        let probe = page
            .vm()
            .document_runtime
            .get_element_by_id("probe")
            .unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();

        // Simulate losing an entry that was used to produce the frozen tree.
        host.borrow()
            .retire_computed_style_for_inactive_handle(probe);
        page.vm_mut().eval("getComputedStyle(probe).color").unwrap();
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(
            page.vm_mut()
                .eval("probe.className = 'sameB'; String(probe.offsetWidth)")
                .unwrap(),
            "120",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
    });
}

#[test]
fn named_container_change_reaches_cssom_descendants_past_an_unchanged_parent() {
    run_page_vm_large_stack_async_test("cssom-named-container-invalidation", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/cssom").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"
document.body.innerHTML = `
  <style>
    #container { container-type: inline-size; width: 240px }
    #container.named { container-name: card }
    #probe { width: 100px; color: blue }
    @container card (min-width: 200px) { #probe { width: 60px; color: red } }
  </style>
  <div id="container"><div id="middle"><div id="probe"></div></div></div>`;
String(probe.offsetWidth) + '/' + getComputedStyle(probe).color
"#
                )
                .unwrap(),
            "100/rgb(0, 0, 255)",
        );
        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"
container.className = 'named';
getComputedStyle(container).containerName;
getComputedStyle(middle).color;
getComputedStyle(probe).color + '/' + probe.offsetWidth
"#
                )
                .unwrap(),
            "rgb(255, 0, 0)/60",
        );
    });
}

#[test]
fn realtime_style_reuse_expires_after_a_temporary_container_size() {
    run_page_vm_large_stack_async_test("realtime-style-container-restore", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                r#"
document.body.innerHTML = `
  <style>
    #container { container-type: inline-size; width: 150px }
    #probe { width: attr(data-width type(<length>), 120px); color: blue }
    @container (min-width: 200px) { #probe { width: 60px; color: red } }
  </style>
  <div id="container"><div id="probe"></div></div>`;
"#,
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        let container = page
            .vm()
            .document_runtime
            .get_element_by_id("container")
            .unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let document = host.borrow().document_handle();
        let temporary = moli_selector::QueryContainerSizes::from([(
            container,
            euclid::default::Size2D::new(Some(app_units::Au::from_px(240)), None),
        )]);
        let original = host
            .borrow()
            .replace_layout_container_sizes(document, temporary)
            .unwrap();
        assert_eq!(
            page.vm_mut().eval("getComputedStyle(probe).color").unwrap(),
            "rgb(255, 0, 0)",
        );
        host.borrow()
            .replace_layout_container_sizes(document, original)
            .unwrap();
        assert_eq!(
            page.vm_mut().eval("String(probe.offsetWidth)").unwrap(),
            "120"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(
            page.vm_mut()
                .eval("probe.dataset.width = '140px'; String(probe.offsetWidth)")
                .unwrap(),
            "140",
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
    });
}

#[test]
fn realtime_same_css_text_observer_record_keeps_layout_current() {
    run_page_vm_large_stack_async_test("realtime-cssom-same-value-observed", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval(
                "document.body.innerHTML='<div id=target></div>'; target.style.cssText='width: 120px;'",
            )
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "120"
        );
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert!(host.borrow().realtime_screen_layout_is_current());
        let passes = page.vm().layout_pass_observability_for_test().1;
        let resolutions = host.borrow().element_style_resolutions_for_test();

        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"
const observer = new MutationObserver(() => {});
observer.observe(target, { attributes: true, attributeOldValue: true });
target.style.cssText = target.style.cssText;
JSON.stringify(observer.takeRecords().map(record => [record.attributeName, record.oldValue]))
"#,
                )
                .unwrap(),
            r#"[["style","width: 120px;"]]"#
        );
        assert!(host.borrow().realtime_screen_layout_is_current());
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "120"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(
            host.borrow().element_style_resolutions_for_test(),
            resolutions
        );

        page.vm_mut()
            .eval("target.style.cssText = 'width: 150px;'")
            .unwrap();
        assert!(!host.borrow().realtime_screen_layout_is_current());
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "150"
        );
    });
}

#[test]
fn realtime_same_css_text_resolves_urls_against_the_new_base() {
    run_page_vm_large_stack_async_test("realtime-cssom-base-change", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let images = page
            .vm_mut()
            .eval(
                r#"
const base = document.head.appendChild(document.createElement('base'));
base.href = '/a/';
const target = document.body.appendChild(document.createElement('div'));
target.style.cssText = 'background-image: url(image.png);';
const original = getComputedStyle(target).backgroundImage;
void target.offsetWidth;
base.href = '/b/';
const afterBase = getComputedStyle(target).backgroundImage;
void target.offsetWidth;

const observer = new MutationObserver(() => {});
observer.observe(target, {attributes: true, attributeOldValue: true});
target.style.cssText = target.style.cssText;
[original, afterBase, getComputedStyle(target).backgroundImage].join('|')
"#,
            )
            .unwrap();
        assert_eq!(
            images,
            concat!(
                r#"url("https://example.com/a/image.png")|"#,
                r#"url("https://example.com/a/image.png")|"#,
                r#"url("https://example.com/b/image.png")"#
            )
        );
    });
}

#[test]
fn realtime_synchronous_geometry_keeps_the_opportunity_but_avoids_another_build() {
    run_page_vm_large_stack_async_test("realtime-opportunity-after-getter", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut().eval("document.body.innerHTML='<style>#target{width:100px;height:10px}</style><div id=target></div>'").unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval("document.styleSheets[0].cssRules[0].style.width='240px'")
            .unwrap();
        let pending = page.current_rendering_opportunity().unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "240"
        );
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(page.current_rendering_opportunity(), Some(pending));
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut().eval("window.sheet=new CSSStyleSheet();sheet.replaceSync('#target{width:360px}');document.adoptedStyleSheets=[sheet]").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "360"
        );
        page.vm_mut()
            .eval("sheet.replaceSync('#target{width:480px}')")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "480"
        );
        page.vm_mut()
            .eval("document.adoptedStyleSheets=[sheet]")
            .unwrap();
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none(),
            "unchanged adoption must not resubscribe frames"
        );
    });
}

#[test]
fn realtime_claimed_opportunity_cannot_consume_a_replacement_document_request() {
    run_page_vm_large_stack_async_test("realtime-opportunity-replacement", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let deadline = page.next_rendering_opportunity_deadline_for_test().unwrap();
        page.admit_rendering_opportunity_at_for_test(deadline);
        let old = page
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .unwrap();
        page.vm_mut().eval("document.open();document.write('<!doctype html><div id=target style=width:270px></div>');document.close()").unwrap();
        let replacement = page.current_rendering_opportunity().unwrap();
        page.run_claimed_selected_page_task_for_test(old, &loader)
            .await
            .unwrap();
        assert_eq!(page.current_rendering_opportunity(), Some(replacement));
        assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "270"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_empty_document_waits_for_new_input_without_retrying() {
    run_page_vm_large_stack_async_test("realtime-opportunity-empty", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval("document.documentElement.remove()")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.vm_mut().eval("document.append(document.createElement('html'));document.documentElement.innerHTML='<body><div id=target style=width:90px></div></body>'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "90"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn legacy_layout_modes_do_not_schedule_rendering_opportunities() {
    run_page_vm_large_stack_async_test("legacy-without-opportunity", || async move {
        for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
            let loader =
                crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/legacy").unwrap(),
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut().eval("document.body.innerHTML='<style>div{width:100px}</style><div id=target></div>';target.style.width='200px';document.styleSheets[0].cssRules[0].style.height='20px'").unwrap();
            assert!(page.current_rendering_opportunity().is_none());
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
            assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
        }
    });
}

#[test]
fn realtime_failed_opportunity_reports_error_without_an_automatic_retry() {
    run_page_vm_large_stack_async_test("realtime-opportunity-failure", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime").unwrap(),
        );
        page.vm_mut()
            .eval("document.body.innerHTML='<div id=target style=width:100px></div>'")
            .unwrap();
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let deadline = page.next_rendering_opportunity_deadline_for_test().unwrap();
        page.admit_rendering_opportunity_at_for_test(deadline);
        let task = page.take_rendering_update_body_task_for_test().unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        host.borrow().simulate_active_layout_pass_for_test(true);
        let error = page
            .apply_selected_page_rendering_update_turn(task)
            .unwrap_err();
        host.borrow().simulate_active_layout_pass_for_test(false);
        assert_eq!(
            error.downcast_ref::<moli_layout::LayoutError>(),
            Some(&moli_layout::LayoutError::ReentrantLayoutPass)
        );
        assert!(page.current_rendering_opportunity().is_none());
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
        page.vm_mut().eval("target.style.width='240px'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("String(target.offsetWidth)").unwrap(),
            "240"
        );
    });
}

#[cfg(feature = "devtools")]
#[test]
fn realtime_screencast_uses_the_published_animation_sample() {
    use crate::runtime::{RendererCaptureScreencastFrameReply, RendererScreencastPaintSession};
    use std::{sync::Arc, time::Instant};

    run_page_vm_large_stack_async_test("realtime-screencast-animation-sample", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/screencast-animation").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let session = RendererScreencastPaintSession::default();
        let frames = session.frame_updates(|| Arc::new(tokio::sync::Notify::new()));
        let request = |known| crate::runtime::RendererCaptureScreencastFrameRequest {
            paint_session: Some(session.clone()),
            ..viewport_screencast_request(known)
        };
        let RendererCaptureScreencastFrameReply::Captured(initial) =
            page.capture_screencast_frame(request(None)).unwrap()
        else {
            panic!("initial screencast frame");
        };
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let start = Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        {
            let _sample = page.vm().enter_animation_task_time(true);
            page.vm_mut().eval("document.body.animate([{backgroundColor:'red'},{backgroundColor:'blue'}], 1000); void 0").unwrap();
        }
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(*frames.borrow(), Some(start));

        let middle = start + Duration::from_millis(500);
        host.borrow()
            .set_realtime_opportunity_clock_for_test(middle);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(*frames.borrow(), Some(middle));
        let passes = page.vm().layout_pass_observability_for_test().1;
        let RendererCaptureScreencastFrameReply::Captured(sample) = page
            .capture_screencast_frame(request(Some(initial.visual_state)))
            .unwrap()
        else {
            panic!("animated screencast frame");
        };
        assert_ne!(sample.image.bytes, initial.image.bytes);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);

        drop(frames);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(start + Duration::from_secs(1)),
            "only the playback end boundary should remain after the last consumer leaves"
        );
    });
}

#[cfg(feature = "molio")]
#[test]
fn realtime_viewport_samples_animations_once_per_frame() {
    use crate::runtime::RendererViewportSubscription;
    use moli_layout::PaintColor;
    use std::{sync::Arc, time::Instant};
    use tokio::sync::{Notify, watch};

    run_page_vm_large_stack_async_test("realtime-viewport-animation-sample", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/viewport-animation").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval("document.body.innerHTML = '<div id=box style=\"width:20px;height:20px;background:red\"></div>'")
            .unwrap();
        let (updates, frames) = watch::channel(None);
        let (display_tick_requests, requests) = watch::channel(None);
        page.subscribe_viewport_frames(RendererViewportSubscription {
            surface: crate::protocol_types::ViewportSurface {
                inner_width: 320,
                inner_height: 240,
                device_pixel_ratio: 1.0,
                ..Default::default()
            },
            viewport_revision: 1,
            initial_pointer_position: Some((12., 12.)),
            updates,
            cursor: watch::Sender::new(None),
            display_tick_requests,
            mouse_moves: Default::default(),
            resource_wake: Arc::new(Notify::new()),
        })
        .unwrap();
        let width = || {
            let frame = frames.borrow();
            frame
                .as_ref()
                .unwrap()
                .snapshot
                .as_ref()
                .unwrap()
                .fragments
                .iter()
                .filter_map(|fragment| fragment.solid_fill())
                .find(|(_, color, _)| *color == PaintColor::new(1., 0., 0., 1.))
                .unwrap()
                .0
                .width
        };
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let start = Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        run_opportunity(&mut page, &loader).await.unwrap();
        // The first hit updates :hover and requests a follow-up sample.
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(width(), 20.);
        assert_eq!(*requests.borrow(), None);

        let eval_at_sample = |page: &mut PageVm, script| {
            let _sample = page.vm().enter_animation_task_time(true);
            page.vm_mut().eval(script).unwrap();
        };
        eval_at_sample(
            &mut page,
            "window.motion = box.animate([{width:'20px'}, {width:'120px'}], {duration:1000, fill:'forwards'}); void 0",
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(*requests.borrow(), Some(1));

        let middle = start + Duration::from_millis(500);
        host.borrow()
            .set_realtime_opportunity_clock_for_test(middle);
        page.accept_viewport_display_tick(1, middle);
        let passes = page.vm().layout_pass_observability_for_test().1;
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(width(), 70.);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);

        eval_at_sample(&mut page, "motion.pause()");
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(width(), 70.);
        assert_eq!(*requests.borrow(), None);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );

        eval_at_sample(&mut page, "motion.play()");
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(*requests.borrow(), Some(1));
        page.set_document_activity(moli_page_types::DocumentActivity::new(false, false))
            .unwrap();
        assert_eq!(*requests.borrow(), None);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );

        page.set_document_activity(moli_page_types::DocumentActivity::new(true, true))
            .unwrap();
        assert_eq!(*requests.borrow(), Some(1));
        eval_at_sample(
            &mut page,
            "motion.onfinish = event => { window.finishTime = event.currentTime; }; motion.finish()",
        );
        page.set_document_activity(moli_page_types::DocumentActivity::new(false, false))
            .unwrap();
        while let Some(task) = page
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
        {
            assert_ne!(
                task.rendering_update_owner_and_kind().unwrap().1,
                RendererPageRenderingUpdateTaskKind::FrameLifecycle
            );
            page.run_claimed_selected_page_task_for_test(task, &loader)
                .await
                .unwrap();
        }
        assert_eq!(
            page.vm_mut().eval("String(window.finishTime)").unwrap(),
            "1000"
        );
        assert_eq!(width(), 70.);
        assert_eq!(*requests.borrow(), None);
    });
}
