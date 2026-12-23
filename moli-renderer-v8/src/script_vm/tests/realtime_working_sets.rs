use super::*;
use crate::{
    layout_renderer::NativeLayoutWorkingSetMetrics, native_bridge::LayoutPublicationRequest,
};
use moli_layout::{LayoutError, LayoutFlushReason, LayoutPassRequest, LayoutViewport};
use moli_page_types::LayoutPolicy;
use std::collections::HashSet;

mod construction;
mod grid;
mod shared_stylesheets;
mod table;

fn fixture() -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://realtime-working-sets.test/",
        "<!doctype html><body style='margin:0;font:16px/20px MoliAhem'>\
         <div id=changing style='width:100px;height:20px'>AAAA</div>\
         <div id=stable style='width:200px'>AAAA BBBB CCCC DDDD</div>",
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );
    vm
}

fn main_metrics(vm: &StandaloneScriptVmHarness) -> Option<NativeLayoutWorkingSetMetrics> {
    let host = vm._context_host.borrow();
    host.realtime_layout_working_set_metrics_for_test(host.document_handle())
}

fn count(vm: &StandaloneScriptVmHarness) -> usize {
    vm._context_host
        .borrow()
        .realtime_layout_working_set_count_for_test()
}

fn viewport(vm: &StandaloneScriptVmHarness) -> LayoutViewport {
    let host = vm._context_host.borrow();
    host.layout_viewport_for_document(host.document_handle())
}

fn rebuild_cold_screen_layout(vm: &mut StandaloneScriptVmHarness) {
    vm._context_host
        .borrow()
        .clear_realtime_layout_working_sets_for_test();
    let screen = viewport(vm);
    assert!(vm.refresh_layout_snapshot_for_test(screen).unwrap());
}

fn install_child(vm: &mut StandaloneScriptVmHarness) -> DomHandle {
    vm.eval(
        "globalThis.frame=document.createElement('iframe');frame.id='frame';frame.style.cssText='width:200px;height:100px';\
         document.body.append(frame);globalThis.child=frame.contentWindow;child.document.open();\
         child.document.write('<!doctype html><body><div id=target style=width:80px>child text</div>');\
         child.document.close();child.document.getElementById('target').offsetWidth",
    ).unwrap();
    let frame = vm.document_runtime.get_element_by_id("frame").unwrap();
    let host = vm._context_host.borrow();
    host.child_browsing_context_document_handle(frame).unwrap()
}

fn install_nested_frame(vm: &mut StandaloneScriptVmHarness) {
    vm.eval(
        "globalThis.inner=child.document.createElement('iframe');inner.id='inner';\
         inner.style.cssText='width:100%;height:50px';\
         child.document.body.style.margin='0';child.document.body.append(inner);\
         globalThis.nested=inner.contentWindow;nested.document.open();\
         nested.document.write('<!doctype html><body style=margin:0><div id=deep style=width:100%>nested</div>');\
         nested.document.close();globalThis.deep=nested.document.getElementById('deep');deep.offsetWidth",
    ).unwrap();
}

