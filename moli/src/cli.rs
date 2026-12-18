use std::{ffi::OsString, num::NonZeroU32, path::PathBuf, str::FromStr};

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
pub use moli_cookie_import::{ChromeCryptoKey, ImportIncludes};
use regex::Regex;

pub const DEFAULT_REDIRECT_WAIT_MS: u64 = 1_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientCertificate {
    path: PathBuf,
    password: Option<String>,
}

impl ClientCertificate {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }
}

impl FromStr for ClientCertificate {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut path = String::new();
        let mut chars = value.chars().peekable();
        while let Some(character) = chars.next() {
            match (character, chars.peek().copied()) {
                ('\\', Some(':' | '"')) => {
                    path.push(chars.next().expect("peeked character should exist"));
                }
                (':', _) => {
                    let password = chars.collect::<String>();
                    return Ok(Self {
                        path: PathBuf::from(path),
                        password: Some(password),
                    });
                }
                _ => path.push(character),
            }
        }
        Ok(Self {
            path: PathBuf::from(path),
            password: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = "moli",
    version,
    about = "A structured-first headless browser engine for AI agents",
    subcommand_required = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Commands {
    /// Fetch a URL and write page content, a screenshot, or a JavaScript result to stdout.
    Fetch(Box<FetchArgs>),
    /// Start a browser automation server for CDP, WebDriver Classic, and WebDriver BiDi.
    Serve(Box<ServeArgs>),
    /// [Beta feature] Import browser session state into a Moli profile.
    Import(Box<ImportArgs>),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[command(group(
    ArgGroup::new("import_sources")
        .required(true)
        .multiple(true)
        .args(["chrome_profile_dir", "firefox_profile_dir", "cookie_jar"])
))]
pub struct ImportArgs {
    /// Destination Moli profile directory.
    #[arg(short = 'P', long, value_name = "PATH")]
    pub profile_dir: PathBuf,

    /// Comma-separated state to import: cookies,storage,indexeddb, or all.
    #[arg(long, value_name = "KINDS", default_value = "all")]
    pub includes: ImportIncludes,

    /// Chrome profile directory (for example, `.../Chrome/Default`).
    #[arg(long, value_name = "PATH")]
    pub chrome_profile_dir: Option<PathBuf>,

    /// Chrome cookie key source: system, or base64:<raw-key>.
    #[arg(long, value_name = "SOURCE", requires = "chrome_profile_dir")]
    pub chrome_crypto_key: Option<ChromeCryptoKey>,

    /// Firefox profile directory (for example, `.../Profiles/name.default-release`).
    #[arg(long, value_name = "PATH")]
    pub firefox_profile_dir: Option<PathBuf>,

    /// Netscape/curl cookie-jar file. May be specified more than once.
    #[arg(long, value_name = "PATH")]
    pub cookie_jar: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct FetchArgs {
    /// Select the fetch output format. When omitted, rendered HTML documents
    /// are serialized and raw responses such as PDFs or videos are written
    /// verbatim. `screenshot` writes a viewport PNG, `screenshot_full` writes a
    /// full-document PNG, and `pdf` writes a paginated PDF with CSS backgrounds
    /// directly to stdout; all three require layout. Dump output is quiet by default; pass
    /// `--log-level` to opt into diagnostic logs.
    #[arg(short, long, value_enum)]
    pub dump: Option<DumpFormat>,

    /// Exit with code 22 if the final main-document HTTP status is >= 400,
    /// suppressing response output and reporting the status to stderr.
    #[arg(long, conflicts_with = "fail_with_body")]
    pub fail: bool,

    /// Exit with code 22 if the final main-document HTTP status is >= 400,
    /// preserving the selected output format and reporting the status to stderr.
    /// Readiness or output errors retain exit code 1 and include the known HTTP status.
    #[arg(long, conflicts_with = "fail")]
    pub fail_with_body: bool,

    /// Evaluate one expression after page readiness. Promises are awaited.
    /// With --dump, discard its value and dump the resulting page state.
    /// Otherwise write strings as text and other serializable values as JSON.
    #[arg(long, value_name = "EXPRESSION", conflicts_with = "eval_file")]
    pub eval: Option<String>,

    /// Read the JavaScript expression from a UTF-8 file, or from stdin when PATH
    /// is `-`. This avoids command-line argument length limits for large or
    /// multiline scripts. Promises are awaited. With --dump, export the
    /// resulting page state instead of the expression value.
    #[arg(long, value_name = "PATH", conflicts_with = "eval")]
    pub eval_file: Option<PathBuf>,

    #[arg(short = 'H', long = "header", value_name = "HEADER", value_parser = parse_request_header_arg)]
    pub headers: Vec<RequestHeaderArg>,

    /// Write final unpartitioned cookies to a Netscape file, or - for stdout.
    #[arg(long, value_name = "FILE", overrides_with = "cookie_jar")]
    pub cookie_jar: Option<String>,

    /// Disable page-authored JavaScript before the Document starts parsing.
    /// Stylesheets still load; automation expressions remain available.
    #[arg(
        long,
        conflicts_with_all = ["document_start_script", "document_start_script_file"]
    )]
    pub disable_js: bool,

    /// Disable page-authored CSS before the Document starts parsing. External
    /// stylesheets and `@import` resources are not fetched; style/link nodes
    /// and style attributes remain in the DOM.
    #[arg(long)]
    pub disable_css: bool,

    /// Size the window in CSS pixels using `WIDTHxHEIGHT` or `WIDTH,HEIGHT`. It sets
    /// `innerWidth`/`innerHeight` and media queries. With --lazy or --realtime
    /// it is also the layout viewport: `screenshot` captures it and `pdf`
    /// scales its width to the paper. Defaults to 1920x1080.
    #[arg(
        long,
        visible_alias = "window-size",
        value_name = "WIDTHxHEIGHT",
        value_parser = parse_viewport_arg
    )]
    pub viewport: Option<ViewportArg>,

    /// Set `devicePixelRatio`. Screenshots are rendered at this many device
    /// pixels per CSS pixel, and pages may choose high-resolution images.
    /// Defaults to 1.
    #[arg(
        long = "force-device-scale-factor",
        value_name = "FACTOR",
        value_parser = parse_device_scale_factor_arg
    )]
    pub device_scale_factor: Option<DeviceScaleFactorArg>,

    #[arg(long)]
    pub with_base: bool,

    #[arg(long)]
    pub with_frames: bool,

    /// Include a structured network trace in JSON output. Requires
    /// `--dump json`.
    #[arg(long, requires = "dump")]
    pub trace_network: bool,

    #[arg(long, requires = "trace_network")]
    pub trace_matched_response_body: bool,

    #[arg(long, value_enum, value_delimiter = ',')]
    pub strip_mode: Vec<StripModeChoice>,

    #[arg(
        long = "wait",
        alias = "wait-until",
        value_name = "WAIT",
        value_enum,
        default_value = "done"
    )]
    pub wait_until: FetchWaitUntil,

    /// Minimum milliseconds from fetch start to allow an executable 3xx-5xx
    /// Document to begin a client-side replacement navigation. Time spent
    /// reaching the selected lifecycle stage counts toward this minimum. A
    /// value of 0 disables additional waiting but still accepts a navigation
    /// already pending when the stage result is inspected. If no replacement
    /// starts in time, the current response is returned with its body.
    /// This only applies to `domcontentloaded`, `load`, and `done` waits.
    #[arg(
        long,
        value_name = "MILLISECONDS",
        default_value_t = DEFAULT_REDIRECT_WAIT_MS
    )]
    pub redirect_wait_ms: u64,

    #[arg(long)]
    pub wait_selector: Option<String>,

    /// Wait until a JavaScript expression is truthy. A function result is
    /// invoked without arguments as the predicate on each polling turn.
    #[arg(long)]
    pub wait_script: Option<String>,

    /// Read the JavaScript wait expression or function predicate from a UTF-8
    /// file, or from stdin when PATH is `-`.
    #[arg(long, value_name = "PATH")]
    pub wait_script_file: Option<String>,

    #[arg(long, default_value_t = 0)]
    pub delay_ms: u64,

    /// Wait for a response whose original or final URL contains this literal
    /// substring.
    #[arg(
        long,
        value_name = "SUBSTRING",
        conflicts_with = "wait_response_url_regex"
    )]
    pub wait_response_url: Option<String>,

    /// Wait for a response whose original or final URL matches this regex.
    #[arg(
        long,
        value_name = "REGEX",
        value_parser = parse_response_url_regex,
        conflicts_with = "wait_response_url"
    )]
    pub wait_response_url_regex: Option<ResponseRegexArg>,

    /// Wait for a response whose body contains this literal substring.
    #[arg(
        long,
        value_name = "SUBSTRING",
        conflicts_with = "wait_response_body_regex"
    )]
    pub wait_response_body: Option<String>,

    /// Wait for a response whose body matches this regex.
    #[arg(
        long,
        value_name = "REGEX",
        value_parser = parse_response_body_regex,
        conflicts_with = "wait_response_body"
    )]
    pub wait_response_body_regex: Option<ResponseRegexArg>,

    /// Wait for a response whose JSON field equals this literal value.
    #[arg(
        long,
        value_name = "PATH=VALUE",
        value_parser = parse_response_json_path_arg,
        conflicts_with = "wait_response_json_regex"
    )]
    pub wait_response_json: Option<ResponseJsonPathArg>,

    /// Wait for a response whose JSON scalar field's textual value matches
    /// this regex.
    #[arg(
        long,
        value_name = "PATH=REGEX",
        value_parser = parse_response_json_path_regex_arg,
        conflicts_with = "wait_response_json"
    )]
    pub wait_response_json_regex: Option<ResponseJsonPathRegexArg>,

    /// Maximum total readiness time in milliseconds. Initial and HTTP-error
    /// replacement navigations, the selected lifecycle stage, response match,
    /// selector, and script waits share one absolute deadline. Network-idle and
    /// DOM-stable return the current page when it expires; idle fails with a
    /// timeout error. Pass `--log-level warn` to see timeout warnings.
    #[arg(
        short,
        long = "timeout-ms",
        aliases = ["timeout", "wait-ms"],
        value_name = "MILLISECONDS",
        default_value_t = 25_000
    )]
    pub timeout: u64,

    #[command(flatten)]
    pub common: CommonArgs,

    #[arg(value_name = "URL")]
    pub url: String,
}

