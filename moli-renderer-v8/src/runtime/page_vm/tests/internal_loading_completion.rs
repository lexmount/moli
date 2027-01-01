//! P5 task-end contracts for declarative-refresh internal-loading tasks.
//!
//! WHATWG requires a declarative refresh to become due no earlier than the
//! Document's completely-loaded time. Chromium then posts a cancellable
//! `kInternalLoading` task after `LoadEventFinished()` and relies on the main
//! scheduler's ordinary task-end checkpoint. A detached Document cancels its
//! task instead of checkpointing a replacement realm.

use super::*;

async fn loaded_page_with_ready_meta_refresh(path: &str) -> PageVm {
    let mut page_vm = test_page_vm();
    page_vm
        .vm_mut()
        .eval(&format!(
            r#"
document.head.innerHTML = '<meta http-equiv="refresh" content="0;{path}">';
'ready'
"#,
        ))
        .expect("install declarative refresh");
    let local_executor = page_vm.local_executor.clone();

    local_executor
        .run(async move {
            let outcome = page_vm
                .finish_post_parse_execution_on_named_owner_lane(
                    Vec::new(),
                    PageVmInitStage::Load,
                    Instant::now(),
                )
                .await?;
            let PageVmNavigationTurnOutcome::Completed(page_vm) = outcome else {
                anyhow::bail!("load must complete before a zero-delay meta refresh is published")
            };
            assert!(
                !page_vm.vm().has_pending_location_navigation(),
                "load completion must publish rather than execute the internal-loading task"
            );
            Ok(*page_vm)
        })
        .await
        .expect("post-parse load completion should succeed")
}

async fn loaded_page_with_delayed_meta_refresh(path: &str, delay_seconds: &str) -> PageVm {
    let mut page_vm = test_page_vm();
    page_vm
        .vm_mut()
        .eval(&format!(
            r#"
document.head.innerHTML = '<meta http-equiv="refresh" content="{delay_seconds};{path}">';
'ready'
"#,
        ))
        .expect("install delayed declarative refresh");
    let local_executor = page_vm.local_executor.clone();

    local_executor
        .run(async move {
            let outcome = page_vm
                .finish_post_parse_execution_on_named_owner_lane(
                    Vec::new(),
                    PageVmInitStage::Load,
                    Instant::now(),
                )
                .await?;
            let PageVmNavigationTurnOutcome::Completed(page_vm) = outcome else {
                anyhow::bail!("load must complete before a delayed meta refresh is scheduled")
            };
            assert!(
                !page_vm.vm().has_pending_location_navigation(),
                "load completion must not activate a delayed meta refresh"
            );
            Ok(*page_vm)
        })
        .await
        .expect("post-parse delayed load completion should succeed")
}

async fn loaded_page_without_meta_refresh() -> PageVm {
    let page_vm = test_page_vm();
    let local_executor = page_vm.local_executor.clone();
    local_executor
        .run(async move {
            let outcome = page_vm
                .finish_post_parse_execution_on_named_owner_lane(
                    Vec::new(),
                    PageVmInitStage::Load,
                    Instant::now(),
                )
                .await?;
            let PageVmNavigationTurnOutcome::Completed(page_vm) = outcome else {
                anyhow::bail!("plain page load must complete")
            };
            Ok(*page_vm)
        })
        .await
        .expect("plain post-parse load completion should succeed")
}

fn queue_checkpoint_marker(page_vm: &mut PageVm, marker: &str) {
    page_vm
        .vm_mut()
        .eval_without_microtask_checkpoint_for_test(&format!(
            r#"
globalThis.{marker} = 0;
Promise.resolve().then(() => globalThis.{marker} += 1);
"reaction queued"
"#,
        ))
        .expect("queue checkpoint marker");
}

fn checkpoint_marker(page_vm: &mut PageVm, marker: &str) -> String {
    page_vm
        .vm_mut()
        .eval_without_microtask_checkpoint_for_test(&format!("String(globalThis.{marker})"))
        .expect("read checkpoint marker")
}

