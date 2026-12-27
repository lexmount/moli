use super::*;

// Expected values were measured in Chrome 157 (headless).

fn run(script: &str) -> String {
    let mut vm = new_storage_test_vm("https://canvas-transfer-to-image-bitmap.test/");
    vm.eval(&format!(
        r#"(() => {{
          const caught = f => {{ try {{ return f(); }} catch (e) {{ return e.name + ': ' + e.message; }} }};
          {script}
        }})()"#
    ))
    .unwrap()
}

#[test]
fn transfer_to_image_bitmap_is_an_enumerable_prototype_method_of_length_zero() {
    let result = run(r#"
      const d = Object.getOwnPropertyDescriptor(OffscreenCanvas.prototype, 'transferToImageBitmap');
      return JSON.stringify([typeof d.value, d.value.length, d.enumerable, d.writable, d.configurable]);
    "#);
    assert_eq!(result, r#"["function",0,true,true,true]"#);
}

#[test]
fn offscreen_canvases_dispatch_context_events_with_independent_handlers() {
    assert_eq!(
        run(r#"
        const canvas = new OffscreenCanvas(2, 1);
        const other = new OffscreenCanvas(1, 1);
        if (!(canvas instanceof EventTarget) ||
            Object.getPrototypeOf(OffscreenCanvas.prototype) !== EventTarget.prototype) throw Error('prototype');
        if (canvas.oncontextlost !== null || canvas.oncontextrestored !== null) throw Error('defaults');
        const calls = [];
        const lost = function (event) {
            if (event.target !== canvas || this !== canvas) throw Error('receiver');
            calls.push('lost');
            return false;
        };
        canvas.oncontextlost = lost;
        canvas.addEventListener('contextlost', () => calls.push('listener'));
        canvas.oncontextrestored = () => calls.push('restored');
        if (other.oncontextlost !== null || canvas.oncontextlost !== lost) throw Error('isolation');
        const result = canvas.dispatchEvent(new Event('contextlost', {cancelable: true}));
        canvas.oncontextlost = null;
        canvas.dispatchEvent(new Event('contextlost'));
        canvas.dispatchEvent(new Event('contextrestored'));
        return [result, ...calls].join();
    "#),
        "false,lost,listener,listener,restored"
    );
}

#[test]
fn transfer_to_image_bitmap_without_a_context_throws_invalid_state_error() {
    let result = run("return caught(() => new OffscreenCanvas(4, 3).transferToImageBitmap());");
    assert_eq!(
        result,
        "InvalidStateError: Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': \
         Cannot transfer an ImageBitmap from an OffscreenCanvas with no context"
    );
}

#[test]
fn transfer_to_image_bitmap_returns_an_image_bitmap_with_the_canvas_size() {
    let result = run(r#"
      const canvas = new OffscreenCanvas(4, 3);
      canvas.getContext('2d');
      const bitmap = canvas.transferToImageBitmap(1, 2);
      return JSON.stringify([bitmap instanceof ImageBitmap, bitmap.width, bitmap.height,
        Object.prototype.toString.call(bitmap)]);
    "#);
    assert_eq!(result, r#"[true,4,3,"[object ImageBitmap]"]"#);
}

#[test]
fn transfer_to_image_bitmap_works_for_a_webgl_context() {
    let result = run(r#"
      const canvas = new OffscreenCanvas(5, 4);
      canvas.getContext('webgl');
      const bitmap = canvas.transferToImageBitmap();
      return JSON.stringify([bitmap.width, bitmap.height]);
    "#);
    assert_eq!(result, "[5,4]");
}

#[test]
fn transfer_to_image_bitmap_throws_unknown_error_for_a_zero_sized_canvas() {
    for (width, height) in [(0, 0), (0, 5), (5, 0)] {
        let result = run(&format!(
            "const canvas = new OffscreenCanvas({width}, {height}); canvas.getContext('2d'); \
             return caught(() => canvas.transferToImageBitmap());"
        ));
        assert_eq!(
            result,
            "UnknownError: Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': \
             ImageBitmap construction failed",
            "{width}x{height}"
        );
    }
}

#[test]
fn transfer_to_image_bitmap_rejects_unallocatable_backing_store_and_recovers_after_resize() {
    const SIZE: u32 = 23_171;
    // Exercise Moli's allocation limit without attempting a multi-gigabyte allocation.
    assert!(moli_canvas::byte_len(SIZE, SIZE).is_none());
    let error = "UnknownError: Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': \
                 ImageBitmap construction failed";
    for kind in ["2d", "webgl", "webgl2"] {
        for resize in [false, true] {
            let initial_size = if resize { 2 } else { SIZE };
            let result = run(&format!(
                r#"
                  const canvas = new OffscreenCanvas({initial_size}, {initial_size});
                  const context = canvas.getContext('{kind}');
                  if ({resize}) {{
                    canvas.width = {SIZE};
                    canvas.height = {SIZE};
                  }}
                  const error = caught(() => canvas.transferToImageBitmap());
                  const state = [error, canvas.width, canvas.height,
                    canvas.getContext('{kind}') === context];
                  canvas.width = 2;
                  canvas.height = 2;
                  const bitmap = canvas.transferToImageBitmap();
                  return JSON.stringify([...state, bitmap.width, bitmap.height]);
                "#
            ));
            assert_eq!(
                result,
                format!(r#"["{error}",{SIZE},{SIZE},true,2,2]"#),
                "kind={kind}, resize={resize}",
            );
        }
    }
}

#[test]
fn transfer_to_image_bitmap_clears_the_bitmap_and_keeps_context_state_and_size() {
    let result = run(r#"
      const canvas = new OffscreenCanvas(4, 4);
      const ctx = canvas.getContext('2d');
      ctx.fillStyle = '#0f0';
      ctx.lineWidth = 7;
      ctx.fillRect(0, 0, 4, 4);
      const before = ctx.getImageData(1, 1, 1, 1).data[3];
      canvas.transferToImageBitmap();
      const after = ctx.getImageData(1, 1, 1, 1).data[3];
      return JSON.stringify([before, after, ctx.fillStyle, ctx.lineWidth,
        canvas.getContext('2d') === ctx, canvas.width, canvas.height]);
    "#);
    assert_eq!(result, r##"[255,0,"#00ff00",7,true,4,4]"##);
}

#[test]
fn transfer_to_image_bitmap_returns_a_new_bitmap_each_time_and_the_canvas_stays_usable() {
    let result = run(r#"
      const canvas = new OffscreenCanvas(4, 4);
      const ctx = canvas.getContext('2d');
      ctx.fillRect(0, 0, 4, 4);
      const first = canvas.transferToImageBitmap();
      const second = canvas.transferToImageBitmap();
      ctx.fillRect(0, 0, 4, 4);
      return JSON.stringify([first !== second, second.width, second.height,
        ctx.getImageData(1, 1, 1, 1).data[3]]);
    "#);
    assert_eq!(result, "[true,4,4,255]");
}

#[test]
fn transferred_image_bitmap_can_be_closed() {
    let result = run(r#"
      const canvas = new OffscreenCanvas(4, 4);
      canvas.getContext('2d');
      const bitmap = canvas.transferToImageBitmap();
      bitmap.close();
      return JSON.stringify([bitmap.width, bitmap.height, canvas.width, canvas.height]);
    "#);
    assert_eq!(result, "[0,0,4,4]");
}

#[test]
fn bitmap_dimensions_and_close_share_the_registered_native_target() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://bitmap-dimensions-and-close-share-the-registered-native-target.test/",
    );
    vm.eval(
        r###"const canvas = new OffscreenCanvas(3, 2);
    canvas.getContext("2d").fillRect(0, 0, 1, 1);
    globalThis.original = canvas.transferToImageBitmap();"###,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "original");
        let target =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, target, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        let key = crate::util::v8str(scope, "registered");
        assert_eq!(
            global.create_data_property(scope, key.into(), proxy.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();

    let result = vm.eval(r###"
    (() => {
        if (registered.width !== 3 || registered.height !== 2) return "size";
        const close = ImageBitmap.prototype.close;
        try { close.call(new Proxy(original, {})); return "unexpected close"; }
        catch (e) { if (!(e instanceof TypeError)) return "receiver"; }
        if (original.width !== 3) return "mutation";
        close.call(registered);
        if (original.width || original.height || registered.width || registered.height) return "closed";
        close.call(original);
        return canvas.width === 3 && canvas.height === 2 ? "ok" : "source";
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn transfer_keeps_origin_state_on_the_bitmap_and_clears_the_source() {
    let mut vm = new_storage_test_vm("https://canvas-transfer-to-image-bitmap.test/");
    vm.eval("globalThis.source = new OffscreenCanvas(1, 1); source.getContext('2d');")
        .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let source = scope
            .get_current_context()
            .global(scope)
            .get(scope, crate::util::v8str(scope, "source").into())
            .unwrap()
            .try_cast::<v8::Object>()
            .unwrap();
        crate::context_bootstrap::taint_canvas_for_capture_test(scope, source);
        Ok(())
    })
    .unwrap();
    let result = vm
        .eval(
            r#"
        (() => {
          const bitmap = source.transferToImageBitmap();
          const dest = new OffscreenCanvas(1, 1).getContext('2d');
          dest.drawImage(bitmap, 0, 0);
          const alpha = source.getContext('2d').getImageData(0, 0, 1, 1).data[3];
          try { dest.getImageData(0, 0, 1, 1); }
          catch (error) { return alpha + ':' + error.name; }
          return 'unexpected readback';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "0:SecurityError");
}
