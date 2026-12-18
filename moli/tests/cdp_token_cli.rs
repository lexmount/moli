//! `moli serve` control-plane token: startup policy and the accept-path check,
//! exercised through the real executable.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use wait_timeout::ChildExt;

use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, client::IntoClientRequest, http::StatusCode},
};

const TOKEN: &str = "k8-test-token-0123456789abcdef0123456789";
const OTHER_TOKEN: &str = "k8-other-token-0123456789abcdef012345678";

/// Startup budget. The first exec of a large debug binary can take seconds on
/// macOS, so this is generous; a refusal or a listening line ends the wait
/// early, so a regression is a fast red and never a hang.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const LISTENING: &str = "protocol server listening";
const WS_TIMEOUT: Duration = Duration::from_secs(10);

/// Owns a spawned `moli serve`. Kills and reaps it on every path, including
/// panics, so no test can leave a listener behind.
struct ServingChild {
    child: Child,
    port: u16,
    stderr: mpsc::Receiver<String>,
}

impl Drop for ServingChild {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl ServingChild {
    fn spawn(args: &[&str], env_token: Option<&str>) -> Self {
        let mut child = serve_command(args, env_token)
            .spawn()
            .expect("moli serve should spawn");
        let stderr = child.stderr.take().expect("child stderr is piped");
        // Wrap before anything can panic so Drop always reaps the child.
        let (line_sender, line_receiver) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = line_sender.send(strip_ansi_escapes::strip_str(&line));
            }
        });
        Self {
            child,
            port: 0,
            stderr: line_receiver,
        }
    }

    /// Next stderr line before `deadline`; `None` at EOF (the child exited).
    fn next_line(&self, deadline: Instant, context: &str, seen: &[String]) -> Option<String> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.stderr.recv_timeout(remaining) {
            Ok(line) => Some(line),
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("moli serve {context} within {STARTUP_TIMEOUT:?}; stderr: {seen:#?}")
            }
        }
    }

    /// Waits for the listening line and records the port; returns stderr so far.
    fn wait_listening(&mut self) -> Vec<String> {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut seen = Vec::new();
        while let Some(line) = self.next_line(deadline, "did not start listening", &seen) {
            let port = line
                .contains(LISTENING)
                .then(|| {
                    line.split_whitespace()
                        .find_map(|token| token.strip_prefix("addr="))
                        .and_then(|addr| addr.rsplit_once(':'))
                        .and_then(|(_, port)| port.parse::<u16>().ok())
                })
                .flatten();
            seen.push(line);
            if let Some(port) = port {
                self.port = port;
                return seen;
            }
        }
        panic!("moli serve exited before listening; stderr: {seen:#?}");
    }

    /// Expects the process to refuse to start. Fails fast if it listens.
    fn expect_refusal(mut self) -> (ExitStatus, String) {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut seen = Vec::new();
        while let Some(line) = self.next_line(deadline, "neither refused nor exited", &seen) {
            if line.contains(LISTENING) {
                // Drop kills and reaps the listener.
                panic!("server started when it should have refused; stderr: {seen:#?}\n{line}");
            }
            seen.push(line);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let status = self
            .child
            .wait_timeout(remaining)
            .expect("wait for refusal")
            .unwrap_or_else(|| panic!("moli serve closed stderr but kept running: {seen:#?}"));
        (status, seen.join("\n"))
    }
}

/// A token file that is removed when the test ends.
struct TokenFile(PathBuf);

