use super::*;

const PROBE: &str = include_str!("media_query_list_events.js");

fn run_probe(function: &str) -> Vec<serde_json::Value> {
    [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ]
    .into_iter()
    .map(|policy| {
        let mut vm = new_parsed_test_vm(
            "https://media-query-list-events.test/",
            "<!doctype html><body>",
        );
        vm.set_layout_policy(policy);
        let result = vm
            .eval(&format!("{PROBE}\nJSON.stringify(({function})())"))
            .unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["failures"], serde_json::json!([]), "{result}");
        result
    })
    .collect()
}

#[test]
fn media_query_list_event_constructor_preserves_webidl_and_receiver_semantics() {
    for result in run_probe("mediaQueryListEventConstructorProbe") {
        assert!(result["checks"].as_u64().unwrap() >= 35);
    }
}

#[test]
fn media_query_list_inherits_event_target_and_shares_ordered_listeners() {
    for result in run_probe("mediaQueryListEventTargetProbe") {
        assert_eq!(result["rows"], serde_json::json!(["main", "child"]));
    }
}

#[test]
fn media_query_list_generated_receiver_checks_precede_conversion() {
    for result in run_probe("mediaQueryListReceiverProbe") {
        assert_eq!(result["checks"], 90);
    }
}

#[test]
fn media_query_list_retained_target_dispatch_uses_callback_realm_lifetime() {
    for result in run_probe("() => retainedEventTargetLifetimeProbe(true)") {
        assert_eq!(result["calls"], 9);
        assert_eq!(result["dispatches"], 4);
        assert_eq!(result["retiredCalls"], 0);
    }
}

#[test]
fn event_target_retained_target_dispatch_uses_callback_realm_lifetime() {
    for result in run_probe("() => retainedEventTargetLifetimeProbe(false)") {
        assert_eq!(result["calls"], 9);
        assert_eq!(result["dispatches"], 4);
        assert_eq!(result["retiredCalls"], 0);
    }
}

#[test]
fn media_query_listener_registration_shares_callback_identity() {
    let mut vm = new_parsed_test_vm(
        "https://media-query-listener-registration-shares.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const query = matchMedia('all');
  const seen = [];
  function listener(e) { seen.push(this === query && e.currentTarget === query); }
  const fire = () => query.dispatchEvent(new MediaQueryListEvent('change', {matches: true}));
  query.addListener(listener);
  query.addEventListener('change', listener);
  fire();
  query.removeEventListener('change', listener);
  fire();
  query.addEventListener('change', listener);
  query.addListener(listener);
  fire();
  query.removeListener(listener);
  fire();
  return seen.join('|');
})()
"#,
        )
        .expect("share listener identity across legacy media query methods");
    assert_eq!(result, "true|true");
}

#[test]
fn registered_media_query_lists_share_legacy_listener_identity() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const list = matchMedia('all');
        globalThis.queryView = new Proxy(list, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["queryView"]);
    let result = vm
        .eval(
            r###"(() => {
        if (queryView.media !== list.media || queryView.matches !== true) return 'metadata';
        const calls = [];
        const callback = () => calls.push('callback');
        const handler = () => calls.push('handler');
        queryView.addListener(callback);
        queryView.onchange = handler;
        if (list.onchange !== handler || queryView.onchange !== handler) return 'identity';
        list.dispatchEvent(new Event('change'));
        if (calls.join() !== 'callback,handler') return calls.join();
        list.removeListener(callback);
        queryView.onchange = null;
        list.addListener(callback);
        queryView.removeListener(callback);
        list.dispatchEvent(new Event('change'));
        if (calls.length !== 2 || list.onchange !== null) return 'remove';
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
