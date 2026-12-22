use super::*;

#[tokio::test]
async fn idb_sqlite_schema_rename_freezes_finished_handles() {
    let (mut vm, loader, backend) = fixture();
    vm.eval("globalThis.oldStore = db.transaction('records').objectStore('records'); globalThis.oldIndex = oldStore.index('unique'); 'queued'")
        .unwrap();
    backend.drain(&mut vm, &loader).await;
    backend.upgrade(&mut vm);
    vm.eval(
        "globalThis.liveStore = upgrade.objectStore('records'); globalThis.liveIndex = liveStore.index('unique'); liveIndex.name = 'renamed-index'; liveStore.name = 'renamed'; 'queued'",
    )
    .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([oldStore.name,oldIndex.name,Array.from(oldStore.indexNames),liveStore.name,liveIndex.name,Array.from(liveStore.indexNames)])")
            .unwrap(),
        r#"["records","unique",["unique"],"renamed","renamed-index",["renamed-index"]]"#,
    );
    backend.drain(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("[oldStore.name,oldIndex.name,liveStore.name,liveIndex.name].join('|')")
            .unwrap(),
        "records|unique|renamed|renamed-index",
    );
}

#[tokio::test]
async fn schema_rename_through_wrappers_updates_the_live_upgrade_transaction() {
    fn register_proxy<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'s>,
    ) {
        let target = v8::Local::<v8::Object>::try_from(args.get(0)).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, target, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        rv.set(proxy.into());
    }

    let (mut vm, loader, backend) = fixture();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let function = v8::Function::new(scope, register_proxy).unwrap();
        let key = crate::util::v8str(scope, "registerSchemaProxy");
        assert_eq!(
            global.create_data_property(scope, key.into(), function.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();

    backend.upgrade(&mut vm);
    let result = vm
        .eval(
            r#"
        const store = upgrade.objectStore('records');
        const idx = store.index('unique');
        const storeAlias = registerSchemaProxy(store);
        const indexAlias = registerSchemaProxy(idx);
        indexAlias.name = 'byValue';
        storeAlias.name = 'renamed';
        [idx.name, indexAlias.name, store.name, storeAlias.name,
         store.index('byValue').name, upgrade.objectStore('renamed').name].join('|')
    "#,
        )
        .unwrap();
    assert_eq!(result, "byValue|byValue|renamed|renamed|byValue|renamed");
    backend.drain(&mut vm, &loader).await;
}