#[test]
fn realtime_working_sets_reuse_unchanged_text_after_mutation_and_allow_eviction() {
    let mut vm = fixture();
    let read = "JSON.stringify([changing.offsetWidth,stable.offsetHeight])";
    let initial = vm.eval(read).unwrap();
    let cold = main_metrics(&vm).expect("first canonical pass retains computation state");
    assert!(cold.box_count > 0);
    assert_eq!(cold.retained_box_count, 0);

    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval("changing.style.width='150px'").unwrap();
    let updated = vm.eval(read).unwrap();
    assert_ne!(updated, initial);
    let warm = main_metrics(&vm).unwrap();
    assert!(warm.retained_box_count > 0, "{warm:?}");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
    assert_eq!(vm.eval(read).unwrap(), updated);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);

    vm._context_host
        .borrow()
        .clear_realtime_layout_working_sets_for_test();
    assert_eq!(count(&vm), 0);
    // Evicting work does not invalidate published geometry or wake a frame.
    assert_eq!(vm.eval(read).unwrap(), updated);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
    let screen = viewport(&vm);
    vm.with_fresh_layout_pass(
        LayoutPassRequest::new(screen, LayoutFlushReason::Test),
        LayoutPublicationRequest::Screen,
        |_| Ok(()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(vm.eval(read).unwrap(), updated);
    assert_eq!(main_metrics(&vm).unwrap().retained_box_count, 0);
}

#[test]
fn realtime_working_sets_admit_and_reuse_the_1024_block_workload() {
    const ITEMS: usize = 1024;
    // Match the release workload's DOM, text, fixed block dimensions and
    // scroller. Use the offline Ahem fixture instead of its downloaded font.
    let markup = format!(
        "<!doctype html><meta charset=utf-8><style>\
         body{{margin:0}}.item{{display:block;width:100px;height:20px;\
         padding:0;border:0;font:16px MoliAhem}}</style>{}\
         <div id=scroller style=\"position:fixed;left:0;top:0;width:200px;\
         height:100px;overflow:auto\"><div style=\"height:10000px\"></div></div>\
         <script>window.fixtureReady=true</script>",
        "<div class=item>Alpha Beta Gamma</div>".repeat(ITEMS),
    );
    let mut vm = new_parsed_test_vm("https://realtime-working-set-scale.test/", &markup);
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.set_viewport_surface_for_bootstrap(Some(crate::protocol_types::ViewportSurface {
        inner_width: 1280,
        inner_height: 720,
        device_pixel_ratio: 1.0,
        ..Default::default()
    }));
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );
    let read = r#"JSON.stringify({
        items: Array.from(document.querySelectorAll('.item'), node => {
            const rect = node.getBoundingClientRect();
            return [rect.x, rect.y, rect.width, rect.height,
                node.scrollWidth, node.scrollHeight];
        }),
        scroll: [document.documentElement, document.body, scroller].map(node =>
            [node.clientWidth, node.clientHeight, node.scrollWidth, node.scrollHeight])
    })"#;
    let initial = vm.eval(read).unwrap();
    let geometry: serde_json::Value = serde_json::from_str(&initial).unwrap();
    assert_eq!(geometry["items"].as_array().unwrap().len(), ITEMS);
    assert_eq!(geometry["items"][0][2].as_f64(), Some(100.0));

    let cold = main_metrics(&vm).expect("the 1024-block workload must retain its working state");
    assert!(cold.box_count >= ITEMS * 2, "{cold:?}");

    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval("document.querySelector('.item').style.width='333px'")
        .unwrap();
    let warm_geometry = vm.eval(read).unwrap();
    assert_ne!(warm_geometry, initial);
    let geometry: serde_json::Value = serde_json::from_str(&warm_geometry).unwrap();
    assert_eq!(geometry["items"][0][2].as_f64(), Some(333.0));
    let warm = main_metrics(&vm).expect("the updated workload must remain admitted");
    assert_eq!(warm.box_count, cold.box_count);
    assert!(warm.retained_box_count > 0, "{warm:?}");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);

    // Eviction changes cost only. Force a cold screen pass with the same DOM
    // and compare every item rectangle and the document/element scroll sizes.
    vm._context_host
        .borrow()
        .clear_realtime_layout_working_sets_for_test();
    assert_eq!(count(&vm), 0);
    let screen = viewport(&vm);
    vm.with_fresh_layout_pass(
        LayoutPassRequest::new(screen, LayoutFlushReason::Test),
        LayoutPublicationRequest::Screen,
        |_| Ok(()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(vm.eval(read).unwrap(), warm_geometry);
    let rebuilt = main_metrics(&vm).expect("cold reconstruction must still be admitted");
    assert_eq!(rebuilt.box_count, warm.box_count);
    assert_eq!(rebuilt.retained_box_count, 0);
}

#[test]
fn realtime_working_sets_preserve_screen_state_across_transient_views() {
    let mut vm = fixture();
    vm.eval(
        "const sheet=document.createElement('style');\
         sheet.textContent='@media print { #changing { width: 90px !important } }';\
         document.head.append(sheet);changing.offsetWidth",
    )
    .unwrap();
    vm.eval("changing.style.width='150px';changing.offsetWidth")
        .unwrap();
    let before = main_metrics(&vm).unwrap();
    let screen = viewport(&vm);
    vm.paint_layout_snapshot(
        screen,
        LayoutFlushReason::Screenshot,
        LayoutPublicationRequest::Transient,
    )
    .unwrap()
    .unwrap();
    assert_eq!(main_metrics(&vm), Some(before));
    vm.screenshot_layout_snapshot(LayoutViewport::new(100, 120, 1.0))
        .unwrap()
        .unwrap();
    assert_eq!(main_metrics(&vm), Some(before));

    let environment = {
        let host = vm._context_host.borrow();
        let mut media = host.emulated_media().clone();
        media.media = Some("print".to_owned());
        crate::style_engine::StyloStyleEnvironment::from_emulated_media(&media)
    };
    let node = vm.document_runtime.get_element_by_id("changing").unwrap();
    let print_width = vm
        .with_fresh_layout_pass_in_environment(
            LayoutPassRequest::new(screen, LayoutFlushReason::Print),
            LayoutPublicationRequest::Transient,
            Some(environment),
            |pass| {
                Ok(pass.tree.client_rects_for_source(node)[0]
                    .bounding_rect()
                    .width)
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(print_width, 90.0);
    assert_eq!(main_metrics(&vm), Some(before));
    let builds = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval("String(changing.offsetWidth)").unwrap(), "150");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
}

#[test]
fn realtime_working_sets_rebuild_when_a_hidden_control_becomes_visible() {
    let mut vm = new_parsed_test_vm(
        "https://realtime-working-set-hidden-control.test/",
        "<!doctype html><body style='margin:0'>\
         <div id=changing style='width:100px;height:20px'>text</div>\
         <input id=control type=hidden style='width:28px;height:28px'>",
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    let read = r#"JSON.stringify([changing,control].map(node => {
        const rect = node.getBoundingClientRect();
        return [rect.x,rect.y,rect.width,rect.height];
    }))"#;
    let initial = vm.eval(read).unwrap();
    let initial_geometry: serde_json::Value = serde_json::from_str(&initial).unwrap();
    assert_eq!(initial_geometry[1][2].as_f64(), Some(0.0));
    vm.eval("changing.style.width='120px'").unwrap();
    let hidden = vm.eval(read).unwrap();
    let warm = main_metrics(&vm).unwrap();
    assert!(warm.retained_box_count > 0, "{warm:?}");

    vm.eval("control.type='checkbox'").unwrap();
    let visible = vm.eval(read).unwrap();
    assert_ne!(visible, hidden);
    let visible_geometry: serde_json::Value = serde_json::from_str(&visible).unwrap();
    assert!(visible_geometry[1][2].as_f64().unwrap() > 0.0);

    rebuild_cold_screen_layout(&mut vm);
    assert_eq!(vm.eval(read).unwrap(), visible);
}

