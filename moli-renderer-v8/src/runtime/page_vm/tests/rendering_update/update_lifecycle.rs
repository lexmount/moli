// Tests grouped by behavior. Shared fixtures live in the parent module.
use super::*;

#[tokio::test(flavor = "current_thread")]
async fn page_reveal_after_domcontentloaded_uses_rendering_source_without_a_timer() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let (mut page_vm, _queue, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/document-reveal-source")?,
        );
        page_vm.vm_mut().eval(
            r#"
globalThis.revealEvents = [];
const RevealEvent = PageRevealEvent;
onpagereveal = event => revealEvents.push([
    event instanceof RevealEvent, event.isTrusted, event.target === window,
    event.viewTransition === null, event.bubbles, event.cancelable
]);
window.PageRevealEvent = () => { throw new Error('author constructor'); };
'installed'
"#,
        )?;
        let owner =
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
        assert_eq!(page_vm.vm_mut().eval("revealEvents.length")?, "0");
        assert!(page_vm.vm().next_timeout_deadline().is_none());
        let task = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("the parser lifecycle must request a rendering opportunity");
        let (selected_owner, kind) = task.rendering_update_owner_and_kind().unwrap();
        assert_eq!(
            selected_owner.target().generation().unwrap().owner(),
            crate::native_bridge::WindowDocumentOwner::Frame(owner)
        );
        assert_eq!(kind, RendererPageRenderingUpdateTaskKind::DocumentReveal);
        page_vm
            .run_claimed_selected_page_task_for_test(task, &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("JSON.stringify(revealEvents)")?,
            "[[true,true,true,true,false,false]]"
        );
        assert!(page_vm.vm().next_timeout_deadline().is_none());
        assert!(
            page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .is_none()
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("Document reveal must use the exact rendering source");
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_document_defers_autofocus_until_reveal() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let (mut page_vm, _queue, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/hidden-autofocus")?,
        );
        page_vm.vm_mut().set_document_activity_for_bootstrap(
            moli_page_types::DocumentActivity::new(false, false),
        );
        page_vm.vm_mut().eval(
            r#"
document.body.innerHTML = '<input id="candidate" autofocus>';
globalThis.order = [];
onpagereveal = () => order.push("reveal");
candidate.onfocus = () => order.push("focus");
window.onfocus = () => order.push("window");
"#,
        )?;
        dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
        assert!(
            page_vm
                .next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        assert!(
            page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate
                )
                .is_none(),
            "a hidden document must defer rendering until it becomes visible"
        );
        assert_eq!(
            page_vm.vm_mut().eval("document.activeElement.tagName")?,
            "BODY"
        );
        assert_eq!(page_vm.vm_mut().eval("order.length")?, "0");

        page_vm
            .vm_mut()
            .set_document_activity(moli_page_types::DocumentActivity::default())?;
        let task = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("becoming visible must request a rendering update");
        page_vm
            .run_claimed_selected_page_task_for_test(task, &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("order.join('|')")?,
            "reveal|focus|window"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("autofocus must wait for the visible rendering opportunity");
}

#[tokio::test(flavor = "current_thread")]
async fn page_reveal_waits_for_visibility_and_fires_once() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for observed in [false, true] {
            let (mut page_vm, _queue, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/hidden-document-reveal")?,
            );
            page_vm.vm_mut().set_document_activity_for_bootstrap(
                moli_page_types::DocumentActivity::new(false, false),
            );
            if observed {
                page_vm
                    .vm_mut()
                    .eval("globalThis.reveals=0; onpagereveal=()=>reveals++")?;
            }
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
            let document = page_vm.vm().document_runtime.document_handle();
            // This standalone Page fixture eagerly initializes its default world.
            let realms_before = page_vm
                .vm()
                .runtime_realm_inventory()
                .into_iter()
                .map(|realm| realm.context_id)
                .collect::<Vec<_>>();
            assert_eq!(realms_before.len(), 1);
            assert!(
                !page_vm
                    .vm()
                    .document_runtime
                    .dom_host()
                    .node(document)
                    .unwrap()
                    .as_document()
                    .unwrap()
                    .has_been_revealed()
            );
            assert!(
                page_vm
                    .claim_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::RenderingUpdate
                    )
                    .is_none()
            );

            page_vm
                .vm_mut()
                .set_document_activity(moli_page_types::DocumentActivity::default())?;
            let task = page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .expect("becoming visible must request the first rendering opportunity");
            assert_eq!(
                task.rendering_update_owner_and_kind().unwrap().1,
                RendererPageRenderingUpdateTaskKind::EnvironmentChange
            );
            page_vm
                .run_claimed_selected_page_task_for_test(task, &loader)
                .await?;
            assert!(
                page_vm
                    .vm()
                    .document_runtime
                    .dom_host()
                    .node(document)
                    .unwrap()
                    .as_document()
                    .unwrap()
                    .has_been_revealed()
            );
            assert_eq!(
                page_vm
                    .vm()
                    .runtime_realm_inventory()
                    .into_iter()
                    .map(|realm| realm.context_id)
                    .collect::<Vec<_>>(),
                realms_before
            );
            for visible in [false, true] {
                page_vm
                    .vm_mut()
                    .set_document_activity(moli_page_types::DocumentActivity::new(
                        visible, visible,
                    ))?;
                let task = page_vm.claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                );
                assert!(task.is_some());
                if let Some(task) = task {
                    assert_eq!(
                        task.rendering_update_owner_and_kind().unwrap().1,
                        RendererPageRenderingUpdateTaskKind::EnvironmentChange
                    );
                    page_vm
                        .run_claimed_selected_page_task_for_test(task, &loader)
                        .await?;
                }
            }
            if observed {
                assert_eq!(page_vm.vm_mut().eval("String(reveals)")?, "1");
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("only the first visible rendering opportunity reveals each Document");
}

