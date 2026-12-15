use anyhow::{Context, Result, bail};
use cidr::AnyIpCidr;
use clap::builder::{BoolishValueParser, TypedValueParser};
use moli_core::{
    LayoutPolicy, OptionalResourceFetchMask,
    page::{SubresourceJsonPathEquals, SubresourceJsonPathRegex, SubresourceResponseWaitCriteria},
    protocol_types::ViewportSurface,
    runtime::BrowserConfig,
};
use moli_fetch::{FetchConfig, LocalFilePolicy, WebBotAuthProfile, WebBotAuthSigner};
use moli_system_locale::system_languages;
use std::path::PathBuf;
use std::str::FromStr;

use crate::cli::{Cli, Commands, CommonArgs, DumpFormat, StripOptions, WebBotAuthProfileChoice};
use crate::network_trace::NetworkTraceConfigSummary;

pub use moli_protocol_server::ServerConfig;
use moli_webapi::webgl::{CHROME_MACOS_METAL, CHROME_WINDOWS_D3D11, WebGlProfile};

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub log_filter: String,
    pub browser: BrowserConfig,
    pub server: ServerConfig,
    pub fetch: FetchCommandConfig,
    /// `None` keeps the built-in default WebGL identity.
    pub webgl_profile: Option<WebGlProfile>,
}

impl AppConfig {
    pub fn from_cli(cli: &Cli) -> Result<Self> {
        let mut config = Self::default();

        match &cli.command {
            Commands::Fetch(args) => {
                if (args.eval.is_some() || args.eval_file.is_some())
                    && args.dump.is_none()
                    && (args.with_base || args.with_frames || !args.strip_mode.is_empty())
                {
                    bail!("page output options with --eval or --eval-file require --dump");
                }
                if args.trace_network && args.dump != Some(DumpFormat::Json) {
                    bail!("--trace-network requires --dump json");
                }
                apply_common_args(&mut config, &args.common)?;
                if args.common.log_level.is_none() {
                    config.log_filter = "off".to_owned();
                }
                config.fetch.request_headers = args
                    .headers
                    .iter()
                    .map(|header| (header.name.clone(), header.value.clone()))
                    .collect();
                config
                    .browser
                    .set_script_execution_disabled(args.disable_js);
                config.browser.set_author_styles_disabled(args.disable_css);
                if args.viewport.is_some() || args.device_scale_factor.is_some() {
                    let mut surface = ViewportSurface::default();
                    if let Some(viewport) = args.viewport {
                        surface.inner_width = viewport.width.get();
                        surface.inner_height = viewport.height.get();
                        surface.outer_width = viewport.width.get();
                        surface.outer_height = viewport.height.get();
                    }
                    if let Some(factor) = args.device_scale_factor {
                        surface.device_pixel_ratio = factor.get();
                    }
                    config.browser.set_viewport_surface(Some(surface));
                }
                config.fetch.dump_mode = args.dump;
                config.fetch.strip = args.strip_options();
                config.fetch.with_base = args.with_base;
                config.fetch.with_frames = args.with_frames;
                config.fetch.trace_network = args.trace_network;
                config.fetch.trace_matched_response_body = args.trace_matched_response_body;
                let response_wait = response_wait_criteria_from_args(args);
                if !response_wait.is_empty() {
                    config.fetch.response_wait = Some(response_wait);
                }
            }
            Commands::Serve(args) => {
                apply_common_args(&mut config, &args.common)?;
                config.browser.set_debugger_enabled(args.debugger);
                config.server.enable_automation = args.enable_automation;
                config.server.host = args.host.clone();
                config.server.port = args.port;
                config.server.timeout_secs = args.timeout;
                config.server.remote_allow_origins = args.remote_allow_origins.clone();
                if let Some(interval_ms) = args.screencast_interval {
                    if !config.browser.layout_policy().uses_real_layout() {
                        bail!(
                            "--screencast-interval-ms requires --lazy or --realtime (MOLI_LAYOUT=true or MOLI_REALTIME=true)"
                        );
                    }
                    config.server.screencast_interval_ms = interval_ms;
                }
            }
            Commands::Import(_) => {}
        }

        Ok(config)
    }

