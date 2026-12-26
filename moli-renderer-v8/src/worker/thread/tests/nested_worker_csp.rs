use super::*;

#[tokio::test]
async fn nested_worker_checks_fallbacks_before_loading_and_queues_both_events() {
    ensure_v8();
    for (policy, kind) in [
        ("worker-src 'none'; child-src *", "classic"),
        ("child-src 'none'; script-src *", "module"),
        ("script-src 'none'; default-src *", "classic"),
        ("default-src 'none'", "module"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let parent = format!("http://{}/parent.js", listener.local_addr().unwrap());
        let mut worker = spawn_test_worker_with_options(
            WorkerSpawnOptions::new(
                r#"
                const child = new Worker('/blocked.js', {type: 'KIND'});
                // Both listeners are installed after the constructor returns.
                const violation = new Promise(resolve => addEventListener('securitypolicyviolation', e =>
                    resolve([e.target === self, e.effectiveDirective, e.disposition,
                             e.documentURI === location.href, e.blockedURI.endsWith('/blocked.js')])));
                const result = new Promise(resolve => {
                    child.onmessage = () => resolve('ran');
                    child.onerror = e => resolve([e.target === child, e.type, e.isTrusted]);
                });
                Promise.all([violation, result]).then(values => { postMessage(values); close(); });
                "#.replace("KIND", kind), parent,
            )
            .with_content_security_policies(vec![policy.into()]),
        );
        tokio::select! {
            result = recv_post_json(&mut worker) => assert_eq!(
                result, r#"[[true,"worker-src","enforce",true,true],[true,"error",true]]"#, "{policy}",
            ),
            _ = listener.accept() => panic!("blocked child fetched its script under {policy}"),
        }
    }
}

#[tokio::test]
async fn nested_worker_reports_each_policy_and_only_enforced_violations_block() {
    ensure_v8();
    for (enforce, expected) in [
        ("worker-src data:; child-src 'none'", r#"["ran","report"]"#),
        ("worker-src 'none'", r#"["enforce","error","report"]"#),
    ] {
        let mut worker = spawn_test_worker_with_options(
            WorkerSpawnOptions::new(
                r#"
                const seen = [];
                function add(value) {
                    seen.push(value);
                    if (seen.length === EXPECTED) { postMessage(seen.sort()); close(); }
                }
                addEventListener('securitypolicyviolation', e => add(e.disposition));
                const child = new Worker('data:text/javascript,postMessage(1)');
                child.onmessage = () => add('ran');
                child.onerror = () => add('error');
                "#
                .replace(
                    "EXPECTED",
                    if enforce.contains("data:") { "2" } else { "3" },
                ),
                "https://worker.test/parent.js".into(),
            )
            .with_content_security_policies(vec![enforce.into()])
            .with_content_security_report_only_policies(vec!["worker-src 'none'".into()]),
        );
        assert_eq!(recv_post_json(&mut worker).await, expected, "{enforce}");
    }
}

#[tokio::test]
async fn nested_worker_network_script_uses_its_response_policy_for_grandchildren() {
    ensure_v8();
    let source = r#"
        addEventListener('securitypolicyviolation', e => {
            postMessage([e.effectiveDirective, e.blockedURI, e.disposition]);
        });
        const grandchild = new Worker("data:text/javascript,postMessage(1)");
        grandchild.onmessage = () => postMessage('ran');
    "#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Security-Policy: worker-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{source}",
        source.len(),
    );
    let (base, server) =
        spawn_raw_path_response_http_server(vec![("/child.js", response, Duration::ZERO)]).await;
    let mut worker = spawn_worker(
        r#"
        const child = new Worker('/child.js');
        child.onmessage = e => { postMessage(e.data); close(); };
        "#
        .into(),
        format!("{base}/parent.js"),
    );
    assert_eq!(
        recv_post_json(&mut worker).await,
        r#"["worker-src","data","enforce"]"#
    );
    server.await.unwrap();
}