#[tokio::test(flavor = "current_thread")]
async fn page_reveal_flushes_new_autofocus_before_environment_reporting() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let (mut page_vm, _queue, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader, Url::parse("https://example.com/reveal-focus-media")?,
        );
        page_vm.vm_mut().eval(r#"
            globalThis.order=[];
            onpagereveal=()=>{
              order.push('reveal:'+document.activeElement.tagName);
              const input=document.createElement('input');input.id='from-reveal';input.autofocus=true;
              input.addEventListener('focus',event=>order.push('focus:'+input.id+':'+event.isTrusted));
              document.body.append(input);
            };
            matchMedia('(prefers-color-scheme: dark)').onchange=()=>order.push('media:'+document.activeElement.id);
            'installed'
        "#)?;
        page_vm.vm_mut().set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
            color_scheme: Some("dark".to_owned()), ..Default::default()
        });
        dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
        let task=page_vm.claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("media changes and reveal share the initial rendering opportunity");
        assert_eq!(task.rendering_update_owner_and_kind().unwrap().1, RendererPageRenderingUpdateTaskKind::FrameLifecycle);
        assert_eq!(page_vm.vm_mut().eval("order.length")?, "0");
        page_vm.run_claimed_selected_page_task_for_test(task, &loader).await?;
        assert_eq!(page_vm.vm_mut().eval("order.join('|')")?, "reveal:BODY|focus:from-reveal:true|media:from-reveal");
        Ok::<_, anyhow::Error>(())
    }).await.expect("reveal and autofocus precede later phases of every rendering opportunity");
}

