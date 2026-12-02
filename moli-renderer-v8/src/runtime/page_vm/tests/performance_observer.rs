use std::{cell::RefCell, rc::Rc};

use super::*;
use crate::{
    frame_owner_model::FrameDocumentLocalWindowTransition,
    runtime::{RendererOutputStreamIdentity, RendererTurnOutputJournal},
    script_vm::RendererPageScriptEnvironment,
};

#[test]
fn performance_observer_notifications_follow_retained_initial_window() {
    run_page_vm_large_stack_async_test("performance-observer-initial-window", || async {
        let _js_runtime = crate::JsRuntime::initialize();
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let page_id = PageId::new_for_testing(1);
        let mut hooks = PageVmRuntimeHooks::standalone_without_owner_reservation_for_test();
        let source = hooks
            .standalone_page_task_residence()
            .unwrap()
            .runtime_source();
        let bootstrap = hooks
            .create_renderer_document_isolate_bootstrap(source.clone(), &Default::default())
            .expect("initial document isolate")
            .renderer_document_isolate_bootstrap;
        let environment = RendererPageScriptEnvironment::new(
            1,
            bootstrap.clone_renderer_document_isolate_handle_for_owner_retention(),
            bootstrap.inspector_isolate_backend_handle(),
            source,
            RendererTurnOutputJournal::new(
                RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
            ),
            Default::default(),
        );
        hooks.renderer_page_script_environment = Some(environment.clone());
        hooks.prepared_renderer_document_isolate_bootstrap = Some(Rc::new(RefCell::new(Some(
            bootstrap.with_renderer_page_script_environment(environment.clone()),
        ))));
        let mut page_vm = test_page_vm_with_loader_document_url_and_hooks(
            &loader,
            Vec::new(),
            Url::parse("about:blank").unwrap(),
            hooks,
        );
        let local_executor = page_vm.local_executor.clone();
        local_executor
            .run(async move {
                page_vm
                    .vm_mut()
                    .with_default_context_scope_for_test(|_, host| {
                        unsafe { &mut *host }.mark_main_document_initial_empty();
                        Ok(())
                    })?;
                page_vm.vm_mut().eval(
                    r#"
globalThis.initialDocument = document;
performance.mark("before-commit");
new PerformanceObserver(() => {}).observe({type: "mark", buffered: true});
"queued"
"#,
                )?;
                let selector = PageSelectedTaskTestSelector::PerformanceTimeline;
                let old_task = page_vm
                    .claim_exact_selected_page_task_for_test(selector)
                    .expect("initial document queued a notification");
                let old_root = page_vm.document_lifecycle.identity().document;

                let inherited = page_vm
                    .vm_mut()
                    .capture_about_blank_reload_environment(true)?;
                assert_eq!(
                    page_vm.vm().initial_window_transition_for_commit(
                        inherited.origin(),
                        &inherited.policy_container,
                        Some(&inherited),
                    )?,
                    FrameDocumentLocalWindowTransition::ReuseInitialEmptyLocalWindow,
                );
                let mut bootstrap = environment.bootstrap_replacement_document_isolate()?;
                bootstrap.initial_document_environment = Some(inherited);
                let mut hooks = page_vm.runtime_hooks.clone().for_cross_document_commit();
                hooks.prepared_renderer_document_isolate_bootstrap =
                    Some(Rc::new(RefCell::new(Some(bootstrap))));
                page_vm.record_main_navigation_commit();
                hooks.reused_initial_window = Some(Rc::new(RefCell::new(page_vm.vm.take())));
                let mut page_vm = test_page_vm_with_loader_document_url_and_hooks(
                    &loader,
                    Vec::new(),
                    Url::parse("about:blank").unwrap(),
                    hooks,
                );
                assert_ne!(old_root, page_vm.document_lifecycle.identity().document);
                assert_eq!(
                    page_vm
                        .vm_mut()
                        .eval("String(initialDocument !== document)")?,
                    "true"
                );

                page_vm.vm_mut().eval(
                    r#"
globalThis.afterCommitMarks = [];
new PerformanceObserver(list => afterCommitMarks.push(...list.getEntries().map(e => e.name)))
    .observe({type: "mark"});
performance.mark("after-commit");
"queued"
"#,
                )?;
                page_vm
                    .run_claimed_selected_page_task_for_test(old_task, &loader)
                    .await?;
                assert_eq!(
                    page_vm.vm_mut().eval("JSON.stringify(afterCommitMarks)")?,
                    "[]"
                );

                assert!(
                    page_vm
                        .run_exact_selected_page_task_for_test(selector, &loader)
                        .await?
                );
                assert_eq!(
                    page_vm.vm_mut().eval("JSON.stringify(afterCommitMarks)")?,
                    r#"["after-commit"]"#,
                );
                assert!(
                    !page_vm
                        .run_exact_selected_page_task_for_test(selector, &loader)
                        .await?
                );
                Ok::<_, anyhow::Error>(())
            })
            .await
            .expect("observer notification should survive the retained Window commit");
    });
}
