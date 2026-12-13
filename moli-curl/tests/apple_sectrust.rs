//! Real macOS trust evaluation. Run only on an ephemeral GitHub Actions runner:
//! this test temporarily installs a CA in the system keychain and admin trust domain.

use std::{
    fs,
    io::{self, Read, Seek, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime},
};

use curl::easy::{Easy2, Handler, InfoType, List, WriteError};
use moli_curl::CurlTlsConfig;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};

const DEADLINE: Duration = Duration::from_secs(10);
const COMMAND_DEADLINE: Duration = Duration::from_secs(15);
const SYSTEM_KEYCHAIN: &str = "/Library/Keychains/System.keychain";

#[test]
#[ignore = "requires an ephemeral macOS GitHub Actions runner and modifies its trust settings"]
fn apple_sectrust() {
    assert_eq!(std::env::consts::OS, "macos");
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    if let Ok(case) = std::env::var("MOLI_SECTRUST_CASE") {
        run_case(
            &case,
            &PathBuf::from(std::env::var_os("MOLI_SECTRUST_FIXTURES").unwrap()),
        );
        return;
    }

    let fixtures = tempfile::tempdir().unwrap();
    for name in ["trusted", "untrusted"] {
        generate_certificates(fixtures.path(), name);
        create_ca_directory(fixtures.path(), name);
    }
    let _trust = SystemTrust::install(fixtures.path());

    // Separate processes keep certificate environment variables isolated from
    // other tests and exercise the binding's fresh-handle initialization.
    for route in ["origin", "proxy", "wss"] {
        for policy in [
            "native",
            "untrusted",
            "hostname",
            "ca",
            "ca-untrusted",
            "env-file",
            "env-file-untrusted",
            "env-dir",
            "env-dir-untrusted",
            "ca-over-env",
            "ca-untrusted-over-env",
            "insecure",
        ] {
            let case = format!("{route}/{policy}");
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--ignored", "--exact", "apple_sectrust", "--nocapture"])
                .env("MOLI_SECTRUST_CASE", &case)
                .env("MOLI_SECTRUST_FIXTURES", fixtures.path())
                .env_remove("SSL_CERT_FILE")
                .env_remove("SSL_CERT_DIR");
            match policy {
                "env-file" | "env-file-untrusted" => {
                    let ca = if policy == "env-file" {
                        "trusted"
                    } else {
                        "untrusted"
                    };
                    command.env("SSL_CERT_FILE", fixtures.path().join(format!("{ca}.pem")));
                }
                "env-dir" | "env-dir-untrusted" => {
                    let ca = if policy == "env-dir" {
                        "trusted"
                    } else {
                        "untrusted"
                    };
                    command.env("SSL_CERT_DIR", fixtures.path().join(ca));
                }
                "ca-over-env" | "ca-untrusted-over-env" => {
                    command.env("SSL_CERT_FILE", fixtures.path().join("untrusted.pem"));
                    // If CAPATH leaks through the explicit CA override, the
                    // negative case would unexpectedly trust this certificate.
                    command.env("SSL_CERT_DIR", fixtures.path().join("trusted"));
                }
                _ => {}
            }
            let output = command_output(&mut command, COMMAND_DEADLINE).unwrap();
            assert!(
                output.status.success(),
                "{case}:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            println!("passed {case}");
        }
    }
}

fn generate_certificates(directory: &Path, name: &str) -> CertificateDer<'static> {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, format!("Moli {name} test CA"));
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let root_key = KeyPair::generate().unwrap();
    let root = params.self_signed(&root_key).unwrap();
    let root_path = directory.join(format!("{name}.pem"));
    fs::write(&root_path, root.pem()).unwrap();

    let mut params = CertificateParams::new(vec!["fixture.test".to_owned()]).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "fixture.test");
    params.use_authority_key_identifier_extension = true;
    params.not_before = (SystemTime::now() - Duration::from_secs(86400)).into();
    params.not_after = (SystemTime::now() + Duration::from_secs(86400)).into();
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let key = KeyPair::generate().unwrap();
    let certificate = params.signed_by(&key, &root, &root_key).unwrap();
    fs::write(directory.join(format!("{name}.der")), certificate.der()).unwrap();
    fs::write(directory.join(format!("{name}.key")), key.serialize_der()).unwrap();
    root.der().clone()
}