#[test]
fn realtime_working_sets_follow_shadow_slot_reassignment() {
    let mut vm = new_parsed_test_vm(
        "https://realtime-working-set-slots.test/",
        "<!doctype html><body style='margin:0'><div id=host>\
         <div id=first slot=one style='width:100px;height:20px'>first</div>\
         <div id=second slot=two style='width:150px;height:20px'>second</div>\
         </div>",
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.eval(
        "host.attachShadow({mode:'open'}).innerHTML=\
         '<slot name=one style=display:block></slot><slot name=two style=display:block></slot>'",
    )
    .unwrap();
    let read = r#"JSON.stringify([first,second].map(node => {
        const rect = node.getBoundingClientRect();
        return [rect.x,rect.y,rect.width,rect.height];
    }))"#;
    vm.eval(read).unwrap();
    vm.eval("first.style.width='120px'").unwrap();
    let before = vm.eval(read).unwrap();
    let warm = main_metrics(&vm).unwrap();
    assert!(warm.retained_box_count > 0, "{warm:?}");

    vm.eval("first.slot='two';second.slot='one'").unwrap();
    let reordered = vm.eval(read).unwrap();
    assert_ne!(reordered, before);
    let geometry: serde_json::Value = serde_json::from_str(&reordered).unwrap();
    assert!(geometry[0][1].as_f64().unwrap() > geometry[1][1].as_f64().unwrap());

    rebuild_cold_screen_layout(&mut vm);
    assert_eq!(vm.eval(read).unwrap(), reordered);
}

