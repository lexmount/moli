use super::new_storage_page_task_executor_test_vm_with_loader;
use crate::network::{ResourceRequestClient, ResourceRequestClientOwner};
use crate::runtime::PageVmTaskExecutorTestHarness;

fn hovered_page() -> (PageVmTaskExecutorTestHarness, ResourceRequestClientOwner) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stationary-pointer.test/",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.set_viewport_surface_for_bootstrap(Some(crate::protocol_types::ViewportSurface {
        inner_width: 640,
        inner_height: 480,
        device_pixel_ratio: 1.0,
        ..Default::default()
    }));
    vm.eval(
        r#"
        document.body.innerHTML = `<style>body{margin:0}div{width:100px;height:80px}</style>
            <div id=under><div id=topmost></div></div><div id=next></div>`;
        globalThis.events = [];
        for (const prefix of ['pointer','mouse']) {
            for (const type of ['over','out','enter','leave','move','rawupdate']) {
                document.addEventListener(prefix + type, e => {
                    if (e.target.id) events.push(e.type + '@' + e.target.id);
                }, true);
            }
        }
    "#,
    )
    .unwrap();
    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousemove", -1, Some(0), 0.0, 0.0)
        .unwrap();
    assert_eq!(
        vm.eval("events.splice(0).at(-1)").unwrap(),
        "mousemove@topmost"
    );
    (vm, loader)
}