impl FetchArgs {
    pub fn strip_options(&self) -> StripOptions {
        let mut strip = StripOptions::default();

        for mode in &self.strip_mode {
            match mode {
                StripModeChoice::Js => strip.js = true,
                StripModeChoice::Ui => strip.ui = true,
                StripModeChoice::Css => strip.css = true,
                StripModeChoice::Full => {
                    strip.js = true;
                    strip.ui = true;
                    strip.css = true;
                }
            }
        }

        strip
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseJsonPathArg {
    pub path: Vec<String>,
    pub expected: String,
}

fn parse_response_json_path_arg(raw: &str) -> Result<ResponseJsonPathArg, String> {
    let (path, expected) = split_response_json_path_arg(raw, "path=value")?;
    Ok(ResponseJsonPathArg {
        path,
        expected: expected.to_owned(),
    })
}

fn split_response_json_path_arg<'a>(
    raw: &'a str,
    expected_form: &str,
) -> Result<(Vec<String>, &'a str), String> {
    let Some(separator) = raw.find('=') else {
        return Err(format!(
            "response JSON wait must be in '{expected_form}' form"
        ));
    };
    let path = raw[..separator].trim();
    if path.is_empty() {
        return Err("response JSON wait path must not be empty".to_owned());
    }
    let segments = path
        .split('.')
        .map(str::trim)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if segments.iter().any(String::is_empty) {
        return Err("response JSON wait path must not contain empty segments".to_owned());
    }
    Ok((segments, &raw[separator + 1..]))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseJsonPathRegexArg {
    pub path: Vec<String>,
    regex: ResponseRegexArg,
}

impl ResponseJsonPathRegexArg {
    pub(crate) fn regex(&self) -> &Regex {
        self.regex.regex()
    }

    pub fn pattern(&self) -> &str {
        self.regex.pattern()
    }
}

fn parse_response_json_path_regex_arg(raw: &str) -> Result<ResponseJsonPathRegexArg, String> {
    let (path, pattern) = split_response_json_path_arg(raw, "path=regex")?;
    Ok(ResponseJsonPathRegexArg {
        path,
        regex: parse_response_regex(pattern, "--wait-response-json-regex")?,
    })
}

#[derive(Debug, Clone)]
pub struct ResponseRegexArg {
    regex: Regex,
}

impl ResponseRegexArg {
    pub(crate) fn regex(&self) -> &Regex {
        &self.regex
    }

    pub fn pattern(&self) -> &str {
        self.regex.as_str()
    }
}

impl PartialEq for ResponseRegexArg {
    fn eq(&self, other: &Self) -> bool {
        self.regex.as_str() == other.regex.as_str()
    }
}

impl Eq for ResponseRegexArg {}

fn parse_response_url_regex(raw: &str) -> Result<ResponseRegexArg, String> {
    parse_response_regex(raw, "--wait-response-url-regex")
}

fn parse_response_body_regex(raw: &str) -> Result<ResponseRegexArg, String> {
    parse_response_regex(raw, "--wait-response-body-regex")
}

fn parse_response_regex(raw: &str, option: &str) -> Result<ResponseRegexArg, String> {
    Regex::new(raw)
        .map(|regex| ResponseRegexArg { regex })
        .map_err(|error| format!("invalid {option} regex: {error}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHeaderArg {
    pub name: String,
    pub value: String,
}

fn parse_request_header_arg(raw: &str) -> Result<RequestHeaderArg, String> {
    let Some(separator) = raw.find(':') else {
        return Err("header must be in 'Name: Value' form".to_owned());
    };

    let name = raw[..separator].trim();
    if name.is_empty() {
        return Err("header name must not be empty".to_owned());
    }

    let value = raw[separator + 1..].trim_start_matches([' ', '\t']);
    Ok(RequestHeaderArg {
        name: name.to_owned(),
        value: value.to_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportArg {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}

fn parse_viewport_arg(raw: &str) -> Result<ViewportArg, String> {
    let invalid =
        || "viewport must be WIDTHxHEIGHT or WIDTH,HEIGHT with positive integers".to_owned();
    let (width, height) = raw.split_once(['x', ',']).ok_or_else(invalid)?;
    Ok(ViewportArg {
        width: width.parse().map_err(|_| invalid())?,
        height: height.parse().map_err(|_| invalid())?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceScaleFactorArg(f64);

impl DeviceScaleFactorArg {
    pub fn get(self) -> f64 {
        self.0
    }
}

// The parser admits only finite positive values, so equality is total.
impl Eq for DeviceScaleFactorArg {}

fn parse_device_scale_factor_arg(raw: &str) -> Result<DeviceScaleFactorArg, String> {
    // Layout and paint use the factor as f32, so it must survive that cast.
    match raw.parse::<f64>() {
        Ok(factor) if (factor as f32).is_finite() && factor as f32 > 0.0 => {
            Ok(DeviceScaleFactorArg(factor))
        }
        _ => Err("device scale factor must be a finite number greater than zero".to_owned()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ServeArgs {
    /// Write final unpartitioned cookies on graceful shutdown to a Netscape file,
    /// or - for stdout. Signal-driven termination does not export cookies.
    #[arg(long, value_name = "FILE", overrides_with = "cookie_jar")]
    pub cookie_jar: Option<String>,

    /// Enable debugger pauses. By default, debugger statements and breakpoints do not pause execution.
    #[arg(long)]
    pub debugger: bool,

    /// Expose the browser process command line through CDP.
    #[arg(long)]
    pub enable_automation: bool,

    /// Serve one CDP session over inherited pipes instead of a TCP listener,
    /// matching Chromium's `--remote-debugging-pipe`: the client writes
    /// NUL-terminated JSON messages to file descriptor 3 and reads replies from
    /// file descriptor 4. The server stops at EOF on descriptor 3 or on
    /// `Browser.close`.
    #[cfg(unix)]
    #[arg(long, conflicts_with_all = ["host", "port"])]
    pub remote_debugging_pipe: bool,

    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,

    #[arg(short, long, default_value_t = 9222)]
    pub port: u16,

    #[arg(short, long, default_value_t = 10)]
    pub timeout: u32,

    /// Allow browser requests from these origins (comma-separated, repeatable).
    /// Requests without Origin and same-origin requests are allowed by default;
    /// other origins are rejected. '*' allows all origins.
    #[arg(long, value_name = "ORIGINS", value_delimiter = ',')]
    pub remote_allow_origins: Vec<String>,

    /// Set the screencast interval in milliseconds (default: 1000).
    /// Requires --lazy or --realtime.
    #[arg(
        long = "screencast-interval-ms",
        alias = "screencast-interval",
        value_name = "MILLISECONDS",
        value_parser = clap::value_parser!(u32).range(1..),
        requires = "real_layout"
    )]
    pub screencast_interval: Option<u32>,

    #[command(flatten)]
    pub common: CommonArgs,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Args)]
#[command(group(ArgGroup::new("real_layout").args(["lazy", "realtime"]).multiple(true)))]
pub struct CommonArgs {
    /// Disable same-origin access checks, CORS and ORB for this browser instance.
    /// CSP, CORP, TLS verification and credentials policies remain enforced.
    #[arg(long)]
    pub disable_web_security: bool,

    #[arg(long)]
    pub insecure_disable_tls_host_verification: bool,

    /// Use this PEM file as the CA certificate bundle for HTTPS server
    /// verification.
    #[arg(long, value_name = "PATH")]
    pub ca_cert: Option<PathBuf>,

    /// Use this PEM, DER, or PKCS#12 certificate for HTTPS client authentication.
    /// PEM may contain both the certificate and its private key. Use
    /// `--client-key` when the private key is stored separately. `.p12` and
    /// `.pfx` files are treated as PKCS#12 identities.
    #[arg(long, value_name = "CERTIFICATE[:PASSWORD]")]
    pub client_cert: Option<ClientCertificate>,

    /// Use this PEM private key for HTTPS client-certificate authentication.
    #[arg(long, value_name = "PATH", requires = "client_cert")]
    pub client_key: Option<PathBuf>,

    /// Refuse a `fetch` whose URL the origin's `/robots.txt` disallows for the
    /// configured user agent. An unreachable `robots.txt` (5xx or a transport
    /// failure) disallows the whole origin, per RFC 9309. Subresources and
    /// `serve` navigations are not checked.
    #[arg(long)]
    pub obey_robots: bool,

    /// Route HTTP(S) and WebSocket traffic through an HTTP, HTTPS, SOCKS5, or
    /// SOCKS4 proxy. SOCKS targets always use proxy-side DNS; `socks` is a
    /// SOCKS5 alias, while `socks5h` and `socks4a` remain accepted. Moli
    /// resolves and pins the proxy endpoint; the proxy is responsible for
    /// resolving and filtering request target hostnames.
    #[arg(long, value_name = "URL")]
    pub http_proxy: Option<String>,

    /// Comma-separated hostnames, domains, IP addresses, or CIDRs that bypass
    /// the proxy. Port suffixes are not supported; IPv6 entries omit brackets.
    /// A single `*` as the entire value bypasses all hosts; `*` inside a list
    /// does not act as a wildcard. Also applies to `no_proxy` / `NO_PROXY`.
    #[arg(long)]
    pub http_no_proxy: Option<String>,

    /// Permanently map a directly connected origin or proxy endpoint to an IP.
    /// Target mappings are rejected when a remote-DNS proxy would ignore them.
    #[arg(long = "http-host-resolve", value_name = "HOST:PORT:ADDR")]
    pub http_host_resolve: Vec<String>,

    /// Resolve direct HTTP(S) and WebSocket hostnames over HTTPS. The resolver
    /// itself uses system DNS unless pinned with --http-host-resolve.
    /// Network address restrictions apply to both the resolver and the destination.
    #[arg(long, value_name = "HTTPS_URL")]
    pub doh_url: Option<url::Url>,

    /// Use TLS Encrypted Client Hello with --doh-url. Defaults to true on Unix
    /// and false on Windows. Use hard to require ECH on direct TLS connections.
    #[arg(long, value_name = "false|true|hard", requires = "doh_url")]
    pub ech: Option<moli_fetch::EchMode>,

    #[arg(long)]
    pub proxy_bearer_token: Option<String>,

    #[arg(long)]
    pub http_max_concurrent: Option<NonZeroU32>,

    /// Limit active fetch-runtime transfers per origin.
    ///
    /// This is a scheduler limit, not libcurl's per-host connection-pool cap.
    /// Use `--http-max-host-connections` to change the HTTP/1-style transport
    /// connection cap.
    #[arg(long)]
    pub http_max_host_open: Option<NonZeroU32>,

    /// Limit shared HTTP and WebSocket connections per host/group.
    ///
    /// Defaults to 6 to match Chromium's normal HTTP/1 socket-pool shape. This
    /// does not limit HTTP/2 streams; use `--http2-max-concurrent-streams` for
    /// that.
    #[arg(long)]
    pub http_max_host_connections: Option<u8>,

    /// Limit total HTTP and WebSocket connections across all hosts.
    #[arg(long)]
    pub http_max_total_connections: Option<u16>,

    /// Limit concurrent HTTP/2 streams.
    #[arg(long)]
    pub http2_max_concurrent_streams: Option<u16>,

    /// Override the HTTP connect timeout in milliseconds for every request.
    ///
    /// Without an override, top-level navigations retain the transport default
    /// and browser subresources use a 10-second connect timeout.
    #[arg(
        long,
        visible_alias = "http-connect-timeout-ms",
        value_name = "MILLISECONDS"
    )]
    pub http_connect_timeout: Option<u32>,

    /// Maximum time for an HTTP transfer in milliseconds. Defaults to 0.
    ///
    /// Zero disables the transfer deadline.
    #[arg(long, visible_alias = "http-timeout-ms", value_name = "MILLISECONDS")]
    pub http_timeout: Option<u32>,

    #[arg(long)]
    pub http_max_response_size: Option<usize>,

    /// Store the HTTP cache in this directory. Defaults to the profile's cache
    /// directory or a temporary directory removed when the browser context closes.
    /// Use a separate directory for each concurrently running process.
    #[arg(long)]
    pub http_cache_dir: Option<String>,

    /// Persist browser storage here and keep temporary browser files in a private subdirectory.
    /// Without a profile, use temporary storage for the entire browser context.
    #[arg(short = 'P', long)]
    pub profile_dir: Option<String>,

    #[arg(long)]
    pub image: bool,

    #[arg(long)]
    pub font: bool,

    #[arg(long)]
    pub audio: bool,

    #[arg(long)]
    pub video: bool,

    #[arg(long)]
    pub media: bool,

    #[arg(long)]
    pub text_track: bool,

    /// Fetch every optional image, font, audio, video, media, and text-track
    /// resource family.
    #[arg(
        short,
        long,
        env = "MOLI_RESOURCE",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub resource: bool,

    #[arg(long)]
    pub disable_subframes: bool,

    /// Use deterministic compatibility geometry, the default for fetch and serve.
    /// Conflicts with --lazy and --realtime.
    #[arg(long)]
    pub mock: bool,

    /// Enable lazy layout for on-demand geometry and screenshots.
    /// Native scrollbars are hidden unless --scrollbars or MOLI_SCROLLBARS is enabled.
    /// With `fetch --eval` or `--eval-file`, refresh layout once before running
    /// the script so geometry APIs can read it. Script mutations do not refresh it.
    #[arg(
        short,
        long,
        alias = "layout",
        env = "MOLI_LAYOUT",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub lazy: bool,

    /// Experimental: maintain current geometry and run rendering callbacks
    /// without requiring screenshots. Takes precedence over --lazy.
    /// Screenshots remain demand-driven; optional resources still require
    /// --resource or individual flags such as --image and --font.
    #[arg(
        long,
        env = "MOLI_REALTIME",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub realtime: bool,

    /// Show native scrollbars. Requires --lazy or --realtime.
    #[arg(
        long,
        env = "MOLI_SCROLLBARS",
        value_parser = clap::builder::BoolishValueParser::new(),
        requires_if("true", "real_layout")
    )]
    pub scrollbars: bool,

    /// Send Cookie header data or load a cookie file. Use - for stdin. May be repeated.
    /// Use --cookie-jar to explicitly select an output, including overwriting an input file.
    /// In serve mode, literal data defaults to the first HTTP(S) top-level navigation host.
    #[arg(
        long = "cookie",
        visible_alias = "cookie-file",
        value_name = "DATA|FILE"
    )]
    pub cookie_file: Vec<String>,

    #[arg(long)]
    pub document_start_script: Vec<String>,

    #[arg(long)]
    pub document_start_script_file: Vec<String>,

    /// Block private addresses for directly connected request targets.
    /// Proxy-resolved targets are outside this client-side policy.
    #[arg(
        long,
        env = "MOLI_BLOCK_PRIVATE_NETWORKS",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub block_private_networks: bool,

    /// Block file URLs and automation-selected host paths.
    /// Also enabled by MOLI_BLOCK_HOST_FILE_ACCESS=1.
    #[arg(long)]
    pub block_host_file_access: bool,

    /// Block CIDRs for directly connected request targets. Proxy-resolved
    /// targets must be filtered by the configured proxy.
    #[arg(long)]
    pub block_cidrs: Option<String>,

    #[arg(short = 'L', long, value_enum)]
    pub log_level: Option<LogLevel>,

    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    pub log_filter_scopes: Option<String>,

    #[arg(short = 'A', long, conflicts_with = "user_agent_suffix")]
    pub user_agent: Option<String>,

    #[arg(long, conflicts_with = "user_agent")]
    pub user_agent_suffix: Option<String>,

    /// Set the browser's ordered language preferences, such as `zh-CN,en-US`.
    ///
    /// Navigator uses the list as given. HTTP requests add base languages and
    /// preference weights. Defaults to the host display language or locale,
    /// falling back to `en-US,en`.
    /// `--accept-language` is an alias; weights are generated, not accepted.
    /// When omitted, `--locale` supplies the list.
    #[arg(
        long = "accept-lang",
        visible_alias = "accept-language",
        value_name = "LANGUAGES",
        env = "MOLI_ACCEPT_LANGUAGE",
        value_delimiter = ',',
        value_parser = clap::builder::NonEmptyStringValueParser::new()
    )]
    pub accept_language: Vec<String>,

    /// Time zone every page and worker uses from launch, such as
    /// `Asia/Hong_Kong`. A CDP `Emulation.setTimezoneOverride` wins while set;
    /// clearing it returns to this zone. Defaults to the host zone.
    #[arg(long, value_name = "IANA_ID", env = "MOLI_TIMEZONE")]
    pub timezone: Option<String>,

    /// BCP 47 locale for Intl and Date formatting from launch, such as `zh-HK`.
    /// Also sets navigator.languages and Accept-Language unless
    /// `--accept-lang` is given. CDP `Emulation.setLocaleOverride` wins while set.
    #[arg(long, value_name = "BCP47", env = "MOLI_LOCALE")]
    pub locale: Option<String>,

    /// Position navigator.geolocation reports from launch, in degrees and
    /// meters. CDP `Emulation.setGeolocationOverride` wins while set; clearing
    /// it returns to this position. Defaults to no position source.
    #[arg(
        long,
        value_name = "LAT,LON[,ACCURACY]",
        env = "MOLI_GEOLOCATION",
        allow_hyphen_values = true
    )]
    pub geolocation: Option<String>,