#[test]
fn realtime_working_sets_drop_failed_screen_transactions() {
    for change_inputs in [false, true] {
        let mut vm = fixture();
        vm.eval("changing.offsetWidth").unwrap();
        assert_eq!(count(&vm), 1);
        let host = vm._context_host.clone();
        let screen = viewport(&vm);
        let result = vm.with_fresh_layout_pass(
            LayoutPassRequest::new(screen, LayoutFlushReason::Test),
            LayoutPublicationRequest::Screen,
            |_| {
                if change_inputs {
                    host.borrow().note_realtime_layout_input_change();
                    Ok(())
                } else {
                    Err(LayoutError::source_contract(
                        "test output",
                        "consumer failed",
                    ))
                }
            },
        );
        assert!(matches!(result, Err(LayoutError::SourceContract { .. })));
        assert_eq!(count(&vm), 0);
        assert_eq!(vm.eval("String(changing.offsetWidth)").unwrap(), "100");
    }
}

#[test]
fn realtime_working_sets_retire_child_owners_and_only_keep_visited_documents() {
    let mut vm = fixture();
    let child = install_child(&mut vm);
    assert_eq!(count(&vm), 2);
    assert!(
        vm._context_host
            .borrow()
            .realtime_layout_working_set_metrics_for_test(child)
            .is_some()
    );

    vm.eval("frame.style.display='none';changing.offsetWidth")
        .unwrap();
    assert_eq!(
        count(&vm),
        1,
        "hidden child did not participate in this pass"
    );
    vm.eval("frame.style.display='block';child.document.getElementById('target').offsetWidth")
        .unwrap();
    assert_eq!(count(&vm), 2);
    assert_eq!(
        vm._context_host
            .borrow()
            .realtime_layout_working_set_metrics_for_test(child)
            .unwrap()
            .retained_box_count,
        0
    );

    vm.eval("child.document.open()").unwrap();
    assert_eq!(count(&vm), 1, "document.open retires work synchronously");
    vm.eval("child.document.write('<!doctype html><div id=next style=width:90px>new child</div>');child.document.close();child.document.getElementById('next').offsetWidth").unwrap();
    assert_eq!(count(&vm), 2);
    assert_eq!(
        vm._context_host
            .borrow()
            .realtime_layout_working_set_metrics_for_test(child)
            .unwrap()
            .retained_box_count,
        0
    );

    vm.eval("child.document.documentElement.remove();changing.offsetWidth")
        .unwrap();
    assert!(
        vm._context_host
            .borrow()
            .with_latest_layout_tree_for_document(child, |_| ())
            .is_none()
    );
    vm._context_host
        .borrow()
        .ensure_observable_layout()
        .unwrap();
    assert_eq!(
        count(&vm),
        1,
        "rootless child must not keep its previous tree"
    );
    vm.eval("child.document.open();child.document.write('<!doctype html><div id=again>again</div>');child.document.close();child.document.getElementById('again').offsetWidth").unwrap();
    assert_eq!(count(&vm), 2);
    vm.eval("frame.remove()").unwrap();
    assert_eq!(count(&vm), 1, "detaching a child retires its exact owner");
}