    pub fn document_start_scripts(&self) -> &[String] {
        self.browser.document_start_scripts()
    }

    pub fn add_document_start_script(&mut self, source: impl Into<String>) {
        self.browser.add_document_start_script(source);
    }

    pub fn with_document_start_script(mut self, source: impl Into<String>) -> Self {
        self.add_document_start_script(source);
        self
    }
}

fn block_host_file_access_from_env() -> Result<bool> {
    let Some(value) = std::env::var_os("MOLI_BLOCK_HOST_FILE_ACCESS") else {
        return Ok(false);
    };
    BoolishValueParser::new()
        .parse_ref(&clap::Command::new("moli"), None, &value)
        .context("Invalid value for MOLI_BLOCK_HOST_FILE_ACCESS")
}

fn apply_common_args(config: &mut AppConfig, common: &CommonArgs) -> Result<()> {
    let block_host_file_access =
        block_host_file_access_from_env()? || common.block_host_file_access;
    let local_file_policy = if block_host_file_access {
        LocalFilePolicy::BlockHostFileAccess
    } else {
        LocalFilePolicy::BrowserCompatible
    };
    config
        .browser
        .fetch_mut()
        .set_local_file_policy(local_file_policy);
    config
        .browser
        .set_web_security_disabled(common.disable_web_security);
    let layout_policy = if common.realtime {
        LayoutPolicy::Realtime
    } else if common.lazy {
        LayoutPolicy::Lazy
    } else {
        LayoutPolicy::Mock
    };
    if common.mock && layout_policy.uses_real_layout() {
        bail!(
            "--mock cannot be combined with --lazy or --realtime (including MOLI_LAYOUT=true or MOLI_REALTIME=true)"
        );
    }
    if common.scrollbars && !layout_policy.uses_real_layout() {
        bail!(
            "--scrollbars requires --lazy or --realtime (MOLI_LAYOUT=true or MOLI_REALTIME=true)"
        );
    }

    config.webgl_profile = webgl_profile_from_args(common)?;

    if let Some(log_level) = common.log_level {
        config.log_filter = log_level.as_tracing_filter().to_owned();
    }

    if let Some(user_agent) = &common.user_agent {
        config
            .browser
            .fetch_mut()
            .set_user_agent(user_agent.clone());
    } else if let Some(user_agent_suffix) = &common.user_agent_suffix {
        config
            .browser
            .fetch_mut()
            .set_user_agent_suffix(user_agent_suffix);
    }

    let languages = if common.accept_language.is_empty() {
        system_languages()
    } else {
        Some(common.accept_language.clone())
    };
    if let Some(languages) = languages {
        config
            .browser
            .fetch_mut()
            .set_languages(languages)
            .map_err(anyhow::Error::msg)
            .context("invalid browser language preferences")?;
    }

    if let Some(http_timeout) = common.http_timeout {
        config
            .browser
            .fetch_mut()
            .set_request_timeout_ms(u64::from(http_timeout));
    }

    config
        .browser
        .fetch_mut()
        .set_connect_timeout_ms(common.http_connect_timeout.map(u64::from));
    config
        .browser
        .fetch_mut()
        .set_obey_robots(common.obey_robots);
    config
        .browser
        .fetch_mut()
        .set_proxy_options(common.http_proxy.clone(), common.proxy_bearer_token.clone());
    config
        .browser
        .fetch_mut()
        .set_http_no_proxy(common.http_no_proxy.clone());
    config
        .browser
        .fetch_mut()
        .set_http_host_resolve(common.http_host_resolve.clone())?;
    if let Some(url) = &common.doh_url {
        config
            .browser
            .fetch_mut()
            .set_dns_over_https(Some(moli_fetch::DnsOverHttps::new(
                url.clone(),
                common.ech,
            )?));
    }
    config.browser.fetch_mut().set_connection_limits(
        common.http_max_concurrent,
        common.http_max_host_open,
        common.http_max_response_size,
    );
    config.browser.fetch_mut().set_transport_connection_limits(
        common.http_max_host_connections,
        common.http_max_total_connections,
        common.http2_max_concurrent_streams,
    );
    config
        .browser
        .fetch_mut()
        .set_http_cache_dir(common.http_cache_dir.clone());
    if let Some(profile_dir) = &common.profile_dir {
        config
            .browser
            .set_profile_dir(Some(PathBuf::from(profile_dir)));
    }
    let mut optional_resource_fetch_mask = if common.resource {
        OptionalResourceFetchMask::ALL
    } else {
        OptionalResourceFetchMask::NONE
    };
    for (enabled, resource) in [
        (common.image, OptionalResourceFetchMask::IMAGE),
        (common.font, OptionalResourceFetchMask::FONT),
        (common.audio, OptionalResourceFetchMask::AUDIO),
        (common.video, OptionalResourceFetchMask::VIDEO),
        (common.media, OptionalResourceFetchMask::MEDIA),
        (common.text_track, OptionalResourceFetchMask::TEXT_TRACK),
    ] {
        if enabled {
            optional_resource_fetch_mask |= resource;
        }
    }
    config
        .browser
        .set_optional_resource_fetch_mask(optional_resource_fetch_mask);
    config
        .browser
        .set_subframe_loading_enabled(!common.disable_subframes);
    config.browser.set_layout_policy(layout_policy);
    config
        .browser
        .set_scrollbars_hidden(layout_policy.uses_real_layout() && !common.scrollbars);
    config.fetch.cookie_files = common.cookie_file.clone();
    config.browser.fetch_mut().set_network_blocking(
        common.block_private_networks,
        parse_block_cidrs(common.block_cidrs.as_deref())?,
    );
    config
        .browser
        .fetch_mut()
        .set_tls_verify_host(!common.insecure_disable_tls_host_verification);
    config.browser.fetch_mut().set_tls_credentials(
        common.ca_cert.clone(),
        common
            .client_cert
            .as_ref()
            .map(|certificate| certificate.path().to_path_buf()),
        common.client_key.clone(),
        common
            .client_cert
            .as_ref()
            .and_then(|certificate| certificate.password().map(str::to_owned)),
    );
    configure_web_bot_auth(config.browser.fetch_mut(), common)?;

    for source in &common.document_start_script {
        config.add_document_start_script(source.clone());
    }

    for path in &common.document_start_script_file {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read document-start script file `{path}`"))?;
        config.add_document_start_script(source);
    }

    config.fetch.log_filter_scopes = common.log_filter_scopes.clone();
    Ok(())
}

