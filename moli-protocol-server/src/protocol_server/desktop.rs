//! A DevTools host embedded on the desktop browser's LocalSet. Transport
//! lifetimes are independent of the tabs, their profile and their renderer.
use anyhow::{Context, Result};
use axum::{Router, body::Body, http::Request, routing::get, serve::ListenerExt};
use moli_core::{
    RendererPageNavigationState,
    page::{Page, RendererPageWindowIdentity},
    runtime::{Browser, NavigationRuntimeConfig},
};
pub use moli_protocol::conn::DesktopEvent;
use std::net::{Ipv4Addr, SocketAddr};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

use super::{
    AppState, BrowserInstanceControl, InstanceCommand, SHUTDOWN_BUDGET, cdp, cdp_routes,
    guard_routes, tcp_options,
};
use crate::{
    cdp_frontend::{CdpFrontendEndpoint, cdp_frontend_channel},
    cdp_frontend_router::CdpFrontendRouter,
    cdp_scheduler::{
        CdpOwnerActorLifecycle, CdpScheduler, CdpTargetHostIntegration, spawn_cdp_scheduler_actor,
    },
};

pub struct DesktopDevTools {
    app: AppState,
    targets: DesktopTargets,
    actor: JoinHandle<()>,
    listener: Option<JoinHandle<()>>,
}

#[derive(Clone)]
pub struct DesktopTargets {
    state: moli_protocol::ProtocolStateHandle,
    endpoint: CdpFrontendEndpoint,
}

impl DesktopDevTools {
    pub fn start(browser: &Browser) -> Result<(Self, mpsc::UnboundedReceiver<DesktopEvent>)> {
        let config = browser.config();
        let runtime = NavigationRuntimeConfig::new_with_layout_configuration(
            config.fetch().clone(),
            config.optional_resource_fetch_mask(),
            config.subframe_loading_enabled(),
            config.layout_configuration(),
        )
        .with_debugger_enabled(config.debugger_enabled());
        let control = BrowserInstanceControl::new();
        let mut app = AppState::new_with_storage_partition_and_runtime_config(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            browser.viewport_partition(),
            runtime.clone(),
            crate::config::DEFAULT_SCREENCAST_INTERVAL_MS,
            control.clone(),
        )?;
        app.devtools_frontend = "devtools://devtools/bundled/devtools_app.html";
        app.remote_allow_origins
            .push("devtools://devtools".to_owned());
        let directory = &app.cdp_agent_host_directory;
        let owner_id = directory.allocate_owner_id();
        let (endpoint, frontends) = cdp_frontend_channel();
        let observer = directory.lifecycle_observer(owner_id, endpoint.clone());
        app.cdp_owner_registry
            .install_desktop_owner(owner_id, endpoint.clone());
        let (events, receiver) = mpsc::unbounded_channel();
        let (scheduler, inputs, state) = CdpScheduler::desktop(
            browser,
            runtime,
            CdpTargetHostIntegration::new(observer),
            events,
        );
        let actor = spawn_cdp_scheduler_actor(
            scheduler,
            inputs,
            CdpFrontendRouter::new(),
            frontends,
            Some(CdpOwnerActorLifecycle {
                instance_control: control,
            }),
        );
        let targets = DesktopTargets { state, endpoint };
        Ok((
            Self {
                app,
                targets,
                actor,
                listener: None,
            },
            receiver,
        ))
    }

    pub fn targets(&self) -> DesktopTargets {
        self.targets.clone()
    }

    pub fn control(&self) -> BrowserInstanceControl {
        self.app.control.clone()
    }

    /// Without an explicit port only unguessable page WebSocket paths are
    /// available to the local frontend. No discovery or browser control.
    pub async fn listen(&mut self, port: Option<u16>) -> Result<SocketAddr> {
        if self.listener.is_some() {
            return Ok(self.app.addr);
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or(0))).await?;
        let addr = listener.local_addr()?;
        self.app.addr = addr;
        self.app.browser_ws_url = format!("ws://{addr}/devtools/browser/{}", self.app.browser_id);
        let routes = if port.is_some() {
            cdp_routes(&self.app)
        } else {
            Router::new().route(
                "/devtools/page/{target_id}",
                get(cdp::ws_target_upgrade_handler),
            )
        };
        let routes = routes.route("/devtools/", get(async || axum::response::Html("<!doctype html><title>Developer Tools</title><style>html{color-scheme:light dark;font:14px system-ui}</style>Opening Developer Tools…")));
        let service = axum::ServiceExt::<Request<Body>>::into_make_service(guard_routes(
            routes,
            self.app.clone(),
        ));
        let control = self.control();
        self.listener = Some(tokio::spawn(async move {
            let listener =
                listener.tap_io(|stream| tcp_options::configure_accepted_protocol_stream(stream));
            if let Err(error) = axum::serve(listener, service)
                .with_graceful_shutdown(async move { control.shutdown_requested().await })
                .await
            {
                tracing::warn!(%error, "desktop DevTools listener stopped");
            }
        }));
        Ok(addr)
    }

    pub fn frontend_url(&self, id: &str) -> String {
        cdp::target_endpoint_urls(&self.app, id).0
    }

    pub fn browser_ws_url(&self) -> &str {
        &self.app.browser_ws_url
    }

    pub async fn shutdown(mut self) {
        self.app.control.request(InstanceCommand::Shutdown);
        self.targets.endpoint.shutdown();
        if tokio::time::timeout(SHUTDOWN_BUDGET, async {
            if let Some(listener) = self.listener.take() {
                let _ = listener.await;
            }
            let _ = (&mut self.actor).await;
            self.app.control.drained().await;
        })
        .await
        .is_err()
        {
            self.actor.abort();
            tracing::warn!("desktop DevTools shutdown timed out");
        }
    }
}

impl DesktopTargets {
    pub async fn open(
        &self,
        window: RendererPageWindowIdentity,
        popup: Option<Box<moli_core::page::RendererPopupActivationParts>>,
    ) -> Result<String> {
        self.state.open_viewport(window, popup).await
    }

    pub fn viewport(&self, target_id: &str) -> Result<(Page, RendererPageWindowIdentity)> {
        self.state
            .with_state(|state| state.viewport(target_id))?
            .context("target closed")
    }

    pub fn navigated(&self, id: &str, navigation: &RendererPageNavigationState) {
        let _ = self
            .state
            .with_state(|state| state.viewport_navigated(id, navigation));
    }

    pub async fn activate(&self, target_id: String) -> Result<()> {
        self.endpoint.activate_target(target_id).await
    }

    pub async fn close(&self, target_id: String) -> Result<()> {
        self.endpoint.close_target(target_id).await
    }
}