#[tokio::test(flavor = "current_thread")]
async fn main_document_autofocus_runs_as_a_rendering_update_after_domcontentloaded() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/post-parse-autofocus").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
document.body.innerHTML = `<input id="defaultFocus" autofocus>`;
globalThis.__autofocusOrder = [];
document.addEventListener("DOMContentLoaded", () => {
  __autofocusOrder.push("dcl");
  Promise.resolve().then(() => __autofocusOrder.push("dcl-microtask"));
});
defaultFocus.addEventListener("focus", () => {
  __autofocusOrder.push("focus");
  Promise.resolve().then(() => __autofocusOrder.push("focus-microtask"));
});
"installed"
"#,
        )?;
        let owner =
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;

        assert_eq!(
            page_vm.vm_mut().eval("__autofocusOrder.join('|')")?,
            "dcl|dcl-microtask",
            "DOMContentLoaded and its checkpoint must finish before autofocus"
        );
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("document.activeElement === defaultFocus")?,
            "false",
            "the lifecycle body must only publish autofocus rendering work"
        );

        let claimed = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("post-parse autofocus should publish one exact rendering task");
        let (selected_owner, selected_kind) = claimed
            .rendering_update_owner_and_kind()
            .expect("rendering selector must preserve the exact task identity");
        assert_eq!(page_vm.vm().current_main_document_task_owner(), Some(owner));
        assert!(matches!(
            selected_owner.target(),
            crate::page_task_queue::RenderingUpdateTarget::Document { .. }
        ));
        assert_eq!(
            selected_kind,
            RendererPageRenderingUpdateTaskKind::FrameLifecycle
        );
        page_vm
            .run_claimed_selected_page_task_for_test(claimed, &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("__autofocusOrder.join('|')")?,
            "dcl|dcl-microtask|focus|focus-microtask",
            "the selected rendering task must own autofocus callback completion"
        );
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("document.activeElement === defaultFocus")?,
            "true"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("post-parse autofocus rendering-update test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn late_autofocus_insertion_queues_a_rendering_update_across_load_boundaries() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        for phase in ["before-load", "load-listener", "after-load"] {
            let document_url = Url::parse("https://example.com/late-autofocus").unwrap();
            let (mut page_vm, _resource_source, _owner_wake_rx) =
                page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

            let owner =
                dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
            finish_initial_document_reveals_for_rendering_test(&mut page_vm, &loader).await?;
            assert!(
                page_vm
                    .claim_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::RenderingUpdate,
                    )
                    .is_none(),
                "a Document without candidates has no autofocus rendering task"
            );

            page_vm.vm_mut().eval(
                r#"
let lateFocus;
function insertLateAutofocus() {
  lateFocus = document.createElement('input');
  lateFocus.autofocus = true;
  lateFocus.disabled = true;
  document.body.appendChild(lateFocus);
  // Focusability must be resolved after the inserting task's checkpoint.
  Promise.resolve().then(() => { lateFocus.disabled = false; });
}
"installed"
"#,
            )?;
            if phase == "load-listener" {
                page_vm
                    .vm_mut()
                    .eval("addEventListener('load', insertLateAutofocus, {once: true})")?;
            }
            if phase != "before-load" {
                execute_main_document_lifecycle_on_owner_local_task(
                    &mut page_vm,
                    MainDocumentLifecycleBody::WindowLoad { owner },
                )
                .await?;
                assert_eq!(page_vm.vm_mut().eval("document.readyState")?, "complete");
            } else {
                assert_eq!(page_vm.vm_mut().eval("document.readyState")?, "interactive");
            }
            if phase != "load-listener" {
                page_vm.vm_mut().eval("insertLateAutofocus()")?;
            }
            assert_eq!(
                page_vm
                    .vm_mut()
                    .eval("document.activeElement === lateFocus")?,
                "false",
                "{phase}: insertion must queue autofocus instead of focusing synchronously"
            );

            let claimed = page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .unwrap_or_else(|| panic!("{phase}: insertion should publish the late candidate"));
            let (selected_owner, selected_kind) = claimed
                .rendering_update_owner_and_kind()
                .expect("rendering selector must retain the exact task identity");
            assert_eq!(page_vm.vm().current_main_document_task_owner(), Some(owner));
            assert!(matches!(
                selected_owner.target(),
                crate::page_task_queue::RenderingUpdateTarget::Document { .. }
            ));
            assert_eq!(
                selected_kind,
                RendererPageRenderingUpdateTaskKind::FrameLifecycle
            );
            page_vm
                .run_claimed_selected_page_task_for_test(claimed, &loader)
                .await?;
            assert_eq!(
                page_vm
                    .vm_mut()
                    .eval("document.activeElement === lateFocus")?,
                "true",
                "{phase}: an input enabled before the rendering update must receive focus"
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("late autofocus rendering-update test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn late_autofocus_rendering_update_coalesces_and_rechecks_candidates() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        for mutation in ["first.remove()", "manual.focus()"] {
            let document_url = Url::parse("https://example.com/late-autofocus-recheck").unwrap();
            let (mut page_vm, _resource_source, _owner_wake_rx) =
                page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
            page_vm.vm_mut().eval(
                r#"
const first = document.createElement('input');
const second = document.createElement('input');
const manual = document.createElement('input');
first.autofocus = second.autofocus = true;
document.body.append(first);
document.body.append(second, manual);
"installed"
"#,
            )?;
            let claimed = page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .expect("late insertions should publish one autofocus task");
            assert!(
                page_vm
                    .claim_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::RenderingUpdate
                    )
                    .is_none(),
                "repeated insertions must share the pending rendering update"
            );
            page_vm.vm_mut().eval(mutation)?;
            page_vm
                .run_claimed_selected_page_task_for_test(claimed, &loader)
                .await?;
            let expected = if mutation == "first.remove()" {
                "second"
            } else {
                "manual"
            };
            assert_eq!(
                page_vm
                    .vm_mut()
                    .eval(&format!("document.activeElement === {expected}"))?,
                "true",
                "{mutation}: execution must observe candidate removal or author focus"
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("late autofocus revalidation test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn domcontentloaded_microtask_focus_is_resolved_when_autofocus_runs() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        for blur_before_rendering in [false, true] {
            let document_url =
                Url::parse("https://example.com/manual-focus-before-autofocus").unwrap();
            let (mut page_vm, _resource_source, _owner_wake_rx) =
                page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
            page_vm.vm_mut().eval(
                r#"
document.body.innerHTML = '<input id="defaultFocus" autofocus><input id="manualFocus">';
document.addEventListener("DOMContentLoaded", () => {
  Promise.resolve().then(() => manualFocus.focus());
});
"installed"
"#,
            )?;
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
            assert_eq!(
                page_vm.vm_mut().eval("document.activeElement.id")?,
                "manualFocus"
            );
            let claimed = page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .expect("candidate should be considered during rendering");
            if blur_before_rendering {
                page_vm.vm_mut().eval("manualFocus.blur()")?;
            }
            page_vm
                .run_claimed_selected_page_task_for_test(claimed, &loader)
                .await?;
            assert_eq!(
                page_vm.vm_mut().eval("document.activeElement.id")?,
                if blur_before_rendering {
                    "defaultFocus"
                } else {
                    "manualFocus"
                },
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("autofocus evaluates current focus at its rendering opportunity");
}

#[tokio::test(flavor = "current_thread")]
async fn domcontentloaded_microtask_focus_consumes_autofocus_without_moving_focus() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/manual-focus-before-autofocus").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
document.body.innerHTML = `
  <input id="defaultFocus" autofocus>
  <input id="manualFocus">
`;
document.addEventListener("DOMContentLoaded", () => {
  Promise.resolve().then(() => manualFocus.focus());
});
"installed"
"#,
        )?;
        dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;

        assert_eq!(
            page_vm
                .vm_mut()
                .eval("document.activeElement === manualFocus")?,
            "true",
            "DOMContentLoaded's checkpoint must settle manual focus before admission"
        );
        assert!(
            page_vm
                .run_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                    &loader,
                )
                .await?,
            "rendering must consume candidates even when author code already focused"
        );
        assert_eq!(
            page_vm.vm_mut().eval("document.activeElement === manualFocus")?,
            "true"
        );
        page_vm.vm_mut().eval(
            "manualFocus.blur(); document.body.insertAdjacentHTML('beforeend', '<input autofocus>')",
        )?;
        assert!(
            page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .is_none(),
            "blur must not re-enable a Document's completed autofocus decision"
        );
        assert_eq!(
            page_vm.vm_mut().eval("document.activeElement === document.body")?,
            "true"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("manual focus must consume autofocus at the rendering opportunity");
}

#[tokio::test(flavor = "current_thread")]
async fn focused_document_autofocus_checks_focus_at_rendering_time() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for popup in [false, true] {
            for blur_before_render in [false, true] {
                let (mut page_vm, _queue, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
                    &loader,
                    Url::parse("https://example.com/focused-autofocus-candidate")?,
                );
                dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
                finish_initial_document_reveals_for_rendering_test(&mut page_vm, &loader).await?;
                let view = if popup { "open()" } else { "window" };
                page_vm.vm_mut().eval(&format!(
                    "globalThis.focusWindow={view}; const d=focusWindow.document; \
                     d.body.innerHTML='<input id=manual>'; \
                     const manual=d.getElementById('manual'); manual.focus(); \
                     d.body.insertAdjacentHTML('beforeend','<input id=candidate autofocus>'); \
                     'inserted'"
                ))?;
                let claimed = page_vm
                    .claim_exact_selected_page_task_for_test(
                        PageSelectedTaskTestSelector::RenderingUpdate,
                    )
                    .expect("existing focus must not skip candidate processing");
                if blur_before_render {
                    page_vm.vm_mut().eval("manual.blur()")?;
                }
                page_vm.run_claimed_selected_page_task_for_test(claimed, &loader).await?;
                assert_eq!(
                    page_vm.vm_mut().eval("d.activeElement.id")?,
                    if blur_before_render { "candidate" } else { "manual" },
                    "popup={popup}, blur_before_render={blur_before_render}"
                );
                page_vm.vm_mut().eval(
                    "d.activeElement.blur(); d.body.insertAdjacentHTML('beforeend','<input id=late autofocus>')"
                )?;
                assert!(page_vm.claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                ).is_none(), "both rendering outcomes complete the one-time decision");
                assert_eq!(page_vm.vm_mut().eval("d.activeElement===d.body")?, "true");
                if popup {
                    page_vm.vm_mut().eval("focusWindow.close()")?;
                }
            }
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("focus state must be resolved during rendering, not admission");
}

