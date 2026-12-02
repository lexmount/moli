use super::source_phase::ModuleSourceServer;
use super::*;

#[cfg(feature = "devtools")]
mod inspector;

#[tokio::test]
async fn worker_ready_messages_run_during_a_cached_dynamic_import_batch() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(
        r#"
        import('./cached.mjs').then(() => postMessage('warmed'));
        const channel = new MessageChannel();
        let completed = 0;
        channel.port1.onmessage = () => postMessage(['message', completed]);
        onmessage = () => {
            channel.port2.postMessage(null);
            const imports = Array.from({length: 256}, () =>
                import('./cached.mjs').then(() => ++completed));
            Promise.all(imports).then(() => postMessage(['imports', completed]));
        };
        "#
        .into(),
        WorkerScriptKind::Classic,
    );
    server
        .respond(
            "/worker/cached.mjs",
            "200 OK",
            "text/javascript",
            "export {};",
        )
        .await;
    assert_eq!(recv_post_json(&mut handle).await, r#""warmed""#);
    handle.post_message(serialize_test_string("begin"));
    let message: (String, usize) =
        serde_json::from_str(&recv_post_json(&mut handle).await).unwrap();
    assert_eq!(message.0, "message");
    assert!(message.1 < 256);
    assert_eq!(recv_post_json(&mut handle).await, r#"["imports",256]"#);
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_module_owner_runs_imports_from_the_last_message_microtask() {
    ensure_v8();
    for timer in [false, true] {
        let mut server = ModuleSourceServer::start().await;
        let mut handle = server.worker(
            format!(
                r#"
                const timer = {timer} ? setTimeout(() => postMessage('unexpected timer'), 60000) : 0;
                onmessage = () => {{
                    postMessage('task');
                    queueMicrotask(() => {{
                        postMessage('microtask');
                        import('./entry.mjs').then(async first => {{
                            const cached = await import('./entry.mjs');
                            clearTimeout(timer);
                            postMessage([first.value, first === cached]);
                        }}).catch(error => postMessage({{error: error.message}}));
                    }});
                }};
                postMessage('ready');
                "#
            ),
            WorkerScriptKind::Classic,
        );
        assert_eq!(recv_post_json(&mut handle).await, r#""ready""#);
        handle.post_message(serialize_test_string("start"));
        assert_eq!(recv_post_json(&mut handle).await, r#""task""#);
        assert_eq!(recv_post_json(&mut handle).await, r#""microtask""#);
        server
            .respond(
                "/worker/entry.mjs",
                "200 OK",
                "text/javascript",
                "export const value = 42;",
            )
            .await;
        assert_eq!(recv_post_json(&mut handle).await, "[42,true]");
        handle.terminate_and_join();
        server.assert_no_more_requests();
    }
}

#[tokio::test]
async fn worker_module_owner_cached_imports_share_messages_completions_and_runtime() {
    ensure_v8();
    for timer in [false, true] {
        let mut server = ModuleSourceServer::start().await;
        let mut handle = server.worker(
            format!(
                r#"
                const timer = {timer} ? setTimeout(() => postMessage('unexpected timer'), 60000) : 0;
                const warm = await import('./cached.mjs');
                let running = false;
                let imports = 0;
                async function spin() {{
                    while (running) {{
                        if (await import('./cached.mjs') !== warm) throw Error('namespace changed');
                        if (++imports === 1) postMessage('spinning');
                    }}
                }}
                onmessage = ({{data}}) => {{
                    if (data === 'start') {{
                        running = true;
                        spin().catch(error => postMessage({{error: error.message}}));
                        import('./other.mjs').then(other => postMessage(['other', other.value, imports > 0]));
                    }} else if (data === 'probe') {{
                        postMessage(['probe', imports > 0]);
                    }} else if (data === 'stop') {{
                        running = false;
                        clearTimeout(timer);
                        postMessage('stopped');
                    }}
                }};
                postMessage('warm');
                "#
            ),
            WorkerScriptKind::Module,
        );
        server
            .respond(
                "/worker/cached.mjs",
                "200 OK",
                "text/javascript",
                "export const value = 1;",
            )
            .await;
        assert_eq!(recv_post_json(&mut handle).await, r#""warm""#);
        let (release, completed) = timeout(TIMEOUT, handle.arm_runtime_cooperation_probe())
            .await
            .expect("worker must arm an independent runtime future");
        handle.post_message(serialize_test_string("start"));
        let other = server.request("/worker/other.mjs").await;
        assert_eq!(recv_post_json(&mut handle).await, r#""spinning""#);

        // No more owner messages or network completions assist this future.
        // The continuously runnable module source must yield to Tokio itself.
        release.send(()).unwrap();
        timeout(TIMEOUT, completed)
            .await
            .expect("cached imports must cooperate with worker-runtime futures")
            .unwrap();
        handle.post_message(serialize_test_string("probe"));
        assert_eq!(recv_post_json(&mut handle).await, r#"["probe",true]"#);
        ModuleSourceServer::write(
            other,
            "200 OK",
            "text/javascript",
            "export const value = 42;",
        )
        .await;
        assert_eq!(recv_post_json(&mut handle).await, r#"["other",42,true]"#);
        handle.post_message(serialize_test_string("stop"));
        assert_eq!(recv_post_json(&mut handle).await, r#""stopped""#);
        handle.terminate_and_join();
        server.assert_no_more_requests();
    }
}

#[tokio::test]
async fn worker_module_owner_fetch_and_evaluation_waits_are_pending_but_not_runnable() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(
        r#"
        onmessage = ({data}) => {
            if (data === 'start') import('./blocked.mjs').then(module => postMessage(module.value));
            else if (data === 'release') self.finishEvaluation();
        };
        postMessage('ready');
        "#
        .into(),
        WorkerScriptKind::Classic,
    );
    assert_eq!(recv_post_json(&mut handle).await, r#""ready""#);
    handle.post_message(serialize_test_string("start"));
    let response = server.request("/worker/blocked.mjs").await;
    let fetching = timeout(TIMEOUT, handle.module_runtime_diagnostics())
        .await
        .unwrap();
    assert!(fetching.pending);
    assert!(!fetching.runnable);
    assert_eq!(fetching.queued_imports, 0);
    assert_eq!(fetching.pending_evaluations, 0);
    ModuleSourceServer::write(
        response, "200 OK", "text/javascript",
        "await new Promise(resolve => { self.finishEvaluation = resolve; postMessage('evaluating'); }); export const value = 42;",
    ).await;
    assert_eq!(recv_post_json(&mut handle).await, r#""evaluating""#);
    let evaluating = timeout(TIMEOUT, handle.module_runtime_diagnostics())
        .await
        .unwrap();
    assert!(evaluating.pending);
    assert!(!evaluating.runnable);
    assert_eq!(evaluating.pending_evaluations, 1);
    handle.post_message(serialize_test_string("release"));
    assert_eq!(recv_post_json(&mut handle).await, "42");
    handle.terminate_and_join();
    server.assert_no_more_requests();
}
