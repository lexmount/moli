use super::*;

#[test]
fn borrowed_performance_entries_retain_native_mark_and_measure_metadata() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const mark = performance.mark('probe', {startTime: 4});
        const measure = performance.measure('elapsed', {start: 4, duration: 9});
        const measureProto = Object.getPrototypeOf(measure);
        for (const raw of [mark, measure]) {
            const proto = Object.getPrototypeOf(raw);
            const snapshot = raw.toJSON();
            if (Reflect.get(proto, 'name', raw) !== raw.name || Reflect.get(proto, 'entryType', raw) !== raw.entryType) return 'name';
            if (Reflect.get(proto, 'startTime', raw) !== 4 || Reflect.get(proto, 'duration', raw) !== raw.duration) return 'timing';
            Object.defineProperty(raw, 'name', {get() { throw new Error('author getter'); }});
            if (JSON.stringify(proto.toJSON.call(raw)) !== JSON.stringify(snapshot)) return 'serialization';
        }
        if (Reflect.get(measureProto, 'duration', measure) !== 9) return 'measure';
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn user_timing_implicit_timestamps_share_the_performance_now_clock() {
    let mut vm = new_storage_page_task_executor_test_vm("https://user-timing-clock.test/");
    let source = format!(
        r#"(() => {{
            const probe = {};
            const privateStateProbe = {};
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            try {{
                const checks = [globalThis, frame.contentWindow]
                    .flatMap(owner => [...probe(owner), ...privateStateProbe(owner)]);
                return JSON.stringify({{total: checks.length, failures: checks.filter(row => !row.passed)}});
            }} finally {{ frame.remove(); }}
        }})()"#,
        include_str!("../../../tests/fixtures/user-timing-clock.js"),
        include_str!("../../../tests/fixtures/user-timing-private-state.js"),
    );
    let result: serde_json::Value = serde_json::from_str(&vm.eval(&source).unwrap()).unwrap();
    assert_eq!(result["total"], 400);
    assert_eq!(result["failures"], serde_json::json!([]), "{result:#}");
}

#[test]
fn borrowed_performance_timelines_share_marks_measures_and_clears() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const api = performance;
        const proto = Object.getPrototypeOf(api);
        const start = proto.mark.call(api, 'start', {startTime: 12});
        const end = api.mark('end', {startTime: 18});
        const elapsed = proto.measure.call(api, 'span', 'start', 'end');
        if (elapsed.duration !== 6 || api.getEntriesByName('start')[0] !== start) return 'marks';
        if (proto.getEntriesByName.call(api, 'span', 'measure')[0] !== elapsed) return 'measure';
        if (!proto.getEntries.call(api).includes(end) || !proto.getEntriesByType.call(api, 'mark').includes(start)) return 'queries';
        proto.clearMarks.call(api, 'start');
        if (api.getEntriesByName('start').length || proto.getEntriesByName.call(api, 'end')[0] !== end) return 'clear';
        proto.clearMeasures.call(api, 'span');
        if (api.getEntriesByName('span').length) return 'clear measure';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn performance_measure_converts_arguments_and_members_in_webidl_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://measure-conversion.test/");
    let source = format!(
        r#"(() => {{
            const probe = {};
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            try {{
                const realms = [globalThis, frame.contentWindow];
                const checks = [];
                for (const owner of realms) for (const callee of realms)
                    checks.push(...probe(owner, callee));
                return JSON.stringify({{total: checks.length, failures: checks.filter(row => !row.passed)}});
            }} finally {{ frame.remove(); }}
        }})()"#,
        include_str!("../../../tests/fixtures/user-timing-measure-conversion.js"),
    );
    let result: serde_json::Value = serde_json::from_str(&vm.eval(&source).unwrap()).unwrap();
    assert_eq!(result["total"], 128);
    assert_eq!(result["failures"], serde_json::json!([]), "{result:#}");
}

#[tokio::test(flavor = "current_thread")]
async fn performance_names_retain_utf16_identity_across_realms_and_observers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://performance-names.test/");
    let source = format!(
        r#"(async () => {{
            const probe = {};
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            try {{
                const checks = [];
                const realms = [globalThis, frame.contentWindow];
                for (const owner of realms) for (const callee of realms)
                    checks.push(...await probe(owner, callee));
                globalThis.__performanceNameResult = {{total: checks.length, failures: checks.filter(row => !row.passed)}};
            }} finally {{ frame.remove(); }}
        }})()"#,
        include_str!("../../../tests/fixtures/performance-name-utf16.js"),
    );
    vm.eval(&source).unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify(globalThis.__performanceNameResult)")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result["total"], 912);
    assert_eq!(result["failures"], serde_json::json!([]), "{result:#}");
}