    /// Unencrypted PKCS#8 Ed25519 private key used for Web Bot Auth signatures.
    #[arg(long, value_name = "PATH", requires = "web_bot_auth_domain")]
    pub web_bot_auth_key_file: Option<String>,

    /// Assert the RFC 7638 JWK thumbprint derived from the Web Bot Auth key.
    #[arg(long, value_name = "THUMBPRINT", requires = "web_bot_auth_key_file")]
    pub web_bot_auth_keyid: Option<String>,

    /// Operator domain publishing /.well-known/http-message-signatures-directory.
    #[arg(long, value_name = "DOMAIN", requires = "web_bot_auth_key_file")]
    pub web_bot_auth_domain: Option<String>,

    /// Signature-Agent wire format. Cloudflare compatibility is the default.
    #[arg(
        long,
        value_enum,
        default_value = "cloudflare",
        requires = "web_bot_auth_key_file"
    )]
    pub web_bot_auth_profile: WebBotAuthProfileChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum WebBotAuthProfileChoice {
    #[default]
    Cloudflare,
    #[value(name = "ietf-01")]
    IetfDraft01,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StripOptions {
    pub js: bool,
    pub ui: bool,
    pub css: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "lower")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevel {
    pub fn as_tracing_filter(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error | Self::Fatal => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum DumpFormat {
    // Stable machine-readable output for scrapling-style integrations.
    Json,
    Html,
    #[value(alias = "md")]
    Markdown,
    #[value(alias = "png")]
    Screenshot,
    #[value(alias = "png_full")]
    ScreenshotFull,
    Pdf,
    #[value(alias = "semtree")]
    SemanticTree,
    #[value(alias = "semtree_text")]
    SemanticTreeText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum StripModeChoice {
    Js,
    Ui,
    Css,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "lower")]
pub enum FetchWaitUntil {
    #[value(alias = "dcl")]
    DomContentLoaded,
    Load,
    NetworkIdle,
    DomStable,
    /// Wait for initial page async work and callbacks to finish. Active
    /// intervals, Workers, WebSockets and receiving MessagePorts keep the wait
    /// pending. Later script and delay options do not repeat this wait.
    Idle,
    Done,
}

pub fn normalize_args_for_compat<I, T>(itr: I) -> Vec<OsString>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut args: Vec<OsString> = itr.into_iter().map(Into::into).collect();

    if args.is_empty() {
        args.push(OsString::from("moli"));
    }

    if let Some(inferred_command) = infer_command(args.get(1)) {
        args.insert(1, OsString::from(inferred_command));
    }

    normalize_dump_flag(&mut args);
    args
}

fn infer_command(next: Option<&OsString>) -> Option<&'static str> {
    let Some(next) = next else {
        return Some("serve");
    };
    let next = next.to_string_lossy();

    if next.starts_with("http://") || next.starts_with("https://") {
        return Some("fetch");
    }

    None
}

fn normalize_dump_flag(args: &mut Vec<OsString>) {
    let Some(index) = args.iter().position(|arg| arg == "--dump" || arg == "-d") else {
        return;
    };

    let next = args
        .get(index + 1)
        .map(|arg| arg.to_string_lossy().into_owned());
    let next_is_valid_dump_mode = next
        .as_deref()
        .is_some_and(|candidate| DumpFormat::from_str(candidate, false).is_ok());

    if !next_is_valid_dump_mode {
        args.insert(index + 1, OsString::from("html"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_uses_the_public_product_description() {
        let help = Cli::try_parse_from(["moli", "--help"])
            .unwrap_err()
            .to_string();

        assert!(help.contains("A structured-first headless browser engine for AI agents"));
        assert!(!help.contains("scaffold"));
    }

    #[test]
    fn parses_delay_ms_with_explicit_fetch_command() {
        let args = normalize_args_for_compat([
            "moli",
            "fetch",
            "--delay-ms",
            "250",
            "https://example.test/",
        ]);
        let cli = Cli::parse_from(args);

        match cli.command {
            Commands::Fetch(args) => assert_eq!(args.delay_ms, 250),
            other => panic!("expected fetch command, got {other:?}"),
        }
    }

    #[test]
    fn fetch_defaults_keep_the_done_stage_and_one_second_redirect_window() {
        let cli = Cli::parse_from(["moli", "fetch", "https://example.test/"]);
        let Commands::Fetch(args) = cli.command else {
            panic!("expected fetch command");
        };
        assert!(matches!(args.wait_until, FetchWaitUntil::Done));
        assert_eq!(args.redirect_wait_ms, 1_000);
    }

    #[test]
    fn parses_redirect_wait_ms_with_explicit_fetch_command() {
        let args = normalize_args_for_compat([
            "moli",
            "fetch",
            "--redirect-wait-ms=1500",
            "https://example.test/",
        ]);
        let cli = Cli::parse_from(args);

        match cli.command {
            Commands::Fetch(args) => assert_eq!(args.redirect_wait_ms, 1_500),
            other => panic!("expected fetch command, got {other:?}"),
        }
    }

    #[test]
    fn fetch_help_exposes_only_redirect_wait_ms() {
        let help = Cli::try_parse_from(["moli", "fetch", "--help"])
            .unwrap_err()
            .to_string();

        assert!(help.contains("--redirect-wait-ms <MILLISECONDS>"));
        assert!(!help.contains("--redirect-time"));
        assert!(help.contains("Minimum milliseconds from fetch start"));
        assert!(help.contains("executable 3xx-5xx"));
        assert!(help.contains("Maximum total readiness time in milliseconds"));
        assert!(help.contains("response match, selector, and script waits share one absolute"));
    }

    #[test]
    fn timeout_help_uses_milliseconds_only_for_fetch() {
        let fetch_help = Cli::try_parse_from(["moli", "fetch", "--help"])
            .unwrap_err()
            .to_string();
        assert!(fetch_help.contains("-t, --timeout-ms <MILLISECONDS>"));
        assert!(!fetch_help.contains("--timeout <"));
        assert!(!fetch_help.contains("--wait-ms"));

        let serve_help = Cli::try_parse_from(["moli", "serve", "--help"])
            .unwrap_err()
            .to_string();
        assert!(serve_help.contains("-t, --timeout <TIMEOUT>"));
        assert!(!serve_help.contains("--timeout-ms"));
    }

    #[test]
    fn layout_help_shows_mock_lazy_and_realtime() {
        for command in ["fetch", "serve"] {
            let help = Cli::try_parse_from(["moli", command, "--help"])
                .unwrap_err()
                .to_string();
            assert!(help.contains("--mock"));
            assert!(help.contains("-l, --lazy"));
            assert!(help.contains("--realtime"));
            assert!(!help.contains("--layout"));
        }
    }

    #[test]
    fn fetch_help_labels_literal_and_regex_response_waits() {
        let help = Cli::try_parse_from(["moli", "fetch", "--help"])
            .unwrap_err()
            .to_string();

        assert!(help.contains("--wait-response-url <SUBSTRING>"));
        assert!(help.contains("--wait-response-url-regex <REGEX>"));
        assert!(help.contains("--wait-response-body <SUBSTRING>"));
        assert!(help.contains("--wait-response-body-regex <REGEX>"));
        assert!(help.contains("--wait-response-json <PATH=VALUE>"));
        assert!(help.contains("--wait-response-json-regex <PATH=REGEX>"));
    }

    #[test]
    fn parses_port_equals_with_explicit_serve_command() {
        let args = normalize_args_for_compat(["moli", "serve", "--port=0"]);
        let cli = Cli::parse_from(args);

        match cli.command {
            Commands::Serve(args) => assert_eq!(args.port, 0),
            other => panic!("expected serve command, got {other:?}"),
        }
    }

    #[test]
    fn tls_credentials_are_shared_by_fetch_and_serve() {
        for command in ["fetch", "serve"] {
            let mut args = vec![
                "moli",
                command,
                "--ca-cert",
                "ca.pem",
                "--client-cert",
                "client.pem:secret",
                "--client-key",
                "client-key.pem",
            ];
            if command == "fetch" {
                args.push("https://example.test/");
            }
            let cli = Cli::parse_from(args);
            let common = match cli.command {
                Commands::Fetch(args) => args.common,
                Commands::Serve(args) => args.common,
                Commands::Import(_) => unreachable!("test only parses fetch and serve"),
            };
            assert_eq!(common.ca_cert, Some(PathBuf::from("ca.pem")));
            let certificate = common.client_cert.expect("client certificate");
            assert_eq!(certificate.path(), std::path::Path::new("client.pem"));
            assert_eq!(certificate.password(), Some("secret"));
            assert_eq!(common.client_key, Some(PathBuf::from("client-key.pem")));
        }
    }

    #[test]
    fn parses_import_sources_includes_and_explicit_key() {
        let cli = Cli::parse_from([
            "moli",
            "import",
            "--chrome-profile-dir",
            "/tmp/chrome/Default",
            "--profile-dir",
            "/tmp/moli",
            "--includes",
            "cookies,storage",
            "--chrome-crypto-key",
            "base64:YWJjZA==",
        ]);
        let Commands::Import(args) = cli.command else {
            panic!("expected import command");
        };
        assert!(args.includes.contains(ImportIncludes::COOKIES));
        assert!(args.includes.contains(ImportIncludes::STORAGE));
        assert!(!args.includes.contains(ImportIncludes::INDEXED_DB));
        assert_eq!(
            args.chrome_crypto_key,
            Some(ChromeCryptoKey::Base64("YWJjZA==".into()))
        );
    }

    #[test]
    fn import_defaults_to_all_and_requires_a_source() {
        let cli = Cli::parse_from([
            "moli",
            "import",
            "--profile-dir",
            "/tmp/moli",
            "--cookie-jar",
            "/tmp/cookies.txt",
        ]);
        let Commands::Import(args) = cli.command else {
            panic!("expected import command");
        };
        assert!(args.includes.contains(ImportIncludes::COOKIES));
        assert!(args.includes.contains(ImportIncludes::STORAGE));

        assert!(Cli::try_parse_from(["moli", "import", "--profile-dir", "/tmp/moli"]).is_err());
    }

    #[test]
    fn client_certificate_can_contain_its_key_but_key_requires_certificate() {
        let combined = Cli::try_parse_from([
            "moli",
            "fetch",
            "--client-cert",
            "combined.pem",
            "https://example.test/",
        ]);
        assert!(combined.is_ok(), "a combined client PEM should be accepted");

        let key_only = Cli::try_parse_from([
            "moli",
            "fetch",
            "--client-key",
            "client-key.pem",
            "https://example.test/",
        ]);
        assert!(
            key_only.is_err(),
            "a private key without a certificate parsed"
        );
    }

    #[test]
    fn client_certificate_uses_curl_style_password_and_colon_escaping() {
        let certificate = ClientCertificate::from_str(r"identity\:archive.p12:secret:tail")
            .expect("client certificate should parse");
        assert_eq!(
            certificate.path(),
            std::path::Path::new("identity:archive.p12")
        );
        assert_eq!(certificate.password(), Some("secret:tail"));
    }

    #[test]
    fn short_flags_do_not_collide() {
        // clap panics on a duplicate short within one command. `CommonArgs` is
        // flattened into both subcommands, so this is the only check that
        // covers each union rather than each struct in isolation.
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn help_is_still_reachable_as_dash_h() {
        for command in [
            ["moli", "fetch", "-h"].as_slice(),
            ["moli", "serve", "-h"].as_slice(),
        ] {
            let rendered = Cli::try_parse_from(command.iter().copied())
                .expect_err("-h must render help rather than parse")
                .to_string();
            assert!(rendered.contains("Usage:"), "{command:?} -> {rendered}");
        }
    }

    #[test]
    fn short_flags_match_their_long_spelling() {
        let long = Cli::parse_from([
            "moli",
            "fetch",
            "--dump",
            "markdown",
            "--wait-until",
            "load",
            "--wait-selector",
            "main",
            "--timeout-ms",
            "5000",
            "--layout",
            "--image",
            "--font",
            "--cookie",
            "jar.txt",
            "--cookie-jar",
            "final-jar.txt",
            "--profile-dir",
            "/tmp/p",
            "--user-agent",
            "Bot/1.0",
            "--log-level",
            "debug",
            "https://example.test/",
        ]);
        let short = Cli::parse_from([
            "moli",
            "fetch",
            "-d",
            "markdown",
            "--wait-until",
            "load",
            "--wait-selector",
            "main",
            "-t",
            "5000",
            "-l",
            "--image",
            "--font",
            "--cookie-file",
            "jar.txt",
            "--cookie-jar",
            "final-jar.txt",
            "-P",
            "/tmp/p",
            "-A",
            "Bot/1.0",
            "-L",
            "debug",
            "https://example.test/",
        ]);

        assert_eq!(long, short);
    }

    #[test]
    fn serve_short_flags_match_their_long_spelling() {
        let long = Cli::parse_from([
            "moli",
            "serve",
            "--port",
            "9333",
            "--timeout",
            "30",
            "--layout",
            "--resource",
        ]);
        let short = Cli::parse_from(["moli", "serve", "-p", "9333", "-t", "30", "-l", "-r"]);

        assert_eq!(long, short);
    }

    #[test]
    fn boolean_short_flags_can_be_grouped() {
        let grouped = Cli::parse_from(["moli", "serve", "-lr"]);
        let separate = Cli::parse_from(["moli", "serve", "--lazy", "--resource"]);
        assert_eq!(grouped, separate);

        match grouped.command {
            Commands::Serve(args) => {
                assert!(args.common.lazy);
                assert!(args.common.resource);
            }
            other => panic!("expected serve command, got {other:?}"),
        }
    }

    #[test]
    fn removed_short_flags_are_rejected() {
        for arguments in [
            ["moli", "fetch", "-n", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-w", "load", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-s", "main", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-i", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-f", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-a", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-v", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-m", "https://example.test/"].as_slice(),
            ["moli", "fetch", "-T", "https://example.test/"].as_slice(),
        ] {
            assert!(
                Cli::try_parse_from(arguments.iter().copied()).is_err(),
                "removed short flag parsed successfully: {arguments:?}"
            );
        }
    }

    #[test]
    fn short_dump_defaults_its_value_with_explicit_fetch_command() {
        let args = normalize_args_for_compat(["moli", "fetch", "-d", "https://example.test/"]);
        let cli = Cli::parse_from(args);

        match cli.command {
            // A bare `--dump` defaults to html; `-d` must do the same.
            Commands::Fetch(args) => assert_eq!(args.dump, Some(DumpFormat::Html)),
            other => panic!("expected fetch command, got {other:?}"),
        }
    }

    #[test]
    fn flags_do_not_infer_subcommands() {
        for arguments in [
            ["moli", "--dump", "html", "https://example.test/"].as_slice(),
            ["moli", "-d", "html", "https://example.test/"].as_slice(),
            ["moli", "--port=0"].as_slice(),
            ["moli", "-p", "0"].as_slice(),
            ["moli", "--layout"].as_slice(),
        ] {
            let error = Cli::try_parse_from(normalize_args_for_compat(arguments.iter().copied()))
                .expect_err("a flag must not infer a subcommand");
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::UnknownArgument,
                "unexpected parse result for {arguments:?}"
            );
        }
    }
}
