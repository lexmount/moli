use super::*;
use tokio::net::TcpStream;

// Keep responses under the test's control: a source import must settle even
// while the evaluation graph's dependency response is withheld.
pub(super) struct ModuleSourceServer {
    pub(super) url: String,
    requests: tokio::sync::mpsc::UnboundedReceiver<(String, TcpStream)>,
    task: JoinHandle<()>,
}

impl ModuleSourceServer {
    pub(super) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, requests) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let head = read_http_request_head(&mut stream).await.unwrap();
                let path = head
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap();
                if sender.send((path.to_owned(), stream)).is_err() {
                    break;
                }
            }
        });
        Self {
            url,
            requests,
            task,
        }
    }

    pub(super) fn worker(&self, source: String, kind: WorkerScriptKind) -> WorkerTestHandle {
        self.worker_at(source, kind, "main.js")
    }

    pub(super) fn worker_at(
        &self,
        source: String,
        kind: WorkerScriptKind,
        name: &str,
    ) -> WorkerTestHandle {
        spawn_worker_with_request_client_and_kind(
            source,
            format!("{}/worker/{name}", self.url),
            worker_test_request_client(),
            kind,
        )
    }

    async fn next_request(&mut self) -> (String, TcpStream) {
        timeout(TIMEOUT, self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }

    pub(super) async fn request(&mut self, path: &str) -> TcpStream {
        let (actual, stream) = self.next_request().await;
        assert_eq!(actual, path);
        stream
    }

    pub(super) async fn request_pair(
        &mut self,
        first_path: &str,
        second_path: &str,
    ) -> (TcpStream, TcpStream) {
        // Sibling fetches can reach the server in either order. Keep both
        // sockets under test control without accepting unexpected paths.
        let (actual, stream) = self.next_request().await;
        if actual == first_path {
            (stream, self.request(second_path).await)
        } else {
            assert_eq!(actual, second_path);
            (self.request(first_path).await, stream)
        }
    }

    pub(super) async fn respond(&mut self, path: &str, status: &str, mime: &str, body: &str) {
        Self::write(self.request(path).await, status, mime, body).await;
    }

    pub(super) async fn respond_to_joined_imports(
        &mut self,
        handle: &WorkerHandle,
        path: &str,
        status: &str,
        mime: &str,
        body: &str,
    ) {
        let stream = self.request(path).await;
        // Each import runs in its own worker task. A fast error response
        // can retire the fetch before the second task runs, turning that
        // import into a legitimate retry. Hold the response until both
        // tasks have dequeued and the worker is waiting for the fetch.
        timeout(TIMEOUT, async {
            loop {
                let state = handle.module_runtime_diagnostics().await;
                if state.queued_imports == 0 {
                    assert!(state.pending);
                    assert!(!state.runnable);
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("imports must join the outstanding module fetch");
        self.assert_no_more_requests();
        Self::write(stream, status, mime, body).await;
    }

    pub(super) async fn respond_bytes(
        &mut self,
        path: &str,
        status: &str,
        mime: &str,
        body: &[u8],
    ) {
        Self::write_bytes(self.request(path).await, status, mime, body).await;
    }

    pub(super) async fn write(stream: TcpStream, status: &str, mime: &str, body: &str) {
        Self::write_bytes(stream, status, mime, body.as_bytes()).await;
    }

    async fn write_bytes(mut stream: TcpStream, status: &str, mime: &str, body: &[u8]) {
        // Test module-map reuse and retry independently of the HTTP cache.
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
    }

    async fn wasm(&mut self) {
        self.respond(
            "/worker/worker.wasm",
            "200 OK",
            "application/wasm",
            &worker_wasm_import_pm_body(),
        )
        .await;
    }

    pub(super) fn assert_no_more_requests(&mut self) {
        assert!(self.requests.try_recv().is_err(), "unexpected module fetch");
    }
}

impl Drop for ModuleSourceServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn worker_module_dependency_load_failure_can_retry_from_another_graph() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(
        r#"
        const results = [];
        for (const url of ['./a.mjs', './b.mjs']) {
            try { results.push((await import(url)).value); }
            catch (error) { results.push(error.name); }
        }
        postMessage(results);
        "#
        .into(),
        WorkerScriptKind::Module,
    );
    let graph = "export { value } from './dep.mjs';";
    server
        .respond("/worker/a.mjs", "200 OK", "text/javascript", graph)
        .await;
    server
        .respond(
            "/worker/dep.mjs",
            "503 Service Unavailable",
            "text/plain",
            "temporary failure",
        )
        .await;
    server
        .respond("/worker/b.mjs", "200 OK", "text/javascript", graph)
        .await;
    let observed = tokio::select! {
        observed = recv_post_json(&mut handle) => observed,
        retry = server.request("/worker/dep.mjs") => {
            ModuleSourceServer::write(retry, "200 OK", "text/javascript", "export const value = 42;").await;
            recv_post_json(&mut handle).await
        }
    };
    assert_eq!(observed, r#"["TypeError",42]"#);
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_module_dependency_load_failure_reaches_all_waiters_then_retries() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(
        r#"
        const failures = await Promise.all(['./a.mjs', './b.mjs'].map(url =>
            import(url).then(() => 'unexpected', error => error.name)));
        postMessage(failures);
        try { postMessage((await import('./c.mjs')).value); }
        catch (error) { postMessage(error.name); }
        "#
        .into(),
        WorkerScriptKind::Module,
    );
    let (a, b) = server.request_pair("/worker/a.mjs", "/worker/b.mjs").await;
    for (stream, marker) in [(a, "a"), (b, "b")] {
        ModuleSourceServer::write(
            stream,
            "200 OK",
            "text/javascript",
            &format!("export {{ value }} from './dep.mjs'; import './ready-{marker}.mjs';"),
        )
        .await;
    }
    let mut dependency = None;
    let mut markers = Vec::new();
    for _ in 0..3 {
        let (path, stream) = server.next_request().await;
        match path.as_str() {
            "/worker/dep.mjs" => assert!(dependency.replace(stream).is_none()),
            "/worker/ready-a.mjs" | "/worker/ready-b.mjs" => {
                markers.push(path);
                ModuleSourceServer::write(stream, "200 OK", "text/javascript", "").await;
            }
            _ => panic!("unexpected module request: {path}"),
        }
    }
    markers.sort();
    assert_eq!(markers, ["/worker/ready-a.mjs", "/worker/ready-b.mjs"]);
    // Both jobs have registered their dependency waiter before starting the
    // marker fetches, so this failure must reach both without another request.
    ModuleSourceServer::write(
        dependency.unwrap(),
        "503 Service Unavailable",
        "text/plain",
        "temporary failure",
    )
    .await;
    assert_eq!(
        recv_post_json(&mut handle).await,
        r#"["TypeError","TypeError"]"#
    );
    server
        .respond(
            "/worker/c.mjs",
            "200 OK",
            "text/javascript",
            "export { value } from './dep.mjs';",
        )
        .await;
    let observed = tokio::select! {
        observed = recv_post_json(&mut handle) => observed,
        retry = server.request("/worker/dep.mjs") => {
            ModuleSourceServer::write(retry, "200 OK", "text/javascript", "export const value = 42;").await;
            recv_post_json(&mut handle).await
        }
    };
    assert_eq!(observed, "42");
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_source_imports_do_not_load_wasm_dependencies() {
    ensure_v8();
    for (kind, static_import) in [
        (WorkerScriptKind::Module, true),
        (WorkerScriptKind::Module, false),
        (WorkerScriptKind::Classic, false),
    ] {
        let mut server = ModuleSourceServer::start().await;
        let (prefix, source) = if static_import {
            ("import source wasm from './worker.wasm';", "")
        } else {
            ("", "const wasm = await import.source('./worker.wasm');")
        };
        let mut handle = server.worker(format!(r#"
            {prefix}
            (async () => {{
                {source}
                let value;
                new WebAssembly.Instance(wasm, {{ "./worker-helper.js": {{ pm: v => value = v }} }});
                const again = await import.source('./worker.wasm');
                postMessage([wasm instanceof WebAssembly.Module, value, wasm === again]);
            }})().catch(e => postMessage({{error: e.name}}));
        "#), kind);
        server.wasm().await;
        assert_eq!(recv_post_json(&mut handle).await, "[true,42,true]");
        handle.terminate_and_join();
        server.assert_no_more_requests();
    }
}

#[tokio::test]
async fn worker_source_import_allows_later_evaluation_of_cached_wasm() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(r#"
        (async () => {
            const source = await import.source('./worker.wasm');
            const first = await import('./worker.wasm');
            const second = await import('./worker.wasm');
            const again = await import.source('./worker.wasm');
            postMessage([source === again, first === second, self.evaluationValue, self.evaluations]);
        })().catch(e => postMessage({error: e.name}));
    "#.into(), WorkerScriptKind::Module);
    server.wasm().await;
    server.respond("/worker/worker-helper.js", "200 OK", "text/javascript",
        "self.evaluations = (self.evaluations || 0) + 1; export function pm(v) { self.evaluationValue = v; }").await;
    assert_eq!(recv_post_json(&mut handle).await, "[true,true,42,1]");
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_concurrent_source_imports_do_not_wait_for_evaluation_dependencies() {
    ensure_v8();
    for order in ["source-first", "evaluation-first", "late-source"] {
        let mut server = ModuleSourceServer::start().await;
        let start = match order {
            "source-first" => "const source = loadSource(); const evaluation = loadEvaluation();",
            "evaluation-first" => {
                "const evaluation = loadEvaluation(); const source = loadSource();"
            }
            _ => {
                "const evaluation = loadEvaluation(); await new Promise(r => onmessage = r); const source = loadSource();"
            }
        };
        let mut handle = server.worker(format!(r#"
            (async () => {{
                const loadSource = () => Promise.all([
                    import.source('./worker.wasm'), import.source('./worker.wasm')
                ]).then(([a, b]) => {{
                    postMessage(['source', a === b, a instanceof WebAssembly.Module]);
                    return a;
                }});
                const loadEvaluation = () => Promise.all([
                    import('./worker.wasm'), import('./worker.wasm')
                ]).then(([a, b]) => a === b);
                {start}
                const [wasm, sameNamespace] = await Promise.all([source, evaluation]);
                postMessage([sameNamespace, self.evaluationValue, wasm === await import.source('./worker.wasm')]);
            }})().catch(e => postMessage({{error: e.name}}));
        "#), WorkerScriptKind::Module);
        server.wasm().await;
        let dependency = server.request("/worker/worker-helper.js").await;
        if order == "late-source" {
            handle.post_message(serialize_test_string("load source"));
        }
        assert_eq!(
            recv_post_json(&mut handle).await,
            r#"["source",true,true]"#,
            "{order}"
        );
        ModuleSourceServer::write(
            dependency,
            "200 OK",
            "text/javascript",
            "export function pm(v) { self.evaluationValue = v; }",
        )
        .await;
        assert_eq!(
            recv_post_json(&mut handle).await,
            "[true,42,true]",
            "{order}"
        );
        handle.terminate_and_join();
        server.assert_no_more_requests();
    }
}

#[tokio::test]
async fn worker_source_import_survives_concurrent_evaluation_graph_failure() {
    ensure_v8();
    for (status, body, expected_error) in [
        ("404 Not Found", "missing", "TypeError"),
        ("200 OK", "export function {", "SyntaxError"),
        (
            "200 OK",
            "export function pm() {} throw new Error('evaluation failed');",
            "Error",
        ),
    ] {
        for source_first in [true, false] {
            let mut server = ModuleSourceServer::start().await;
            let start = if source_first {
                "const source = import.source('./worker.wasm'); const evaluation = loadEvaluation();"
            } else {
                "const evaluation = loadEvaluation(); const source = import.source('./worker.wasm');"
            };
            let mut handle = server.worker(format!(r#"
                (async () => {{
                    const loadEvaluation = () => import('./worker.wasm').then(() => 'unexpected', e => e.name);
                    {start}
                    const [wasm, error] = await Promise.all([source, evaluation]);
                    let value;
                    new WebAssembly.Instance(wasm, {{ './worker-helper.js': {{ pm: v => value = v }} }});
                    postMessage([error, value, wasm === await import.source('./worker.wasm')]);
                }})().catch(e => postMessage({{error: e.name}}));
            "#), WorkerScriptKind::Module);
            server.wasm().await;
            server
                .respond("/worker/worker-helper.js", status, "text/javascript", body)
                .await;
            assert_eq!(
                recv_post_json(&mut handle).await,
                format!(r#"["{expected_error}",42,true]"#)
            );
            handle.terminate_and_join();
            server.assert_no_more_requests();
        }
    }
}

#[tokio::test]
async fn worker_source_import_can_reuse_wasm_after_failed_evaluation_loading() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(
        r#"
        (async () => {
            const error = await import('./worker.wasm').then(() => 'unexpected', e => e.name);
            const wasm = await import.source('./worker.wasm');
            let value;
            new WebAssembly.Instance(wasm, { './worker-helper.js': { pm: v => value = v } });
            postMessage([error, value]);
        })().catch(e => postMessage({error: e.name}));
    "#
        .into(),
        WorkerScriptKind::Module,
    );
    server.wasm().await;
    server
        .respond(
            "/worker/worker-helper.js",
            "404 Not Found",
            "text/javascript",
            "missing",
        )
        .await;
    assert_eq!(recv_post_json(&mut handle).await, r#"["TypeError",42]"#);
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_imports_do_not_expand_an_unrelated_failed_graph() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker(
        r#"
        (async () => {
            const error = await import('./broken.js').then(() => 'unexpected', e => e.name);
            const wasm = await import.source('./worker.wasm');
            const { value } = await import('./clean.js');
            postMessage([error, wasm instanceof WebAssembly.Module, value]);
        })().catch(e => postMessage({error: e.name}));
    "#
        .into(),
        WorkerScriptKind::Module,
    );
    server
        .respond(
            "/worker/broken.js",
            "200 OK",
            "text/javascript",
            "import './missing.js';",
        )
        .await;
    server
        .respond(
            "/worker/missing.js",
            "404 Not Found",
            "text/javascript",
            "missing",
        )
        .await;
    server.wasm().await;
    server
        .respond(
            "/worker/clean.js",
            "200 OK",
            "text/javascript",
            "export const value = 7;",
        )
        .await;
    assert_eq!(recv_post_json(&mut handle).await, r#"["TypeError",true,7]"#);
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_source_and_evaluation_imports_retry_load_failures_but_cache_parse_errors() {
    ensure_v8();
    for (status, body) in [("404 Not Found", "missing"), ("200 OK", "invalid wasm")] {
        for source_first in [true, false] {
            let mut server = ModuleSourceServer::start().await;
            let imports = if source_first {
                "[import.source('./worker.wasm'), import('./worker.wasm')]"
            } else {
                "[import('./worker.wasm'), import.source('./worker.wasm')]"
            };
            let mut handle = server.worker(
                format!(
                    r#"
                (async () => {{
                    const results = await Promise.allSettled({imports});
                    postMessage(results.map(r => [r.status, r.reason.name]));
                    const again = await import.source('./worker.wasm').then(
                        module => module instanceof WebAssembly.Module, error => error.name);
                    postMessage(again);
                }})().catch(e => postMessage({{error: e.name}}));
            "#
                ),
                WorkerScriptKind::Module,
            );
            server
                .respond_to_joined_imports(
                    &handle,
                    "/worker/worker.wasm",
                    status,
                    "application/wasm",
                    body,
                )
                .await;
            assert_eq!(
                recv_post_json(&mut handle).await,
                r#"[["rejected","TypeError"],["rejected","TypeError"]]"#
            );
            let expected_retry = if status == "404 Not Found" {
                server.wasm().await;
                "true"
            } else {
                r#""TypeError""#
            };
            assert_eq!(recv_post_json(&mut handle).await, expected_retry);
            handle.terminate_and_join();
            server.assert_no_more_requests();
        }
    }
}
