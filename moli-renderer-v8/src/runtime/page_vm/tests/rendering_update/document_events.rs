use super::realtime_opportunity::run_opportunity;
use super::*;
use moli_page_types::LayoutPolicy;

const POLICIES: [LayoutPolicy; 3] = [
    LayoutPolicy::Mock,
    LayoutPolicy::Lazy,
    LayoutPolicy::Realtime,
];

async fn run_rendering_update(
    page: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
) -> anyhow::Result<bool> {
    if page.vm().layout_policy().is_realtime() {
        if page
            .next_rendering_opportunity_deadline_for_test()
            .is_none()
        {
            return Ok(false);
        }
        run_opportunity(page, loader).await?;
        Ok(true)
    } else {
        page.run_exact_selected_page_task_for_test(
            PageSelectedTaskTestSelector::RenderingUpdate,
            loader,
        )
        .await
    }
}

async fn drain_rendering_updates(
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
