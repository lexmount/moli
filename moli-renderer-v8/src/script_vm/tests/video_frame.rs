use super::*;

#[test]
fn video_frame_prototype_lookup_precedes_conversion_and_transfer() {
    let mut vm = new_parsed_test_vm(
        "https://video-frame-prototype-lookup-precedes-conversion.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const pixels = new Uint8Array(16);
                const log = [], sentinel = {};
                const init = {
                    format: "RGBA", codedWidth: 2, codedHeight: 2, transfer: [pixels.buffer],
                    get timestamp() { log.push("timestamp"); return 2; },
                };
                const target = new Proxy(function() {}, {
                    get(object, key, receiver) {
                        if (key === "prototype") { log.push("prototype"); throw sentinel; }
                        return Reflect.get(object, key, receiver);
                    },
                });
                const error = caught(() => Reflect.construct(VideoFrame, [pixels, init], target));
                check(error === sentinel && log.join() === "prototype", "constructor order");
                check(pixels.byteLength === 16, "transfer has not started");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn video_frame_raw_planes_lifecycle_conversion_and_serialization() {
    for url in ["https://video-frame.test/", "http://video-frame.test/"] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval(include_str!("video_frame.js")).unwrap();
        assert_eq!(
            vm.eval_after_selected_page_tasks("__uiEventResults.complete")
                .unwrap(),
            "true"
        );
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
                .unwrap(),
            "[]"
        );
    }
}

#[test]
fn video_frame_registered_native_proxy_receivers_preserve_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-frame.test/");
    vm.eval("globalThis.frame=new VideoFrame(new Uint8Array([1,2,3,255]),{format:'RGBA',codedWidth:1,codedHeight:1,timestamp:7})").unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "frame");
        let frame =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, frame, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        assert_eq!(
            global.create_data_property(scope, key.into(), proxy.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval("frame.timestamp+'|'+frame.clone().format+'|'+frame.allocationSize()")
            .unwrap(),
        "7|RGBA|4"
    );
    assert_eq!(
        vm.eval("try{new Proxy(frame,{}).clone();'accepted'}catch(e){e.name}")
            .unwrap(),
        "TypeError"
    );
    assert_eq!(
        vm.eval("frame.close();frame.format===null").unwrap(),
        "true"
    );
}

#[test]
fn video_frame_i420_odd_crop_respects_reordered_destination_planes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://i420-copy-layout.test/");
    vm.eval(
        r##"
        globalThis.result = "pending";
        (async () => {
            const width = 6, height = 4;
            const y = Array.from({length: 24}, (_,i) => i + 1);
            const u = [41, 42, 43, 44, 45, 46], v = [71, 72, 73, 74, 75, 76];
            const frame = new VideoFrame(new Uint8Array([...y, ...u, ...v]),
                {format:'I420', codedWidth:width, codedHeight:height, timestamp:0});
            const rect = {x:2, y:0, width:3, height:3};
            const layout = [{offset:4,stride:5}, {offset:26,stride:4}, {offset:20,stride:3}];
            const options = {rect,layout};
            const size=frame.allocationSize(options);
            const dest = new Uint8Array(size+4).fill(200);
            const planes = await frame.copyTo(new DataView(dest.buffer, 2, size), options);
            frame.close();
            const expected = new Uint8Array(dest.length).fill(200);
            for (const [offset,samples] of [[4,[3,4,5]], [9,[9,10,11]], [14,[15,16,17]],
                [26,[42,43]], [30,[45,46]], [20,[72,73]], [23,[75,76]]])
                expected.set(samples,2+offset);
            if (planes.length!==3 || planes.some((p,i) => p.stride !== layout[i].stride ||
                p.offset !== layout[i].offset)) return 'returned layout';
            return dest.every((x,i) => x===expected[i]) ? 'ok' : dest.join();
        })().then(value => result = value, error => result = String(error));
    "##,
    )
    .unwrap();
    assert_eq!(vm.eval_after_selected_page_tasks("result").unwrap(), "ok");
}

#[test]
fn video_frame_storage_rejection_keeps_transactions_and_message_ports_usable() {
    let mut vm = new_storage_page_task_executor_test_vm("https://video-frame-storage.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("video_frame_storage.js")).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("__uiEventResults.complete")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn planar_identity_video_frames_keep_component_order_levels_and_alpha() {
    let mut vm = new_storage_page_task_executor_test_vm("https://frame-planar.test/");
    vm.eval(
        r#"
        globalThis.pixels = '';
        (async () => {
            const out = [];
            for (const [format, bytes, fullRange] of [
                ['I444', [0,255,0,0,255,0], true],
                ['I444', [16,235,16,16,235,16], false],
                ['I444A', [20,21,30,31,40,41,160,40], true]
            ]) {
                const frame = new VideoFrame(new Uint8Array(bytes), {
                    format, codedWidth: 2, codedHeight: 1, timestamp: 0,
                    colorSpace: {matrix: 'rgb', primaries: 'bt709',
                                 transfer: 'iec61966-2-1', fullRange}
                });
                const buffer = new Uint8Array(8);
                await frame.copyTo(buffer, {format: 'RGBA'});
                out.push(buffer.join());
                frame.close();
            }
            return out.join('|');
        })().then(value => pixels = value, error => pixels = String(error));
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("pixels").unwrap(),
        "255,0,0,255,0,255,0,255|255,0,0,255,0,255,0,255|40,20,30,160,41,21,31,40"
    );
}