#[test]
fn realtime_working_sets_clear_on_main_replacement_missing_root_and_reset() {
    let mut vm = fixture();
    let tracks_main = |vm: &StandaloneScriptVmHarness| {
        let host = vm._context_host.borrow();
        host.dom_host()
            .tracked_layout_targets(host.document_handle())
            .is_some()
    };
    install_child(&mut vm);
    assert_eq!(count(&vm), 2);
    assert!(tracks_main(&vm));
    vm.eval("document.open()").unwrap();
    assert_eq!(count(&vm), 0);
    assert!(!tracks_main(&vm));
    vm.eval("document.write('<!doctype html><div id=next style=width:123px>next</div>');document.close();next.offsetWidth").unwrap();
    assert_eq!(count(&vm), 1);
    assert_eq!(main_metrics(&vm).unwrap().retained_box_count, 0);
    vm.eval("document.documentElement.remove()").unwrap();
    let screen = viewport(&vm);
    let result = vm
        .with_fresh_layout_pass(
            LayoutPassRequest::new(screen, LayoutFlushReason::Test),
            LayoutPublicationRequest::Screen,
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(result, None);
    assert_eq!(count(&vm), 0);
    assert!(!tracks_main(&vm));

    vm.eval("document.open();document.write('<!doctype html><div id=last style=width:70px>last</div>');document.close();last.offsetWidth").unwrap();
    assert_eq!(count(&vm), 1);
    vm._context_host.borrow().reset_document_layout_state();
    assert_eq!(count(&vm), 0);
    assert!(!tracks_main(&vm));
    assert_eq!(vm.eval("String(last.offsetWidth)").unwrap(), "70");
    assert_eq!(main_metrics(&vm).unwrap().retained_box_count, 0);
    assert!(tracks_main(&vm));
}

#[test]
fn realtime_working_sets_lend_distinct_caches_through_nested_frames() {
    let mut vm = fixture();
    let child = install_child(&mut vm);
    install_nested_frame(&mut vm);
    assert_eq!(count(&vm), 3);
    let read = "JSON.stringify([frame.offsetWidth,inner.offsetWidth,deep.offsetWidth])";
    let initial = vm.eval(read).unwrap();
    let host = vm._context_host.clone();
    let main = host.borrow().document_handle();
    let nested = {
        let host = host.borrow();
        let frame = host
            .dom_host()
            .element_handle_by_id_in_subtree(child, "inner")
            .unwrap();
        host.child_browsing_context_document_handle(frame).unwrap()
    };
    let solved = || host.borrow().last_realtime_layout_documents_for_test();
    vm.eval("frame.style.marginLeft='30px';frame.getBoundingClientRect().left")
        .unwrap();
    assert_eq!(solved(), HashSet::from([main]));
    assert_eq!(vm.eval(read).unwrap(), initial);
    vm.eval("frame.style.width='300px'").unwrap();
    vm.eval("deep.offsetWidth").unwrap();
    assert_eq!(solved(), HashSet::from([main, child, nested]));
    let updated = vm.eval(read).unwrap();
    assert_ne!(updated, initial);
    assert_eq!(count(&vm), 3);
    vm.eval("let marker=child.document.getElementById('target');marker.style.width='92px';marker.offsetWidth")
        .unwrap();
    assert_eq!(solved(), HashSet::from([child]));
    assert!(
        vm._context_host
            .borrow()
            .realtime_layout_working_set_metrics_for_test(child)
            .unwrap()
            .retained_box_count
            > 0
    );
    let builds = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval(read).unwrap(), updated);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    vm.eval("frame.style.display='none';changing.offsetWidth")
        .unwrap();
    assert_eq!(count(&vm), 1, "prune unvisited descendants at every depth");
}

