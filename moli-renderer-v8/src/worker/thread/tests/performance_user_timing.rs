use super::*;

#[tokio::test]
async fn worker_realm_clock_projects_events_and_animation_frame_timestamps() {
    ensure_v8();
    let probe = include_str!("../../../../tests/fixtures/realm-clock.js");
    let source = format!(
        r#"
        const result = ({probe})(globalThis);
        requestAnimationFrame(timestamp => {{
            const ticks = crossOriginIsolated ? 200 : 10;
            result.frameOnClock = timestamp >= 0 && timestamp <= performance.now() + 20 &&
                Math.abs(timestamp * ticks - Math.round(timestamp * ticks)) < 1e-7;
            postMessage(result);
            close();
        }});
        "#,
    );
    for isolated in [false, true] {
        let mut worker = spawn_test_worker_with_options(
            WorkerSpawnOptions::new(source.clone(), "https://realm-clock.test/worker.js".into())
                .with_policy_context(crate::types::SubresourcePolicyContext {
                    cross_origin_isolated: isolated,
                    ..Default::default()
                }),
        );
        let message = timeout(TIMEOUT, worker.recv())
            .await
            .expect("timed out")
            .expect("channel closed");
        let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
        assert_eq!(
            result,
            serde_json::json!({
                "isolated": isolated, "now": true, "events": true, "eventTimeline": true,
                "origin": true, "frameOnClock": true,
            }),
        );
    }
}

#[tokio::test]
async fn worker_user_timing_implicit_timestamps_share_the_performance_now_clock() {
    ensure_v8();
    let source = format!(
        r#"const probe = {};
            const privateStateProbe = {};
            const checks = [...probe(), ...privateStateProbe()];
            postMessage({{total: checks.length, failures: checks.filter(row => !row.passed)}});
            close();"#,
        include_str!("../../../../tests/fixtures/user-timing-clock.js"),
        include_str!("../../../../tests/fixtures/user-timing-private-state.js"),
    );
    let mut worker = spawn_worker(source, "test://user_timing_clock".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result["total"], 200);
    assert_eq!(result["failures"], serde_json::json!([]), "{result:#}");
}

#[tokio::test]
async fn worker_performance_measure_converts_arguments_and_members_in_webidl_order() {
    ensure_v8();
    let source = format!(
        r#"const probe = {};
            const checks = probe();
            postMessage({{total: checks.length, failures: checks.filter(row => !row.passed)}});
            close();"#,
        include_str!("../../../../tests/fixtures/user-timing-measure-conversion.js"),
    );
    let mut worker = spawn_worker(source, "test://measure_conversion_order".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result["total"], 32);
    assert_eq!(result["failures"], serde_json::json!([]), "{result:#}");
}

#[tokio::test]
async fn worker_performance_names_retain_utf16_identity_with_observers() {
    ensure_v8();
    let source = format!(
        r#"(async () => {{
            const probe = {};
            const checks = await probe();
            postMessage({{total: checks.length, failures: checks.filter(row => !row.passed)}});
            close();
        }})()"#,
        include_str!("../../../../tests/fixtures/performance-name-utf16.js"),
    );
    let mut worker = spawn_worker(source, "test://performance_names".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result["total"], 228);
    assert_eq!(result["failures"], serde_json::json!([]), "{result:#}");
}

#[tokio::test]
async fn worker_observer_options_modes_and_disconnect_match_window_semantics() {
    ensure_v8();
    let source = format!(
        r#"const probe = {};
            const checks = probe(globalThis, globalThis, 'worker');
            postMessage({{total: checks.length, failures: checks.filter(row => !row.passed)}});
            close();"#,
        include_str!("../../../script_vm/tests/performance_observer_contract.js"),
    );
    let mut worker = spawn_worker(source, "test://performance_observer_contract".into());
    let message = timeout(TIMEOUT, worker.recv())
        .await
        .expect("timed out")
        .expect("channel closed");
    assert_eq!(expect_post_json(message), r#"{"total":91,"failures":[]}"#);
}