#[tokio::test(flavor = "current_thread")]
async fn claimed_autofocus_rendering_task_does_not_retarget_document_open_replacement() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/stale-post-parse-autofocus").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
document.body.innerHTML = `<input id="retiredFocus" autofocus>`;
globalThis.__retiredAutofocusEvents = 0;
retiredFocus.addEventListener("focus", () => __retiredAutofocusEvents++);
"installed"
"#,
        )?;
        let retired_owner =
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
        let claimed = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("retired Document should publish one exact autofocus task");
        let (claimed_owner, claimed_kind) = claimed
            .rendering_update_owner_and_kind()
            .expect("rendering claim must retain its exact owner and kind");
        assert_eq!(
            page_vm.vm().current_main_document_task_owner(),
            Some(retired_owner)
        );
        assert!(matches!(
            claimed_owner.target(),
            crate::page_task_queue::RenderingUpdateTarget::Document { .. }
        ));
        assert_eq!(
            claimed_kind,
            RendererPageRenderingUpdateTaskKind::FrameLifecycle
        );

        page_vm.vm_mut().eval(
            r#"
document.open();
document.write('<!doctype html><body><input id="replacementFocus" autofocus></body>');
document.close();
"replaced"
"#,
        )?;
        let replacement_owner = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("replacement Document owner");
        assert_ne!(retired_owner, replacement_owner);

        page_vm
            .run_claimed_selected_page_task_for_test(claimed, &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("String(__retiredAutofocusEvents)")?,
            "0",
            "a claimed old-Document task must not dispatch into the replacement"
        );
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("document.activeElement === replacementFocus")?,
            "false",
            "stale settlement must not reuse the payload against a colliding replacement"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("stale autofocus rendering-update test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn rendering_update_checkpoints_events_without_pumping_unrelated_runtime_work() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/rendering-body-boundary").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