#[test]
fn realtime_geometry_solves_only_the_requested_frame_and_its_constraints() {
    let mut vm = fixture();
    let child = install_child(&mut vm);
    vm.eval(
        r#"
        globalThis.sibling = document.createElement('iframe'); sibling.id = 'sibling';
        document.body.append(sibling);
        const doc = sibling.contentDocument;
        doc.open(); doc.write('<div id=target style="width:80px">sibling</div>'); doc.close();
        globalThis.a = child.document.getElementById('target');
        globalThis.b = doc.getElementById('target');
        a.offsetWidth + b.offsetWidth;
    "#,
    )
    .unwrap();
    let sibling = vm.document_runtime.get_element_by_id("sibling").unwrap();
    let host = vm._context_host.clone();
    let sibling = host
        .borrow()
        .child_browsing_context_document_handle(sibling)
        .unwrap();
    let b = host
        .borrow()
        .dom_host()
        .element_handle_by_id_in_subtree(sibling, "target")
        .unwrap();
    let passes = || host.borrow().layout_pass_observability_for_test().1;
    let solved = || host.borrow().last_realtime_layout_documents_for_test();
    let checked = || host.borrow().last_checked_screen_documents_for_test();
    let main = host.borrow().document_handle();
    let before = passes();
    vm.eval("a.style.width='95px'; b.style.width='110px'; changing.offsetWidth")
        .unwrap();
    assert_eq!(passes(), before);
    assert_eq!(checked(), [main]);

    assert_eq!(vm.eval("String(a.offsetWidth)").unwrap(), "95");
    assert_eq!(solved(), HashSet::from([child]));
    assert_eq!(checked(), [main, child]);
    assert_eq!(passes(), before + 1);
    let old_b = host
        .borrow()
        .with_latest_layout_tree_for_document(sibling, |tree| {
            tree.client_rects_for_source(b)[0].bounding_rect().width
        });
    assert_eq!(old_b, Some(80.0));
    assert!(!host.borrow().realtime_screen_layout_is_current());

    assert_eq!(vm.eval("String(b.offsetWidth)").unwrap(), "110");
    assert_eq!(solved(), HashSet::from([sibling]));
    assert_eq!(checked(), [main, sibling]);
    assert_eq!(passes(), before + 2);
    assert!(host.borrow().realtime_screen_layout_is_current());
}

#[test]
fn realtime_scoped_scroll_refresh_leaves_sibling_scroll_for_the_page_update() {
    let mut vm = fixture();
    let first = install_child(&mut vm);
    vm.eval(
        r#"
        globalThis.sibling = document.createElement('iframe'); sibling.id = 'sibling';
        document.body.append(sibling);
        const second = sibling.contentDocument;
        second.open(); second.write('<!doctype html><body>'); second.close();
        function installScroller(doc) {
            doc.body.style.margin = '0';
            doc.body.innerHTML = '<div id=scroller style="height:40px;overflow:auto">' +
                '<div id=marker style="height:240px"></div></div>';
            return doc.getElementById('marker');
        }
        globalThis.a = installScroller(child.document);
        globalThis.b = installScroller(second);
        a.offsetHeight + b.offsetHeight;
    "#,
    )
    .unwrap();
    let frame = vm.document_runtime.get_element_by_id("sibling").unwrap();
    let host = vm._context_host.clone();
    let (main, second, marker) = {
        let host = host.borrow();
        let second = host.child_browsing_context_document_handle(frame).unwrap();
        let marker = host
            .dom_host()
            .element_handle_by_id_in_subtree(second, "marker")
            .unwrap();
        (host.document_handle(), second, marker)
    };
    let published_second_top = || {
        host.borrow()
            .with_latest_layout_tree_for_document(second, |tree| {
                tree.client_rects_for_source(marker)[0].bounding_rect().y
            })
    };
    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval("a.parentElement.scrollTop = 40; b.parentElement.scrollTop = 70")
        .unwrap();
    assert_eq!(
        vm.eval("String(a.getBoundingClientRect().top)").unwrap(),
        "-40"
    );
    assert_eq!(
        host.borrow().last_checked_screen_documents_for_test(),
        [main, first]
    );
    assert_eq!(published_second_top(), Some(0.0));

    host.borrow().ensure_observable_layout().unwrap();
    assert_eq!(published_second_top(), Some(-70.0));
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
}

