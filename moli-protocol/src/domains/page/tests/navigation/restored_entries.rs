//! What a reloaded or traversed Document gets back from its history entry.

use super::*;
use axum::{extract::State, http::header, response::IntoResponse};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const PAGE: &str = "<!doctype html><p>page</p>";

const LONG_PAGE: &str = "<!doctype html><body style='margin:0'><div style='height:3000px'></div>";

struct Page {
    ctx: TestContext,
    browser_context: String,
    session: String,
}

impl Page {
    async fn open() -> Self {
        let mut page = Self {
            ctx: TestContext::new_with_layout_policy(moli_core::LayoutPolicy::Realtime),
            browser_context: String::new(),
            session: String::new(),
        };
        page.open_in_new_context().await;
        page
    }

    async fn open_in_new_context(&mut self) {
        let created = self
            .browser_command("Target.createBrowserContext", json!({}))
            .await;
        self.browser_context = created["browserContextId"].as_str().unwrap().to_owned();
        let target = self
            .browser_command(
                "Target.createTarget",
                json!({"browserContextId":self.browser_context,"url":"about:blank"}),
            )
            .await;
        let attached = self
            .browser_command(
                "Target.attachToTarget",
                json!({"targetId":target["targetId"],"flatten":true}),
            )
            .await;
        self.session = attached["sessionId"].as_str().unwrap().to_owned();
        self.command("Page.enable", json!({})).await;
    }

    async fn browser_command(&mut self, method: &str, params: Value) -> Value {
        self.dispatch(json!({"id":9400,"method":method,"params":params}))
            .await
    }

    async fn command(&mut self, method: &str, params: Value) -> Value {
        let session = self.session.clone();
        self.dispatch(json!({"id":9400,"method":method,"sessionId":session,"params":params}))
            .await
    }

    async fn dispatch(&mut self, message: Value) -> Value {
        self.ctx.process_async(message.clone()).await;
        wait_until_message(&mut self.ctx, None::<&str>, "command response", |sent| {
            sent["id"] == json!(9400)
        })
        .await;
        let response = take_response_by_id(&mut self.ctx, 9400);
        assert!(response["error"].is_null(), "{message}: {response}");
        response["result"].clone()
    }

    async fn load(&mut self, method: &str, params: Value) {
        self.ctx.sent.clear();
        self.command(method, params).await;
        self.wait_until_loaded().await;
    }

    async fn wait_until_loaded(&mut self) {
        wait_until_message(&mut self.ctx, None::<&str>, "load event", |sent| {
            sent["method"] == json!("Page.loadEventFired")
        })
        .await;
    }

    async fn goto(&mut self, url: &str) {
        self.load("Page.navigate", json!({"url":url})).await;
    }

    async fn reload(&mut self) {
        self.load("Page.reload", json!({})).await;
    }

    async fn traverse(&mut self, delta: i64) {
        let entry_id = self.entry_id(delta).await;
        self.load("Page.navigateToHistoryEntry", json!({"entryId":entry_id}))
            .await;
    }

    async fn entry_id(&mut self, delta: i64) -> Value {
        let history = self.command("Page.getNavigationHistory", json!({})).await;
        let index = history["currentIndex"].as_i64().unwrap() + delta;
        history["entries"][usize::try_from(index).unwrap()]["id"].clone()
    }

    async fn evaluate(&mut self, expression: &str) -> Value {
        let result = self
            .command(
                "Runtime.evaluate",
                json!({"expression":expression,"awaitPromise":true,"returnByValue":true}),
            )
            .await;
        assert!(result["exceptionDetails"].is_null(), "{result}");
        result["result"]["value"].clone()
    }
}

fn html(body: impl Into<String>) -> axum::response::Response {
    ([(header::CONTENT_TYPE.as_str(), "text/html")], body.into()).into_response()
}

async fn serve(router: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (origin, server)
}

