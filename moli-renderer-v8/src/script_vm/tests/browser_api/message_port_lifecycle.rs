use super::*;

const LIFECYCLE_PROBE: &str = include_str!("message_port_lifecycle.js");

#[test]
fn message_port_removed_endpoint_retires_an_unstarted_wrapper() {
    let mut vm = new_storage_html_test_vm("https://removed-unstarted-port.test/");
    vm.eval("globalThis.channel = new MessageChannel(); globalThis.targetPort = channel.port1;")
        .unwrap();
    let registry = vm._context_host.borrow().message_port_registry();
    vm.with_default_context_scope(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "targetPort").into())
            .unwrap();
        let target = v8::Local::<v8::Object>::try_from(target).unwrap();
        let id = crate::context_bootstrap::message_port_id_from_object(scope, target).unwrap();
        registry.discard_message_port_channel(id);
        assert_eq!(
            crate::context_bootstrap::dispatch_one_message_port_event_for_port(
                scope, id, None, None
            ),
            crate::context_bootstrap::MessagePortDeliveryRunResult::Idle
        );
        assert!(crate::context_bootstrap::message_port_id_from_object(scope, target).is_none());
        Ok(())
    })
    .unwrap();
}

#[test]
fn message_channel_retained_constructor_creates_detached_ports_without_endpoints() {
    let mut vm = new_parsed_test_vm(
        "https://retired-message-channel.test/",
        "<!doctype html><body>",
    );
    let registry = vm._context_host.borrow().message_port_registry();
    assert_eq!(registry.endpoint_count(), 0);
    let value = vm
        .eval(&format!(
            "{LIFECYCLE_PROBE}\nJSON.stringify(retiredChannelProbe())"
        ))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&value).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["rows"].as_array().unwrap().len(), 6, "{result}");
    assert_eq!(
        registry.endpoint_count(),
        0,
        "retired constructors must not allocate endpoints"
    );
}

#[test]
fn message_port_transfer_disentangles_retired_owners_before_rebinding_endpoints() {
    for (mode, remaining) in [("before", 2), ("after", 0), ("getter", 0)] {
        let mut vm = new_parsed_test_vm(
            "https://retired-port-transfer.test/",
            "<!doctype html><body>",
        );
        let registry = vm._context_host.borrow().message_port_registry();
        let value = vm
            .eval(&format!(
                r#"
const frame = document.createElement('iframe'); document.body.appendChild(frame);
const channel = new frame.contentWindow.MessageChannel();
const ports = [channel.port1, channel.port2];
if ('{mode}' === 'after') frame.remove();
const clones = structuredClone({{get ports() {{
  if ('{mode}' === 'getter') frame.remove();
  return ports;
}}}}, {{transfer:ports}}).ports;
frame.remove();
String(clones.length === 2 && clones.every(port => port instanceof MessagePort))
"#
            ))
            .unwrap();
        assert_eq!(value, "true", "{mode}");
        assert_eq!(registry.endpoint_count(), remaining, "{mode}");
        vm.eval("for (const port of clones) port.close()").unwrap();
        assert_eq!(registry.endpoint_count(), 0, "{mode}");
    }
}

#[tokio::test]
async fn message_port_retirement_preserves_the_destination_selected_before_serialization() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://retired-port-delivery.test/",
        &loader,
    );
    vm.eval(&format!(
        r#"{LIFECYCLE_PROBE}
retiredPortTransferProbe().then(value => globalThis.retiredPortResult = value,
                              error => globalThis.retiredPortResult = String(error));
"#
    ))
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while vm
            .eval("globalThis.retiredPortResult !== undefined")
            .unwrap()
            != "true"
        {
            vm.run_one_oldest_ready_page_task_executor_turn(&loader)
                .await
                .unwrap();
        }
    })
    .await
    .expect("MessagePort lifecycle probe should settle");
    let value = vm.eval("JSON.stringify(retiredPortResult)").unwrap();
    let rows: serde_json::Value = serde_json::from_str(&value).unwrap();
    let rows = rows.as_array().expect("port lifecycle rows");
    assert_eq!(rows.len(), 8);
    for row in rows {
        assert_eq!(row["error"], serde_json::Value::Null, "{row}");
        let accepted = matches!(
            row["mode"].as_str().unwrap(),
            "transfer-before-removal"
                | "remove-during-post"
                | "close-during-post"
                | "remove-and-transfer-during-post"
        );
        assert_eq!(
            row["messages"],
            if accepted {
                serde_json::json!(["first"])
            } else {
                serde_json::json!([])
            },
            "{row}"
        );
    }
    assert_eq!(
        vm._context_host
            .borrow()
            .message_port_registry()
            .endpoint_count(),
        0
    );
}

#[test]
fn registered_message_ports_share_handlers_without_touching_the_peer() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const channel = new MessageChannel();
        const port = channel.port1;
        globalThis.portView = new Proxy(port, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["portView"]);
    let result = vm.eval(r###"(() => {
        const onmessage = () => {}, onerror = () => {}, onclose = () => {};
        portView.onmessage = onmessage;
        port.onmessageerror = onerror;
        portView.onclose = onclose;
        if (port.onmessage !== onmessage || portView.onmessageerror !== onerror || port.onclose !== onclose) return 'install';
        if (channel.port2.onmessage !== null || channel.port2.onmessageerror !== null) return 'peer';
        portView.onmessageerror = null;
        port.onmessage = null;
        if (portView.onmessage !== null || port.onmessageerror !== null) return 'clear';
        portView.start();
        portView.close();
        port.close();
        channel.port2.close();
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