#[test]
fn realtime_working_sets_retire_only_the_replaced_frame_subtree_before_layout() {
    for (frame_name, window_name) in [("inner", "nested"), ("frame", "child")] {
        for (mutation, navigates) in [
            (format!("{window_name}.document.open()"), false),
            (
                format!(
                    "{frame_name}.srcdoc='<!doctype html><div id=next style=width:93px>navigated</div>'"
                ),
                true,
            ),
            (format!("{frame_name}.remove()"), false),
        ] {
            let mut vm = fixture();
            let child = install_child(&mut vm);
            install_nested_frame(&mut vm);
            vm.eval(
                "globalThis.sibling=document.createElement('iframe');sibling.id='sibling';\
                 document.body.append(sibling);const doc=sibling.contentDocument;doc.open();\
                 doc.write('<!doctype html><div>stable sibling</div>');doc.close();doc.body.offsetWidth",
            )
            .unwrap();
            let outer = vm.document_runtime.get_element_by_id("frame").unwrap();
            let sibling = vm.document_runtime.get_element_by_id("sibling").unwrap();
            let host = vm._context_host.clone();
            let (inner, sibling_document) = {
                let host = host.borrow();
                (
                    host.dom_host()
                        .element_handle_by_id_in_subtree(child, "inner")
                        .unwrap(),
                    host.child_browsing_context_document_handle(sibling)
                        .unwrap(),
                )
            };
            let frames = || host.borrow().realtime_layout_working_set_frames_for_test();
            let builds = || host.borrow().layout_pass_observability_for_test().1;
            assert_eq!(
                frames(),
                HashSet::from([outer, inner, sibling]),
                "{mutation}"
            );

            let target = if frame_name == "inner" { inner } else { outer };
            let (old_owner, old_document, old_root) = {
                let host = host.borrow();
                let owner = host.current_child_document_task_owner(target).unwrap();
                let document = host.child_browsing_context_document_handle(target).unwrap();
                let root = host
                    .dom_host()
                    .dom()
                    .document_element_handle_for_document(document)
                    .unwrap();
                (owner, document, root)
            };
            let old_world_is_retained = || {
                host.borrow().realtime_layout_has_working_set_for_test(
                    old_owner,
                    target,
                    old_document,
                    old_root,
                )
            };
            assert!(old_world_is_retained(), "{mutation}");
            let old_sibling_metrics = host
                .borrow()
                .realtime_layout_working_set_metrics_for_test(sibling_document)
                .unwrap();

            let before = builds();
            vm.eval(&mutation).unwrap();
            if navigates {
                assert!(
                    vm.run_next_child_navigation_commit_body_for_test()
                        .unwrap()
                        .is_some(),
                    "{mutation}"
                );
            }
            let mut remaining = HashSet::from([sibling]);
            if target == inner {
                remaining.insert(outer);
            }
            assert_eq!(frames(), remaining, "{mutation}");
            assert_eq!(builds(), before, "{mutation}");
            assert!(!old_world_is_retained(), "{mutation}");
            assert!(
                host.borrow()
                    .with_latest_layout_tree_for_document(old_document, |_| ())
                    .is_none(),
                "{mutation}"
            );

            if navigates {
                assert_eq!(
                    vm.eval(&format!(
                        "String({frame_name}.contentDocument.getElementById('next').offsetWidth)"
                    ))
                    .unwrap(),
                    "93",
                    "{mutation}",
                );
                remaining.insert(target);
            } else {
                host.borrow().ensure_observable_layout().unwrap();
            }
            let expected_passes = u64::from(navigates || mutation.ends_with(".remove()"));
            assert_eq!(builds(), before + expected_passes, "{mutation}");
            assert_eq!(frames(), remaining, "{mutation}");
            let sibling_metrics = host
                .borrow()
                .realtime_layout_working_set_metrics_for_test(sibling_document)
                .unwrap();
            assert_eq!(sibling_metrics, old_sibling_metrics, "{mutation}");
        }
    }
}