globalThis.__renderingTaskBoundary = [];
document.addEventListener("scroll", () => {
  __renderingTaskBoundary.push("callback");
  Promise.resolve().then(() => {
    __renderingTaskBoundary.push("microtask");
    const script = document.createElement("script");
    script.textContent = "__renderingTaskBoundary.push('runtime-script')";
    document.body.appendChild(script);
  });
});
document.body.style.height = "200vh";
scrollTo(0, 10);
"queued"
"#,
        )?;
        page_vm.vm_mut().enqueue_test_pending_runtime_source_load();

        let task = page_vm
            .take_rendering_update_body_task_for_test()
            .expect("one exact rendering-update task should be ready");
        let body = page_vm.apply_selected_page_rendering_update_turn(task)?;
        assert_eq!(
            body.action.target_effect,
            PageRenderingUpdateTargetEffect::DispatchedToCurrentOwner
        );
        assert_eq!(
            page_vm.vm_mut().eval("__renderingTaskBoundary.join('|')")?,
            "callback|microtask|runtime-script",
            "a script inserted synchronously by the checkpoint runs before the next event"
        );
        assert_eq!(
            page_vm
                .vm()
                .document_runtime
                .runtime_script_work()
                .dynamic_scripts
                .pending_source_load_count_for_test(),
            1,
            "the rendering-update body must not consume unrelated runtime residence"
        );

        page_vm
            .finish_selected_page_task_completion(body.action.into_page_task_completion(), &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("__renderingTaskBoundary.join('|')")?,
            "callback|microtask|runtime-script",
            "selected completion must still own runtime follow-up"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("rendering-update body/completion boundary test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn rendering_update_without_a_live_event_target_only_checkpoints() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url =
            Url::parse("https://example.com/rendering-missing-event-target").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
        dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
        finish_initial_document_reveals_for_rendering_test(&mut page_vm, &loader).await?;

        page_vm.vm_mut().eval(
            r#"
document.head.appendChild(document.createElement("style")).textContent = `
  @keyframes removed { from { left: 0px; } to { left: 10px; } }
  #removed-animation { position: relative; animation: removed 1s linear; }
`;
const removed = document.createElement("div");
removed.id = "removed-animation";
removed.addEventListener("animationstart", () => {
  throw new Error("a removed animation target must not receive its queued scan");
});
document.body.appendChild(removed);
removed.remove();
"queued-then-removed"
"#,
        )?;
        page_vm.vm_mut().enqueue_test_pending_runtime_source_load();

        let task = page_vm
            .take_rendering_update_body_task_for_test()
            .expect("the removed target's exact animation scan should remain queued");
        assert_eq!(
            task.kind(),
            RendererPageRenderingUpdateTaskKind::FrameLifecycle
        );
        let body = page_vm.apply_selected_page_rendering_update_turn(task)?;
        assert_eq!(
            body.action.target_effect,
            PageRenderingUpdateTargetEffect::CurrentOwnerHadNoEventTarget
        );
        page_vm
            .finish_selected_page_task_completion(body.action.into_page_task_completion(), &loader)
            .await?;
        assert_eq!(
            page_vm
                .vm()
                .document_runtime
                .runtime_script_work()
                .dynamic_scripts
                .pending_source_load_count_for_test(),
            1,
            "a current task with no callback only owns the agent checkpoint"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("rendering-update checkpoint-only test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn claimed_scroll_task_keeps_its_document_and_queue_position_across_open() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/scroll-document-open").unwrap(),
        );
        let before = page.vm().current_main_document_task_owner().unwrap();
        page.vm_mut().eval(
            r#"
            globalThis.events = [];
            document.addEventListener("scroll", () => events.push("old handler"));
            document.body.style.height = "200vh";
            scrollTo(0, 10);
        "#,
        )?;
        let claimed = page
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("scroll should already have a source entry");
        let (owner, kind) = claimed.rendering_update_owner_and_kind().unwrap();
        assert_eq!(kind, RendererPageRenderingUpdateTaskKind::FrameLifecycle);
        assert!(matches!(
            owner.target(),
            crate::page_task_queue::RenderingUpdateTarget::Document { .. }
        ));
        page.vm_mut().eval(
            r#"
            document.open();
            document.write("<!doctype html><body>replacement</body>");
            document.close();
            document.addEventListener("scroll", () => events.push("scroll"));
            document.addEventListener("scrollend", () => events.push("scrollend"));
            document.body.style.height = "200vh";
            scrollTo(0, 20);
        "#,
        )?;
        let after = page.vm().current_main_document_task_owner().unwrap();
        assert_eq!(before.local_window_id, after.local_window_id);
        assert_ne!(before.document_id, after.document_id);
        page.run_claimed_selected_page_task_for_test(claimed, &loader)
            .await?;
        assert_eq!(page.vm_mut().eval("events.join('|')")?, "scroll|scrollend");
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::RenderingUpdate
            )
            .is_none(),
            "a second scroll must coalesce into the original task across document.open()"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("claimed Document scroll task should run");
}