#[test]
fn internal_loading_body_activates_refresh_without_checkpointing() {
    run_page_vm_large_stack_async_test("internal-loading-body-completion", || async move {
        let mut page_vm = loaded_page_with_ready_meta_refresh("body.html").await;
        queue_checkpoint_marker(&mut page_vm, "__internalLoadingBodyCheckpoint");

        let outcome = page_vm
            .run_internal_loading_body_for_test()
            .expect("load completion should publish one internal-loading body");
        assert_eq!(
            outcome.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
        assert_eq!(
            checkpoint_marker(&mut page_vm, "__internalLoadingBodyCheckpoint"),
            "0",
            "the internal-loading body must leave task-end checkpoint authority to the selected dispatcher",
        );
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("the body should activate the declarative refresh navigation");
        assert_eq!(pending.url.as_str(), "https://example.com/body.html");
        assert_eq!(
            pending
                .entry_seed
                .as_ref()
                .and_then(|seed| seed.activation.as_ref())
                .and_then(|activation| activation.navigation_type.as_deref()),
            Some("replace"),
            "a refresh due within one second must replace the current entry"
        );
    });
}

#[test]
fn same_url_meta_refresh_uses_reload_navigation() {
    run_page_vm_large_stack_async_test("same-url-meta-refresh-reload", || async move {
        let mut page_vm = loaded_page_with_ready_meta_refresh("").await;
        let outcome = page_vm
            .run_internal_loading_body_for_test()
            .expect("load completion should publish the reload task");
        assert_eq!(
            outcome.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("same-URL declarative refresh should activate a reload");
        assert_eq!(pending.url.as_str(), "https://example.com/");
        assert_eq!(
            pending.browser_navigation_kind,
            moli_fetch::BrowserNavigationRequestKind::Reload,
            "same-URL meta refresh must preserve browser reload semantics"
        );
    });
}

#[test]
fn fragment_meta_refresh_stays_in_the_current_document() {
    run_page_vm_large_stack_async_test("fragment-meta-refresh", || async move {
        let mut page_vm = loaded_page_with_ready_meta_refresh("#done").await;
        let original_owner = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("test page should have a document owner");
        let outcome = page_vm
            .run_internal_loading_body_for_test()
            .expect("load completion should publish the fragment refresh task");
        assert_eq!(
            outcome.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
        assert!(
            !page_vm.vm().has_pending_location_navigation(),
            "a fragment refresh must not hand a cross-document request to the browser"
        );
        assert_eq!(
            page_vm.vm().current_main_document_task_owner(),
            Some(original_owner),
            "a fragment refresh must retain the exact Document"
        );
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("location.href")
                .expect("current URL should remain observable"),
            "https://example.com/#done"
        );
    });
}

#[test]
fn selected_internal_loading_task_checkpoints_without_draining_runtime_work() {
    run_page_vm_large_stack_async_test("selected-internal-loading-completion", || async move {
        let mut page_vm = loaded_page_with_ready_meta_refresh("selected.html").await;
        let loader = page_vm.request_client.clone();
        queue_checkpoint_marker(&mut page_vm, "__selectedInternalLoadingCheckpoint");
        page_vm.vm_mut().enqueue_test_pending_runtime_source_load();

        assert!(
            page_vm
                .run_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::InternalLoading,
                    &loader,
                )
                .await
                .expect("selected internal-loading dispatcher should succeed"),
            "one exact internal-loading task must enter the production selected dispatcher",
        );
        assert_eq!(
            checkpoint_marker(&mut page_vm, "__selectedInternalLoadingCheckpoint"),
            "1",
            "a current internal-loading task must submit its ordinary task-end checkpoint",
        );
        assert_eq!(
            page_vm
                .vm()
                .document_runtime
                .runtime_script_work()
                .dynamic_scripts
                .pending_source_load_count_for_test(),
            1,
            "state-only internal-loading completion must not drain unrelated runtime work",
        );
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("the selected task should activate the declarative refresh navigation");
        assert_eq!(pending.url.as_str(), "https://example.com/selected.html");
    });
}

#[test]
fn selected_internal_loading_task_blocked_by_competing_navigation_still_checkpoints() {
    run_page_vm_large_stack_async_test(
        "not-activated-internal-loading-completion",
        || async move {
            let mut page_vm = loaded_page_with_ready_meta_refresh("superseded.html").await;
            let loader = page_vm.request_client.clone();
            page_vm
                .vm_mut()
                .eval("location.href = 'competing.html'; 'competing navigation queued'")
                .expect("queue competing navigation");
            queue_checkpoint_marker(&mut page_vm, "__suppressedInternalLoadingCheckpoint");

            assert!(
                page_vm
                    .run_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::InternalLoading,
                        &loader,
                    )
                    .await
                    .expect("suppressed internal-loading dispatcher should succeed"),
                "the superseded internal-loading body remains one selected Page task",
            );
            assert_eq!(
                checkpoint_marker(&mut page_vm, "__suppressedInternalLoadingCheckpoint"),
                "1",
                "a selected no-op body still reaches the ordinary task-end checkpoint",
            );
            let pending = page_vm
                .vm_mut()
                .take_pending_location_navigation_with_seed()
                .expect("the competing navigation must remain authoritative");
            assert_eq!(pending.url.as_str(), "https://example.com/competing.html");
        },
    );
}

