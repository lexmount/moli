//! Launch Chromium's bundled DevTools in an undocked window. The frontend
//! talks directly to molio's page target. Chromium never loads the user's URL.
use anyhow::{Context, Result};
use moli_protocol_server::protocol_server::desktop::DesktopDevTools;
use std::{collections::HashMap, net::SocketAddr};

pub fn parse_port(value: &str) -> Result<u16> {
    value
        .parse()
        .context("--remote-debugging-port must be an integer from 0 to 65535")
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
}

#[derive(Default)]
pub struct Frontends {
    windows: HashMap<String, tokio::sync::mpsc::Sender<()>>,
    tasks: tokio::task::JoinSet<()>,
}

impl Frontends {
    pub fn close(&mut self, id: &str) {
        self.windows.remove(id);
    }

    pub fn request(
        &mut self,
        addr: SocketAddr,
        id: &str,
        url: String,
        action: Action,
        events: tokio::sync::mpsc::UnboundedSender<crate::host::BrowserEvent>,
    ) {
        self.windows.retain(|_, window| !window.is_closed());
        while self.tasks.try_join_next().is_some() {}
        if let Some(window) = self.windows.get(id) {
            match action {
                Action::Toggle => self.close(id),
                Action::InspectElement => {
                    let _ = window.try_send(());
                }
            }
            return;
        }
        let (window, requests) = tokio::sync::mpsc::channel(1);
        if action == Action::InspectElement {
            let _ = window.try_send(());
        }
        self.tasks.spawn_local(async move {
            if let Err(error) = frontend::open(addr, &url, requests).await {
                let message = format!(
                    "{error:#}\n\nYou can also open this address in Chrome while the tab is open.\n{url}"
                );
                let _ = events.send(crate::host::BrowserEvent::DevToolsError(message));
            }
        });
        self.windows.insert(id.to_owned(), window);
    }

    pub async fn shutdown(mut self) {
        self.windows.clear();
        // An unresponsive frontend must never block the browser's own exit.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
    }
}

#[cfg(unix)]
mod frontend {
    use anyhow::{Context, Result, ensure};
    use serde_json::{Value, json};
    use std::{
        ffi::OsString,
        io,
        net::SocketAddr,
        os::{
            fd::AsRawFd,
            unix::{net::UnixStream as StdStream, process::CommandExt},
        },
        process::{Child, Command, Stdio},
        time::Duration,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixStream,
        sync::mpsc,
        time::timeout,
    };