fn configure_web_bot_auth(fetch: &mut FetchConfig, common: &CommonArgs) -> Result<()> {
    let (key_file, domain) = match (
        common.web_bot_auth_key_file.as_deref(),
        common.web_bot_auth_domain.as_deref(),
    ) {
        (None, None) => {
            if common.web_bot_auth_keyid.is_some() {
                bail!("--web-bot-auth-keyid requires --web-bot-auth-key-file");
            }
            return Ok(());
        }
        (Some(_), None) => bail!("--web-bot-auth-key-file requires --web-bot-auth-domain"),
        (None, Some(_)) => bail!("--web-bot-auth-domain requires --web-bot-auth-key-file"),
        (Some(key_file), Some(domain)) => (key_file, domain),
    };
    let private_key_pem = std::fs::read(key_file)
        .with_context(|| format!("failed to read Web Bot Auth private key `{key_file}`"))?;
    let profile = match common.web_bot_auth_profile {
        WebBotAuthProfileChoice::Cloudflare => WebBotAuthProfile::Cloudflare,
        WebBotAuthProfileChoice::IetfDraft01 => WebBotAuthProfile::IetfDraft01,
    };
    let signer = WebBotAuthSigner::from_pem(
        &private_key_pem,
        domain,
        common.web_bot_auth_keyid.as_deref(),
        profile,
    )?;
    fetch.set_web_bot_auth(Some(signer));
    Ok(())
}