#[test]
fn stale_claimed_internal_loading_task_does_not_checkpoint_replacement_document() {
    run_page_vm_large_stack_async_test("stale-internal-loading-completion", || async move {
        let mut page_vm = loaded_page_with_ready_meta_refresh("stale.html").await;
        let loader = page_vm.request_client.clone();
        let claimed = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::InternalLoading)
            .expect("the old Document should retain one opaque internal-loading claim");

        page_vm
            .vm_mut()
            .eval("document.open(); document.write('<p>replacement</p>'); document.close();")
            .expect("replace Document before the claimed task executes");
        queue_checkpoint_marker(&mut page_vm, "__staleInternalLoadingCheckpoint");
        page_vm
            .run_claimed_selected_page_task_for_test(claimed, &loader)
            .await
            .expect("stale internal-loading dispatcher should succeed");

        assert_eq!(
            checkpoint_marker(&mut page_vm, "__staleInternalLoadingCheckpoint"),
            "0",
            "a detached Document's task must not checkpoint its replacement realm",
        );
        assert!(
            !page_vm.vm().has_pending_location_navigation(),
            "a stale declarative refresh must not navigate the replacement Document",
        );
    });
}

#[test]
fn delayed_meta_refresh_becomes_one_internal_loading_turn_at_its_deadline() {
    run_page_vm_large_stack_async_test("delayed-meta-refresh-deadline", || async move {
        let mut page_vm = loaded_page_with_delayed_meta_refresh("delayed.html", "1").await;
        assert!(
            page_vm.run_internal_loading_body_for_test().is_none(),
            "a delayed refresh must not enter the internal-loading source at load completion"
        );
        let deadline = page_vm
            .next_internal_loading_deadline_for_test()
            .expect("delayed refresh must register an internal-loading deadline");
        assert_eq!(
            page_vm.vm().next_timeout_deadline(),
            None,
            "a declarative refresh must not register a Window/V8 timer"
        );

        super::super::wait_for_page_timer_deadline(Some(deadline)).await;
        let outcome = page_vm
            .run_internal_loading_body_for_test()
            .expect("the due source must expose one internal-loading body directly");
        assert_eq!(
            outcome.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("the internal-loading body should activate delayed refresh navigation");
        assert_eq!(pending.url.as_str(), "https://example.com/delayed.html");
    });
}

#[test]
fn post_load_meta_insertion_schedules_the_document_owned_refresh_task() {
    run_page_vm_large_stack_async_test("dynamic-delayed-meta-refresh", || async move {
        let mut page_vm = loaded_page_without_meta_refresh().await;
        assert!(
            page_vm.next_internal_loading_deadline_for_test().is_none(),
            "a page without a refresh must not own an internal-loading deadline"
        );

        page_vm
            .vm_mut()
            .eval(
                r#"
const meta = document.createElement('meta');
meta.setAttribute('http-equiv', 'refresh');
meta.setAttribute('content', '60;must-not-win.html');
document.head.append(meta);
'scheduled'
"#,
            )
            .expect("insert a refresh meta after load");
        let original_deadline = page_vm
            .next_internal_loading_deadline_for_test()
            .expect("the connected insertion should post its first refresh candidate");
        page_vm
            .vm_mut()
            .eval(
                r#"
document.querySelector('meta[http-equiv="refresh"]')
    .setAttribute('content', '1;dynamic.html');
'rescheduled'
"#,
            )
            .expect("replace the connected meta refresh through an attribute mutation");
        let deadline = page_vm
            .next_internal_loading_deadline_for_test()
            .expect("the live Document scheduler should replace the inserted refresh");
        assert!(
            deadline < original_deadline,
            "a shorter attribute-mutation candidate must replace the posted task"
        );
        assert_eq!(
            page_vm.vm().next_timeout_deadline(),
            None,
            "dynamic declarative refresh must remain outside the Window timer heap"
        );

        super::super::wait_for_page_timer_deadline(Some(deadline)).await;
        let outcome = page_vm
            .run_internal_loading_body_for_test()
            .expect("the inserted refresh should become one due internal-loading task");
        assert_eq!(
            outcome.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("the inserted refresh should activate navigation");
        assert_eq!(pending.url.as_str(), "https://example.com/dynamic.html");
    });
}

#[test]
fn post_load_meta_refresh_through_a_cached_head_survives_gc() {
    run_page_vm_large_stack_async_test("post-gc-meta-refresh", || async move {
        crate::script_vm::ScriptVm::initialize_for_dom_lifetime_tests();
        let mut page_vm = loaded_page_without_meta_refresh().await;
        page_vm
            .vm_mut()
            .eval(
                r#"
                const headForRefresh = document.head;
                const refresh = document.createElement('meta');
                refresh.httpEquiv = 'refresh';
                refresh.content = '0;after-gc.html';
                const discarded = new WeakRef(document.createElement('div'));
                "#,
            )
            .unwrap();
        page_vm.vm_mut().collect_at_turn_boundary_for_test();
        page_vm.vm_mut().collect_at_turn_boundary_for_test();
        // Looking up document.head again can repopulate the named indexes.
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("headForRefresh.appendChild(refresh); !discarded.deref()")
                .unwrap(),
            "true"
        );
        page_vm
            .run_internal_loading_body_for_test()
            .expect("inserting the meta should post a refresh after load");
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("the refresh should activate navigation");
        assert_eq!(pending.url.as_str(), "https://example.com/after-gc.html");
    });
}

#[test]
fn equal_meta_declarations_do_not_activate_an_already_claimed_refresh() {
    run_page_vm_large_stack_async_test("equivalent-meta-refresh-mutation", || async move {
        for mutation in [
            r#"document.querySelector('meta[http-equiv="refresh"]').setAttribute('content', '1;./stable.html')"#,
            r#"document.head.insertAdjacentHTML('beforeend', '<meta http-equiv="refresh" content="1;stable.html">')"#,
        ] {
            let mut page_vm = loaded_page_with_delayed_meta_refresh("stable.html", "1").await;
            let original_deadline = page_vm
                .next_internal_loading_deadline_for_test()
                .expect("load should arm the original delayed refresh");
            super::super::wait_for_page_timer_deadline(Some(original_deadline)).await;
            let original = page_vm
                .page_task_executor_sources_for_test()
                .take_internal_loading_for_executor_test()
                .expect("claim the original payload before the new declaration replaces it");
            page_vm
                .vm_mut()
                .eval(mutation)
                .expect("process a new declaration with the same resolved target");

            let replacement_deadline = page_vm
                .next_internal_loading_deadline_for_test()
                .expect("the replacement declaration must still own a post");
            assert!(replacement_deadline > original_deadline);
            let obsolete = page_vm.apply_selected_page_internal_loading_turn(original);
            assert_eq!(
            obsolete.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationNotActivated,
            },
            "the old same-URL payload must not activate the new declaration early",
        );
            assert!(
                page_vm
                    .vm_mut()
                    .take_pending_location_navigation_with_seed()
                    .is_none()
            );
            assert_eq!(
                page_vm.next_internal_loading_deadline_for_test(),
                Some(replacement_deadline),
                "the obsolete payload must leave the new declaration scheduled",
            );
            super::super::wait_for_page_timer_deadline(Some(replacement_deadline)).await;
            let replacement = page_vm.run_internal_loading_body_for_test().unwrap();
            assert_eq!(
            replacement.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
            let pending = page_vm
                .vm_mut()
                .take_pending_location_navigation_with_seed()
                .unwrap();
            assert_eq!(pending.url.as_str(), "https://example.com/stable.html");
        }
    });
}

#[test]
fn same_value_meta_attribute_sets_restart_the_document_owned_deadline() {
    run_page_vm_large_stack_async_test("same-value-meta-refresh-mutation", || async move {
        for records_enabled in [false, true] {
            for mutation in [
                "meta.content = meta.content",
                "meta.setAttribute('content', meta.getAttribute('content'))",
                "meta.setAttributeNS(null, 'content', meta.getAttribute('content'))",
                "meta.httpEquiv = meta.httpEquiv",
                "meta.setAttributeNS(null, 'http-equiv', meta.getAttribute('http-equiv'))",
            ] {
                let mut page_vm =
                    loaded_page_with_delayed_meta_refresh("same-value.html", "60").await;
                page_vm
                    .vm_mut()
                    .eval("const meta = document.querySelector('meta')")
                    .unwrap();
                if records_enabled {
                    page_vm.vm_mut().eval("const observer = new MutationObserver(() => {}); observer.observe(meta, {attributes: true, attributeOldValue: true})").unwrap();
                }
                let original = page_vm.next_internal_loading_deadline_for_test().unwrap();
                page_vm.vm_mut().eval(mutation).unwrap();
                assert!(
                    page_vm.next_internal_loading_deadline_for_test().unwrap() > original,
                    "{mutation}, observers={records_enabled}",
                );
            }
        }
    });
}

#[test]
fn unrelated_dom_mutation_preserves_the_original_refresh_deadline() {
    run_page_vm_large_stack_async_test("unrelated-meta-refresh-mutation", || async move {
        let mut page_vm = loaded_page_with_delayed_meta_refresh("stable.html", "60").await;
        let original = page_vm.next_internal_loading_deadline_for_test().unwrap();
        page_vm
            .vm_mut()
            .eval("document.body.append(document.createElement('div'))")
            .unwrap();
        assert_eq!(
            page_vm.next_internal_loading_deadline_for_test(),
            Some(original)
        );
    });
}

#[test]
fn main_meta_refresh_uses_exact_attribute_identity() {
    run_page_vm_large_stack_async_test("meta-refresh-attribute-identity", || async move {
        for (mutation, restarts) in [
            ("meta.setAttributeNS(null, 'CONTENT', String(i))", false),
            ("meta.setAttributeNS('', 'HTTP-EQUIV', String(i))", false),
            (
                "meta.setAttributeNS('urn:test', 'content', String(i))",
                false,
            ),
            ("meta.setAttribute('CONTENT', meta.content)", true),
            ("meta.setAttribute('HTTP-EQUIV', meta.httpEquiv)", true),
        ] {
            let mut page_vm = loaded_page_with_delayed_meta_refresh("#done", "60").await;
            page_vm
                .vm_mut()
                .eval("const meta = document.querySelector('meta')")
                .unwrap();
            let mut deadline = page_vm.next_internal_loading_deadline_for_test().unwrap();
            for i in 0..3 {
                page_vm
                    .vm_mut()
                    .eval(&format!("{{const i = {i}; {mutation};}}"))
                    .unwrap();
                let updated = page_vm.next_internal_loading_deadline_for_test().unwrap();
                if restarts {
                    assert!(updated > deadline, "{mutation}");
                } else {
                    assert_eq!(updated, deadline, "{mutation}");
                }
                deadline = updated;
            }
        }
    });
}

#[test]
fn same_value_namespaced_meta_plain_setters_preserve_the_refresh_deadline() {
    run_page_vm_large_stack_async_test("namespaced-meta-refresh-mutation", || async move {
        for records_enabled in [false, true] {
            for name in ["content", "http-equiv"] {
                let mut page_vm = loaded_page_with_delayed_meta_refresh("stable.html", "60").await;
                page_vm
                    .vm_mut()
                    .eval(&format!(
                        r#"
const meta = document.querySelector('meta');
const name = {name:?};
const value = meta.getAttribute(name);
meta.removeAttribute(name);
meta.setAttributeNS('urn:test', name, value);
meta.setAttributeNS(null, name, value);
"#
                    ))
                    .unwrap();
                if records_enabled {
                    page_vm.vm_mut().eval("const observer = new MutationObserver(() => {}); observer.observe(meta, {attributes: true})").unwrap();
                }
                let original = page_vm.next_internal_loading_deadline_for_test().unwrap();
                let records = page_vm
                    .vm_mut()
                    .eval(
                        r#"
meta.setAttribute(name, meta.getAttribute(name));
JSON.stringify(typeof observer === 'undefined' ? [] :
    observer.takeRecords().map(r => [r.attributeName, r.attributeNamespace]))
"#,
                    )
                    .unwrap();
                assert_eq!(
                    page_vm.next_internal_loading_deadline_for_test(),
                    Some(original),
                    "{name}, observers={records_enabled}",
                );
                if records_enabled {
                    assert_eq!(records, format!(r#"[["{name}","urn:test"]]"#),);
                }
            }
        }
    });
}

#[test]
fn document_open_preserves_an_active_delayed_meta_refresh_deadline() {
    run_page_vm_large_stack_async_test("document-open-delayed-meta-refresh", || async move {
        let mut page_vm = loaded_page_with_delayed_meta_refresh("must-run.html", "1").await;
        let original_owner = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("test page should have a document owner");
        let original_deadline = page_vm
            .next_internal_loading_deadline_for_test()
            .expect("the original Document must own a delayed refresh task");

        page_vm
            .vm_mut()
            .eval("document.open(); document.write('<p>replacement</p>'); document.close();")
            .expect("open a replacement parser before the refresh deadline");
        assert_ne!(
            page_vm.vm().current_main_document_task_owner(),
            Some(original_owner),
            "document.open should rotate the exact Document owner"
        );
        assert_eq!(
            page_vm.next_internal_loading_deadline_for_test(),
            Some(original_deadline),
            "Blink keeps an already armed nonzero refresh at its original deadline"
        );
        super::super::wait_for_page_timer_deadline(Some(original_deadline)).await;
        let outcome = page_vm
            .run_internal_loading_body_for_test()
            .expect("the rebound refresh should become ready at its original deadline");
        assert_eq!(
            outcome.action.target_effect,
            crate::page_task_queue::PageInternalLoadingTargetEffect::AppliedToCurrentOwner {
                effect: crate::page_task_queue::PageOwnedInternalLoadingTaskEffect::MetaRefreshNavigationActivated,
            },
        );
        let pending = page_vm
            .vm_mut()
            .take_pending_location_navigation_with_seed()
            .expect("the active refresh must navigate after document.open()");
        assert_eq!(pending.url.as_str(), "https://example.com/must-run.html");
    });
}
