use super::*;

#[test]
fn payment_update_event_payloads_and_operations_use_native_cross_realm_brands() {
    let mut vm = new_storage_page_task_executor_test_vm("https://payment-events.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        "({})([globalThis, document.getElementById('child').contentWindow]).then(checks => {{globalThis.__paymentChecks=checks;}})",
        include_str!("payment_events.js"),
    );
    vm.eval(&source).unwrap();
    assert_eq!(vm.eval("typeof __paymentChecks").unwrap(), "object");
    // Keep the native-Promise wrapping gaps explicit while the shared converter
    // still preserves native Promise inputs. Every other check must pass.
    let mut known_gaps = Vec::new();
    for owner in 0..2 {
        for event in ["PaymentRequestUpdateEvent", "PaymentMethodChangeEvent"] {
            for callee in 0..2 {
                for check in [
                    "WebIDL native Promise wrapping",
                    "native Promise then invoked asynchronously",
                ] {
                    known_gaps.push(format!("{owner}:{event}:callee-{callee}:{check}"));
                }
            }
        }
    }
    known_gaps.sort();
    assert_eq!(
        vm.eval(
            "JSON.stringify(__paymentChecks.filter(row => !row.passed).map(row => row.name).sort())"
        )
        .unwrap(),
        serde_json::to_string(&known_gaps).unwrap()
    );
    assert_eq!(vm.eval("__paymentChecks.length").unwrap(), "378");
}

#[test]
fn payment_event_payloads_and_update_with_accept_registered_native_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://payment-native-proxy.test/");
    vm.eval("globalThis.paymentEvent = new PaymentMethodChangeEvent('x', {methodName:'pay', methodDetails:{token:42}})")
        .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "paymentEvent");
        let event =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, event, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        let key = crate::util::v8str(scope, "paymentProxy");
        assert_eq!(
            global.create_data_property(scope, key.into(), proxy.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const p=PaymentMethodChangeEvent.prototype;
        for(const key of ['methodName','methodDetails']) {
            const get=Object.getOwnPropertyDescriptor(p,key).get;
            if(get.call(paymentProxy)!==paymentEvent[key]) throw Error('native identity');
            let caught=false;try{get.call(new Proxy(paymentProxy,{}));}catch(error){caught=error instanceof TypeError;}
            if(!caught) throw Error('author proxy accepted');
        }
        let gets=0, error;
        try{PaymentRequestUpdateEvent.prototype.updateWith.call(paymentProxy,{get then(){gets++;return undefined;}});}catch(caught){error=caught;}
        if(gets!==1 || !(error instanceof DOMException) || error.name!=='InvalidStateError') throw Error('native proxy operation');
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn payment_event_constructors_are_absent_in_insecure_window_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("http://payment-events.test/");
    assert_eq!(vm.eval("[isSecureContext, 'PaymentRequest' in globalThis, 'PaymentRequestUpdateEvent' in globalThis, 'PaymentMethodChangeEvent' in globalThis].join(',')").unwrap(), "false,false,false,false");
}

#[test]
fn payment_request_obeys_the_document_permissions_policy() {
    let url = Url::parse("https://payment-policy.test/").unwrap();
    let mut vm = new_storage_test_vm(url.as_str());
    vm.set_main_navigation_policy_container(
        crate::document_runtime::DocumentPolicyContainer::from_navigation_response_headers(
            &[("permissions-policy".into(), b"payment=()".to_vec())],
            &url,
        ),
    );
    assert_eq!(
        vm.eval(
            r#"
          (() => {
            try {
              new PaymentRequest([{supportedMethods: 'https://payments.test/pay'}],
                {total: {label: 'Total', amount: {currency: 'USD', value: '1'}}});
              return 'constructed';
            } catch (error) {
              return error.name;
            }
          })()
        "#
        )
        .unwrap(),
        "SecurityError"
    );
}

#[test]
fn payment_request_validates_duplicate_methods_and_modifier_details() {
    let mut vm = new_storage_test_vm("https://payment-request.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const item = (value, currency = 'USD') => ({label: 'Item', amount: {currency, value}});
            const request = (methods, modifiers) => new PaymentRequest(
                methods.map(supportedMethods => ({supportedMethods})),
                {id: 'payment', total: item('1.00'), modifiers});
            const errorName = (methods, modifiers) => {
                try { request(methods, modifiers); } catch (error) { return error.name; }
                return 'accepted';
            };
            const modifier = overrides => ({supportedMethods: 'test-pay', ...overrides});
            const cyclic = {};
            cyclic.self = cyclic;
            const sentinel = new Error('from toJSON');
            let rethrew = false;
            try {
                request(['test-pay'], [modifier({data: {toJSON() { throw sentinel; }}})]);
            } catch (error) {
                rethrew = error === sentinel;
            }
            return JSON.stringify([
                errorName(['test-pay', 'test-pay']),
                errorName(['https://PAY.test:443/details/../pay', 'https://pay.test/pay']),
                errorName(['test-pay'], [{}]),
                errorName(['test-pay'], [modifier({total: item('-1.00')})]),
                errorName(['test-pay'], [modifier({total: item('1.00', 'USD$')})]),
                errorName(['test-pay'], [modifier({additionalDisplayItems: [item('1e3')]})]),
                errorName(['test-pay'], [modifier({data: cyclic})]),
                rethrew,
                request(['test-pay', 'https://pay.test/pay'], [
                    modifier({total: item('0.50'), additionalDisplayItems: [item('-0.50')], data: {kind: 'test'}}),
                    modifier({}),
                ]).id,
            ]);
        })()
        "#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"["RangeError","RangeError","TypeError","TypeError","RangeError","TypeError","TypeError",true,"payment"]"#
    );
}

#[test]
fn payment_request_reads_base_details_before_own_members() {
    let mut vm = new_storage_test_vm("https://payment-request.test/");
    assert_eq!(
        vm.eval(
            r#"
        (() => {
            const reads = [];
            const request = new PaymentRequest([{supportedMethods: 'test-pay'}], {
                get displayItems() { reads.push('displayItems'); return []; },
                get id() { reads.push('id'); return 'payment'; },
                get modifiers() { reads.push('modifiers'); return []; },
                get total() {
                    reads.push('total');
                    return {label: 'Total', amount: {currency: 'USD', value: '1.00'}};
                },
            });
            return JSON.stringify([reads, request.id]);
        })()
        "#,
        )
        .unwrap(),
        r#"[["displayItems","modifiers","id","total"],"payment"]"#
    );
}