fn create_ca_directory(directory: &Path, name: &str) {
    let root_path = directory.join(format!("{name}.pem"));
    let hash = command_output(
        Command::new("openssl")
            .args(["x509", "-hash", "-noout", "-in"])
            .arg(&root_path),
        COMMAND_DEADLINE,
    )
    .unwrap();
    assert!(hash.status.success());
    let ca_directory = directory.join(name);
    fs::create_dir(&ca_directory).unwrap();
    fs::copy(
        root_path,
        ca_directory.join(format!(
            "{}.0",
            String::from_utf8(hash.stdout).unwrap().trim()
        )),
    )
    .unwrap();
}

struct SystemTrust {
    root: PathBuf,
    fingerprint: String,
}

impl SystemTrust {
    fn install(directory: &Path) -> Self {
        let root = directory.join("trusted.pem");
        let output = command_output(
            Command::new("openssl")
                .args(["x509", "-noout", "-fingerprint", "-sha256", "-in"])
                .arg(&root),
            COMMAND_DEADLINE,
        )
        .unwrap();
        assert!(output.status.success());
        let fingerprint = String::from_utf8(output.stdout)
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .trim()
            .replace(':', "");
        assert_eq!(fingerprint.len(), 64);
        assert!(fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // Admin trust settings enumerate certificates in System.keychain, not
        // the user's keychain search list. Keep the certificate and its trust
        // setting in the same domain; a temporary user keychain is not enough.
        // Construct the cleanup guard before either installation step can fail.
        let trust = Self { root, fingerprint };
        let output = command_output(
            Command::new("sudo")
                .args([
                    "-n",
                    "security",
                    "add-trusted-cert",
                    "-d",
                    "-r",
                    "trustRoot",
                    "-p",
                    "ssl",
                    "-k",
                    SYSTEM_KEYCHAIN,
                ])
                .arg(&trust.root),
            COMMAND_DEADLINE,
        )
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // trustd consumes keychain changes asynchronously. Verify the ambient
        // trust source independently of curl, without supplying an explicit CA.
        let start = Instant::now();
        loop {
            let output = verify_with_security(directory, "fixture.test", None);
            if output.status.success() {
                println!("macOS verified the fixture through the installed system CA");
                break;
            }
            assert!(
                start.elapsed() < DEADLINE,
                "installed test CA is not visible to macOS trust evaluation:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            thread::sleep(Duration::from_millis(100));
        }
        trust
    }
}

impl Drop for SystemTrust {
    fn drop(&mut self) {
        cleanup(
            Command::new("sudo")
                .args(["-n", "security", "remove-trusted-cert", "-d"])
                .arg(&self.root),
        );
        // Delete only this run's randomly generated CA, even if removing its
        // trust setting failed. Never delete or replace the system keychain.
        cleanup(
            Command::new("sudo")
                .args(["-n", "security", "delete-certificate", "-Z"])
                .arg(&self.fingerprint)
                .arg(SYSTEM_KEYCHAIN),
        );
    }
}

fn verify_with_security(directory: &Path, hostname: &str, anchor: Option<&str>) -> Output {
    let mut command = Command::new("security");
    command
        .args(["verify-cert", "-L", "-p", "ssl", "-n", hostname, "-c"])
        .arg(directory.join("trusted.der"));
    if let Some(anchor) = anchor {
        command
            .arg("-r")
            .arg(directory.join(format!("{anchor}.pem")));
    }
    command_output(&mut command, COMMAND_DEADLINE).unwrap()
}

fn cleanup(command: &mut Command) {
    match command_output(command, COMMAND_DEADLINE) {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "cleanup {command:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => eprintln!("cleanup {command:?}: {error}"),
    }
}

fn command_output(command: &mut Command, deadline: Duration) -> io::Result<Output> {
    // Files keep verbose child output from blocking on a full pipe while the
    // parent enforces the deadline, including during panic cleanup.
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let mut child = command.spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= deadline {
            if let Err(error) = child.kill() {
                // `sudo security` runs as root; the runner user cannot kill it
                // directly. Restrict escalation to this still-owned child PID.
                if error.kind() != io::ErrorKind::PermissionDenied
                    || !Command::new("sudo")
                        .args(["-n", "/bin/kill", "-KILL", &child.id().to_string()])
                        .status()?
                        .success()
                {
                    return Err(error);
                }
            }
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{command:?} exceeded {deadline:?}"),
            ));
        }
        thread::sleep(Duration::from_millis(10));
    };
    stdout.rewind()?;
    stderr.rewind()?;
    let mut output = Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stdout.read_to_end(&mut output.stdout)?;
    stderr.read_to_end(&mut output.stderr)?;
    Ok(output)
}

#[derive(Default)]
struct Response {
    body: Vec<u8>,
    debug: String,
}

