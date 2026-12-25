use super::{
    new_storage_html_test_vm, new_storage_page_task_executor_test_vm, new_storage_test_vm,
};
use crate::network::ResourceRequestClient;

#[test]
fn window_geometry_converts_required_longs_before_applying_popup_policy() {
    let mut vm = new_storage_test_vm("https://geometry.test/");
    vm.exec(
        r#"
        const before = [screenX, screenY, innerWidth, innerHeight].join();
        for (const method of [moveTo, moveBy, resizeTo, resizeBy]) {
            const calls = [];
            const x = {valueOf() { calls.push('x'); return 12; }};
            const y = {valueOf() { calls.push('y'); return 34; }};
            for (const invoke of [() => method.call({}, x, y), () => method(x)]) {
                try { invoke(); throw new Error(method.name); }
                catch (error) { if (!(error instanceof TypeError)) throw error; }
            }
            if (calls.length || method(x, y) !== undefined || calls.join() !== 'x,y')
                throw new Error(method.name + ' conversion order ' + calls);
        }
        if ([screenX, screenY, innerWidth, innerHeight].join() !== before)
            throw new Error('moved or resized the tab');
    "#,
        None,
    )
    .unwrap();
}

#[test]
fn window_geometry_uses_the_live_popup_viewport_after_conversion() {
    let mut vm = new_storage_test_vm("https://geometry.test/");
    let result = vm.eval(r#"
        (() => {
            const openerSize = [innerWidth, innerHeight, screenX, screenY].join();
            const p = open('', 'geometry', 'width=415,height=327,left=51,top=73');
            const read = () => [p.screenLeft, p.screenTop, p.outerWidth, p.outerHeight];
            moveBy.call(p, 4294967299, -3.9);
            p.resizeBy({valueOf() { p.resizeTo(301, 199); return -1; }}, 1);
            const relative = read();
            p.moveTo(91, 27);
            const same = open('', 'geometry', 'width=700,height=500') === p;
            const reused = read();
            p.resizeTo(-1, 0);
            const minimum = read();
            p.moveBy(2147483647, 2147483647);
            const corner = p.screenX === p.screen.availWidth - 1
                && p.screenY === p.screen.availHeight - 1;
            p.resizeBy(2147483647, 2147483647);
            const full = p.outerWidth === p.screen.availWidth && p.outerHeight === p.screen.availHeight
                && p.screenX === 0 && p.screenY === 0;
            p.close();
            return JSON.stringify([relative, same, reused, minimum, corner, full,
                [innerWidth, innerHeight, screenX, screenY].join() === openerSize]);
        })()
    "#).unwrap();
    assert_eq!(
        result,
        "[[54,70,300,200],true,[91,27,300,200],[91,27,1,1],true,true,true]"
    );
}

#[test]
fn window_geometry_updates_an_adopted_popup_but_ignores_its_frames() {
    let mut vm = new_storage_html_test_vm("https://geometry.test/");
    let auxiliary = vm
        ._context_host
        .borrow()
        .browser_context_runtime()
        .new_auxiliary_window();
    auxiliary.set_is_popup(true);
    vm._context_host
        .borrow_mut()
        .bind_auxiliary_window_for_test(Some(auxiliary));
    let result = vm
        .eval(
            r#"
        (() => {
            const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
            resizeTo(420, 280);
            child.moveTo.call(window, 18, 24);
            child.resizeTo(111, 222);
            moveBy.call(child, 3, 4);
            return [screenX, screenY, innerWidth, innerHeight, visualViewport.width].join();
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "18,24,420,280,420");
}

#[tokio::test(flavor = "current_thread")]
async fn window_geometry_coalesces_popup_resize_and_media_notifications() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://geometry.test/");
    vm.eval(
        r#"
        globalThis.events = [];
        globalThis.p = open('', '', 'width=400,height=300');
        globalThis.query = p.matchMedia('(min-width: 500px)');
        addEventListener('resize', () => events.push('opener'));
        p.addEventListener('resize', () => events.push('window'));
        p.visualViewport.addEventListener('resize', () => events.push('visual'));
        query.addEventListener('change', () => events.push('media'));
        p.resizeTo(500, 310);
        p.resizeBy(30, 10);
        'ready'
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("[events.length, p.innerWidth, p.visualViewport.height, query.matches].join()")
            .unwrap(),
        "0,530,320,true"
    );
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join()").unwrap(), "window,visual,media");
    vm.eval("events.length = 0; p.moveTo(10, 20); p.resizeBy(0, 0); 'done'")
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join()").unwrap(), "");
}