#[tokio::test(flavor = "current_thread")]
async fn animation_rendering_update_is_document_exact_across_document_open() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/animation-document-open").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
        let before_document = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("initial main Document owner should exist");

        page_vm.vm_mut().eval(
            r#"
document.head.appendChild(document.createElement("style")).textContent = `
  @keyframes retired { from { left: 0px; } to { left: 10px; } }
  #retired-animation { position: relative; animation: retired 1s linear; }
`;
document.body.innerHTML = `<div id="retired-animation"></div>`;
globalThis.__retiredAnimationEvents = 0;
document.getElementById("retired-animation").addEventListener(
  "animationstart",
  () => __retiredAnimationEvents++
);
document.open();
document.write("<!doctype html><title>replacement</title><body></body>");
document.close();
"replaced"
"#,
        )?;
        let after_document = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("replacement main Document owner should exist");
        assert_ne!(before_document, after_document);

        let stale = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("retired Document animation work should remain an exact source entry");
        let (stale_owner, stale_kind) = stale
            .rendering_update_owner_and_kind()
            .expect("rendering selector must retain the retired task identity");
        assert_eq!(
            stale_kind,
            RendererPageRenderingUpdateTaskKind::FrameLifecycle
        );
        assert!(matches!(
            stale_owner.target(),
            crate::page_task_queue::RenderingUpdateTarget::Document { .. }
        ));
        page_vm
            .run_claimed_selected_page_task_for_test(stale, &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("String(__retiredAnimationEvents)")?,
            "0"
        );

        page_vm.vm_mut().eval(
            r#"
document.head.appendChild(document.createElement("style")).textContent = `
  @keyframes current { from { left: 0px; } to { left: 10px; } }
  #current-animation { position: relative; animation: current 1s linear; }
`;
document.body.innerHTML = `<div id="current-animation"></div>`;
globalThis.__currentAnimationEvents = 0;
document.getElementById("current-animation").addEventListener(
  "animationstart",
  () => __currentAnimationEvents++
);
"queued-current"
"#,
        )?;
        assert!(!page_vm.vm().has_ready_timeout());
        let current = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("replacement Document animation work should remain runnable");
        let (current_owner, selected_kind) = current
            .rendering_update_owner_and_kind()
            .expect("rendering selector must retain its exact owner and kind");
        assert_eq!(
            selected_kind,
            RendererPageRenderingUpdateTaskKind::FrameLifecycle
        );
        assert_eq!(
            stale_owner, current_owner,
            "the Web Document survives, but its old scan must not run"
        );
        page_vm
            .run_claimed_selected_page_task_for_test(current, &loader)
            .await?;
        assert_eq!(
            page_vm.vm_mut().eval("String(__currentAnimationEvents)")?,
            "1"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("Document-exact animation rendering update test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn scroll_rendering_update_discards_a_retired_child_document() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url = Url::parse("https://example.com/scroll-stale-child").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
        page_vm.vm_mut().eval(
            r#"
const frame = document.createElement("iframe");
frame.id = "scroll-stale-child";
document.body.appendChild(frame);
"created"
"#,
        )?;
        materialize_child_realm_through_page_turn_for_test(&mut page_vm, "scroll-stale-child")?;
        finish_initial_document_reveals_for_rendering_test(&mut page_vm, &loader).await?;
        page_vm.vm_mut().eval(
            r#"
globalThis.__retiredChildScrollEvents = 0;
const staleFrame = document.getElementById("scroll-stale-child");
staleFrame.contentDocument.addEventListener(
  "scroll",
  () => parent.__retiredChildScrollEvents++
);
staleFrame.contentDocument.addEventListener(
  "scrollend",
  () => parent.__retiredChildScrollEvents++
);
staleFrame.contentDocument.body.style.height = "200vh";
staleFrame.contentWindow.scrollTo(0, 12);
staleFrame.remove();
"retired"
"#,
        )?;

        assert!(!page_vm.vm().has_ready_timeout());
        let stale = page_vm
            .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
            .expect("retired child rendering work should remain an exact source entry");
        let (stale_owner, stale_kind) = stale
            .rendering_update_owner_and_kind()
            .expect("rendering selector must retain the retired child task identity");
        assert_eq!(
            stale_kind,
            RendererPageRenderingUpdateTaskKind::FrameLifecycle
        );
        assert_eq!(
            stale_owner.root_document(),
            page_vm.document_lifecycle.identity().document
        );
        page_vm
            .run_claimed_selected_page_task_for_test(stale, &loader)
            .await?;
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("String(__retiredChildScrollEvents)")?,
            "0"
        );
        assert!(
            page_vm
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .is_none(),
            "stale settlement must retire the child Host-local payload"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("child-Document-exact rendering update test should run");
}

#[test]
fn rendering_update_rejects_a_real_page_vm_replacement_id_collision() {
    run_page_vm_large_stack_async_test(
        "rendering-update-page-vm-replacement-id-collision",
        || async move {
            let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())
                .expect("loader");
            let document_url = Url::parse("https://example.com/initial.html").unwrap();
            let (page_vm, _resource_source, _owner_wake_rx) =
                page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
            let local_executor = page_vm.local_executor.clone();

            local_executor
                .run(async move {
                    let mut page_vm = page_vm;
                    page_vm.vm_mut().eval("document.body.style.height = '200vh'; scrollTo(0, 10); 'queued-retired'")?;
                    let retired_root = page_vm.document_lifecycle.identity().document;

                    let stale = page_vm
                        .claim_exact_selected_page_task_for_test(
                            PageSelectedTaskTestSelector::RenderingUpdate,
                        )
                        .expect("original PageVm should admit its scroll opportunity");
                    let (stale_owner, stale_kind) = stale
                        .rendering_update_owner_and_kind()
                        .expect("rendering selector must retain the retired task identity");
                    assert_eq!(
                        stale_owner.root_document(),
                        retired_root,
                        "the first selected task must remain bound to the retired PageVm"
                    );
                    assert_eq!(
                        stale_kind,
                        RendererPageRenderingUpdateTaskKind::FrameLifecycle
                    );

                    // Exercise a real PageVm replacement with all parser input
                    // resident for the standalone fixture's single turn. HTTP
                    // EOF can instead leave an owner-owned phase one pending.
                    let replacement_url =
                        "data:text/html,<!doctype html><body>replacement</body>";
                    page_vm
                        .vm_mut()
                        .eval(&format!("location.href = {replacement_url:?}; 'navigating'"))?;
                    let mut pending_document_lifecycle_turn = None;
                    let navigation = page_vm
                        .follow_pending_location_navigation_one_turn_async(
                            &mut pending_document_lifecycle_turn,
                            PageVmInitStage::Load,
                        )
                        .await?;
                    assert!(matches!(
                        navigation,
                        crate::runtime::PageVmFollowNavigationTurnOutcome::Completed
                            | crate::runtime::PageVmFollowNavigationTurnOutcome::PostParseLifecycle {
                                ..
                            }
                    ));

                    let current_root = page_vm.document_lifecycle.identity().document;
                    assert_ne!(retired_root, current_root);
                    page_vm.vm_mut().eval(
                        r#"
globalThis.__replacementScrollEvents = [];
document.addEventListener("scroll", () => __replacementScrollEvents.push("scroll"));
document.addEventListener("scrollend", () => __replacementScrollEvents.push("scrollend"));
document.body.style.height = "200vh";
scrollTo(0, 20);
"queued-current"
"#,
                    )?;

                    page_vm
                        .run_claimed_selected_page_task_for_test(stale, &loader)
                        .await?;

                    let current = page_vm
                        .claim_exact_selected_page_task_for_test(
                            PageSelectedTaskTestSelector::RenderingUpdate,
                        )
                        .expect("replacement rendering task must survive stale-head settlement");
                    let (selected_owner, _) = current
                        .rendering_update_owner_and_kind()
                        .expect("rendering selector must retain its exact owner");
                    assert_eq!(selected_owner.root_document(), current_root);
                    assert_ne!(stale_owner, selected_owner);
                    assert_eq!(
                        stale_owner.target(),
                        selected_owner.target(),
                        "fresh PageVm counters should naturally reuse the local Document target"
                    );
                    page_vm
                        .run_claimed_selected_page_task_for_test(current, &loader)
                        .await?;
                    assert_eq!(
                        page_vm
                            .vm_mut()
                            .eval("__replacementScrollEvents.join('|')")?,
                        "scroll|scrollend"
                    );
                    assert!(!page_vm.vm().has_ready_timeout());
                    Ok::<_, anyhow::Error>(())
                })
                .await
                .expect("rendering update replacement should use exact root arbitration");
        },
    );
}