    fn chromium() -> Result<OsString> {
        if let Some(path) = std::env::var_os("MOLIO_CHROMIUM") {
            return Ok(path);
        }
        #[cfg(target_os = "macos")]
        for app in ["Google Chrome", "Chromium", "Microsoft Edge"] {
            let path =
                std::path::PathBuf::from(format!("/Applications/{app}.app/Contents/MacOS/{app}"));
            if path.is_file() {
                return Ok(path.into());
            }
        }
        for name in [
            "chromium",
            "google-chrome",
            "google-chrome-stable",
            "chromium-browser",
            "microsoft-edge",
        ] {
            for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
                let executable = dir.join(name);
                if executable.is_file() {
                    return Ok(executable.into());
                }
            }
        }
        anyhow::bail!("Install Chrome or Chromium, or set MOLIO_CHROMIUM to its executable")
    }

    struct Window {
        child: Child,
        _profile: tempfile::TempDir,
    }

    impl Drop for Window {
        fn drop(&mut self) {
            if !matches!(self.child.try_wait(), Ok(Some(_))) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    fn launch(addr: SocketAddr) -> Result<(Window, Pipe)> {
        let mut command = Command::new(chromium()?);
        let profile = tempfile::Builder::new()
            .prefix("molio-devtools-")
            .tempdir()?;
        let (io, child) = StdStream::pair()?;
        io.set_nonblocking(true)?;
        let io = UnixStream::from_std(io)?;
        command
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--remote-debugging-pipe",
            ])
            .arg(format!("--app=http://{addr}/devtools/"))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if std::env::var_os("MOLIO_DEVTOOLS_LOG").is_none() {
            command.stderr(Stdio::null());
        }
        // SAFETY: the owned socket stays live through spawn. The child uses
        // only async-signal-safe descriptor operations. dup2(fd, fd) would
        // preserve CLOEXEC, so clear it explicitly on both ends.
        unsafe {
            command.pre_exec(move || {
                let fd = child.as_raw_fd();
                if libc::dup2(fd, 3) < 0
                    || libc::dup2(fd, 4) < 0
                    || libc::fcntl(3, libc::F_SETFD, 0) < 0
                    || libc::fcntl(4, libc::F_SETFD, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let window = Window {
            child: command.spawn().context("launch Chromium")?,
            _profile: profile,
        };
        // Release the parent's copy of the peer so a closed window yields EOF.
        drop(command);
        Ok((
            window,
            Pipe {
                io: BufReader::new(io),
                frame: Vec::new(),
                next_id: 0,
                session: None,
            },
        ))
    }

    pub(super) async fn open(
        addr: SocketAddr,
        url: &str,
        mut requests: mpsc::Receiver<()>,
    ) -> Result<()> {
        let (mut window, mut pipe) = launch(addr)?;
        timeout(Duration::from_secs(15), show_inspector(&mut pipe, url))
            .await
            .context("DevTools startup timed out")??;
        loop {
            tokio::select! {
                request = requests.recv() => {
                    if request.is_none() {
                        break;
                    }
                    timeout(Duration::from_secs(8), inspect_element(&mut pipe))
                        .await
                        .context("DevTools did not become ready")??;
                }
                event = pipe.read() => {
                    if event?.is_none() {
                        return Ok(());
                    }
                }
            }
        }
        let _ = timeout(Duration::from_secs(2), async {
            pipe.session = None;
            pipe.call("Browser.close", json!({})).await?;
            while window.child.try_wait()?.is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await;
        Ok(())
    }

    // Only the frontend window is controlled via this private pipe. All
    // inspected sessions, including its console and Overlay, belong to molio.
    async fn show_inspector(pipe: &mut Pipe, url: &str) -> Result<()> {
        let id = loop {
            let targets = pipe.call("Target.getTargets", json!({})).await?;
            if let Some(page) = targets["targetInfos"]
                .as_array()
                .and_then(|list| list.iter().find(|info| info["type"] == "page"))
            {
                break page["targetId"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let reply = pipe
            .call(
                "Target.attachToTarget",
                json!({"targetId":id, "flatten":true}),
            )
            .await?;
        pipe.session = Some(
            reply["sessionId"]
                .as_str()
                .context("missing frontend session")?
                .to_owned(),
        );
        let nav = pipe.call("Page.navigate", json!({"url":url})).await?;
        ensure!(
            nav["errorText"].is_null(),
            "DevTools navigation failed: {}",
            nav["errorText"]
        );
        Ok(())
    }

    // Route the shortcut to DevTools itself. It owns the picker state, colors
    // and selected DOM node, just as when clicking the toolbar button.
    async fn inspect_element(pipe: &mut Pipe) -> Result<()> {
        loop {
            let info = pipe.call("Target.getTargetInfo", json!({})).await?;
            if info["targetInfo"]["title"]
                .as_str()
                .is_some_and(|title| title.starts_with("DevTools - "))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for kind in ["rawKeyDown", "keyUp"] {
            pipe.call(
                "Input.dispatchKeyEvent",
                json!({
                    "type":kind,"key":"C","code":"KeyC","windowsVirtualKeyCode":67,
                    "modifiers":if cfg!(target_os="macos") {12} else {10}
                }),
            )
            .await?;
        }
        Ok(())
    }

    // Commands are serialized. Keep a partial event across select! cancellation
    // so a shortcut arriving mid-frame cannot corrupt the following reply.
    struct Pipe {
        io: BufReader<UnixStream>,
        frame: Vec<u8>,
        next_id: u64,
        session: Option<String>,
    }

    impl Pipe {
        async fn read(&mut self) -> Result<Option<Value>> {
            if self.io.read_until(0, &mut self.frame).await? == 0 {
                return Ok(None);
            }
            ensure!(
                self.frame.pop() == Some(0),
                "Incomplete DevTools pipe message"
            );
            let reply = serde_json::from_slice(&self.frame)?;
            self.frame.clear();
            Ok(Some(reply))
        }

        async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
            self.next_id += 1;
            let mut request = json!({"id":self.next_id, "method":method, "params":params});
            if let Some(session) = &self.session {
                request["sessionId"] = json!(session);
            }
            let mut frame = serde_json::to_vec(&request)?;
            frame.push(0);
            self.io.get_mut().write_all(&frame).await?;
            while let Some(mut reply) = self.read().await? {
                if reply["id"] == self.next_id {
                    ensure!(
                        reply["error"].is_null(),
                        "{method} failed: {}",
                        reply["error"]
                    );
                    return Ok(reply["result"].take());
                }
            }
            anyhow::bail!("Chromium closed the DevTools pipe during {method}")
        }
    }
}

#[cfg(not(unix))]
mod frontend {
    pub(super) async fn open(
        _: std::net::SocketAddr,
        _: &str,
        _: tokio::sync::mpsc::Receiver<()>,
    ) -> anyhow::Result<()> {
        anyhow::bail!("The DevTools window launcher requires Linux or macOS.")
    }
}