impl Handler for Response {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        self.body.extend_from_slice(data);
        Ok(data.len())
    }

    fn debug(&mut self, kind: InfoType, data: &[u8]) {
        if matches!(kind, InfoType::Text) {
            self.debug.push_str(&String::from_utf8_lossy(data));
        }
    }
}

fn run_case(case: &str, directory: &Path) {
    let (route, policy) = case.split_once('/').unwrap();
    let certificate = if matches!(policy, "untrusted" | "insecure") {
        "untrusted"
    } else {
        "trusted"
    };
    let (port, server) = server(directory, certificate, route == "wss");
    let host = if policy == "hostname" {
        "wrong.test"
    } else {
        "fixture.test"
    };
    let mut easy = Easy2::new(Response::default());
    easy.timeout(DEADLINE).unwrap();
    easy.verbose(true).unwrap();
    easy.noproxy("").unwrap();
    let mut resolve = List::new();
    resolve.append(&format!("{host}:{port}:127.0.0.1")).unwrap();
    easy.resolve(resolve).unwrap();
    let mut tls = CurlTlsConfig {
        verify: policy != "insecure",
        ..Default::default()
    };
    if policy.starts_with("ca") {
        let ca = if policy.starts_with("ca-untrusted") {
            "untrusted"
        } else {
            "trusted"
        };
        tls.ca_cert = Some(directory.join(format!("{ca}.pem")));
    }
    if route == "proxy" {
        easy.url("http://target.invalid/resource").unwrap();
        easy.proxy(&format!("https://{host}:{port}")).unwrap();
        tls.configure_https_proxy(&mut easy).unwrap();
    } else {
        let scheme = if route == "wss" { "wss" } else { "https" };
        easy.url(&format!("{scheme}://{host}:{port}/resource"))
            .unwrap();
        easy.proxy("").unwrap();
        tls.configure(&mut easy, false).unwrap();
        if route == "wss" {
            easy.ws_connect_only(true).unwrap();
        }
    }
    let result = easy.perform();
    let Response { body, debug } = std::mem::take(easy.get_mut());
    drop(easy);
    let server_result = server.join().expect("TLS fixture panicked");
    if let Err(error) = &server_result {
        eprintln!("{case}: TLS fixture: {error}");
    }
    let failure = policy.contains("untrusted") || policy == "hostname";
    if failure {
        assert_eq!(result.unwrap_err().code(), 60, "{case}: {debug}");
    } else {
        result.unwrap_or_else(|error| panic!("{case}: {error}: {debug}"));
        server_result.unwrap();
        if route != "wss" {
            assert_eq!(body, b"ok");
        }
        if policy != "insecure" {
            let verifier = if policy == "native" {
                "Apple SecTrust"
            } else {
                "OpenSSL"
            };
            assert!(
                debug.contains(&format!("SSL certificate verified via {verifier}.")),
                "{case}: {debug}"
            );
        }
    }
}

fn server_config(directory: &Path, certificate: &str) -> ServerConfig {
    let certificate_der = fs::read(directory.join(format!("{certificate}.der")))
        .unwrap()
        .into();
    let key =
        PrivatePkcs8KeyDer::from(fs::read(directory.join(format!("{certificate}.key"))).unwrap());
    ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certificate_der], key.into())
        .unwrap()
}

fn server(
    directory: &Path,
    certificate: &str,
    websocket: bool,
) -> (u16, thread::JoinHandle<io::Result<()>>) {
    let config = server_config(directory, certificate);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let task = thread::spawn(move || {
        let start = Instant::now();
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && start.elapsed() < DEADLINE =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("TLS fixture accept: {error}"),
            }
        };
        serve_connection(stream, config, websocket)
    });
    (port, task)
}

fn serve_connection(stream: TcpStream, config: ServerConfig, websocket: bool) -> io::Result<()> {
    // Darwin can inherit O_NONBLOCK from the listener. StreamOwned and the
    // synchronous WebSocket handshake need blocking I/O on the accepted socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(DEADLINE))?;
    stream.set_write_timeout(Some(DEADLINE))?;
    let mut tls = StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), stream);
    if websocket {
        let mut socket = tokio_tungstenite::tungstenite::accept(tls)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let _ = socket.close(None);
        return Ok(());
    }
    let mut request = Vec::new();
    let mut byte = [0];
    while request.len() < 16 * 1024 && !request.ends_with(b"\r\n\r\n") {
        tls.read_exact(&mut byte)?;
        request.push(byte[0]);
    }
    tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
}

