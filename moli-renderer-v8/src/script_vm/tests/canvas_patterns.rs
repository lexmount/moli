use super::*;

#[test]
fn canvas_patterns_preserve_identity_and_origin_clean_propagation() {
    let mut vm = new_storage_page_task_executor_test_vm("https://native-pattern-proxy.test/");
    vm.eval(
        r#"
        globalThis.source = new OffscreenCanvas(2, 2);
        const sourceContext = source.getContext('2d');
        sourceContext.fillStyle = 'red'; sourceContext.fillRect(0, 0, 2, 2);
        globalThis.target = new OffscreenCanvas(4, 4);
        globalThis.context = target.getContext('2d');
    "#,
    )
    .unwrap();
    vm.eval("globalThis.pattern = context.createPattern(source, 'repeat');")
        .unwrap();
    let ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        // Inject the native response flag independently of HTTP loading. The
        // original cross-origin WPTs exercise the network provenance separately.
        let key = crate::util::v8str(scope, "source");
        let source =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let flag = v8::Boolean::new(scope, false);
        crate::util::set_private_value(scope, source, "__moliCanvasOriginClean", flag.into());
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"
        context.fillStyle = pattern;
        CanvasPattern.prototype.setTransform.call(pattern, {e: 2});
        OffscreenCanvasRenderingContext2D.prototype.fillRect.call(context, 0, 0, 4, 4);
        context.fillStyle === pattern && Array.from(context.getImageData(2, 0, 1, 1).data).join() === '255,0,0,255'
    "#).unwrap(), "true");
    assert_eq!(vm.eval(r#"
        globalThis.dirtyPattern = context.createPattern(source, 'repeat');
        context.getImageData(0, 0, 1, 1); // Creating the pattern does not taint its context.
        context.fillStyle = dirtyPattern;
        globalThis.securityError = f => { try {f();} catch(e) {return e.name === 'SecurityError';} return false; };
        securityError(() => context.getImageData(0, 0, 1, 1))
    "#).unwrap(), "true");
    assert_eq!(
        vm.eval(
            r#"
        context.reset();
        securityError(() => context.getImageData(0, 0, 1, 1))
    "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval(
            r#"
        target.width = target.width;
        context.getImageData(0, 0, 1, 1);
        const bitmap = source.transferToImageBitmap();
        context.drawImage(bitmap, 0, 0);
        securityError(() => context.getImageData(0, 0, 1, 1)) &&
        securityError(() => source.getContext('2d').getImageData(0, 0, 1, 1)) &&
        securityError(() => new VideoFrame(source, {timestamp: 0}))
    "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval(
            r#"
        const html = document.createElement('canvas');
        html.getContext('2d').strokeStyle = dirtyPattern;
        html.getContext('2d').strokeStyle = 'blue';
        securityError(() => html.toDataURL()) && securityError(() => html.toBlob(() => {}))
    "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval(
            r#"
        globalThis.blobError = '';
        const result = target.convertToBlob();
        result.catch(e => {blobError = e.name;});
        result instanceof Promise
    "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(vm.eval("blobError").unwrap(), "SecurityError");
}