fn webgl_profile_from_args(common: &CommonArgs) -> Result<Option<WebGlProfile>> {
    if common.webgl_profile.is_none()
        && common.webgl_vendor.is_none()
        && common.webgl_renderer.is_none()
    {
        return Ok(None);
    }
    let base = match common.webgl_profile.as_deref() {
        Some(name) => WebGlProfile::builtin(name).with_context(|| {
            format!(
                "unknown --webgl-profile `{name}`; expected one of: {}",
                WebGlProfile::builtin_names().join(", ")
            )
        })?,
        None => &CHROME_WINDOWS_D3D11,
    };
    let renderer = common
        .webgl_renderer
        .as_deref()
        .map(|value| resolve_webgl_renderer(base, value))
        .transpose()?;
    Ok(Some(
        base.clone()
            .with_unmasked(common.webgl_vendor.clone(), renderer),
    ))
}

/// `--webgl-renderer` is either a full `UNMASKED_RENDERER_WEBGL` string
/// (used verbatim) or a key of the base profile's renderer table such as
/// `apple-m2`. Real renderer strings never start with `apple-`, so a value
/// with that prefix is always treated as a key: a typo is an error rather
/// than a page-visible bogus renderer.
fn resolve_webgl_renderer(base: &WebGlProfile, value: &str) -> Result<String> {
    if let Some(choice) = base.renderer_choice(value) {
        return Ok(choice.unmasked_renderer.to_owned());
    }
    if !value.starts_with("apple-") {
        return Ok(value.to_owned());
    }
    if base.renderer_choices.is_empty() {
        bail!(
            "--webgl-renderer key `{value}`: WebGL profile `{}` has no renderer choices; \
             select --webgl-profile {} or pass a full renderer string",
            base.name,
            CHROME_MACOS_METAL.name
        );
    }
    let keys: Vec<&str> = base.renderer_choices.iter().map(|c| c.key).collect();
    bail!(
        "unknown --webgl-renderer key `{value}`; expected one of: {} (or a full renderer string)",
        keys.join(", ")
    )
}

fn parse_block_cidrs(raw: Option<&str>) -> Result<Vec<AnyIpCidr>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };

    raw.split(',')
        .map(|item| {
            let item = item.trim();
            if item.is_empty() {
                bail!("invalid --block-cidrs entry: CIDR must not be empty");
            }
            AnyIpCidr::from_str(item)
                .with_context(|| format!("invalid --block-cidrs entry `{item}`"))
        })
        .collect()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            log_filter: "info".to_owned(),
            browser: BrowserConfig::default(),
            server: ServerConfig::default(),
            fetch: FetchCommandConfig::default(),
            webgl_profile: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FetchCommandConfig {
    pub dump_mode: Option<DumpFormat>,
    pub strip: StripOptions,
    pub with_base: bool,
    pub with_frames: bool,
    pub trace_network: bool,
    pub trace_matched_response_body: bool,
    pub(crate) network_trace_config: Option<NetworkTraceConfigSummary>,
    pub response_wait: Option<SubresourceResponseWaitCriteria>,
    pub cookie_files: Vec<String>,
    // CLI request headers only apply to the top-level fetch command.
    pub request_headers: Vec<(String, String)>,
    pub log_filter_scopes: Option<String>,
}