#[test]
fn fixture_completes_tls_on_an_initially_nonblocking_socket() {
    use rustls::{ClientConfig, ClientConnection, RootCertStore};

    let fixtures = tempfile::tempdir().unwrap();
    let root = generate_certificates(fixtures.path(), "trusted");
    let mut roots = RootCertStore::empty();
    roots.add(root).unwrap();
    let client_config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client.set_read_timeout(Some(DEADLINE)).unwrap();
    client.set_write_timeout(Some(DEADLINE)).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    accepted.set_nonblocking(true).unwrap();
    let server_config = server_config(fixtures.path(), "trusted");
    let server = thread::spawn(move || serve_connection(accepted, server_config, false));
    // The fixture must wait for ClientHello rather than treating WouldBlock as
    // rejection and closing the connection before the client starts TLS.
    thread::sleep(Duration::from_millis(50));
    let mut tls = StreamOwned::new(
        ClientConnection::new(Arc::new(client_config), "fixture.test".try_into().unwrap()).unwrap(),
        client,
    );
    tls.write_all(b"GET / HTTP/1.1\r\nHost: fixture.test\r\n\r\n")
        .unwrap();
    let expected = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
    let mut response = vec![0; expected.len()];
    tls.read_exact(&mut response).unwrap();
    assert_eq!(response, expected);
    server.join().unwrap().unwrap();
}

#[test]
fn fixture_certificates_work_with_explicit_ca_files() {
    let fixtures = tempfile::tempdir().unwrap();
    generate_certificates(fixtures.path(), "trusted");
    generate_certificates(fixtures.path(), "untrusted");
    for route in ["origin", "wss", "proxy"] {
        for policy in ["ca", "ca-untrusted"] {
            run_case(&format!("{route}/{policy}"), fixtures.path());
        }
    }
}

#[cfg(unix)]
#[test]
fn plaintext_http_and_ws_use_the_explicit_ca_for_doh() -> anyhow::Result<()> {
    use moli_curl::{
        CurlMultiJob, CurlMultiRuntime, CurlMultiRuntimeConfig, DnsOverHttps, HostResolveOverrides,
        NetworkAddressPolicy, ProxyRoute,
    };

    // The resolver creates its own handle on a worker. Seed the conflicting
    // environment in a child process before any of its handles are created.
    let fixtures = tempfile::tempdir()?;
    let dir = fixtures.path();
    generate_certificates(dir, "trusted");
    generate_certificates(dir, "untrusted");
    #[cfg(any(target_os = "macos", target_env = "ohos"))]
    let dir = {
        let Some(child_dir) = std::env::var_os("MOLI_DOH_TRUST_FIXTURES") else {
            create_ca_directory(dir, "trusted");
            let output = command_output(
                Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "plaintext_http_and_ws_use_the_explicit_ca_for_doh",
                        "--nocapture",
                    ])
                    .env("MOLI_DOH_TRUST_FIXTURES", dir)
                    .env("SSL_CERT_DIR", dir.join("trusted"))
                    .env_remove("SSL_CERT_FILE"),
                COMMAND_DEADLINE,
            )?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        };
        PathBuf::from(child_dir)
    };
    #[cfg(any(target_os = "macos", target_env = "ohos"))]
    let dir = dir.as_path();

    let (runtime, completions) = CurlMultiRuntime::new(CurlMultiRuntimeConfig::default())?;
    for scheme in ["http", "ws"] {
        for ca in ["trusted", "untrusted"] {
            let (port, resolver) = server(dir, "trusted", false);
            let doh = DnsOverHttps::new(
                format!("https://fixture.test:{port}/dns-query").parse()?,
                None,
            )?;
            let pins = HostResolveOverrides::parse(&[format!("fixture.test:{port}:127.0.0.1")])?;
            let url = url::Url::parse(&format!("{scheme}://target.invalid/"))?;
            let tls = CurlTlsConfig {
                ca_cert: Some(dir.join(format!("{ca}.pem"))),
                verify: false,
                ..Default::default()
            };
            let route = ProxyRoute::Direct.resolve_connection_with_doh(
                &url,
                &pins,
                NetworkAddressPolicy::default(),
                Some((&doh, &tls)),
            )?;
            let mut easy = Easy2::new(Response::default());
            easy.url(url.as_str())?;
            easy.proxy("")?;
            if scheme == "ws" {
                easy.ws_connect_only(true)?;
            }
            runtime
                .http_sender()
                .submit(CurlMultiJob {
                    easy,
                    context: (),
                    origin: None,
                    deadline: Some(Instant::now() + DEADLINE),
                    dns_resolution: route.dns_resolution,
                    priority: 1,
                    label: "DoH trust".into(),
                })
                .expect("submit resolver trust test");
            // The fixture returns an invalid DNS body. Only a verified
            // resolver can receive the HTTP request.
            let error = completions.recv_timeout(DEADLINE)?.result.unwrap_err();
            let received = resolver.join().expect("resolver fixture panicked");
            assert_eq!(
                received.is_ok(),
                ca == "trusted",
                "{scheme}/{ca}: {received:?}"
            );
            assert!(
                error
                    .downcast_ref::<curl::Error>()
                    .is_some_and(curl::Error::is_couldnt_resolve_host),
                "{scheme}/{ca}: {error:#}"
            );
        }
    }
    runtime.shutdown();
    Ok(())
}

