//! The inspector uses the ordinary page CDP socket. This separate one-shot
//! channel only carries embedder operations, never frames or page input.
use std::{collections::HashMap, sync::Arc};

use axum::{
    Router,
    extract::{
        Path, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use clap::ValueEnum;
use moli_core::runtime::{Browser, BrowserConfig};
use moli_protocol_server::protocol_server::desktop::DesktopDevTools;
use parking_lot::Mutex;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Action, DockSide, Update, assets};

pub struct FrontendPage {
    target: String,
    side: DockSide,
    key: String,
}

impl FrontendPage {
    pub async fn prepare(
        &self,
        tools: &mut DesktopDevTools,
        context: &mut Option<Browser>,
        config: &BrowserConfig,
    ) -> anyhow::Result<(Browser, String)> {
        let addr = tools.listen(None).await?;
        let browser = match context {
            Some(browser) => browser,
            None => context.insert(Browser::new(config.clone())?),
        };
        let platform = if cfg!(target_os = "macos") {
            "mac"
        } else {
            "linux"
        };
        let side = self.side.to_possible_value().expect("public dock side");
        // The one-use host key stays in the fragment, out of HTTP requests
        // and discovery. Ordinary remote clients get devtools_app.html.
        let url = format!(
            "http://{addr}/devtools/frontend/molio.html?ws={addr}/devtools/page/{}&can_dock=true&side={}&platform={platform}#{}",
            self.target,
            side.get_name(),
            self.key
        );
        Ok((browser.clone(), url))
    }
}

#[derive(Clone, Default)]
pub struct Frontends(Arc<Mutex<HashMap<String, Bridge>>>);

struct Bridge {
    commands: mpsc::Receiver<Action>,
    updates: mpsc::Sender<Update>,
}

pub struct Frontend {
    key: String,
    pending: Frontends,
    pub(super) actions: mpsc::Sender<Action>,
    pub(super) updates: mpsc::Receiver<Update>,
}

impl Frontends {
    pub fn router(&self) -> Router {
        Router::new()
            .route(
                "/molio.html",
                get(async || axum::response::Html(include_str!("molio.html"))),
            )
            .route(
                "/molio.js",
                get(async || {
                    (
                        [(header::CONTENT_TYPE, "text/javascript")],
                        include_str!("host.js"),
                    )
                }),
            )
            .route(
                "/NOTICE",
                get(async || {
                    concat!(
                        include_str!("../../vendor/devtools/LICENSE"),
                        "\n",
                        include_str!("../../vendor/devtools/NOTICE")
                    )
                }),
            )
            .route("/host/{key}", get(connect))
            .route("/{*path}", get(assets::serve))
            .with_state(self.clone())
    }

    pub fn register(&self, target: String, side: DockSide) -> (FrontendPage, Frontend) {
        let (actions, commands) = mpsc::channel(16);
        let (updates, receiver) = mpsc::channel(64);
        let key = Uuid::new_v4().to_string();
        self.0
            .lock()
            .insert(key.clone(), Bridge { commands, updates });
        let page = FrontendPage {
            target,
            side,
            key: key.clone(),
        };
        let frontend = Frontend {
            key,
            pending: self.clone(),
            actions,
            updates: receiver,
        };
        (page, frontend)
    }
}

impl Drop for Frontend {
    fn drop(&mut self) {
        // A tab may close before the frontend even finishes loading.
        self.pending.0.lock().remove(&self.key);
    }
}

async fn connect(
    State(pending): State<Frontends>,
    Path(key): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(bridge) = pending.0.lock().remove(&key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ws.on_upgrade(move |socket| bridge.run(socket))
        .into_response()
}

impl Bridge {
    async fn run(mut self, mut socket: WebSocket) {
        loop {
            tokio::select! {
                command = self.commands.recv() => {
                    let action = match command {
                        Some(Action::InspectElement) => "elements.toggle-element-search",
                        Some(Action::ToggleDock) => "main.toggle-dock",
                        _ => break,
                    };
                    if socket.send(Message::Text(action.into())).await.is_err() { break; }
                }
                next = socket.recv() => match next {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(update) = serde_json::from_str(&text)
                            && self.updates.send(update).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => break,
                }
            }
        }
    }
}
