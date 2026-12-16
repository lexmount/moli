use std::pin::pin;

fn evaluate<'s>(
    context: v8::Local<'s, v8::Context>,
    module: v8::Local<'s, v8::Module>,
) -> Option<v8::Local<'s, v8::Promise>> {
    v8::callback_scope!(unsafe scope, context);
    let name = v8::String::new(scope, "vector")?;
    module.set_synthetic_module_export_uninitialized(scope, name)?;
    let resolver = v8::PromiseResolver::new(scope)?;
    let value = v8::undefined(scope);
    resolver.resolve(scope, value.into())?;
    Some(resolver.get_promise(scope))
}

#[test]
fn uninitialized_synthetic_export_throws_on_namespace_access() {
    moli_v8_test_util::ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let name = v8::String::new(scope, "vector").unwrap();
    let module = v8::Module::create_synthetic_module(scope, name, &[name], evaluate);
    assert_eq!(
        module.instantiate_module(scope, |_, _, _, _| None),
        Some(true)
    );
    let result = v8::Local::<v8::Promise>::try_from(module.evaluate(scope).unwrap()).unwrap();
    assert_eq!(result.state(), v8::PromiseState::Fulfilled);
    let namespace = v8::Local::<v8::Object>::try_from(module.get_module_namespace()).unwrap();
    let try_catch = pin!(v8::TryCatch::new(scope));
    let scope = &mut try_catch.init();
    assert!(namespace.get(scope, name.into()).is_none());
    let error = scope.exception().unwrap().to_rust_string_lossy(scope);
    assert!(error.starts_with("ReferenceError:"), "{error}");
}