#[tokio::test(flavor = "current_thread")]
async fn rendering_update_completion_syncs_a_microtask_created_child_after_the_checkpoint() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let document_url =
            Url::parse("https://example.com/rendering-microtask-child").unwrap();
        let (mut page_vm, _resource_source, _owner_wake_rx) =
            page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);

        page_vm.vm_mut().eval(
            r#"
globalThis.__renderingChildOrder = [];
document.addEventListener("scroll", () => {
  __renderingChildOrder.push("callback");
  Promise.resolve().then(() => {
    __renderingChildOrder.push("microtask");
    const frame = document.createElement("iframe");
    frame.id = "rendering-microtask-child";
    frame.srcdoc = "<!doctype html><body>child</body>";
    document.body.appendChild(frame);
  });
});
document.body.style.height = "200vh";
scrollTo(0, 15);
"queued"
"#,
        )?;

        assert!(
            page_vm
                .run_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate, &loader)
                .await?,
            "the exact rendering update should run through the selected dispatcher"
        );
        assert_eq!(
            page_vm.vm_mut().eval("__renderingChildOrder.join('|')")?,
            "callback|microtask",
            "the agent checkpoint must precede callback child-record synchronization"
        );
        assert!(
            page_vm.vm().has_pending_child_navigation_commit_for_test(),
            "a reaction-created srcdoc frame must publish a typed navigation commit during callback completion"
        );
        assert_eq!(
            page_vm
                .run_next_child_frame_task_source_for_semantic_test()
                .await,
            Some(crate::frame_owner_model::ChildFrameSemanticTurnKind::NavigationCommit),
            "the microtask-created frame must remain a concrete later Page task"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("rendering-update post-checkpoint child synchronization test should run");
}

