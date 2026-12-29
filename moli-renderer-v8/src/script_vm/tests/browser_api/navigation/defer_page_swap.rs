use super::*;

#[test]
fn handlers_start_after_dispatch_and_hold_the_navigation_until_all_settle() {
    let mut vm = new_storage_test_vm("https://swap.test/start");
    let log = vm
        .eval(
            r#"
        const log = [];
        const first = Promise.withResolvers(), second = Promise.withResolvers();
        addEventListener("pagehide", () => log.push("pagehide"));
        let controller;
        navigation.addEventListener("navigate", event => {
            log.push("navigate");
            event.deferPageSwap({ handler(c) {
                controller = c;
                log.push("first");
                return first.promise;
            }});
            event.deferPageSwap({ handler(c) {
                log.push(c === controller ? "second" : "wrong controller");
                return second.promise;
            }});
        });
        navigation.addEventListener("navigate", () => log.push("last listener"));
        navigation.navigate("/next");
        log.join(",")
    "#,
        )
        .unwrap();
    assert_eq!(log, "navigate,last listener,first,second");
    assert!(!vm.has_pending_location_navigation());
    vm.eval("second.resolve()").unwrap();
    assert!(!vm.has_pending_location_navigation());
    vm.eval("first.resolve()").unwrap();
    assert_eq!(vm.eval("log.at(-1)").unwrap(), "pagehide");
    let pending = vm.take_pending_location_navigation_with_seed().unwrap();
    assert_eq!(pending.url.as_str(), "https://swap.test/next");
}

#[test]
fn rejected_or_throwing_handler_resumes_without_waiting_for_other_handlers() {
    for rejection in ["throw new Error()", "return Promise.reject(new Error())"] {
        let mut vm = new_storage_test_vm("https://swap.test/start");
        let log = vm
            .eval(&format!(
                r#"
            const log = [];
            navigation.onnavigateerror = () => log.push("error");
            navigation.onnavigate = event => {{
                event.deferPageSwap({{ handler() {{ {rejection} }} }});
                event.deferPageSwap({{ handler() {{
                    log.push("also ran");
                    return new Promise(() => {{}});
                }} }});
            }};
            location.assign("/next");
            log.join(",")
        "#
            ))
            .unwrap();
        assert_eq!(log, "also ran");
        assert_eq!(vm.eval("log.join(',')").unwrap(), "also ran");
        let pending = vm.take_pending_location_navigation_with_seed().unwrap();
        assert_eq!(pending.url.as_str(), "https://swap.test/next");
    }
}

#[test]
fn stop_runs_restore_callbacks_after_error_and_late_resolution_is_ignored() {
    let mut vm = new_storage_test_vm("https://swap.test/start");
    let log = vm
        .eval(
            r#"
        const log = [], wait = Promise.withResolvers();
        navigation.onnavigateerror = () => log.push("error");
        navigation.onnavigate = event => {
            event.signal.onabort = () => log.push("abort");
            event.deferPageSwap({ handler(controller) {
                controller.addRestoreCallback(() => log.push("restore1"));
                controller.addRestoreCallback(() => log.push("restore2"));
                return wait.promise;
            }});
        };
        navigation.navigate("/next").committed.catch(() => {});
        window.stop();
        window.stop();
        wait.resolve();
        log.join(",")
    "#,
        )
        .unwrap();
    assert_eq!(log, "abort,error,restore1,restore2");
    assert!(!vm.has_pending_location_navigation());
}

#[test]
fn a_new_navigation_to_the_same_url_has_its_own_page_swap() {
    let mut vm = new_storage_test_vm("https://swap.test/start");
    vm.eval(
        r#"
        const waits = [Promise.withResolvers(), Promise.withResolvers()];
        let i = 0;
        navigation.onnavigate = e => e.deferPageSwap({handler: () => waits[i++].promise});
        navigation.navigate("/next").committed.catch(() => {});
        navigation.navigate("/next");
        waits[0].resolve();
    "#,
    )
    .unwrap();
    assert!(!vm.has_pending_location_navigation());
    vm.eval("waits[1].resolve()").unwrap();
    assert!(vm.has_pending_location_navigation());
}

#[test]
fn invalid_options_and_ineligible_navigations_do_not_install_handlers() {
    let mut vm = new_storage_test_vm("https://swap.test/start");
    let log = vm
        .eval(
            r#"
        const log = [];
        navigation.onnavigate = event => {
            log.push(event.canIntercept);
            for (const options of [{}, { handler: 1 }, {handler: () => log.push("ran")}]) {
                try { event.deferPageSwap(options); } catch (e) { log.push(e.name); }
            }
        };
        history.pushState(null, "", "/same");
        navigation.navigate("https://other.test/");
        log.join(",")
    "#,
        )
        .unwrap();
    assert_eq!(
        log,
        "true,TypeError,TypeError,InvalidStateError,false,TypeError,TypeError,SecurityError"
    );
}