#[test]
fn realtime_working_sets_reuse_child_after_main_work_is_evicted() {
    let mut vm = fixture();
    let child = install_child(&mut vm);
    let host = vm._context_host.clone();
    let main_owner = host.borrow().current_main_document_task_owner().unwrap();
    let read =
        "JSON.stringify([frame.offsetWidth,child.document.getElementById('target').offsetWidth])";
    let geometry = vm.eval(read).unwrap();
    let builds = vm.layout_pass_observability_for_test().1;
    assert_eq!(count(&vm), 2);

    host.borrow()
        .retire_realtime_layout_working_set_for_test(main_owner);
    assert_eq!(count(&vm), 1);
    assert!(main_metrics(&vm).is_none());
    assert!(
        host.borrow()
            .realtime_layout_working_set_metrics_for_test(child)
            .is_some()
    );
    assert_eq!(vm.eval(read).unwrap(), geometry);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);

    let screen = viewport(&vm);
    assert!(vm.refresh_layout_snapshot_for_test(screen).unwrap());
    assert_eq!(vm.eval(read).unwrap(), geometry);
    assert_eq!(count(&vm), 2);
    assert_eq!(main_metrics(&vm).unwrap().retained_box_count, 0);
    let child_metrics = host
        .borrow()
        .realtime_layout_working_set_metrics_for_test(child)
        .unwrap();
    assert!(child_metrics.retained_box_count > 0, "{child_metrics:?}");
}

#[test]
fn realtime_working_sets_release_all_documents_while_closed_host_is_retained() {
    let mut vm = fixture();
    install_child(&mut vm);
    vm.eval("changing.style.width='150px';changing.offsetWidth")
        .unwrap();
    assert_eq!(count(&vm), 2);
    assert!(main_metrics(&vm).unwrap().retained_box_count > 0);
    let host = vm._context_host.clone();
    let builds = vm.layout_pass_observability_for_test().1;

    vm.close_page_context_resources_for_context_teardown();
    assert_eq!(
        host.borrow().realtime_layout_working_set_count_for_test(),
        0
    );
    assert_eq!(host.borrow().layout_pass_observability_for_test().1, builds);
    vm.close_page_context_resources_for_context_teardown();
    assert_eq!(
        host.borrow().realtime_layout_working_set_count_for_test(),
        0
    );
}

#[test]
fn legacy_modes_never_install_layout_working_sets() {
    for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
        let mut vm = new_parsed_test_vm(
            "https://legacy-working-sets.test/",
            "<!doctype html><div id=target style=width:100px>text</div>",
        );
        vm.set_layout_policy(policy);
        vm.eval("target.offsetWidth;target.style.width='150px';target.offsetWidth")
            .unwrap();
        if policy == LayoutPolicy::Lazy {
            let screen = viewport(&vm);
            vm.screenshot_layout_snapshot(screen).unwrap().unwrap();
        }
        assert_eq!(count(&vm), 0);
        assert!(main_metrics(&vm).is_none());
        assert!(
            !vm._context_host
                .borrow()
                .realtime_layout_allocated_for_test()
        );
    }
}

#[test]
fn realtime_child_animation_changes_only_the_owning_document() {
    let mut vm = fixture();
    let child = install_child(&mut vm);
    let host = vm._context_host.clone();
    let before = host.borrow().realtime_main_numeric_solves_for_test();
    vm.eval(
        "const target = child.document.getElementById('target'); \
         const effect = target.animate({width:['80px','160px']},1000); effect.pause()",
    )
    .unwrap();
    for (command, width) in [
        ("effect.currentTime = 500", "120"),
        ("effect.cancel()", "80"),
    ] {
        assert_eq!(
            vm.eval(&format!("{command}; target.offsetWidth")).unwrap(),
            width
        );
        assert_eq!(
            host.borrow().last_realtime_layout_documents_for_test(),
            HashSet::from([child])
        );
        assert_eq!(
            host.borrow().realtime_main_numeric_solves_for_test(),
            before
        );
        assert_eq!(count(&vm), 2);
    }
}