impl TokenFile {
    fn new(name: &str, contents: &str) -> Self {
        let path = std::env::temp_dir().join(format!("moli-k8-{}-{name}", std::process::id()));
        std::fs::write(&path, contents).expect("write token file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("restrict token file");
        }
        Self(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().expect("utf-8 temp path")
    }
}

impl Drop for TokenFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn serve_command(args: &[&str], env_token: Option<&str>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
    command
        .arg("serve")
        .args(args)
        .args(["--port", "0", "--log-level", "info", "--http-no-proxy", "*"])
        .env_remove("MOLI_CDP_TOKEN")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(token) = env_token {
        command.env("MOLI_CDP_TOKEN", token);
    }
    command
}

fn spawn_serving(args: &[&str], env_token: Option<&str>) -> ServingChild {
    let mut serving = ServingChild::spawn(args, env_token);
    serving.wait_listening();
    serving
}

/// Sends one HTTP/1.1 request and returns (status, raw response).
fn http_get(port: u16, path: &str, authorization: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    if let Some(value) = authorization {
        request.push_str(&format!("Authorization: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).expect("send request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("HTTP status line");
    (status, response)
}

fn exit_output(args: &[&str], env_token: Option<&str>) -> (ExitStatus, String) {
    ServingChild::spawn(args, env_token).expect_refusal()
}

#[tokio::test]
async fn cli_serve_with_token_file_requires_bearer_on_http_and_websocket() {
    let file = TokenFile::new("http", &format!("{TOKEN}\n"));
    // The file wins over the environment, so the environment token is refused.
    let mut serving = ServingChild::spawn(&["--cdp-token-file", file.path()], Some(OTHER_TOKEN));
    let mut stderr = serving.wait_listening();
    let bearer = format!("Bearer {TOKEN}");

    let (status, response) = http_get(serving.port, "/json/version", None);
    assert_eq!(status, 401, "{response}");
    assert!(
        response
            .to_ascii_lowercase()
            .contains("www-authenticate: bearer"),
        "{response}"
    );
    assert!(
        response.contains("\"error\":\"cdp_auth_missing\""),
        "{response}"
    );
    assert!(!response.contains(TOKEN), "{response}");

    let (status, response) = http_get(
        serving.port,
        "/json/version",
        Some(&format!("Bearer {OTHER_TOKEN}")),
    );
    assert_eq!(status, 401, "{response}");
    assert!(!response.contains(OTHER_TOKEN), "{response}");
    let (status, _) = http_get(serving.port, &format!("/json/version?token={TOKEN}"), None);
    assert_eq!(status, 401, "query-string tokens are not accepted");

    let (status, response) = http_get(serving.port, "/json/version", Some(&bearer));
    assert_eq!(status, 200, "{response}");
    let (status, _) = http_get(serving.port, "/status", Some(&bearer));
    assert_eq!(status, 200, "WebDriver shares the listener and the token");

    let endpoint = format!("ws://127.0.0.1:{}/session", serving.port);
    match tokio::time::timeout(WS_TIMEOUT, connect_async(endpoint.as_str()))
        .await
        .expect("WebSocket handshake answered in time")
        .expect_err("WebSocket upgrade without a token")
    {
        Error::Http(response) => assert_eq!(response.status(), StatusCode::UNAUTHORIZED),
        error => panic!("expected HTTP 401, got {error:?}"),
    }
    let mut request = endpoint.as_str().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("authorization", bearer.parse().unwrap());
    let (_socket, response) = tokio::time::timeout(WS_TIMEOUT, connect_async(request))
        .await
        .expect("WebSocket handshake answered in time")
        .expect("authorized upgrade");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

    let _ = serving.child.kill();
    let _ = serving.child.wait();
    // After the child is reaped the reader thread sees EOF, so this drains
    // every line the server wrote. Neither token may appear in its logs.
    stderr.extend(serving.stderr.iter());
    for token in [TOKEN, OTHER_TOKEN] {
        assert!(
            !stderr.iter().any(|line| line.contains(token)),
            "{stderr:#?}"
        );
    }
}

#[test]
fn cli_serve_without_token_on_loopback_is_unchanged() {
    let serving = spawn_serving(&["--host", "127.0.0.1"], None);
    let (status, response) = http_get(serving.port, "/json/version", None);
    assert_eq!(status, 200, "{response}");
}

#[test]
fn cli_serve_refuses_non_loopback_bind_without_token() {
    let (status, stderr) = exit_output(&["--host", "0.0.0.0"], None);
    assert!(!status.success(), "{stderr}");
    assert!(
        stderr.contains("\"error\":\"cdp_unauthenticated_remote_bind\""),
        "{stderr}"
    );
    assert!(stderr.contains("\"host\":\"0.0.0.0\""), "{stderr}");
    assert!(!stderr.contains("protocol server listening"), "{stderr}");
}

#[test]
fn cli_serve_allows_non_loopback_bind_with_explicit_opt_out_and_warns() {
    // No unreachable non-loopback address exists on every host, so bind the
    // wildcard and keep the listening window minimal: assert on the startup
    // output already received, then kill the server immediately.
    let mut serving = ServingChild::spawn(
        &["--host", "0.0.0.0", "--allow-unauthenticated-remote"],
        None,
    );
    let lines = serving.wait_listening();
    drop(serving);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("WARNING") && line.contains("without authentication")),
        "{lines:#?}"
    );
}

#[test]
fn cli_serve_refuses_a_short_token_with_a_coded_error() {
    let (status, stderr) = exit_output(&[], Some("too-short"));
    assert!(!status.success(), "{stderr}");
    assert!(
        stderr.contains("\"error\":\"cdp_token_too_short\""),
        "{stderr}"
    );
    assert!(stderr.contains("\"actual_length\":9"), "{stderr}");
    assert!(stderr.contains("\"min_length\":32"), "{stderr}");
    assert!(!stderr.contains("too-short"), "{stderr}");
}