#[tokio::test(flavor = "current_thread")]
async fn stationary_mouse_refreshes_boundaries_after_rendering_without_a_move() {
    let (mut vm, loader) = hovered_page();
    vm.eval("under.replaceChildren(); void under.offsetWidth")
        .unwrap();
    assert_eq!(vm.eval("events.length").unwrap(), "0");
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.splice(0).join(' ')").unwrap(),
        "pointerover@under mouseover@under"
    );
    vm.eval("under.style.height = '0px'").unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.splice(0).join(' ')").unwrap(),
        concat!(
            "pointerout@under pointerleave@under pointerover@next pointerenter@next ",
            "mouseout@under mouseleave@under mouseover@next mouseenter@next"
        )
    );
    assert_eq!(vm.eval("next.matches(':hover')").unwrap(), "true");
    assert!(vm.next_rendering_deadline().is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn stationary_mouse_keeps_a_frame_for_hover_style_damage() {
    let (mut vm, loader) = hovered_page();
    vm.eval(
        "document.querySelector('style').append('#next:hover { width: 160px }');
         under.remove()",
    )
    .unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert!(vm.next_rendering_deadline().is_some());
    vm.eval("events.length = 0").unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(vm.eval("next.offsetWidth").unwrap(), "160");
    assert_eq!(vm.eval("events.length").unwrap(), "0");
    assert!(vm.next_rendering_deadline().is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn stationary_mouse_observes_click_removal_before_a_move_in_the_same_frame() {
    let (mut vm, loader) = hovered_page();
    vm.eval("topmost.onclick = () => { topmost.remove(); events.push('click') }")
        .unwrap();
    for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
        vm.dispatch_mouse_event_at_point(20.0, 20.0, event, 0, Some(buttons), 0.0, 0.0)
            .unwrap();
    }
    vm.dispatch_mouse_event_at_point(20.0, 100.0, "mousemove", -1, Some(0), 0.0, 0.0)
        .unwrap();
    assert_eq!(
        vm.eval("events.splice(0).filter(e => e === 'click' || e.endsWith('@under')).join(' ')")
            .unwrap(),
        concat!(
            "click pointerover@under mouseover@under ",
            "pointerout@under pointerleave@under mouseout@under mouseleave@under"
        )
    );
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(vm.eval("events.length").unwrap(), "0");
}

#[tokio::test(flavor = "current_thread")]
async fn stationary_mouse_resamples_scroll_with_current_modifiers() {
    let (mut vm, loader) = hovered_page();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    vm.dispatch_key_event("keydown", "Shift", "ShiftLeft", "", 8, false, false)
        .unwrap();
    vm.eval(
        r#"
        next.onpointerover = e => window.sample =
            [e.clientX, e.clientY, e.shiftKey, e.buttons, e.pointerType, e.isTrusted];
        next.style.height = '1200px';
        scrollTo(0, 80);
    "#,
    )
    .unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(window.sample)").unwrap(),
        r#"[20,20,true,0,"mouse",true]"#
    );
    assert_eq!(
        vm.eval("events.some(name => name.includes('move@'))")
            .unwrap(),
        "false"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn stationary_mouse_does_not_override_capture() {
    let (mut vm, loader) = hovered_page();
    vm.eval("topmost.onpointerdown = e => topmost.setPointerCapture(e.pointerId)")
        .unwrap();
    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .unwrap();
    vm.dispatch_mouse_event_at_point(21.0, 20.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .unwrap();
    vm.eval("events.length = 0; topmost.style.marginLeft = '200px'")
        .unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(vm.eval("events.join(' ')").unwrap(), "");
    assert_eq!(vm.eval("topmost.hasPointerCapture(1)").unwrap(), "true");
}

#[tokio::test(flavor = "current_thread")]
async fn stationary_mouse_defers_a_listener_layout_change_to_the_next_frame() {
    let (mut vm, loader) = hovered_page();
    vm.eval(
        r#"
        under.onpointerover = () => {
            under.style.display = 'none';
            void next.offsetTop;
        };
        topmost.remove();
    "#,
    )
    .unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.splice(0).join(' ')").unwrap(),
        "pointerover@under mouseover@under"
    );
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.filter(e => e.startsWith('pointerover')).join(' ')")
            .unwrap(),
        "pointerover@next"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn reappending_before_a_hover_refresh_only_reenters_for_pointer_events() {
    let (mut vm, loader) = hovered_page();
    vm.eval("const child = topmost; child.remove(); void under.offsetWidth; under.append(child)")
        .unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.splice(0).join(' ')").unwrap(),
        "pointerover@topmost pointerenter@topmost"
    );

    // Once another hit has been observed, subsequent reattachment is a new entry.
    vm.eval("child.remove()").unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.splice(0).join(' ')").unwrap(),
        "pointerover@under mouseover@under"
    );
    vm.eval("under.append(child)").unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.splice(0).filter(e => e.startsWith('mouse')).join(' ')")
            .unwrap(),
        "mouseout@under mouseover@topmost mouseenter@topmost"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn reappending_during_mouse_entry_preserves_the_pending_move_target() {
    for name in ["mouseover", "mouseenter"] {
        let (mut vm, loader) = hovered_page();
        vm.dispatch_mouse_event_at_point(20.0, 100.0, "mousemove", -1, Some(0), 0.0, 0.0)
            .unwrap();
        vm.eval(&format!(
            "events.length = 0; topmost.addEventListener('{name}', () => under.append(topmost), {{once:true}})"
        ))
        .unwrap();
        vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousemove", -1, Some(0), 0.0, 0.0)
            .unwrap();
        vm.run_animation_frame_for_test(&loader).await.unwrap();
        assert_eq!(
            vm.eval("events.filter(e => e.startsWith('mouse') && !e.endsWith('@next')).join(' ')")
                .unwrap(),
            "mouseover@topmost mouseenter@under mouseenter@topmost mousemove@topmost",
            "{name}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reparenting_during_mouseover_corrects_the_old_path_after_the_move() {
    let (mut vm, loader) = hovered_page();
    vm.dispatch_mouse_event_at_point(20.0, 100.0, "mousemove", -1, Some(0), 0.0, 0.0)
        .unwrap();
    vm.eval("events.length = 0; topmost.addEventListener('mouseover', () => under.before(topmost), {once:true})")
        .unwrap();
    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousemove", -1, Some(0), 0.0, 0.0)
        .unwrap();
    assert_eq!(
        vm.eval("events.splice(0).at(-1)").unwrap(),
        "mousemove@topmost"
    );
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.filter(e => e.startsWith('mouse')).join(' ')")
            .unwrap(),
        "mouseleave@under mouseover@topmost mouseenter@topmost"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn reappending_during_a_button_gesture_requires_fresh_mouse_entry() {
    for name in ["mousedown", "mouseup"] {
        let (mut vm, loader) = hovered_page();
        vm.eval(&format!(
            "topmost.addEventListener('{name}', () => under.append(topmost), {{once:true}})"
        ))
        .unwrap();
        vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
            .unwrap();
        vm.dispatch_mouse_event_at_point(20.0, 20.0, "mouseup", 0, Some(0), 0.0, 0.0)
            .unwrap();
        vm.run_animation_frame_for_test(&loader).await.unwrap();
        assert_eq!(
            vm.eval("events.filter(e => e.startsWith('mouse')).join(' ')")
                .unwrap(),
            "mouseover@topmost mouseenter@topmost",
            "{name}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reappending_in_pointermove_retargets_the_mouse_and_reenters_on_refresh() {
    let (mut vm, loader) = hovered_page();
    vm.eval("topmost.addEventListener('pointermove', () => under.append(topmost), {once:true})")
        .unwrap();
    vm.dispatch_mouse_event_at_point(21.0, 20.0, "mousemove", -1, Some(0), 0.0, 0.0)
        .unwrap();
    vm.run_animation_frame_for_test(&loader).await.unwrap();
    assert_eq!(
        vm.eval("events.filter(e => e.startsWith('mouse')).join(' ')")
            .unwrap(),
        "mousemove@under mouseover@topmost mouseenter@topmost"
    );
}
