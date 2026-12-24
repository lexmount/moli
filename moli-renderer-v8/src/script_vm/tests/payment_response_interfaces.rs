use super::*;

#[test]
fn payment_response_interfaces_preserve_native_inheritance_and_realm_contracts() {
    for url in [
        "https://payment-response-interfaces.test/",
        "http://payment-response-interfaces.test/",
        "http://localhost/",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
            .unwrap();
        assert_eq!(vm.eval(r#"(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const popup = open();
  assert(popup, 'popup test prerequisite');
  try {
    const realms = [window, document.getElementById('child').contentWindow, popup];
    for (const w of realms) {
      for (const [name, parentName] of [["PaymentResponse","EventTarget"]]) {
        if (true && !w.isSecureContext) {
          assert(!(name in w), name + ' hidden in an insecure realm');
          continue;
        }
        const C = w[name], parent = w[parentName];
        assert(typeof C === 'function' && C.name === name && C.length === 0, name + ' interface object');
        const descriptor = Object.getOwnPropertyDescriptor(w, name);
        assert(descriptor.writable && descriptor.configurable && !descriptor.enumerable, name + ' global descriptor');
        assert(Object.getPrototypeOf(C.prototype) === parent.prototype, name + ' prototype inheritance');
        assert(Object.getPrototypeOf(C) === (parentName === 'Object' ? w.Function.prototype : parent), name + ' interface inheritance');
        assert(C.prototype.constructor === C, name + ' prototype constructor');
        const tag = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
        assert(tag.value === name && !tag.writable && !tag.enumerable && tag.configurable, name + ' tag');
        for (const call of [() => C(), () => new C()]) {
          let error;
          try { call(); } catch (caught) { error = caught; }
          assert(error instanceof w.TypeError, name + ' rejects direct construction in the callee realm');
          if (w !== window) assert(!(error instanceof TypeError), name + ' foreign error realm');
        }
      }
    }
    return true;
  } finally { popup.close(); }
})()"#).unwrap(), "true", "{url}");
    }
}

#[test]
fn payment_request_no_handler_show_closes_state_and_rejects_new_promises() {
    let mut vm = new_storage_page_task_executor_test_vm("https://payment-request.test/");
    let owner = crate::native_bridge::OwnerDispatchScope::Top;
    vm._context_host.borrow_mut().notify_user_activation(owner);
    vm.eval(r#"globalThis.closedPayment=new PaymentRequest([{supportedMethods:'not-available'}],{total:{label:'x',amount:{currency:'USD',value:'1'}}});
    globalThis.firstPaymentError='';
    closedPayment.show().catch(error=>{if(error instanceof DOMException)firstPaymentError=error.name;});
    "#).unwrap();
    assert_eq!(vm.eval("firstPaymentError").unwrap(), "NotSupportedError");

    vm._context_host.borrow_mut().notify_user_activation(owner);
    vm.eval(r#"globalThis.paymentShowResult=false;
    (async()=>{const q=closedPayment;
      const errors=[];for(const call of [()=>q.show(),()=>q.canMakePayment(),()=>q.abort()]){try{await call();return;}catch(error){if(!(error instanceof DOMException))return;errors.push(error.name);}}
      paymentShowResult=errors.join()==='InvalidStateError,InvalidStateError,InvalidStateError';
    })()"#).unwrap();
    assert_eq!(vm.eval("paymentShowResult").unwrap(), "true");
}
