use super::{
    Output, clean_output, deadline_test_ms, fixture_runtime, run_moli,
    timing::{TIMEOUT_MS, phase_timeout_ms},
    unique_temp_file_path,
};
use anyhow::Result;
use axum::{
    Router,
    extract::ws::{Message, WebSocketUpgrade},
    response::{Html, IntoResponse},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::time::Duration;

fn document(script: &str) -> String {
    format!(
        "data:text/html;base64,{}",
        STANDARD.encode(format!("<main>pending</main><script>{script}</script>"))
    )
}

fn run(url: &str, timeout_ms: &str, extra: &[&str]) -> Result<Output> {
    let mut args = vec![
        "moli",
        "fetch",
        "--http-no-proxy",
        "*",
        "--log-level",
        "error",
        "--wait",
        "idle",
        "--timeout-ms",
        timeout_ms,
    ];
    args.extend_from_slice(extra);
    args.push(url);
    run_moli(args)
}

fn assert_done(output: Output) {
    let stderr = clean_output(&output.stderr);
    let stdout = clean_output(&output.stdout);
    assert!(output.status.success(), "stderr={stderr}");
    assert!(stdout.contains("<main>done</main>"), "stdout={stdout}");
}

// Functional idle cases wait for finite work to finish. Their budget includes
// browser startup and storage I/O on shared runners; explicit deadline tests
// below keep their own budgets and delayed-work relationships.
fn run_until_done(url: &str, extra: &[&str]) -> Result<()> {
    assert_done(run(url, TIMEOUT_MS, extra)?);
    Ok(())
}

struct Server {
    _runtime: tokio::runtime::Runtime,
    task: tokio::task::JoinHandle<()>,
    url: String,
}

impl Server {
    fn new(script: &str) -> Result<Self> {
        let runtime = fixture_runtime()?;
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
        let url = format!("http://{}/", listener.local_addr()?);
        let html = format!("<main>pending</main><script>{script}</script>");
        let app = Router::new()
            .route("/", get(move || { let html = html.clone(); async move { Html(html) } }))
            .route("/data", get(|| async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                "payload"
            }))
            .route("/pending", get(std::future::pending::<&'static str>))
            .route("/worker.js", get(|| async {
                ([("content-type", "text/javascript")],
                 "setTimeout(() => { postMessage('payload'); close(); }, 100)")
            }))
            .route("/waiting-worker.js", get(|| async {
                ([("content-type", "text/javascript")],
                 "postMessage('ready'); onmessage = () => {}")
            }))
            .route("/burst-worker.js", get(|| async {
                ([("content-type", "text/javascript")],
                 "for (let i = 0; i < 16; ++i) postMessage(i); close()")
            }))
            .route("/module.js", get(|| async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                ([("content-type", "text/javascript")], "export default 'payload'")
            }))
            .route("/next", get(|| async { Html(
                "<main>pending</main><script>setTimeout(() => document.querySelector('main').textContent='done',100)</script>"
            ) }))
            .route("/socket", get(|upgrade: WebSocketUpgrade| async {
                upgrade.on_upgrade(|mut socket| async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if socket.send(Message::Text("payload".into())).await.is_ok() {
                        // Stay open until the client closes, so the test also
                        // exercises the connection's active lifetime.
                        while socket.recv().await.is_some() {}
                    }
                }).into_response()
            }));
        let task = runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            _runtime: runtime,
            task,
            url,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn idle_accepts_documents_without_a_javascript_realm() -> Result<()> {
    for extra in [
        vec!["--dump", "html"],
        vec!["--dump", "html", "--disable-js"],
    ] {
        run_until_done("data:text/html,<main>done</main>", &extra)?;
    }
    Ok(())
}

#[test]
fn idle_waits_for_animation_frame_followups_in_all_layout_policies() -> Result<()> {
    let url = document(
        r#"
        let count = 0;
        function tick() {
          queueMicrotask(() => {
            if (++count === 3) document.querySelector('main').textContent = 'done';
            else requestAnimationFrame(tick);
          });
        }
        requestAnimationFrame(tick);
    "#,
    );
    for policy in [None, Some("--layout"), Some("--realtime")] {
        let mut args = vec!["--dump", "html"];
        args.extend(policy);
        eprintln!("layout policy: {policy:?}");
        run_until_done(&url, &args)?;
    }
    Ok(())
}

#[test]
fn idle_times_out_for_animation_frame_loops_in_all_layout_policies() -> Result<()> {
    let url = document("requestAnimationFrame(function tick() { requestAnimationFrame(tick); });");
    for policy in [None, Some("--layout"), Some("--realtime")] {
        let mut args = vec!["--dump", "html"];
        args.extend(policy);
        let output = run(&url, &phase_timeout_ms(), &args)?;
        let stderr = clean_output(&output.stderr);
        assert!(!output.status.success(), "policy={policy:?}");
        assert!(output.stdout.is_empty(), "policy={policy:?}");
        assert!(
            stderr.contains("waiting for idle"),
            "policy={policy:?}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn idle_settles_after_observers_and_canceled_frames_in_all_layout_policies() -> Result<()> {
    let url = document(
        r#"
        let canceledRan = false;
        const canceled = requestAnimationFrame(() => canceledRan = true);
        cancelAnimationFrame(canceled);
        const box = document.createElement('div');
        box.style.cssText = 'width:40px;height:20px';
        document.body.append(box);
        let resized = false;
        let intersected = false;
        let scheduled = false;
        function finish() {
          if (resized && intersected && !scheduled) {
            scheduled = true;
            requestAnimationFrame(() => {
              document.querySelector('main').textContent = canceledRan ? 'canceled frame ran' : 'done';
            });
          }
        }
        const resize = new ResizeObserver(() => { resized = true; finish(); });
        const intersection = new IntersectionObserver(() => { intersected = true; finish(); });
        resize.observe(box);
        intersection.observe(box);
    "#,
    );
    // Stable observers remain registered after delivery without keeping Idle alive.
    for policy in [None, Some("--layout"), Some("--realtime")] {
        let mut args = vec!["--dump", "html"];
        args.extend(policy);
        eprintln!("layout policy: {policy:?}");
        run_until_done(&url, &args)?;
    }
    Ok(())
}

#[test]
fn idle_waits_for_future_timers_and_their_microtask_followups() -> Result<()> {
    let url = document(
        r#"
        Promise.resolve().then(() => queueMicrotask(() => {
          setTimeout(() => {
            document.querySelector('main').textContent = 'first';
            Promise.resolve().then(() => setTimeout(() => {
              document.querySelector('main').textContent = 'done';
            }, 30));
          }, 650);
        }));
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_waits_until_an_interval_is_cleared() -> Result<()> {
    let url = document(
        r#"
        let count = 0;
        const id = setInterval(() => {
          if (++count === 3) {
            clearInterval(id);
            queueMicrotask(() => document.querySelector('main').textContent = 'done');
          }
        }, 40);
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_ignores_canceled_timers_internal_timeouts_and_unbacked_promises() -> Result<()> {
    let url = document(
        r#"
        clearTimeout(setTimeout(() => {}, 60000));
        clearInterval(setInterval(() => {}, 60000));
        globalThis.pending = new Promise(() => {});
        globalThis.signal = AbortSignal.timeout(60000);
        queueMicrotask(() => document.querySelector('main').textContent = 'done');
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_waits_for_fetch_and_xhr_callbacks_and_their_timers() -> Result<()> {
    let server = Server::new(
        r#"
        const done = [];
        function finish(value) {
          done.push(value);
          if (done.length === 2) setTimeout(() => {
            document.querySelector('main').textContent =
              done.every(x => x === 'payload') ? 'done' : 'wrong payload';
          }, 30);
        }
        fetch('/data').then(r => r.text()).then(finish);
        const xhr = new XMLHttpRequest();
        xhr.open('GET', '/data');
        xhr.onloadend = () => Promise.resolve().then(() => finish(xhr.responseText));
        xhr.send();
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn animation_frame_checkpoint_deactivates_indexed_db_before_the_next_callback() -> Result<()> {
    let server = Server::new(
        r#"
        const opening = indexedDB.open('frame-checkpoint', 1);
        opening.onupgradeneeded = () => opening.result.createObjectStore('kv');
        opening.onsuccess = () => {
          const db = opening.result;
          const target = new EventTarget();
          const log = [];
          let store;
          function put(label) {
            try {
              store.put(label, label);
              log.push(label);
            } catch (e) {
              log.push(label + ':' + e.name);
            }
          }
          target.addEventListener('nested', () => put('nested'));
          // Check the boundary between consecutive invocations independently
          // of which registration supplies the first callback.
          function frame() {
            if (store) {
              put('next');
              document.querySelector('main').textContent = log.join('|');
              db.close();
              return;
            }
            store = db.transaction('kv', 'readwrite').objectStore('kv');
            target.dispatchEvent(new Event('nested'));
            put('sync');
            queueMicrotask(() => {
              target.dispatchEvent(new Event('nested'));
              Promise.resolve().then(() => put('job'));
            });
          }
          requestAnimationFrame(frame);
          requestAnimationFrame(frame);
        };
    "#,
    )?;
    for policy in [None, Some("--layout"), Some("--realtime")] {
        let mut args = vec!["--dump", "html"];
        args.extend(policy);
        let output = run(&server.url, TIMEOUT_MS, &args)?;
        assert!(
            output.status.success(),
            "{policy:?}: {}",
            clean_output(&output.stderr)
        );
        let html = clean_output(&output.stdout);
        assert!(
            html.contains("<main>nested|sync|nested|job|next:TransactionInactiveError</main>"),
            "{policy:?}: {html}"
        );
    }
    Ok(())
}

#[test]
fn idle_waits_for_indexed_db_requests_transactions_and_their_followups() -> Result<()> {
    let server = Server::new(
        r#"
        const open = indexedDB.open('idle-requests', 1);
        open.onupgradeneeded = () => open.result.createObjectStore('kv');
        open.onsuccess = () => {
          const db = open.result;
          const tx = db.transaction('kv', 'readwrite');
          const write = tx.objectStore('kv').put('payload', 1);
          let received = false;
          write.onsuccess = () => queueMicrotask(() => received = true);
          tx.oncomplete = () => {
            db.close();
            queueMicrotask(() => {
              document.querySelector('main').textContent = received ? 'done' : 'missing request';
            });
          };
        };
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_keeps_fetch_alive_until_an_internal_abort_timeout_fires() -> Result<()> {
    let server = Server::new(
        r#"
        fetch('/pending', {signal: AbortSignal.timeout(20)}).then(
          () => document.querySelector('main').textContent = 'not aborted',
          error => setTimeout(() => {
            document.querySelector('main').textContent =
              error.name === 'TimeoutError' ? 'done' : error.name;
          }, 30)
        );
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_waits_for_dynamic_module_evaluation_and_its_callbacks() -> Result<()> {
    let server = Server::new(
        r#"
        import('/module.js').then(module => setTimeout(() => {
          document.querySelector('main').textContent = module.default === 'payload' ? 'done' : 'wrong payload';
        }, 30));
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_drains_worker_messages_before_the_worker_closes() -> Result<()> {
    let server = Server::new(
        r#"
        const worker = new Worker('/worker.js');
        worker.onmessage = event => queueMicrotask(() => {
          document.querySelector('main').textContent = event.data === 'payload' ? 'done' : 'wrong payload';
        });
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_stops_waiting_after_a_worker_is_terminated() -> Result<()> {
    let server = Server::new(
        r#"
        const worker = new Worker('/waiting-worker.js');
        worker.onmessage = event => {
          worker.terminate();
          queueMicrotask(() => {
            document.querySelector('main').textContent = event.data === 'ready' ? 'done' : 'wrong payload';
          });
        };
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_drains_all_worker_messages_after_immediate_close() -> Result<()> {
    let server = Server::new(
        r#"
        const worker = new Worker('/burst-worker.js');
        const messages = [];
        worker.onmessage = event => {
          messages.push(event.data);
          if (messages.length === 16) queueMicrotask(() => {
            document.querySelector('main').textContent =
              messages.every((value, index) => value === index) ? 'done' : 'out of order';
          });
        };
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_ignores_a_worker_terminated_while_its_script_is_loading() -> Result<()> {
    let server = Server::new(
        "const worker = new Worker('/waiting-worker.js'); worker.terminate(); document.querySelector('main').textContent = 'done'",
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_waits_for_websocket_close_and_its_callback() -> Result<()> {
    let server = Server::new(
        r#"
        const socket = new WebSocket(location.origin.replace('http:', 'ws:') + '/socket');
        let received = false;
        socket.onmessage = event => { received = event.data === 'payload'; socket.close(); };
        socket.onclose = () => setTimeout(() => {
          document.querySelector('main').textContent = received ? 'done' : 'no message';
        }, 30);
    "#,
    )?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_drains_started_message_ports_and_observes_close() -> Result<()> {
    let url = document(
        r#"
        const channel = new MessageChannel();
        channel.port1.onmessage = event => {
          channel.port1.close();
          channel.port2.close();
          queueMicrotask(() => document.querySelector('main').textContent = event.data);
        };
        channel.port2.postMessage('done');
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_observes_native_message_port_listeners_without_calling_author_getters() -> Result<()> {
    let url = document(
        r#"
        const c = new MessageChannel();
        c.port1.addEventListener('message', e => {
          c.port1.close(); c.port2.close();
          document.querySelector('main').textContent = e.data;
        });
        c.port1.start();
        Object.defineProperty(c.port1, 'onmessage', {
          get() { throw new Error('must not inspect public properties'); }
        });
        c.port2.postMessage('done');
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_ignores_internal_stream_transfer_ports_without_backing_work() -> Result<()> {
    let url = document(
        r#"
        const stream = new ReadableStream();
        globalThis.copy = structuredClone(stream, {transfer: [stream]});
        globalThis.pending = copy.getReader().read();
        queueMicrotask(() => document.querySelector('main').textContent = 'done');
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_ignores_unstarted_ports_and_ports_without_receivers() -> Result<()> {
    let url = document(
        r#"
        const a = new MessageChannel();
        a.port1.addEventListener('message', () => { throw Error('not started'); });
        a.port2.postMessage('queued');
        const b = new MessageChannel();
        b.port1.start();
        b.port2.postMessage('no receiver');
        queueMicrotask(() => document.querySelector('main').textContent = 'done');
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_has_a_strict_timeout_for_resources_that_stay_alive() -> Result<()> {
    let timeout = deadline_test_ms(5_000).to_string();
    for script in [
        "setInterval(() => {}, 30)",
        "const c = new MessageChannel(); c.port1.onmessage = () => {}",
    ] {
        let output = run(&document(script), &timeout, &["--dump", "html"])?;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            clean_output(&output.stderr).contains("waiting for idle"),
            "{}",
            clean_output(&output.stderr)
        );
    }
    Ok(())
}

#[test]
fn idle_has_a_strict_timeout_for_live_workers_and_websockets() -> Result<()> {
    for script in [
        "globalThis.worker = new Worker('/waiting-worker.js')",
        "globalThis.socket = new WebSocket(location.origin.replace('http:', 'ws:') + '/socket')",
    ] {
        let server = Server::new(script)?;
        let output = run(&server.url, &phase_timeout_ms(), &["--dump", "html"])?;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            clean_output(&output.stderr).contains("waiting for idle"),
            "{}",
            clean_output(&output.stderr)
        );
    }
    Ok(())
}

// These tests need startup headroom while work after readiness must remain
// outside its deadline. Keep that work longer than the entire readiness budget.
const READINESS_TIMEOUT_MS: u64 = 10_000;

fn delayed_post_readiness_eval(timeout_ms: u64) -> String {
    let delay_ms = timeout_ms + 1_000;
    format!(
        "new Promise(resolve => setTimeout(() => {{ setInterval(() => {{}}, 60000); document.querySelector('main').textContent='done'; resolve('value'); }}, {delay_ms}))"
    )
}

#[test]
fn idle_does_not_repeat_after_eval() -> Result<()> {
    let timeout = READINESS_TIMEOUT_MS.to_string();
    let script = "setInterval(() => {}, 60000); document.querySelector('main').textContent = 'done'; 'value'";
    assert_done(run(
        &document(""),
        &timeout,
        &["--dump", "html", "--eval", script],
    )?);
    let output = run(&document(""), &timeout, &["--eval", script])?;
    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    assert_eq!(clean_output(&output.stdout), "value\n");
    Ok(())
}

#[test]
fn idle_does_not_repeat_after_eval_file() -> Result<()> {
    let timeout = READINESS_TIMEOUT_MS.to_string();
    let path = unique_temp_file_path("wait-idle", "eval.js")?;
    std::fs::write(
        &path,
        "setInterval(() => {}, 60000); document.querySelector('main').textContent = 'done'",
    )?;
    let output = run(
        &document(""),
        &timeout,
        &["--dump", "html", "--eval-file", path.to_str().unwrap()],
    );
    std::fs::remove_file(path)?;
    assert_done(output?);
    Ok(())
}

#[test]
fn idle_does_not_repeat_after_readiness_script() -> Result<()> {
    let timeout = READINESS_TIMEOUT_MS.to_string();
    assert_done(run(
        &document(""),
        &timeout,
        &[
            "--dump",
            "html",
            "--wait-script",
            "(setInterval(() => {}, 60000), document.querySelector('main').textContent='done', true)",
        ],
    )?);
    Ok(())
}

#[test]
fn idle_waits_for_child_window_timers_and_releases_removed_windows() -> Result<()> {
    let url = document(
        r#"
        const frame = document.createElement('iframe');
        document.body.append(frame);
        const child = frame.contentWindow;
        child.setInterval(() => {}, 60000);
        child.setTimeout(() => {
          frame.remove();
          queueMicrotask(() => document.querySelector('main').textContent = 'done');
        }, 100);
    "#,
    );
    run_until_done(&url, &["--dump", "html"])?;
    Ok(())
}

#[test]
fn idle_does_not_repeat_after_page_delay() -> Result<()> {
    let timeout = READINESS_TIMEOUT_MS.to_string();
    assert_done(run(
        &document(""),
        &timeout,
        &[
            "--dump",
            "html",
            "--wait-script",
            "(setTimeout(() => { setInterval(() => {}, 60000); document.querySelector('main').textContent='done'; }, 25), true)",
            "--delay-ms",
            "100",
        ],
    )?);
    Ok(())
}

#[test]
fn idle_keeps_async_eval_outside_readiness_deadline() -> Result<()> {
    let timeout_ms = deadline_test_ms(READINESS_TIMEOUT_MS);
    let expression = delayed_post_readiness_eval(timeout_ms);
    let timeout = timeout_ms.to_string();
    assert_done(run(
        &document(""),
        &timeout,
        &["--dump", "html", "--eval", &expression],
    )?);
    let output = run(&document(""), &timeout, &["--eval", &expression])?;
    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    assert_eq!(clean_output(&output.stdout), "value\n");
    Ok(())
}

#[test]
fn idle_keeps_async_eval_file_outside_readiness_deadline() -> Result<()> {
    let timeout = deadline_test_ms(READINESS_TIMEOUT_MS);
    let path = unique_temp_file_path("idle-async-eval", "eval.js")?;
    std::fs::write(&path, delayed_post_readiness_eval(timeout))?;
    let output = run(
        &document(""),
        &timeout.to_string(),
        &["--dump", "html", "--eval-file", path.to_str().unwrap()],
    );
    std::fs::remove_file(path)?;
    assert_done(output?);
    Ok(())
}

#[test]
fn idle_keeps_page_delay_outside_readiness_deadline() -> Result<()> {
    let timeout = deadline_test_ms(READINESS_TIMEOUT_MS);
    let delay = (timeout + 1_000).to_string();
    assert_done(run(
        &document("document.querySelector('main').textContent='done'"),
        &timeout.to_string(),
        &["--dump", "html", "--delay-ms", &delay],
    )?);
    Ok(())
}

#[test]
fn idle_follows_navigation_and_keeps_waiting_on_the_replacement_document() -> Result<()> {
    let server = Server::new("setTimeout(() => location.href = '/next', 40)")?;
    run_until_done(&server.url, &["--dump", "html"])?;
    Ok(())
}
