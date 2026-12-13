use std::{
    ffi::OsString,
    io,
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream as StdStream, process::CommandExt},
    },
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::watch,
    task::JoinSet,
    time::timeout,
};

use super::{DockSide, Event, Frontend, Update, Viewport};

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

fn launch() -> Result<(Window, Pipe)> {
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
            "--headless",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--remote-debugging-pipe",
        ])
        .arg("about:blank")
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

// Keep a partial event across select! cancellation. A resize or input
// arriving mid-frame must not corrupt the following pipe message.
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

    async fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let mut request = json!({"id":self.next_id, "method":method, "params":params});
        if let Some(session) = &self.session {
            request["sessionId"] = json!(session);
        }
        let mut frame = serde_json::to_vec(&request)?;
        frame.push(0);
        self.io.get_mut().write_all(&frame).await?;
        Ok(self.next_id)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send(method, params).await?;
        while let Some(mut reply) = self.read().await? {
            if reply["id"] == id {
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

pub(super) async fn open(
    frontend: &mut Frontend,
    url: &str,
    mut lifetime: watch::Receiver<()>,
) -> Result<()> {
    let (mut window, mut pipe) = launch()?;
    let updates = frontend.updates.clone();
    let result = tokio::select! {
        _ = lifetime.changed() => Ok(()),
        _ = updates.closed() => Ok(()),
        result = run(&mut pipe, frontend, url) => result,
    };
    let _ = timeout(Duration::from_secs(2), async {
        pipe.session = None;
        pipe.send("Browser.close", json!({})).await?;
        while window.child.try_wait()?.is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    result
}

// Chromium b6291517908a (158.0.8111.0) switched CDP wheel deltas from
// logical to CSS pixels. Pointer coordinates already used CSS pixels.
fn wheel_deltas_in_dips(product: &str) -> bool {
    let Some((brand, version)) = product.split_once('/') else {
        return false;
    };
    let mut parts = version.split('.');
    match parts.next().and_then(|n| n.parse::<u32>().ok()) {
        Some(158) if matches!(brand, "HeadlessChrome" | "Chrome" | "Chromium") => parts
            .nth(1)
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|build| build < 8111),
        Some(major) => major < 158,
        None => false,
    }
}

#[test]
fn wheel_delta_units_follow_the_frontend_build() {
    assert!(wheel_deltas_in_dips("HeadlessChrome/145.0.7632.6"));
    assert!(wheel_deltas_in_dips("Chrome/158.0.8110.0"));
    assert!(!wheel_deltas_in_dips("Chrome/158.0.8111.0"));
    assert!(!wheel_deltas_in_dips("Chrome/159.0.8154.59"));
    assert!(!wheel_deltas_in_dips("unknown"));
}

async fn attach(pipe: &mut Pipe, frontend: &Frontend) -> Result<(Value, i64)> {
    let version = pipe.call("Browser.getVersion", json!({})).await?;
    if version["product"]
        .as_str()
        .is_some_and(wheel_deltas_in_dips)
    {
        frontend.updates.send(Update::WheelDeltasInDips).await?;
    }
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
    let window = pipe.call("Browser.getWindowForTarget", json!({})).await?;
    let window_id = window["windowId"]
        .as_i64()
        .context("missing frontend window")?;
    pipe.call("Page.enable", json!({})).await?;
    pipe.call("Runtime.enable", json!({})).await?;
    pipe.call("Runtime.addBinding", json!({"name":"molioDevTools"}))
        .await?;
    let source = include_str!("host.js").replace(
        "INITIAL_SIDE",
        &serde_json::to_string(&frontend.initial_side)?,
    );
    pipe.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source":source}),
    )
    .await?;
    pipe.call(
        "Emulation.setFocusEmulationEnabled",
        json!({"enabled":true}),
    )
    .await?;
    Ok((id, window_id))
}

async fn set_viewport(
    pipe: &mut Pipe,
    window_id: i64,
    view: Viewport,
    streaming: bool,
) -> Result<bool> {
    if view.visible {
        pipe.send("Emulation.setDeviceMetricsOverride", json!({
            "width":view.width, "height":view.height, "deviceScaleFactor":view.scale, "mobile":false
        })).await?;
        // Emulation alone can leave the compositor's wheel hit testing
        // clipped to the original headless window (e.g. Chrome 145).
        pipe.send(
            "Browser.setContentsSize",
            json!({
                "windowId":window_id, "width":view.width, "height":view.height
            }),
        )
        .await?;
        if !streaming {
            pipe.send("Page.startScreencast", json!({"format":"png"}))
                .await?;
        }
    } else if streaming {
        pipe.send("Page.stopScreencast", json!({})).await?;
    }
    Ok(view.visible)
}

// The inspected page is never loaded here. Its own CDP connection goes
// directly from devtools_app to the existing molio page target.
async fn run(pipe: &mut Pipe, frontend: &mut Frontend, url: &str) -> Result<()> {
    let (main_frame, window_id) = timeout(Duration::from_secs(15), attach(pipe, frontend))
        .await
        .context("DevTools startup timed out")??;
    let mut host_context = None;
    let navigation = pipe
        .send(
            "Page.navigate",
            json!({"url":format!("{url}&can_dock=true")}),
        )
        .await?;
    let view = *frontend.viewport.borrow_and_update();
    let mut streaming = set_viewport(pipe, window_id, view, false).await?;
    let mut decoder = JoinSet::new();
    let mut pending = None;
    let mut ready = false;
    let started = tokio::time::sleep(Duration::from_secs(15));
    tokio::pin!(started);
    loop {
        tokio::select! {
            _ = &mut started, if !ready => anyhow::bail!("Chromium did not initialize the DevTools host"),
            changed = frontend.viewport.changed() => {
                if changed.is_err() { break }
                let view = *frontend.viewport.borrow_and_update();
                streaming = set_viewport(pipe, window_id, view, streaming).await?;
            }
            command = frontend.input.recv(), if ready => {
                let Some((method, params)) = command else { break };
                pipe.send(method, params).await?;
            }
            Some(frame) = decoder.join_next(), if !decoder.is_empty() => {
                let (id, image) = frame??;
                if streaming && frontend.updates.send(Update::Frame(image)).await.is_err() {
                    break;
                }
                acknowledge(pipe, id).await?;
                if let Some(frame) = pending.take() {
                    decoder.spawn_blocking(move || decode(frame));
                }
            }
            message = pipe.read() => {
                let Some(mut message) = message? else { break };
                if message["id"] == navigation {
                    ensure!(
                        message["error"].is_null() && message["result"]["errorText"].is_null(),
                        "DevTools navigation failed: {message}"
                    );
                }
                let method = message["method"].take();
                let params = &mut message["params"];
                match method.as_str() {
                    // Runtime.addBinding also installs the function in subframes.
                    // Only the bundled frontend can control the native window.
                    Some("Runtime.executionContextCreated") => {
                        let context = &params["context"];
                        if context["auxData"]["isDefault"] == true
                            && context["auxData"]["frameId"] == main_frame
                            && context["origin"] == "devtools://devtools"
                        {
                            host_context = context["id"].as_u64();
                        }
                    }
                    Some("Runtime.executionContextsCleared") => host_context = None,
                    Some("Runtime.bindingCalled") if params["name"] == "molioDevTools"
                        && host_context.is_some_and(|id| params["executionContextId"] == id) => {
                        let payload = params["payload"].as_str().context("missing frontend payload")?;
                        let update: Update = serde_json::from_str(payload)?;
                        match update {
                            Update::Layout(Event::Close) => break,
                            Update::Layout(Event::Bounds(_) | Event::Dock(DockSide::Undocked)) => ready = true,
                            _ => {}
                        }
                        if frontend.updates.send(update).await.is_err() { break }
                    }
                    Some("Page.screencastFrame") => {
                        let frame = (params["sessionId"].take(), params["data"].take());
                        // Decode in order off the browser thread. Keep just the
                        // latest pending frame while a texture is being prepared.
                        if decoder.is_empty() {
                            decoder.spawn_blocking(move || decode(frame));
                        } else if let Some((id, _)) = pending.replace(frame) {
                            acknowledge(pipe, id).await?;
                        }
                    }
                    Some("Inspector.detached") => break,
                    Some("Target.detachedFromTarget") if params["sessionId"].as_str() == pipe.session.as_deref() => break,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

async fn acknowledge(pipe: &mut Pipe, id: Value) -> Result<()> {
    pipe.send("Page.screencastFrameAck", json!({"sessionId":id}))
        .await?;
    Ok(())
}

fn decode((id, data): (Value, Value)) -> Result<(Value, Arc<gpui::RenderImage>)> {
    let bytes = STANDARD.decode(data.as_str().context("invalid DevTools frame")?)?;
    let mut image = moli_image::decode_png(&bytes)?;
    for pixel in image.rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let pixels = image::RgbaImage::from_raw(image.width, image.height, image.rgba)
        .context("invalid DevTools image dimensions")?;
    Ok((
        id,
        Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)])),
    ))
}
