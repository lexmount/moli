//! One Moli-rendered DevTools frontend per inspected tab. The tab owns its view and its
//! connection, independently of whether it is docked or in a separate window.
mod assets;
mod frontend;
mod pane;

pub use pane::Pane;

use anyhow::{Context, Result};
pub use frontend::{Frontend, FrontendPage, Frontends};
use moli_protocol_server::protocol_server::desktop::DesktopDevTools;

pub(crate) const UNDOCKED_SIZE: gpui::Size<gpui::Pixels> =
    gpui::size(gpui::px(920.), gpui::px(660.));

/// DevTools owns theme selection. Its automatic mode reads prefers-color-scheme.
pub fn media(
    appearance: gpui::WindowAppearance,
) -> moli_core::protocol_types::EmulatedMediaOverrides {
    let scheme = if crate::palette::is_dark(appearance) {
        "dark"
    } else {
        "light"
    };
    moli_core::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some(scheme.into()),
        ..Default::default()
    }
}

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
    InspectNode(u32),
    ToggleDock,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockSide {
    #[default]
    Right,
    Bottom,
    Left,
    Undocked,
}

/// DevTools reports the inspected page rectangle in logical pixels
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
    Open(String),
    Close,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Update {
    Copy(String),
    Zoom(f64),
    #[serde(untagged)]
    Layout(Event),
}

#[cfg(test)]
mod tests;