fn static_page(markup: &'static str) -> axum::routing::MethodRouter {
    axum::routing::get(move || async move { html(markup) })
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_and_traversal_restore_the_state_of_their_entry() {
    // A client-side router reads its entry while the page still loads.
    const ROUTER: &str = "<!doctype html><script>globalThis.initialState=history.state</script>";
    let (origin, server) = serve(
        axum::Router::new()
            .route("/app", static_page(ROUTER))
            .route("/app/item", static_page(ROUTER))
            .route("/other", static_page(ROUTER)),
    )
    .await;
    let states = "[initialState,history.state]";
    let item = json!([{"key":"item","index":1}, {"key":"item","index":1}]);
    let mut page = Page::open().await;

    page.goto(&format!("{origin}/app")).await;
    page.evaluate(
        "history.replaceState({key:'list',index:0},'');\
         history.pushState({key:'item',index:1},'','/app/item')",
    )
    .await;
    page.reload().await;
    assert_eq!(page.evaluate(states).await, item, "reload");
    assert_eq!(
        page.evaluate("history.state===history.state").await,
        true,
        "one object per entry"
    );

    page.goto(&format!("{origin}/other")).await;
    assert_eq!(
        page.evaluate(states).await,
        json!([null, null]),
        "new entry"
    );
    page.reload().await;
    assert_eq!(page.evaluate(states).await, json!([null, null]), "no state");

    page.traverse(-1).await;
    assert_eq!(page.evaluate(states).await, item, "back");

    page.ctx.sent.clear();
    page.evaluate("setTimeout(()=>location.reload());0").await;
    page.wait_until_loaded().await;
    assert_eq!(page.evaluate(states).await, item, "location.reload()");

    page.goto(&format!("{origin}/app")).await;
    assert_eq!(
        page.evaluate(states).await,
        json!([null, null]),
        "known URL"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_another_origin_gets_nothing_from_the_entry() {
    let (other_origin, other_server) =
        serve(axum::Router::new().route("/page", static_page(PAGE))).await;
    let redirected_url = format!("{other_origin}/page");
    let page_route = {
        let visits = Arc::new(AtomicUsize::new(0));
        let destination = redirected_url.clone();
        axum::routing::get(move || {
            let is_first_visit = visits.fetch_add(1, Ordering::SeqCst) == 0;
            let destination = destination.clone();
            async move {
                if is_first_visit {
                    html(PAGE)
                } else {
                    axum::response::Redirect::temporary(&destination).into_response()
                }
            }
        })
    };
    let (origin, server) = serve(axum::Router::new().route("/page", page_route)).await;
    let mut page = Page::open().await;

    page.goto(&format!("{origin}/page")).await;
    page.evaluate("history.replaceState('secret','')").await;
    page.reload().await;

    assert_eq!(
        page.evaluate("[location.href,history.state,navigation.currentEntry.getState()??null]")
            .await,
        json!([redirected_url, null, null])
    );
    server.abort();
    other_server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_that_lost_its_origin_gets_nothing_from_the_entry() {
    async fn second_visit_sandboxed(State(visits): State<Arc<AtomicUsize>>) -> impl IntoResponse {
        let mut response = html(PAGE);
        if visits.fetch_add(1, Ordering::SeqCst) == 1 {
            response.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                header::HeaderValue::from_static("sandbox allow-scripts"),
            );
        }
        response
    }
    let (origin, server) = serve(
        axum::Router::new()
            .route("/page", axum::routing::get(second_visit_sandboxed))
            .with_state(Arc::default()),
    )
    .await;
    let mut page = Page::open().await;

    page.goto(&format!("{origin}/page")).await;
    page.evaluate("history.replaceState('secret','')").await;
    page.reload().await;

    assert_eq!(
        page.evaluate("[self.origin,history.state]").await,
        json!(["null", null])
    );

    page.reload().await;
    assert_eq!(
        page.evaluate("[self.origin,history.state]").await,
        json!([origin, null]),
        "the state before the sandboxed document does not come back"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_without_scripts_keeps_its_states_over_two_reloads() {
    let (origin, server) = serve(axum::Router::new().route("/page", static_page(PAGE))).await;
    let mut page = Page::open().await;

    page.goto(&format!("{origin}/page")).await;
    page.evaluate("history.replaceState('kept','');navigation.updateCurrentEntry({state:'also'})")
        .await;
    page.reload().await;
    page.reload().await;

    assert_eq!(
        page.evaluate("[history.state,navigation.currentEntry.getState()]")
            .await,
        json!(["kept", "also"])
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_and_traversal_restore_the_scroll_position_of_their_entry() {
    let (origin, server) = serve(
        axum::Router::new()
            .route("/first", static_page(LONG_PAGE))
            .route("/second", static_page(LONG_PAGE)),
    )
    .await;
    let state = "[scrollY,history.scrollRestoration]";
    let mut page = Page::open().await;

    page.goto(&format!("{origin}/first")).await;
    page.evaluate("scrollTo(0,400)").await;
    page.reload().await;
    assert_eq!(page.evaluate("scrollY").await, 400, "reload");

    page.goto(&format!("{origin}/second")).await;
    assert_eq!(page.evaluate("scrollY").await, 0, "a new entry");
    page.evaluate("history.scrollRestoration='manual';scrollTo(0,700)")
        .await;

    page.traverse(-1).await;
    assert_eq!(page.evaluate(state).await, json!([400, "auto"]), "back");
    page.traverse(1).await;
    assert_eq!(page.evaluate(state).await, json!([0, "manual"]), "forward");
    server.abort();
}