pub fn response_wait_criteria_from_args(
    args: &crate::cli::FetchArgs,
) -> SubresourceResponseWaitCriteria {
    SubresourceResponseWaitCriteria {
        url_contains: args.wait_response_url.clone(),
        url_regex: args
            .wait_response_url_regex
            .as_ref()
            .map(|arg| arg.regex().clone()),
        body_contains: args.wait_response_body.clone(),
        body_regex: args
            .wait_response_body_regex
            .as_ref()
            .map(|arg| arg.regex().clone()),
        json_path_equals: args
            .wait_response_json
            .as_ref()
            .map(|json| SubresourceJsonPathEquals {
                path: json.path.clone(),
                expected: json.expected.clone(),
            }),
        json_path_regex: args.wait_response_json_regex.as_ref().map(|json| {
            SubresourceJsonPathRegex {
                path: json.path.clone(),
                regex: json.regex().clone(),
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::AppConfig;
    use crate::cli::{Cli, Commands};
    use clap::Parser;
    use std::path::Path;

    #[test]
    fn ordered_language_preferences_configure_fetch_and_serve() {
        for command in ["fetch", "serve"] {
            let mut arguments = vec!["moli", command, "--accept-lang=zh-cn, EN-us,zh-CN"];
            if command == "fetch" {
                arguments.push("https://example.test/");
            }
            let cli = Cli::parse_from(arguments);
            let config = AppConfig::from_cli(&cli).expect("explicit language should build");
            let identity = config.browser.fetch().browser_identity();
            assert_eq!(
                identity.accept_language(),
                "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7"
            );
            assert_eq!(identity.language(), "zh-CN");
            assert_eq!(identity.languages(), ["zh-CN", "en-US"]);
        }
    }

    #[test]
    fn webgl_profile_flags_select_a_builtin_and_override_unmasked_strings() {
        let config = AppConfig::from_cli(&Cli::parse_from(["moli", "serve"])).unwrap();
        assert!(config.webgl_profile.is_none());

        let cli = Cli::parse_from([
            "moli",
            "serve",
            "--webgl-profile=chrome-macos-metal",
            "--webgl-renderer=ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)",
        ]);
        let profile = AppConfig::from_cli(&cli).unwrap().webgl_profile.unwrap();
        assert_eq!(profile.name, "chrome-macos-metal");
        assert_eq!(profile.unmasked_vendor, "Google Inc. (Apple)");
        assert_eq!(
            profile.unmasked_renderer,
            "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)"
        );

        let cli = Cli::parse_from(["moli", "serve", "--webgl-vendor=Google Inc. (Intel)"]);
        let profile = AppConfig::from_cli(&cli).unwrap().webgl_profile.unwrap();
        assert_eq!(profile.name, "chrome-windows-d3d11");
        assert_eq!(profile.unmasked_vendor, "Google Inc. (Intel)");

        let cli = Cli::parse_from(["moli", "serve", "--webgl-profile=chrome-linux"]);
        let error = format!("{:#}", AppConfig::from_cli(&cli).unwrap_err());
        assert!(
            error.contains("unknown --webgl-profile `chrome-linux`"),
            "{error}"
        );
        assert!(
            error.contains("chrome-windows-d3d11, chrome-macos-metal"),
            "{error}"
        );
    }

    #[test]
    fn webgl_renderer_accepts_a_chip_key_from_the_profiles_table() {
        let renderer = |extra: &[&str]| {
            let mut arguments = vec!["moli", "serve"];
            arguments.extend_from_slice(extra);
            AppConfig::from_cli(&Cli::parse_from(arguments))
                .map(|config| {
                    config
                        .webgl_profile
                        .map(|p| p.unmasked_renderer.into_owned())
                })
                .map_err(|error| format!("{error:#}"))
        };
        // No override: a common base chip, not the rare chip the tables came from.
        assert_eq!(
            renderer(&["--webgl-profile=chrome-macos-metal"])
                .unwrap()
                .unwrap(),
            "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)"
        );
        // A table key resolves to its full string, on the auto-selected base too.
        assert_eq!(
            renderer(&[
                "--webgl-profile=chrome-macos-metal",
                "--webgl-renderer=apple-m3-pro"
            ])
            .unwrap()
            .unwrap(),
            "ANGLE (Apple, ANGLE Metal Renderer: Apple M3 Pro, Unspecified Version)"
        );
        // Unknown key: rejected with the valid keys listed (a typo must not
        // become the literal renderer string).
        let error = renderer(&[
            "--webgl-profile=chrome-macos-metal",
            "--webgl-renderer=apple-m9",
        ])
        .unwrap_err();
        assert!(
            error.contains("unknown --webgl-renderer key `apple-m9`"),
            "{error}"
        );
        assert!(error.contains("apple-m1, "), "{error}");
        // A chip key on a base with a different GPU would mix strings and
        // tables from different GPUs.
        let error = renderer(&["--webgl-renderer=apple-m1"]).unwrap_err();
        assert!(
            error.contains("`chrome-windows-d3d11` has no renderer choices"),
            "{error}"
        );
        // Full strings still pass through verbatim.
        assert_eq!(
            renderer(&["--webgl-profile=chrome-macos-metal", "--webgl-renderer=R"])
                .unwrap()
                .unwrap(),
            "R"
        );
    }

    #[test]
    fn accept_language_rejects_values_outside_an_ordered_language_list() {
        for value in [
            "",
            "   ",
            "zh CN",
            "zh-CN,",
            "zh-CN,,en-US",
            "zh_CN",
            "toolonglanguage",
            "en-abcdefghi",
            "en-a",
            "*",
            "en;q=0",
            "zh-CN,zh;q=0.9",
            "en\n",
        ] {
            let config = Cli::try_parse_from(["moli", "serve", "--accept-lang", value])
                .map_err(anyhow::Error::new)
                .and_then(|cli| AppConfig::from_cli(&cli));
            assert!(
                config.is_err(),
                "`--accept-lang {value:?}` should be rejected"
            );
        }
    }

    #[test]
    fn serve_debugger_pauses_are_opt_in() {
        for (arguments, expected) in [
            (vec!["moli", "serve"], false),
            (vec!["moli", "serve", "--debugger"], true),
        ] {
            let cli = Cli::parse_from(arguments);
            let config = AppConfig::from_cli(&cli).expect("serve configuration");
            assert_eq!(config.browser.debugger_enabled(), expected);
            let runtime = moli_core::runtime::NavigationRuntimeConfig::from(&config.browser);
            assert_eq!(runtime.debugger_enabled(), expected);
        }
    }

    #[test]
    fn doh_and_ech_reach_the_fetch_configuration() {
        let cli = Cli::parse_from([
            "moli",
            "fetch",
            "--doh-url",
            "https://resolver.test/dns-query?token=redacted",
            "--ech",
            "false",
            "https://origin.test/",
        ]);
        let config = AppConfig::from_cli(&cli).unwrap();
        let doh = config.browser.fetch().dns_over_https().unwrap();
        assert_eq!(
            doh.url().as_str(),
            "https://resolver.test/dns-query?token=redacted"
        );
        assert_eq!(doh.ech(), moli_fetch::EchMode::Disabled);
        assert!(!format!("{doh:?}").contains("redacted"));

        for value in [
            "http://resolver.test/",
            "https://user@resolver.test/",
            "https://resolver.test/#frag",
        ] {
            let cli =
                Cli::parse_from(["moli", "fetch", "--doh-url", value, "https://origin.test/"]);
            assert!(AppConfig::from_cli(&cli).is_err());
        }
        for options in [
            vec!["--ech", "hard"],
            vec!["--doh-url", "https://resolver.test", "--ech", "invalid"],
        ] {
            let args = ["moli", "fetch", "https://origin.test/"]
                .into_iter()
                .chain(options);
            assert!(Cli::try_parse_from(args).is_err());
        }
        for options in [
            vec![
                "--doh-url",
                "https://resolver.test",
                "--block-private-networks",
            ],
            vec![
                "--doh-url",
                "https://resolver.test",
                "--block-cidrs",
                "127.0.0.0/8",
            ],
        ] {
            let args = ["moli", "fetch", "https://origin.test/"]
                .into_iter()
                .chain(options);
            let config = AppConfig::from_cli(&Cli::parse_from(args)).unwrap();
            let fetch = config.browser.fetch();
            assert!(fetch.block_private_networks() || !fetch.block_cidrs().is_empty());
            assert!(config.browser.fetch().dns_over_https().is_some());
        }
    }

    #[test]
    fn tls_credentials_reach_fetch_config_for_fetch_and_serve() {
        for command in ["fetch", "serve"] {
            let mut arguments = vec![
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
                arguments.push("https://example.test/");
            }

            let cli = Cli::parse_from(arguments);
            assert!(matches!(
                &cli.command,
                Commands::Fetch(_) | Commands::Serve(_)
            ));
            let config = AppConfig::from_cli(&cli).expect("TLS configuration should build");
            let fetch = config.browser.fetch();
            assert_eq!(fetch.ca_cert(), Some(Path::new("ca.pem")));
            assert_eq!(fetch.client_cert(), Some(Path::new("client.pem")));
            assert_eq!(fetch.client_key(), Some(Path::new("client-key.pem")));
            assert_eq!(fetch.client_cert_password(), Some("secret"));
        }
    }
}