#[test]
fn non_ascii_ca_path_works_for_origin_and_https_proxy() {
    #[cfg(windows)]
    assert!(curl::Version::get().feature_unicode());

    let fixtures = tempfile::tempdir().unwrap();
    let directory = fixtures.path().join("中文目录 é 🔒");
    fs::create_dir(&directory).unwrap();
    let certificate = rcgen::generate_simple_self_signed(vec!["fixture.test".to_owned()]).unwrap();
    let ca = directory.join("证书.pem");
    fs::write(&ca, certificate.cert.pem()).unwrap();
    fs::write(directory.join("server.der"), certificate.cert.der()).unwrap();
    fs::write(
        directory.join("server.key"),
        certificate.key_pair.serialize_der(),
    )
    .unwrap();

    let other = rcgen::generate_simple_self_signed(vec!["fixture.test".to_owned()]).unwrap();
    let wrong_ca = directory.join("其它证书.pem");
    fs::write(&wrong_ca, other.cert.pem()).unwrap();
    let missing_ca = directory.join("missing.pem");

    for proxy in [false, true] {
        for (ca_cert, verify, succeeds) in [
            (&ca, true, true),
            (&wrong_ca, true, false),
            (&missing_ca, false, true),
        ] {
            let config = CurlTlsConfig {
                ca_cert: Some(ca_cert.clone()),
                verify,
                ..CurlTlsConfig::default()
            };
            let (port, server) = server(&directory, "server", false);
            let mut easy = Easy2::new(Response::default());
            easy.timeout(DEADLINE).unwrap();
            let endpoint = format!("https://fixture.test:{port}");
            let mut resolve = List::new();
            resolve
                .append(&format!("fixture.test:{port}:127.0.0.1"))
                .unwrap();
            easy.resolve(resolve).unwrap();
            if proxy {
                easy.url("http://target.invalid/resource").unwrap();
                easy.proxy(&endpoint).unwrap();
                easy.noproxy("").unwrap();
                config.configure_https_proxy(&mut easy).unwrap();
            } else {
                easy.url(&endpoint).unwrap();
                easy.proxy("").unwrap();
                config.configure(&mut easy, false).unwrap();
            }

            let result = easy.perform();
            let status = easy.response_code().unwrap();
            let body = std::mem::take(&mut easy.get_mut().body);
            drop(easy);
            let server_result = server.join().unwrap();
            if succeeds {
                result.unwrap_or_else(|error| panic!("proxy={proxy}, CA={ca_cert:?}: {error}"));
                server_result.unwrap();
                assert_eq!(status, 200);
                assert_eq!(body, b"ok");
            } else {
                assert_eq!(
                    result.unwrap_err().code(),
                    curl_sys::CURLE_PEER_FAILED_VERIFICATION,
                    "proxy={proxy}, CA={ca_cert:?}",
                );
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn fixture_certificates_work_with_apple_verifier() {
    let fixtures = tempfile::tempdir().unwrap();
    generate_certificates(fixtures.path(), "trusted");
    generate_certificates(fixtures.path(), "untrusted");
    // Explicit anchors affect this verification only; this test never writes
    // a keychain or changes the machine's trust settings.
    for (anchor, hostname, trusted) in [
        (Some("trusted"), "fixture.test", true),
        (Some("untrusted"), "fixture.test", false),
        (Some("trusted"), "wrong.test", false),
        (None, "fixture.test", false),
    ] {
        let output = verify_with_security(fixtures.path(), hostname, anchor);
        assert_eq!(
            output.status.success(),
            trusted,
            "anchor={anchor:?}, hostname={hostname}:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
#[test]
fn command_deadline_terminates_a_stalled_process() {
    let error =
        command_output(Command::new("sleep").arg("30"), Duration::from_millis(50)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}
