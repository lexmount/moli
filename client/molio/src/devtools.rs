//! One Chromium frontend per inspected tab. The tab owns its view and its
//! connection, independently of whether it is docked or in a separate window.
#[cfg(unix)]
mod frontend;
mod ime;
mod pane;

pub use pane::Pane;

use anyhow::{Context, Result};
use moli_protocol_server::protocol_server::desktop::DesktopDevTools;
use std::sync::Arc;
use tokio::sync::{mpsc, watch};

/// Keep discovery scoped to the explicit profile and the lifetime of this
/// listener. A second browser using the directory may replace its file.
pub struct ActivePort {
    path: std::path::PathBuf,
    content: String,
}

impl ActivePort {
    pub async fn listen(
        tools: &mut DesktopDevTools,
        port: Option<u16>,
        profile: Option<&std::path::Path>,
    ) -> Result<Option<Self>> {
        let Some(port) = port else { return Ok(None) };
        tools
            .listen(Some(port))
            .await
            .context("bind DevTools port")?;
        let endpoint = tools.browser_ws_url();
        let active = match (port, profile) {
            (0, Some(profile)) => Some(Self::publish(profile, endpoint)?),
            _ => None,
        };
        eprintln!("DevTools listening on {endpoint}");
        Ok(active)
    }

    fn publish(profile: &std::path::Path, endpoint: &str) -> Result<Self> {
        use std::io::Write;
        let endpoint = url::Url::parse(endpoint)?;
        let port = endpoint
            .port_or_known_default()
            .context("missing DevTools port")?;
        let path = profile.join("DevToolsActivePort");
        let content = format!("{port}\n{}", endpoint.path());
        let mut file = tempfile::NamedTempFile::new_in(profile)?;
        file.write_all(content.as_bytes())?;
        file.persist(&path).context("publish DevToolsActivePort")?;
        Ok(Self { path, content })
    }
}

impl Drop for ActivePort {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path).is_ok_and(|value| value == self.content) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Toggle,
    InspectElement,
    ToggleDock,
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum DockSide {
    #[default]
    Right,
    Bottom,
    Left,
    Undocked,
}

/// Chromium reports the inspected WebContents rectangle in logical pixels
/// relative to the frontend, including when its device toolbar is visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct PageBounds {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event {
    Bounds(PageBounds),
    Dock(DockSide),
    Close,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Update {
    Copy(String),
    Cursor(String),
    Zoom(f32),
    Editor(Option<ime::Editor>),
    #[serde(skip)]
    WheelDeltasInDips,
    #[serde(skip)]
    Frame(Arc<gpui::RenderImage>),
    #[serde(untagged)]
    Layout(Event),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Viewport {
    width: u32,
    height: u32,
    scale: f32,
    visible: bool,
}

pub struct Frontend {
    initial_side: DockSide,
    viewport: watch::Receiver<Viewport>,
    input: mpsc::UnboundedReceiver<(&'static str, serde_json::Value)>,
    updates: mpsc::Sender<Update>,
}

impl Frontend {
    pub async fn run(
        mut self,
        url: String,
        events: mpsc::UnboundedSender<crate::host::BrowserEvent>,
        lifetime: watch::Receiver<()>,
    ) {
        if self.updates.is_closed() {
            return;
        }
        #[cfg(unix)]
        let result = frontend::open(&mut self, &url, lifetime).await;
        #[cfg(not(unix))]
        let result: Result<()> = Err(anyhow::anyhow!("Developer Tools requires Linux or macOS."));
        if let Err(error) = result
            && !self.updates.is_closed()
        {
            let message = format!(
                "{error:#}\n\nYou can also open this address in Chrome while the tab is open.\n{url}"
            );
            let _ = events.send(crate::host::BrowserEvent::DevToolsError(message));
        }
    }
}

#[cfg(test)]
mod tests;
