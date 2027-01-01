use super::*;

#[test]
fn credentials_container_preserves_native_brands_conversion_order_abort_and_inactive_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://credentials-container.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("credential_container.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn credentials_container_exposes_navigator_property_in_secure_contexts() {
    for (url, exposed) in [
        ("https://credentials-container.test/", true),
        ("http://localhost/", true),
        ("http://credentials-container.test/", false),
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        assert_eq!(vm.eval("isSecureContext").unwrap(), exposed.to_string());
        vm.eval(&format!(
            "Object.defineProperty(globalThis, 'isSecureContext', {{value: {}}})",
            !exposed
        ))
        .unwrap();
        assert_eq!(
            vm.eval("Object.hasOwn(Navigator.prototype, 'credentials')")
                .unwrap(),
            exposed.to_string(),
            "{url}"
        );
        assert_eq!(
            vm.eval("'credentials' in navigator").unwrap(),
            exposed.to_string(),
            "{url} after Navigator materialization"
        );
    }
}

#[test]
fn credentials_container_validates_native_arguments_without_public_prototypes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://credentials-container.test/");
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let fixtures = v8::Object::new(scope);
        for name in ["Credential", "PublicKeyCredential"] {
            let object = moli_webapi_declare::web_api_object(scope);
            // Identity-only fixtures, not produced credentials or saved secrets.
            moli_webapi_declare::initialize_web_api_object(scope, object, name).unwrap();
            let key = crate::util::v8str(scope, name);
            assert_eq!(
                fixtures.create_data_property(scope, key.into(), object.into()),
                Some(true)
            );
        }
        let key = crate::util::v8str(scope, "nativeFixtures");
        assert_eq!(
            global.create_data_property(scope, key.into(), fixtures.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    vm.eval(r#"(async () => {
      const prototype = CredentialsContainer.prototype, container = navigator.credentials;
      const reasonObject = {};
      const signal = Object.setPrototypeOf(AbortSignal.abort(reasonObject), null);
      Object.setPrototypeOf(container, null);
      const getter = Object.getOwnPropertyDescriptor(Navigator.prototype, 'credentials').get;
      if (getter.call(navigator) !== container) throw Error('Navigator credentials identity');
      if (await prototype.preventSilentAccess.call(container) !== undefined) throw Error('Borrowed method rejected');
      for (const method of ['get', 'create']) {
        let reason; try { await prototype[method].call(container, {signal}); } catch (caught) { reason = caught; }
        if (reason !== reasonObject) throw Error('Native AbortSignal rejected');
      }
      for (const credential of [nativeFixtures.Credential, nativeFixtures.PublicKeyCredential]) {
        let error; try { await prototype.store.call(container, credential); } catch (caught) { error = caught; }
        if (!(error instanceof DOMException) || error.name !== 'NotSupportedError') throw Error('Native Credential brand rejected');
        let conversions = 0;
        const revoked = Proxy.revocable(credential, {}); revoked.revoke();
        for (const fake of [Object.create(credential), new Proxy(credential, {get() { conversions++; throw Error('Trap'); }}), revoked.proxy]) {
          let error; try { await prototype.store.call(container, fake); } catch (caught) { error = caught; }
          if (!(error instanceof TypeError)) throw Error('Author receiver accepted');
        }
        if (conversions) throw Error('Native interface conversion ran author trap');
      }
      globalThis.nativeCredentialTestDone = true;
    })().catch(error => globalThis.nativeCredentialTestDone = String(error))"#).unwrap();
    assert_eq!(
        vm.eval("globalThis.nativeCredentialTestDone").unwrap(),
        "true"
    );
}