#[tokio::test(flavor = "current_thread")]
async fn opening_dialog_consumes_its_documents_pending_autofocus() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        for method in ["show", "showModal"] {
            let document_url = Url::parse("https://example.com/dialog-autofocus-on-open")?;
            let (mut page_vm, _resource_source, _owner_wake_rx) =
                page_vm_with_bound_task_sources_and_owner_wake(&loader, document_url);
            page_vm.vm_mut().eval(
                r#"
document.body.innerHTML = '<input autofocus><dialog id="testDialog"><input><input id="dialogFocus" autofocus></dialog>';
globalThis.dialogFocusCount = 0;
dialogFocus.addEventListener('focus', () => dialogFocusCount++);
"installed"
"#,
            )?;
            dispatch_main_document_domcontentloaded_for_rendering_test(&mut page_vm).await?;
            let claimed = page_vm
                .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::RenderingUpdate)
                .expect("the outside candidate should publish an autofocus task");
            assert_eq!(
                page_vm.vm_mut().eval(&format!(
                    "testDialog.{method}(); document.activeElement === dialogFocus"
                ))?,
                "true",
                "opening should focus the dialog's autofocus descendant synchronously"
            );
            page_vm.vm_mut().eval("dialogFocus.blur()")?;
            page_vm
                .run_claimed_selected_page_task_for_test(claimed, &loader)
                .await?;
            assert_eq!(
                page_vm.vm_mut().eval(
                    "JSON.stringify([document.activeElement === document.body, dialogFocusCount])"
                )?,
                "[true,1]",
                "the pending document task should not focus either candidate again"
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("dialog autofocus should consume its own document's pending autofocus");
}
