use super::*;
use axum::body::Body;
use futures_util::{StreamExt as _, stream};
use std::convert::Infallible;
use std::time::Duration;

pub(super) const TIMEOUT_MS: &str = "30000";

pub(super) fn phase_timeout_ms() -> String {
    deadline_test_ms(15_000).to_string()
}

// The main response and activity together exceed the shared deadline.
// Restarting the budget would let this page become quiet and return normally.
pub(super) const BECOMES_QUIET: &str = r#"<!doctype html><body data-activity="pending">
<p>slow-main=ready</p>
<script>
let tick = 0;
const interval = setInterval(() => { document.body.dataset.tick = String(++tick); }, 100);
fetch('/activity').then(() => {
    clearInterval(interval);
    document.body.dataset.activity = 'complete';
}).catch(() => {});
</script></body>"#;

// NetworkIdle exhausts the shared deadline before the selector appears.
// A fresh selector budget would observe it and incorrectly succeed, so this
// regression uses the CLI result rather than a wall-clock upper bound.
pub(super) fn late_selector() -> String {
    format!(
        r#"<!doctype html><body>
<p>post-readiness-budget</p>
<script>
fetch('/pending').catch(() => {{}});
setTimeout(() => {{
    const ready = document.createElement('div');
    ready.id = 'late-ready';
    document.body.appendChild(ready);
}}, {delay});
</script></body>"#,
        delay = deadline_test_ms(35_000)
    )
}

// Load consumes part of the deadline. The selector appears too late for
// the remaining time, but would succeed with a fresh deadline.
fn streaming_error_head() -> String {
    format!(
        r#"<!doctype html><html><body>
<script>
window.addEventListener('load', () => {{
    setTimeout(() => {{
        const ready = document.createElement('main');
        ready.id = 'slow-http-error-post-load-after-total-deadline';
        document.body.appendChild(ready);
    }}, {delay});
}});
</script>"#,
        delay = deadline_test_ms(25_000)
    )
}

pub(super) struct TimingFixture {
    base_url: String,
    task: JoinHandle<()>,
}

impl TimingFixture {
    pub(super) async fn spawn(page: String) -> Result<Self> {
        let app = Router::new()
            .route(
                "/page",
                get(move || async move {
                    tokio::time::sleep(Duration::from_millis(deadline_test_ms(10_000))).await;
                    Html(page)
                }),
            )
            .route(
                "/activity",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(deadline_test_ms(24_000))).await;
                    "complete"
                }),
            )
            .route("/pending", get(std::future::pending::<&'static str>));
        Self::serve(app).await
    }

    pub(super) async fn spawn_streaming_error() -> Result<Self> {
        let app = Router::new().route(
            "/page",
            get(|| async {
                let head = stream::once(async { Ok::<_, Infallible>(streaming_error_head()) });
                let tail = stream::once(async {
                    tokio::time::sleep(Duration::from_millis(deadline_test_ms(10_000))).await;
                    Ok::<_, Infallible>(
                        "<main id='streaming-tail'></main></body></html>".to_owned(),
                    )
                });
                Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .header("content-type", "text/html; charset=utf-8")
                    .body(Body::from_stream(head.chain(tail)))
                    .unwrap()
            }),
        );
        Self::serve(app).await
    }

    async fn serve(app: Router) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Ok(Self { base_url, task })
    }

    pub(super) fn url(&self) -> String {
        format!("{}/page", self.base_url)
    }
}

impl Drop for TimingFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn final_script_load_order(query: &str) -> Result<Vec<String>> {
    let runtime = fixture_runtime()?;
    let app = Router::new()
        .route(
            "/page",
            get(|| async {
                Html(
                    r#"<!doctype html><body><script>
                    const events = [];
                    const { promise: timerWorkDone, resolve: finishTimerWork } = Promise.withResolvers();
                    const { promise: messagesDone, resolve: finishMessages } = Promise.withResolvers();
                    addEventListener('load', () => events.push('load'));
                    addEventListener('message', event => {
                        events.push(event.data);
                        if (event.data === 'message9') finishMessages();
                    });
                    document.addEventListener('DOMContentLoaded', () => {
                        if (location.search === '?descendant-recheck') {
                            const frame = document.createElement('iframe');
                            frame.id = 'slow-frame';
                            frame.src = '/slow-frame';
                            document.body.append(frame);
                        }
                        const script = document.createElement('script');
                        script.src = '/last.js';
                        document.head.append(script);
                    });
                </script>"#,
                )
            }),
        )
        .route(
            "/last.js",
            get(|| async {
                (
                    [("content-type", "application/javascript")],
                    r#"const scenario = location.search;
                    if (scenario === '?descendant-recheck') {
                        document.querySelector('#slow-frame').remove();
                    }
                    if (scenario === '?messages') {
                        for (let i = 1; i <= 9; i++) postMessage('message' + i, '*');
                    } else {
                        finishMessages();
                    }
                    const queueTimer = () => setTimeout(() => {
                        events.push('timer');
                        if (['?new-blocker', '?descendant-recheck', '?messages', '?script-micro-timer'].includes(scenario)) {
                            const script = document.createElement('script');
                            script.src = '/another.js';
                            document.head.append(script);
                        } else {
                            finishTimerWork();
                        }
                    }, scenario === '' || scenario === '?messages' ? 40 : 0);
                    if (scenario === '?script-micro-timer') {
                        queueMicrotask(queueTimer);
                    } else {
                        queueTimer();
                    }
                    const until = performance.now() + 80;
                    while (performance.now() < until) {}
                    events.push('script');"#,
                )
            }),
        )
        .route("/slow-frame", get(std::future::pending::<Html<&'static str>>))
        .route(
            "/another.js",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(40)).await;
                (
                    [("content-type", "application/javascript")],
                    "events.push('another'); finishTimerWork();",
                )
            }),
        );
    let fixture = runtime.block_on(TimingFixture::serve(app))?;
    let url = format!("{}{query}", fixture.url());
    let output = run_fetch_cli_without_dump_with_args(
        &url,
        &[
            "--wait-until",
            "load",
            "--timeout",
            "10000",
            "--eval",
            "(async () => { await Promise.all([timerWorkDone, messagesDone]); return events.join(','); })()",
        ],
    )?;
    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    Ok(clean_output(&output.stdout)
        .trim()
        .split(',')
        .map(str::to_owned)
        .collect())
}

#[test]
fn final_script_load_check_precedes_newly_runnable_delayed_timer() -> Result<()> {
    for (query, order) in [
        ("", ["script", "load", "timer"].as_slice()),
        ("?immediate", &["script", "timer", "load"]),
        ("?new-blocker", &["script", "timer", "another", "load"]),
        (
            "?script-micro-timer",
            &["script", "timer", "another", "load"],
        ),
    ] {
        assert_eq!(final_script_load_order(query)?, order, "{query}");
    }
    Ok(())
}

#[test]
fn queued_messages_and_load_keep_ready_order_before_newly_ready_timer() -> Result<()> {
    let mut expected = vec!["script".to_owned()];
    expected.extend((1..=9).map(|i| format!("message{i}")));
    expected.extend(["load", "timer", "another"].map(str::to_owned));
    assert_eq!(final_script_load_order("?messages")?, expected);
    Ok(())
}

#[test]
fn descendant_recheck_cannot_dispatch_load_ahead_of_an_already_queued_timer() -> Result<()> {
    assert_eq!(
        final_script_load_order("?descendant-recheck")?,
        ["script", "timer", "another", "load"]
    );
    Ok(())
}
