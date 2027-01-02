use super::*;
use moli_page_types::LayoutPolicy;

const SURFACE_HEIGHT: u32 = 500;

/// 200px longer than the viewport until a test makes `#content` taller.
const PAGE: &str = "<!doctype html><body style='margin:0'>\
    <div id=content style='height:700px'></div>";

const GROW: &str = "content.style.height='3000px'";

fn surface() -> crate::protocol_types::ViewportSurface {
    crate::protocol_types::ViewportSurface {
        inner_width: 640,
        inner_height: SURFACE_HEIGHT,
        outer_width: 640,
        outer_height: SURFACE_HEIGHT,
        ..Default::default()
    }
}

fn vm_waiting_for_400() -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm("https://scroll-restoration.test/", PAGE);
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.set_viewport_surface(Some(surface())).unwrap();
    vm._context_host
        .borrow()
        .wait_to_restore_scroll_position((0.0, 400.0));
    vm
}

#[test]
fn the_layout_that_can_reach_the_position_already_shows_it() {
    let mut vm = vm_waiting_for_400();

    assert_eq!(vm.eval("String(scrollY)").unwrap(), "0");
    assert_eq!(
        vm.eval(&format!(
            "{GROW};JSON.stringify([content.getBoundingClientRect().top,scrollY])"
        ))
        .unwrap(),
        "[-400,400]"
    );
    assert_eq!(
        vm.eval("scrollTo(0,0);content.style.height='4000px';String(scrollY)")
            .unwrap(),
        "0",
        "the position returns only once"
    );
}

#[test]
fn a_script_scroll_keeps_the_page_waiting() {
    for scroll in [
        "scrollTo(0,100)",
        "document.documentElement.scrollTop=100",
        "scrollBy(0,100)",
    ] {
        let mut vm = vm_waiting_for_400();

        assert_eq!(
            vm.eval(&format!("{scroll};String(scrollY)")).unwrap(),
            "100",
            "{scroll}"
        );
        assert_eq!(
            vm.eval(&format!("{GROW};String(scrollY)")).unwrap(),
            "400",
            "{scroll}"
        );
    }
}

#[test]
fn a_script_scroll_after_the_restoring_layout_wins() {
    for scroll in ["scrollTo(0,100)", "document.documentElement.scrollTop=100"] {
        let mut vm = vm_waiting_for_400();

        assert_eq!(
            vm.eval(&format!(
                "{GROW};{scroll};content.style.height='4000px';String(scrollY)"
            ))
            .unwrap(),
            "100",
            "{scroll}"
        );
    }
}

/// As in Blink's `FrameLoader::DidFinishNavigation`, the end of loading scrolls
/// back to the position once more.
#[test]
fn the_end_of_loading_scrolls_back_from_a_script_scroll() {
    let finish_loading = |vm: &StandaloneScriptVmHarness| {
        vm._context_host
            .borrow()
            .finish_waiting_to_restore_scroll_position();
    };
    let mut vm = vm_waiting_for_400();

    assert_eq!(
        vm.eval(&format!("{GROW};scrollTo(0,100);String(scrollY)"))
            .unwrap(),
        "100"
    );
    finish_loading(&vm);
    assert_eq!(vm.eval("String(scrollY)").unwrap(), "400");
    assert_eq!(
        vm.eval("scrollTo(0,100);String(scrollY)").unwrap(),
        "100",
        "a loaded page scrolls back only once"
    );

    let mut vm = vm_waiting_for_400();
    vm.eval(GROW).unwrap();
    assert_eq!(vm.eval("String(scrollY)").unwrap(), "400");
    finish_loading(&vm);
    assert_eq!(
        vm.eval("scrollTo(0,100);String(scrollY)").unwrap(),
        "100",
        "nothing waits if the page is still there"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn a_user_scroll_ends_the_wait() {
    let mut vm = vm_waiting_for_400();

    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 0.0, 120.0)
        .unwrap();

    assert_eq!(vm.eval(&format!("{GROW};String(scrollY)")).unwrap(), "120");
}

#[test]
fn manual_scroll_restoration_ends_the_wait() {
    let mut vm = vm_waiting_for_400();

    assert_eq!(
        vm.eval(&format!(
            "history.scrollRestoration='manual';{GROW};String(scrollY)"
        ))
        .unwrap(),
        "0"
    );
}

#[test]
fn a_document_that_leaves_while_it_waits_keeps_the_position_of_its_entry() {
    let mut vm = vm_waiting_for_400();
    vm.eval("scrollTo(0,100)").unwrap();

    assert_eq!(
        vm._context_host.borrow().scroll_position_to_retain(),
        (0.0, 400.0)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_loaded_page_scrolls_as_far_as_it_can_with_one_pair_of_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_parsed_page_task_executor_test_vm("https://scroll-restoration.test/", PAGE, &loader);
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.set_viewport_surface(Some(surface())).unwrap();
    vm.eval(
        "globalThis.scrollLog=[];\
         for(const type of ['scroll','scrollend'])\
             document.addEventListener(type,()=>scrollLog.push(type+' '+scrollY));'ready'",
    )
    .unwrap();

    {
        let host = vm._context_host.borrow();
        host.wait_to_restore_scroll_position((0.0, 400.0));
        host.finish_waiting_to_restore_scroll_position();
    }
    for _ in 0..2 {
        vm.run_animation_frame_for_test(&loader).await.unwrap();
    }

    assert_eq!(
        vm.eval("scrollLog.join('|')").unwrap(),
        "scroll 200|scrollend 200"
    );
    assert_eq!(
        vm.eval(&format!("{GROW};String(scrollY)")).unwrap(),
        "200",
        "later content moves nothing"
    );
}
