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
        "fullscreen fixture must settle: {:?}",
        page.vm().layout_policy()
    );
}

async fn fullscreen_page(
    loader: &crate::network::ResourceRequestClient,
    policy: LayoutPolicy,
) -> PageVm {
    let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
        loader,
        Url::parse("https://example.com/fullscreen").unwrap(),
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
            let mut page = fullscreen_page(&loader, policy).await;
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
            let mut page = fullscreen_page(&loader, policy).await;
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
            let mut page = fullscreen_page(&loader, policy).await;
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
