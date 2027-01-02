use clap::Parser;
use std::{
    fs,
    num::NonZeroU32,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use moli::cli::{
    Cli, Commands, CommonArgs, DeviceScaleFactorArg, DumpFormat, FetchArgs, FetchWaitUntil,
    LogLevel, RequestHeaderArg, ResponseJsonPathArg, ResponseRegexArg, ServeArgs, StripModeChoice,
    StripOptions, ViewportArg, WebBotAuthProfileChoice, normalize_args_for_compat,
};
use moli::config::AppConfig;
use moli_core::OptionalResourceFetchMask;
use moli_fetch::{FetchConfig, WebBotAuthProfile};

#[path = "cli/realtime.rs"]
mod realtime;
#[cfg(unix)]
#[path = "cli/remote_debugging_pipe.rs"]
mod remote_debugging_pipe;

const RFC_9421_ED25519_PRIVATE_KEY: &str = "-----BEGIN PRIVATE KEY-----\n\
MC4CAQAwBQYDK2VwBCIEIJ+DYvh6SEqVTm50DFtMDoQikTmiCqirVv9mWG9qfSnF\n\
-----END PRIVATE KEY-----\n";
const RFC_9421_ED25519_KEYID: &str = "poqkLGiymh_W0uP6PZFw-dvez3QJT5SolqXBCW38r0U";
static NEXT_TEMP_KEY_FILE: AtomicU64 = AtomicU64::new(0);

#[test]
fn parses_explicit_fetch_command_with_compatibility_flags() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--dump",
        "semantic_tree",
        "--header",
        "X-Test: one",
        "-H",
        "X-Trace: two",
        "--disable-js",
        "--disable-css",
        "--with-base",
        "--with-frames",
        "--strip-mode",
        "js,css,ui",
        "--obey-robots",
        "--http-proxy",
        "http://proxy.internal:8080",
        "--proxy-bearer-token",
        "secret",
        "--http-max-concurrent",
        "256",
        "--http-max-host-open",
        "256",
        "--http-max-host-connections",
        "6",
        "--http-max-total-connections",
        "64",
        "--http2-max-concurrent-streams",
        "100",
        "--http-connect-timeout",
        "1200",
        "--http-timeout",
        "5000",
        "--http-max-response-size",
        "4096",
        "--log-level",
        "info",
        "--log-filter-scopes",
        "http,event",
        "--user-agent-suffix",
        "internal-tester",
        "https://example.com",
    ]))
    .unwrap();

    assert_eq!(
        cli.command,
        Commands::Fetch(Box::new(FetchArgs {
            fail: false,
            fail_with_body: false,
            dump: Some(DumpFormat::SemanticTree),
            eval: None,
            eval_file: None,
            cookie_jar: None,
            headers: vec![
                RequestHeaderArg {
                    name: "X-Test".to_owned(),
                    value: "one".to_owned(),
                },
                RequestHeaderArg {
                    name: "X-Trace".to_owned(),
                    value: "two".to_owned(),
                },
            ],
            disable_js: true,
            disable_css: true,
            viewport: None,
            device_scale_factor: None,
            with_base: true,
            with_frames: true,
            trace_network: false,
            trace_matched_response_body: false,
            strip_mode: vec![
                StripModeChoice::Js,
                StripModeChoice::Css,
                StripModeChoice::Ui,
            ],
            wait_until: FetchWaitUntil::Done,
            redirect_wait_ms: None,
            wait_selector: None,
            wait_script: None,
            wait_script_file: None,
            delay_ms: 0,
            wait_response_url: None,
            wait_response_url_regex: None,
            wait_response_body: None,
            wait_response_body_regex: None,
            wait_response_json: None,
            wait_response_json_regex: None,
            timeout: 25_000,
            common: CommonArgs {
                disable_web_security: false,
                insecure_disable_tls_host_verification: false,
                ca_cert: None,
                client_cert: None,
                client_key: None,
                obey_robots: true,
                http_proxy: Some("http://proxy.internal:8080".to_owned()),
                http_no_proxy: None,
                http_host_resolve: Vec::new(),
                doh_url: None,
                ech: None,
                proxy_bearer_token: Some("secret".to_owned()),
                http_max_concurrent: NonZeroU32::new(256),
                http_max_host_open: NonZeroU32::new(256),
                http_max_host_connections: Some(6),
                http_max_total_connections: Some(64),
                http2_max_concurrent_streams: Some(100),
                http_connect_timeout: Some(1200),
                http_timeout: Some(5000),
                http_max_response_size: Some(4096),
                http_cache_dir: None,
                profile_dir: None,
                image: false,
                font: false,
                audio: false,
                video: false,
                media: false,
                text_track: false,
                resource: false,
                disable_subframes: false,
                mock: false,
                lazy: false,
                realtime: false,
                scrollbars: false,
                cookie_file: Vec::new(),
                document_start_script: Vec::new(),
                document_start_script_file: Vec::new(),
                block_private_networks: false,
                private_network_exceptions: vec![],
                block_host_file_access: false,
                block_cidrs: None,
                log_level: Some(LogLevel::Info),
                log_filter_scopes: Some("http,event".to_owned()),
                user_agent: None,
                user_agent_suffix: Some("internal-tester".to_owned()),
                accept_language: Vec::new(),
                web_bot_auth_key_file: None,
                web_bot_auth_keyid: None,
                web_bot_auth_domain: None,
                web_bot_auth_profile: WebBotAuthProfileChoice::Cloudflare,
            },
            url: "https://example.com".to_owned(),
        }))
    );
}

#[test]
fn parses_http_failure_flags_in_explicit_and_inferred_fetch_commands() {
    for explicit_command in [true, false] {
        for (flag, fail, fail_with_body) in
            [("--fail", true, false), ("--fail-with-body", false, true)]
        {
            let raw = if explicit_command {
                vec!["moli", "fetch", flag, "https://example.com"]
            } else {
                vec!["moli", "https://example.com", flag]
            };
            let cli = Cli::try_parse_from(normalize_args_for_compat(raw)).unwrap();
            let Commands::Fetch(args) = cli.command else {
                panic!("expected fetch command");
            };
            assert_eq!(args.fail, fail);
            assert_eq!(args.fail_with_body, fail_with_body);
        }
    }
}

#[test]
fn http_failure_flags_are_mutually_exclusive() {
    for flags in [
        ["--fail", "--fail-with-body"],
        ["--fail-with-body", "--fail"],
    ] {
        let err = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            flags[0],
            flags[1],
            "https://example.com",
        ]))
        .unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn rejects_zero_runtime_transfer_limits() {
    for flag in ["--http-max-concurrent", "--http-max-host-open"] {
        let err = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            flag,
            "0",
            "https://example.com",
        ]))
        .unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
    }
}

#[test]
fn fetch_viewport_and_device_scale_factor_set_the_window_surface() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--viewport",
        "1440x2560",
        "--force-device-scale-factor",
        "2",
        "https://example.com",
    ]))
    .unwrap();
    let Commands::Fetch(args) = &cli.command else {
        panic!("expected fetch command");
    };
    assert_eq!(
        args.viewport,
        Some(ViewportArg {
            width: NonZeroU32::new(1440).unwrap(),
            height: NonZeroU32::new(2560).unwrap(),
        })
    );
    assert_eq!(
        args.device_scale_factor.map(DeviceScaleFactorArg::get),
        Some(2.0)
    );

    let surface = AppConfig::from_cli(&cli)
        .unwrap()
        .browser
        .viewport_surface()
        .expect("fetch flags install a window surface");
    let default = moli_core::protocol_types::ViewportSurface::default();
    assert_eq!((surface.inner_width, surface.inner_height), (1440, 2560));
    assert_eq!((surface.outer_width, surface.outer_height), (1440, 2560));
    assert_eq!(surface.device_pixel_ratio, 2.0);
    assert_eq!(
        (surface.screen_width, surface.screen_height),
        (default.screen_width, default.screen_height)
    );
    assert_eq!(surface.emulated_view, None);

    let scale_only = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--force-device-scale-factor",
        "1.5",
        "https://example.com",
    ]))
    .unwrap();
    let surface = AppConfig::from_cli(&scale_only)
        .unwrap()
        .browser
        .viewport_surface()
        .expect("a scale factor alone installs a window surface");
    assert_eq!(
        (surface.inner_width, surface.inner_height),
        (default.inner_width, default.inner_height)
    );
    assert_eq!(surface.device_pixel_ratio, 1.5);

    let defaults = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "https://example.com",
    ]))
    .unwrap();
    assert_eq!(
        AppConfig::from_cli(&defaults)
            .unwrap()
            .browser
            .viewport_surface(),
        None
    );
}

#[test]
fn viewport_and_window_size_accept_both_separators() {
    for arg in [
        "--viewport=800x600",
        "--viewport=800,600",
        "--window-size=800x600",
        "--window-size=800,600",
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            arg,
            "https://example.com",
        ]))
        .unwrap();
        let Commands::Fetch(args) = cli.command else {
            panic!("expected fetch command");
        };
        assert_eq!(
            args.viewport,
            Some(ViewportArg {
                width: NonZeroU32::new(800).unwrap(),
                height: NonZeroU32::new(600).unwrap(),
            }),
            "{arg}"
        );
    }
}

#[test]
fn rejects_invalid_viewport_and_device_scale_factor() {
    for (flag, value) in [
        ("--viewport", "0x600"),
        ("--viewport", "800x0"),
        ("--viewport", "800"),
        ("--viewport", "800x"),
        ("--viewport", "800X600"),
        ("--viewport", "800.5x600"),
        ("--viewport", "-800x600"),
        ("--window-size", "800,0"),
        ("--window-size", "800,"),
        ("--window-size", "800,600x200"),
        ("--force-device-scale-factor", "0"),
        ("--force-device-scale-factor", "-1"),
        ("--force-device-scale-factor", "NaN"),
        ("--force-device-scale-factor", "inf"),
        ("--force-device-scale-factor", "1e-50"),
        ("--force-device-scale-factor", "1e39"),
        ("--force-device-scale-factor", "two"),
    ] {
        // `=` keeps clap from reading a leading `-` as another flag.
        let arg = format!("{flag}={value}");
        let err = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            arg.as_str(),
            "https://example.com",
        ]))
        .unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation, "{arg}");
    }

    let err = Cli::try_parse_from([
        "moli",
        "fetch",
        "--device-scale-factor=2",
        "https://example.com",
    ])
    .unwrap_err();
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}

#[test]
fn parses_json_dump_mode() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--dump",
        "json",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(args.dump, Some(DumpFormat::Json));
}

#[test]
fn rejects_removed_wpt_dump_mode() {
    let result = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--dump",
        "wpt",
        "https://example.com",
    ]));

    assert!(result.is_err());
}

#[test]
fn parses_binary_dump_modes_with_explicit_fetch_command() {
    for (value, expected) in [
        ("screenshot", DumpFormat::Screenshot),
        ("screenshot_full", DumpFormat::ScreenshotFull),
        ("pdf", DumpFormat::Pdf),
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            "--dump",
            value,
            "https://example.com",
        ]))
        .unwrap();

        let Commands::Fetch(args) = cli.command else {
            panic!("expected fetch command for --dump {value}");
        };
        assert_eq!(args.dump, Some(expected));
    }
}

#[test]
fn parses_web_bot_auth_flags() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--web-bot-auth-key-file",
        "bot-key.pem",
        "--web-bot-auth-keyid",
        RFC_9421_ED25519_KEYID,
        "--web-bot-auth-domain",
        "bot.example",
        "--web-bot-auth-profile",
        "ietf-01",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };
    assert_eq!(
        args.common.web_bot_auth_key_file.as_deref(),
        Some("bot-key.pem")
    );
    assert_eq!(
        args.common.web_bot_auth_keyid.as_deref(),
        Some(RFC_9421_ED25519_KEYID)
    );
    assert_eq!(
        args.common.web_bot_auth_domain.as_deref(),
        Some("bot.example")
    );
    assert_eq!(
        args.common.web_bot_auth_profile,
        WebBotAuthProfileChoice::IetfDraft01
    );
}

#[test]
fn web_bot_auth_profile_default_does_not_enable_signing() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };
    assert_eq!(
        args.common.web_bot_auth_profile,
        WebBotAuthProfileChoice::Cloudflare
    );
    assert!(args.common.web_bot_auth_key_file.is_none());
}

#[test]
fn web_bot_auth_flags_require_key_and_domain_together() {
    for args in [
        vec!["--web-bot-auth-key-file", "bot-key.pem"],
        vec!["--web-bot-auth-domain", "bot.example"],
        vec!["--web-bot-auth-keyid", RFC_9421_ED25519_KEYID],
        vec!["--web-bot-auth-profile", "ietf-01"],
    ] {
        let mut command = vec!["moli", "fetch"];
        command.extend(args);
        command.push("https://example.com");
        let error = Cli::try_parse_from(normalize_args_for_compat(command)).unwrap_err();

        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }
}

#[test]
fn app_config_accepts_cookie_file_for_cdp_serve() {
    for flag in ["--cookie", "--cookie-file"] {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "serve",
            flag,
            "/tmp/browser-cookies.txt",
        ]))
        .unwrap();

        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.fetch.cookie_files,
            vec!["/tmp/browser-cookies.txt".to_owned()]
        );
    }
}

#[test]
fn serve_cookie_jar_output_is_independent_of_cookie_inputs() {
    for output in ["/tmp/final-cookies.txt", "-"] {
        let cli = Cli::try_parse_from([
            "moli",
            "serve",
            "--cookie-file",
            "/tmp/input-cookies.txt",
            "--cookie-jar",
            "/tmp/overridden.txt",
            "--cookie-jar",
            output,
        ])
        .unwrap();
        let Commands::Serve(args) = &cli.command else {
            panic!("expected serve command");
        };
        assert_eq!(args.cookie_jar.as_deref(), Some(output));
        assert_eq!(
            AppConfig::from_cli(&cli).unwrap().fetch.cookie_files,
            ["/tmp/input-cookies.txt"]
        );
    }
}

#[test]
fn parses_trace_network_fetch_flag() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--trace-network",
        "--dump",
        "json",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert!(config.fetch.trace_network);
    assert_eq!(config.fetch.dump_mode, Some(DumpFormat::Json));

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert!(args.trace_network);
    assert!(!args.trace_matched_response_body);
    assert_eq!(args.dump, Some(DumpFormat::Json));
}

#[test]
fn trace_network_requires_an_explicit_dump_mode() {
    let err = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--trace-network",
        "https://example.com",
    ]))
    .unwrap_err();

    assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
}

#[test]
fn app_config_requires_json_dump_for_network_trace() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--trace-network",
        "--dump",
        "html",
        "https://example.com",
    ]))
    .unwrap();

    let error = AppConfig::from_cli(&cli).unwrap_err();
    assert_eq!(error.to_string(), "--trace-network requires --dump json");
}

#[test]
fn parses_trace_matched_response_body_fetch_flag() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--trace-network",
        "--trace-matched-response-body",
        "--dump",
        "json",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert!(args.trace_network);
    assert!(args.trace_matched_response_body);
    assert_eq!(args.dump, Some(DumpFormat::Json));
}

#[test]
fn trace_matched_response_body_requires_trace_network() {
    let err = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--trace-matched-response-body",
        "--dump",
        "json",
        "https://example.com",
    ]))
    .unwrap_err();

    assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
}

#[test]
fn infers_fetch_mode_from_bare_url() {
    let cli =
        Cli::try_parse_from(normalize_args_for_compat(["moli", "https://example.com"])).unwrap();

    assert_eq!(
        cli.command,
        Commands::Fetch(Box::new(FetchArgs {
            fail: false,
            fail_with_body: false,
            dump: None,
            eval: None,
            eval_file: None,
            cookie_jar: None,
            headers: vec![],
            disable_js: false,
            disable_css: false,
            viewport: None,
            device_scale_factor: None,
            with_base: false,
            with_frames: false,
            trace_network: false,
            trace_matched_response_body: false,
            strip_mode: vec![],
            wait_until: FetchWaitUntil::Done,
            redirect_wait_ms: None,
            wait_selector: None,
            wait_script: None,
            wait_script_file: None,
            delay_ms: 0,
            wait_response_url: None,
            wait_response_url_regex: None,
            wait_response_body: None,
            wait_response_body_regex: None,
            wait_response_json: None,
            wait_response_json_regex: None,
            timeout: 25_000,
            common: CommonArgs::default(),
            url: "https://example.com".to_owned(),
        }))
    );
}

#[test]
fn parses_bare_dump_with_explicit_fetch_command_and_defaults_to_html() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--dump",
        "https://example.com",
    ]))
    .unwrap();

    assert_eq!(
        cli.command,
        Commands::Fetch(Box::new(FetchArgs {
            fail: false,
            fail_with_body: false,
            dump: Some(DumpFormat::Html),
            eval: None,
            eval_file: None,
            cookie_jar: None,
            headers: vec![],
            disable_js: false,
            disable_css: false,
            viewport: None,
            device_scale_factor: None,
            with_base: false,
            with_frames: false,
            trace_network: false,
            trace_matched_response_body: false,
            strip_mode: vec![],
            wait_until: FetchWaitUntil::Done,
            redirect_wait_ms: None,
            wait_selector: None,
            wait_script: None,
            wait_script_file: None,
            delay_ms: 0,
            wait_response_url: None,
            wait_response_url_regex: None,
            wait_response_body: None,
            wait_response_body_regex: None,
            wait_response_json: None,
            wait_response_json_regex: None,
            timeout: 25_000,
            common: CommonArgs::default(),
            url: "https://example.com".to_owned(),
        }))
    );
}

#[test]
fn parses_header_flag_with_explicit_fetch_command() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "-H",
        "X-Test: one",
        "https://example.com",
    ]))
    .unwrap();

    assert_eq!(
        cli.command,
        Commands::Fetch(Box::new(FetchArgs {
            fail: false,
            fail_with_body: false,
            dump: None,
            eval: None,
            eval_file: None,
            cookie_jar: None,
            headers: vec![RequestHeaderArg {
                name: "X-Test".to_owned(),
                value: "one".to_owned(),
            }],
            disable_js: false,
            disable_css: false,
            viewport: None,
            device_scale_factor: None,
            with_base: false,
            with_frames: false,
            trace_network: false,
            trace_matched_response_body: false,
            strip_mode: vec![],
            wait_until: FetchWaitUntil::Done,
            redirect_wait_ms: None,
            wait_selector: None,
            wait_script: None,
            wait_script_file: None,
            delay_ms: 0,
            wait_response_url: None,
            wait_response_url_regex: None,
            wait_response_body: None,
            wait_response_body_regex: None,
            wait_response_json: None,
            wait_response_json_regex: None,
            timeout: 25_000,
            common: CommonArgs::default(),
            url: "https://example.com".to_owned(),
        }))
    );
}

#[test]
fn every_optional_resource_flag_parses_with_explicit_fetch_command() {
    let cases = [
        ("--image", 0),
        ("--font", 1),
        ("--audio", 2),
        ("--video", 3),
        ("--media", 4),
        ("--text-track", 5),
        ("--resource", 6),
    ];

    for (flag, enabled_index) in cases {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            flag,
            "https://example.com",
        ]))
        .unwrap_or_else(|error| panic!("{flag} should parse for fetch: {error}"));
        let Commands::Fetch(args) = cli.command else {
            panic!("{flag} should preserve the explicit fetch command");
        };
        let values = [
            args.common.image,
            args.common.font,
            args.common.audio,
            args.common.video,
            args.common.media,
            args.common.text_track,
            args.common.resource,
        ];

        assert_eq!(args.url, "https://example.com");
        for (index, value) in values.into_iter().enumerate() {
            assert_eq!(
                value,
                index == enabled_index,
                "{flag} unexpectedly changed flag index {index}"
            );
        }
    }
}

#[test]
fn parses_disable_subframes_with_explicit_fetch_command() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--disable-subframes",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert!(args.common.disable_subframes);
    assert_eq!(args.url, "https://example.com");
}

#[test]
fn infers_serve_mode_when_called_without_args() {
    let cli = Cli::try_parse_from(normalize_args_for_compat(["moli"])).unwrap();

    assert_eq!(
        cli.command,
        Commands::Serve(Box::new(ServeArgs {
            cookie_jar: None,
            #[cfg(unix)]
            remote_debugging_pipe: false,
            debugger: false,
            enable_automation: false,
            host: "127.0.0.1".to_owned(),
            port: 9222,
            remote_allow_origins: Vec::new(),
            screencast_interval: None,
            common: CommonArgs::default(),
        }))
    );
}

#[test]
fn parses_serve_flags_with_explicit_command() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "serve",
        "--host",
        "0.0.0.0",
        "--port",
        "9333",
        "--enable-automation",
    ]))
    .unwrap();

    assert_eq!(
        cli.command,
        Commands::Serve(Box::new(ServeArgs {
            cookie_jar: None,
            #[cfg(unix)]
            remote_debugging_pipe: false,
            debugger: false,
            enable_automation: true,
            host: "0.0.0.0".to_owned(),
            port: 9333,
            remote_allow_origins: Vec::new(),
            screencast_interval: None,
            common: CommonArgs::default(),
        }))
    );
}

#[test]
fn serve_rejects_removed_timeout_flags() {
    for flag in ["--timeout", "-t"] {
        let error = Cli::try_parse_from(["moli", "serve", flag, "42"]).unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::UnknownArgument,
            "{flag}"
        );
    }
}

#[cfg(unix)]
#[test]
fn parses_remote_debugging_pipe_and_rejects_listener_flags() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "serve",
        "--remote-debugging-pipe",
    ]))
    .unwrap();
    let Commands::Serve(args) = cli.command else {
        panic!("expected serve command");
    };
    assert!(args.remote_debugging_pipe);

    for listener in [["--port", "9333"], ["--host", "0.0.0.0"]] {
        let error = Cli::try_parse_from(normalize_args_for_compat(
            ["moli", "serve", "--remote-debugging-pipe"]
                .into_iter()
                .chain(listener),
        ))
        .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn serve_remote_allow_origins_defaults_to_empty_and_reaches_server_config() {
    let cli = Cli::try_parse_from(["moli", "serve"]).unwrap();
    let Commands::Serve(args) = &cli.command else {
        panic!("expected serve command");
    };
    assert!(args.remote_allow_origins.is_empty());
    assert!(
        AppConfig::from_cli(&cli)
            .unwrap()
            .server
            .remote_allow_origins
            .is_empty()
    );

    let cli = Cli::try_parse_from([
        "moli",
        "serve",
        "--remote-allow-origins=https://first.example,http://localhost:3000",
        "--remote-allow-origins",
        "https://second.example",
    ])
    .unwrap();
    let expected = [
        "https://first.example",
        "http://localhost:3000",
        "https://second.example",
    ];
    let Commands::Serve(args) = &cli.command else {
        panic!("expected serve command");
    };
    assert_eq!(args.remote_allow_origins, expected);
    assert_eq!(
        AppConfig::from_cli(&cli)
            .unwrap()
            .server
            .remote_allow_origins,
        expected
    );
}

#[test]
fn serve_remote_allow_origins_accepts_wildcard_and_is_serve_only() {
    let cli = Cli::try_parse_from(["moli", "serve", "--remote-allow-origins", "*"]).unwrap();
    assert_eq!(
        AppConfig::from_cli(&cli)
            .unwrap()
            .server
            .remote_allow_origins,
        ["*"]
    );
    assert!(
        Cli::try_parse_from([
            "moli",
            "fetch",
            "--remote-allow-origins",
            "*",
            "https://example.com",
        ])
        .is_err()
    );
    assert!(Cli::try_parse_from(["moli", "serve", "--remote-allow-origins"]).is_err());
}

#[test]
fn rejects_removed_version_and_help_subcommands() {
    for command in ["version", "help"] {
        let error = Cli::try_parse_from(["moli", command]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }
}

#[test]
fn standard_version_and_help_flags_remain_available() {
    assert_eq!(
        moli_protocol::version::MOLI_VERSION,
        env!("CARGO_PKG_VERSION")
    );
    for (flag, expected_kind) in [
        ("--version", clap::error::ErrorKind::DisplayVersion),
        ("--help", clap::error::ErrorKind::DisplayHelp),
    ] {
        let error = Cli::try_parse_from(["moli", flag]).unwrap_err();
        assert_eq!(error.kind(), expected_kind);
    }
}

#[test]
fn app_config_uses_moli_user_agent_defaults() {
    let config = AppConfig::default();
    assert_eq!(
        config.browser.fetch().user_agent(),
        FetchConfig::DEFAULT_USER_AGENT
    );

    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--user-agent-suffix",
        "internal-tester",
        "https://example.com",
    ]))
    .unwrap();
    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(
        config.browser.fetch().user_agent(),
        format!("{} internal-tester", FetchConfig::DEFAULT_USER_AGENT)
    );

    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--user-agent",
        "ExampleBrowser/1.0",
        "https://example.com",
    ]))
    .unwrap();
    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(config.browser.fetch().user_agent(), "ExampleBrowser/1.0");
}

#[test]
fn user_agent_and_suffix_conflict() {
    let error = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "-A",
        "ExampleBrowser/1.0",
        "--user-agent-suffix",
        "internal-tester",
        "https://example.com",
    ]))
    .unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
}

#[test]
fn app_config_makes_fetch_quiet_unless_log_level_is_set() {
    let quiet_cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--dump",
        "screenshot",
        "--layout",
        "about:blank",
    ]))
    .unwrap();
    let quiet_config = AppConfig::from_cli(&quiet_cli).unwrap();
    assert_eq!(quiet_config.log_filter, "off");

    let debug_cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--dump",
        "screenshot",
        "--layout",
        "--log-level",
        "debug",
        "about:blank",
    ]))
    .unwrap();
    let debug_config = AppConfig::from_cli(&debug_cli).unwrap();
    assert_eq!(debug_config.log_filter, "debug");

    let implicit_html_cli =
        Cli::try_parse_from(normalize_args_for_compat(["moli", "fetch", "about:blank"])).unwrap();
    let implicit_html_config = AppConfig::from_cli(&implicit_html_cli).unwrap();
    assert_eq!(implicit_html_config.log_filter, "off");

    let serve_cli = Cli::try_parse_from(["moli", "serve"]).unwrap();
    let serve_config = AppConfig::from_cli(&serve_cli).unwrap();
    assert_eq!(serve_config.log_filter, "info");
}

#[test]
fn app_config_loads_and_validates_web_bot_auth_key() {
    let key_file = write_temp_web_bot_auth_key();
    let key_path_arg = key_file.path.to_string_lossy().into_owned();
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--web-bot-auth-key-file",
        key_path_arg.as_str(),
        "--web-bot-auth-keyid",
        RFC_9421_ED25519_KEYID,
        "--web-bot-auth-domain",
        "bot.example:8443",
        "--web-bot-auth-profile",
        "ietf-01",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    let signer = config.browser.fetch().web_bot_auth().unwrap();
    assert_eq!(signer.keyid(), RFC_9421_ED25519_KEYID);
    assert_eq!(signer.signature_agent_origin(), "https://bot.example:8443");
    assert_eq!(signer.profile(), WebBotAuthProfile::IetfDraft01);
}

#[test]
fn app_config_rejects_mismatched_web_bot_auth_keyid() {
    let key_file = write_temp_web_bot_auth_key();
    let key_path_arg = key_file.path.to_string_lossy().into_owned();
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--web-bot-auth-key-file",
        key_path_arg.as_str(),
        "--web-bot-auth-keyid",
        "wrong-thumbprint",
        "--web-bot-auth-domain",
        "bot.example",
        "https://example.com",
    ]))
    .unwrap();

    let error = AppConfig::from_cli(&cli).unwrap_err().to_string();
    assert!(error.contains("does not match the private key"));
    assert!(error.contains(RFC_9421_ED25519_KEYID));
}

#[test]
fn app_config_preserves_repeatable_request_headers() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--header",
        "X-Test: one",
        "-H",
        "X-Trace: two",
        "https://example.com",
    ]))
    .unwrap();
    let config = AppConfig::from_cli(&cli).unwrap();

    assert_eq!(
        config.fetch.request_headers,
        &[
            ("X-Test".to_owned(), "one".to_owned()),
            ("X-Trace".to_owned(), "two".to_owned()),
        ]
    );
    assert!(config.browser.fetch().default_request_headers().is_empty());
}

struct TempWebBotAuthKeyFile {
    path: PathBuf,
}

impl Drop for TempWebBotAuthKeyFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn write_temp_web_bot_auth_key() -> TempWebBotAuthKeyFile {
    let sequence = NEXT_TEMP_KEY_FILE.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "moli-web-bot-auth-{}-{sequence}.pem",
        std::process::id()
    ));
    fs::write(&path, RFC_9421_ED25519_PRIVATE_KEY).unwrap();
    TempWebBotAuthKeyFile { path }
}

#[test]
fn parses_request_headers_with_embedded_colons_and_empty_values() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--header",
        "Authorization: Bearer a:b:c",
        "--header",
        "X-Empty:",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(
        config.fetch.request_headers,
        &[
            ("Authorization".to_owned(), "Bearer a:b:c".to_owned()),
            ("X-Empty".to_owned(), "".to_owned()),
        ]
    );
    assert!(config.browser.fetch().default_request_headers().is_empty());
}

#[test]
fn rejects_request_header_without_separator() {
    let error = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--header",
        "X-Test",
        "https://example.com",
    ]))
    .unwrap_err();

    assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
}

#[test]
fn fetch_strip_options_combine_cli_selections() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--strip-mode",
        "js,ui,css",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(
        args.strip_options(),
        StripOptions {
            js: true,
            ui: true,
            css: true,
        }
    );
}

#[test]
fn parses_fetch_eval_expression() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--eval",
        "document.title",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };
    assert_eq!(args.eval.as_deref(), Some("document.title"));
    assert!(args.eval_file.is_none());
}

#[test]
fn parses_fetch_eval_file() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--eval-file",
        "extract.js",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };
    assert!(args.eval.is_none());
    assert_eq!(
        args.eval_file.as_deref(),
        Some(std::path::Path::new("extract.js"))
    );
}

#[test]
fn parses_fetch_eval_file_from_stdin() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--eval-file",
        "-",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };
    assert!(args.eval.is_none());
    assert_eq!(args.eval_file.as_deref(), Some(std::path::Path::new("-")));
}

#[test]
fn fetch_eval_sources_are_mutually_exclusive() {
    let error = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--eval",
        "document.title",
        "--eval-file",
        "extract.js",
        "https://example.com",
    ]))
    .unwrap_err();

    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
}

#[test]
fn fetch_eval_can_prepare_page_dump_output() {
    for eval_args in [
        &["--eval", "document.title"][..],
        &["--eval-file", "extract.js"][..],
    ] {
        for dump in ["html", "markdown", "json"] {
            let mut args = vec!["moli", "fetch"];
            args.extend_from_slice(eval_args);
            args.extend_from_slice(&[
                "--dump",
                dump,
                "--with-base",
                "--with-frames",
                "--strip-mode",
                "js",
            ]);
            args.push("https://example.com");
            let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
            AppConfig::from_cli(&cli).unwrap();
        }
    }
}

#[test]
fn eval_value_output_rejects_unused_page_options() {
    for eval in ["--eval", "--eval-file"] {
        for option in [
            &["--with-base"][..],
            &["--with-frames"][..],
            &["--strip-mode", "js"][..],
        ] {
            let mut args = vec!["moli", "fetch", eval, "prepare.js"];
            args.extend_from_slice(option);
            args.push("https://example.com");
            let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
            assert!(AppConfig::from_cli(&cli).is_err());
        }
    }
}

#[test]
fn disable_js_rejects_document_start_script_injection() {
    for injection in ["--document-start-script", "--document-start-script-file"] {
        let error = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            "--disable-js",
            injection,
            "fixture.js",
            "https://example.com",
        ]))
        .unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn rejects_removed_noscript_flag() {
    let error = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--noscript",
        "https://example.com",
    ]))
    .unwrap_err();

    assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
}

#[test]
fn does_not_infer_subcommand_from_flag() {
    let error =
        Cli::try_parse_from(normalize_args_for_compat(["moli", "--obey-robots"])).unwrap_err();

    assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
}

#[test]
fn parses_fetch_wait_until_and_timeout_spellings_as_milliseconds() {
    for flag in ["--timeout-ms", "--timeout", "--wait-ms", "-t"] {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            "--wait-until",
            "networkidle",
            flag,
            "1500",
            "https://example.com",
        ]))
        .unwrap();

        let Commands::Fetch(args) = cli.command else {
            panic!("expected fetch command");
        };

        assert_eq!(args.wait_until, FetchWaitUntil::NetworkIdle);
        assert_eq!(args.timeout, 1500, "{flag}");
    }
}

#[test]
fn parses_dcl_fetch_wait_until_alias() {
    for value in ["domcontentloaded", "dcl"] {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            "--wait-until",
            value,
            "https://example.com",
        ]))
        .unwrap();

        let Commands::Fetch(args) = cli.command else {
            panic!("expected fetch command");
        };

        assert_eq!(args.wait_until, FetchWaitUntil::DomContentLoaded);
    }
}

#[test]
fn parses_fetch_literal_response_wait_flags() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--wait-response-url",
        "mtop.taobao.idle.pc.detail",
        "--wait-response-body",
        "SUCCESS",
        "--wait-response-json",
        "data.url=/item/42",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(
        args.wait_response_url.as_deref(),
        Some("mtop.taobao.idle.pc.detail")
    );
    assert_eq!(args.wait_response_body.as_deref(), Some("SUCCESS"));
    assert_eq!(
        args.wait_response_json,
        Some(ResponseJsonPathArg {
            path: vec!["data".to_owned(), "url".to_owned()],
            expected: "/item/42".to_owned(),
        })
    );
    assert!(args.wait_response_url_regex.is_none());
    assert!(args.wait_response_body_regex.is_none());
    assert!(args.wait_response_json_regex.is_none());
}

#[test]
fn parses_fetch_regex_response_wait_flags() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--wait-response-url-regex",
        r"mtop\.taobao\..*\.detail",
        "--wait-response-body-regex",
        "SUCC[A-Z]+",
        "--wait-response-json-regex",
        r"data.url=^/item/\d+$",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(
        args.wait_response_url_regex
            .as_ref()
            .map(ResponseRegexArg::pattern),
        Some(r"mtop\.taobao\..*\.detail")
    );
    assert_eq!(
        args.wait_response_body_regex
            .as_ref()
            .map(ResponseRegexArg::pattern),
        Some("SUCC[A-Z]+")
    );
    let json = args
        .wait_response_json_regex
        .as_ref()
        .expect("JSON regex wait argument");
    assert_eq!(json.path, ["data".to_owned(), "url".to_owned()]);
    assert_eq!(json.pattern(), r"^/item/\d+$");
    assert!(args.wait_response_url.is_none());
    assert!(args.wait_response_body.is_none());
    assert!(args.wait_response_json.is_none());
}

#[test]
fn rejects_invalid_response_wait_regexes() {
    let cases = [
        (
            "--wait-response-url-regex",
            "[",
            "invalid --wait-response-url-regex regex",
        ),
        (
            "--wait-response-body-regex",
            "[",
            "invalid --wait-response-body-regex regex",
        ),
        (
            "--wait-response-json-regex",
            "data.url=[",
            "invalid --wait-response-json-regex regex",
        ),
    ];

    for (flag, value, expected) in cases {
        let error = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            flag,
            value,
            "https://example.com",
        ]))
        .unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn literal_and_regex_response_wait_flags_conflict_per_dimension() {
    let cases = [
        (
            "--wait-response-url",
            "/api/items",
            "--wait-response-url-regex",
            "/api/.*",
        ),
        (
            "--wait-response-body",
            "ready",
            "--wait-response-body-regex",
            "ready|done",
        ),
        (
            "--wait-response-json",
            "data.state=ready",
            "--wait-response-json-regex",
            "data.state=ready|done",
        ),
    ];

    for (literal_flag, literal, regex_flag, regex) in cases {
        let error = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "fetch",
            literal_flag,
            literal,
            regex_flag,
            regex,
            "https://example.com",
        ]))
        .unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn parses_fetch_domstable_wait_until() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--wait-until",
        "domstable",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(args.wait_until, FetchWaitUntil::DomStable);
}

#[test]
fn parses_wait_flags_with_explicit_fetch_command() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--wait-selector",
        "#ready",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(args.wait_selector.as_deref(), Some("#ready"));
    assert_eq!(args.wait_until, FetchWaitUntil::Done);
}

#[test]
fn parses_fetch_network_policy_flags() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--http-no-proxy",
        "localhost,127.0.0.1",
        "--http-host-resolve",
        "web-platform.test:8443:127.0.0.1",
        "--http-host-resolve",
        "not-web-platform.test:8000:127.0.0.1",
        "--http-cache-dir",
        "/tmp/moli-cache",
        "--cookie-file",
        "/tmp/browser-cookies.txt",
        "--cookie-file",
        "/tmp/extra-cookies.txt",
        "--cookie-jar",
        "/tmp/final-cookies.txt",
        "--block-private-networks",
        "--block-cidrs",
        "198.18.0.0/15,203.0.113.0/24",
        "https://example.com",
    ]))
    .unwrap();

    let Commands::Fetch(args) = cli.command else {
        panic!("expected fetch command");
    };

    assert_eq!(
        args.common.http_no_proxy.as_deref(),
        Some("localhost,127.0.0.1")
    );
    assert_eq!(
        args.common.http_host_resolve,
        [
            "web-platform.test:8443:127.0.0.1".to_owned(),
            "not-web-platform.test:8000:127.0.0.1".to_owned()
        ]
    );
    assert_eq!(
        args.common.http_cache_dir.as_deref(),
        Some("/tmp/moli-cache")
    );
    assert_eq!(
        args.common.cookie_file,
        [
            "/tmp/browser-cookies.txt".to_owned(),
            "/tmp/extra-cookies.txt".to_owned()
        ]
    );
    assert_eq!(args.cookie_jar.as_deref(), Some("/tmp/final-cookies.txt"));
    assert!(args.common.block_private_networks);
    assert_eq!(
        args.common.block_cidrs.as_deref(),
        Some("198.18.0.0/15,203.0.113.0/24")
    );
}

#[test]
fn app_config_from_cli_applies_http_host_resolve_entries() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "serve",
        "--http-host-resolve",
        "web-platform.test:8443:127.0.0.1",
        "--http-host-resolve",
        "not-web-platform.test:8000:127.0.0.1",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(
        config.browser.fetch().http_host_resolve(),
        [
            "web-platform.test:8443:127.0.0.1".to_owned(),
            "not-web-platform.test:8000:127.0.0.1".to_owned()
        ]
    );
}

#[test]
fn app_config_rejects_invalid_http_host_resolve_entry() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "serve",
        "--http-host-resolve",
        "web-platform.test:not-a-port:127.0.0.1",
    ]))
    .unwrap();

    let error = AppConfig::from_cli(&cli).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("invalid --http-host-resolve port"),
        "{error:#}"
    );
}

#[test]
fn app_config_rejects_prefixed_http_host_resolve_entries() {
    for entry in [
        "+web-platform.test:8443:127.0.0.1",
        "-web-platform.test:8443",
        "-web-platform.test:8443:127.0.0.1",
    ] {
        let option = format!("--http-host-resolve={entry}");
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "serve",
            option.as_str(),
        ]))
        .unwrap();

        let error = AppConfig::from_cli(&cli).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not support `+` or `-` prefixes"),
            "{error:#}"
        );
    }
}

#[test]
fn private_network_exceptions_enable_blocking_for_fetch_and_serve() {
    for mut args in [vec!["moli", "serve"], vec!["moli", "fetch", "about:blank"]] {
        args.extend([
            "--block-private-networks-except",
            "LOCALHOST,127.0.0.1",
            "--block-private-networks-except",
            "[::1]",
        ]);
        let config = AppConfig::from_cli(&Cli::try_parse_from(args).unwrap()).unwrap();
        let fetch = config.browser.fetch();
        assert!(fetch.block_private_networks());
        let hosts: Vec<_> = fetch
            .allowed_private_hosts()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(hosts, ["localhost", "127.0.0.1", "[::1]"]);
    }
}

#[test]
fn private_network_exceptions_require_exact_hosts() {
    for name in [
        "",
        "*.test",
        "localhost,",
        "localhost:80",
        "http://localhost",
        "u@host",
        "x%2etest",
    ] {
        let error = Cli::try_parse_from(["moli", "serve", "--block-private-networks-except", name])
            .unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::ValueValidation,
            "{name}"
        );
    }
}

#[test]
fn app_config_applies_block_cidrs() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "serve",
        "--block-cidrs",
        "198.18.0.0/15, 2001:db8::/32",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    let block_cidrs: Vec<_> = config
        .browser
        .fetch()
        .block_cidrs()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(block_cidrs, ["198.18.0.0/15", "2001:db8::/32"]);
}

#[test]
fn app_config_rejects_invalid_block_cidrs() {
    for (value, expected) in [
        (
            "198.18.0.0/15,not-a-cidr,203.0.113.0/24",
            "invalid --block-cidrs entry `not-a-cidr`",
        ),
        (
            "198.18.0.0/15,,203.0.113.0/24",
            "invalid --block-cidrs entry: CIDR must not be empty",
        ),
        ("", "invalid --block-cidrs entry: CIDR must not be empty"),
    ] {
        let option = format!("--block-cidrs={value}");
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "serve",
            option.as_str(),
        ]))
        .unwrap();

        let error = AppConfig::from_cli(&cli).unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn removed_cookie_cache_flag_is_rejected() {
    let error = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--cookie-cache-file",
        "/tmp/moli-cookies.json",
        "https://example.com",
    ]))
    .unwrap_err();

    assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
}

#[test]
fn removed_temporary_http_cache_flag_is_rejected() {
    for args in [
        vec![
            "moli",
            "fetch",
            "--temporary-http-cache",
            "https://example.com",
        ],
        vec!["moli", "serve", "--temporary-http-cache"],
    ] {
        let error = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }
}

#[test]
fn app_config_leaves_profile_cache_resolution_to_the_storage_partition() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--profile-dir",
        "/tmp/moli-profile",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(
        config.browser.profile_dir(),
        Some(std::path::Path::new("/tmp/moli-profile"))
    );
    assert!(config.browser.fetch().http_cache_store().is_none());
}

#[test]
fn app_config_explicit_http_cache_dir_overrides_profile_default() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--profile-dir",
        "/tmp/moli-profile",
        "--http-cache-dir",
        "/tmp/moli-cache",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(
        config.browser.fetch().http_cache_dir(),
        Some("/tmp/moli-cache")
    );
}

#[test]
fn app_config_from_cli_defaults_http_transfer_timeout_to_zero() {
    for args in [
        vec!["moli", "fetch", "https://example.com"],
        vec!["moli", "serve"],
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(config.browser.fetch().request_timeout_ms(), 0);
    }
}

#[test]
fn app_config_from_cli_applies_http_timeout_options_and_aliases() {
    for (timeout_flag, connect_timeout_flag) in [
        ("--http-timeout", "--http-connect-timeout"),
        ("--http-timeout-ms", "--http-connect-timeout-ms"),
    ] {
        for (command, url) in [("fetch", Some("https://example.com")), ("serve", None)] {
            let args = [
                "moli",
                command,
                timeout_flag,
                "1200",
                connect_timeout_flag,
                "800",
            ];
            let cli = Cli::try_parse_from(normalize_args_for_compat(args.into_iter().chain(url)))
                .unwrap();
            let config = AppConfig::from_cli(&cli).unwrap();
            assert_eq!(config.browser.fetch().request_timeout_ms(), 1200);
            assert_eq!(config.browser.fetch().http_connect_timeout_ms(), Some(800));
        }
    }
}

#[test]
fn app_config_from_fetch_cli_enables_image_fetch() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--image",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert!(config.browser.image_fetch_enabled());
}

#[test]
fn app_config_from_fetch_cli_disables_script_execution_only_when_requested() {
    let enabled = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "https://example.com",
    ]))
    .unwrap();
    assert!(
        !AppConfig::from_cli(&enabled)
            .unwrap()
            .browser
            .script_execution_disabled()
    );

    let disabled = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--disable-js",
        "https://example.com",
    ]))
    .unwrap();
    assert!(
        AppConfig::from_cli(&disabled)
            .unwrap()
            .browser
            .script_execution_disabled()
    );
}

#[test]
fn app_config_from_fetch_cli_disables_author_styles_only_when_requested() {
    let enabled = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "https://example.com",
    ]))
    .unwrap();
    assert!(
        !AppConfig::from_cli(&enabled)
            .unwrap()
            .browser
            .author_styles_disabled()
    );

    let disabled = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--disable-css",
        "https://example.com",
    ]))
    .unwrap();
    assert!(
        AppConfig::from_cli(&disabled)
            .unwrap()
            .browser
            .author_styles_disabled()
    );
}

#[test]
fn app_config_from_serve_cli_enables_image_fetch() {
    let cli = Cli::try_parse_from(normalize_args_for_compat(["moli", "serve", "--image"])).unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert!(config.browser.image_fetch_enabled());
}

#[test]
fn cors_checks_are_opt_out_for_fetch_and_serve() {
    for mut args in [
        vec!["moli", "fetch", "https://example.com"],
        vec!["moli", "serve"],
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat(args.clone())).unwrap();
        assert!(
            !AppConfig::from_cli(&cli)
                .unwrap()
                .browser
                .fetch()
                .web_security_disabled()
        );
        args.push("--disable-web-security");
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        assert!(
            AppConfig::from_cli(&cli)
                .unwrap()
                .browser
                .fetch()
                .web_security_disabled()
        );
    }
}

#[test]
fn app_config_defaults_all_optional_resource_fetches_off_for_fetch_and_serve() {
    for args in [
        vec!["moli", "fetch", "https://example.com"],
        vec!["moli", "serve"],
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat(args.clone())).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.browser.optional_resource_fetch_mask(),
            OptionalResourceFetchMask::NONE,
            "default command {args:?} enabled an optional resource"
        );
    }
}

#[test]
fn app_config_defaults_layout_to_mock_for_fetch_and_serve() {
    for args in [
        vec!["moli", "fetch", "https://example.com"],
        vec!["moli", "serve"],
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.browser.layout_policy(),
            moli_core::LayoutPolicy::Mock
        );
        assert!(!config.browser.scrollbars_hidden());
    }
}

#[test]
fn layout_selects_on_demand_policy_for_fetch_and_serve() {
    for args in [
        vec!["moli", "fetch", "--layout", "https://example.com"],
        vec!["moli", "serve", "--layout"],
        vec!["moli", "fetch", "--lazy", "https://example.com"],
        vec!["moli", "serve", "--lazy"],
    ] {
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.browser.layout_policy(),
            moli_core::LayoutPolicy::Lazy
        );
    }
}

#[test]
fn scrollbars_are_opt_in_for_layout_fetch_and_serve() {
    for command in ["fetch", "serve"] {
        for visible in [false, true] {
            let mut args = vec!["moli", command, "--layout"];
            if visible {
                args.push("--scrollbars");
            }
            if command == "fetch" {
                args.push("about:blank");
            }
            let cli = Cli::try_parse_from(args).unwrap();
            let config = AppConfig::from_cli(&cli).unwrap();
            assert_eq!(config.browser.scrollbars_hidden(), !visible);
            assert_eq!(
                config.browser.layout_policy(),
                moli_core::LayoutPolicy::Lazy
            );
        }
    }
}

#[test]
fn scrollbars_require_enabled_layout_from_cli_or_environment() {
    for command in ["fetch", "serve"] {
        for (case, layout_env, explicit_layout, scrollbars_env, expected) in [
            ("missing", None, false, None, false),
            ("true", Some("true"), false, None, true),
            ("one", Some("1"), false, None, true),
            ("false", Some("false"), false, None, false),
            ("zero", Some("0"), false, None, false),
            ("cli-overrides", Some("false"), true, None, true),
            ("env-true-without-layout", None, false, Some("true"), false),
            ("env-one-without-layout", None, false, Some("1"), false),
            (
                "env-true-layout-disabled",
                Some("false"),
                false,
                Some("true"),
                false,
            ),
            (
                "env-one-layout-disabled",
                Some("0"),
                false,
                Some("1"),
                false,
            ),
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "parse_scrollbars_in_child_process",
                    "--nocapture",
                ])
                .env_remove("MOLI_LAYOUT")
                .env_remove("MOLI_REALTIME")
                .env_remove("MOLI_SCROLLBARS")
                .env("MOLI_TEST_SCROLLBARS_COMMAND", command)
                .env(
                    "MOLI_TEST_SCROLLBARS_CLI_FLAG",
                    scrollbars_env.is_none().to_string(),
                )
                .env(
                    "MOLI_TEST_SCROLLBARS_CLI_LAYOUT",
                    explicit_layout.to_string(),
                )
                .env("MOLI_TEST_SCROLLBARS_EXPECTED", expected.to_string());
            if let Some(value) = layout_env {
                child.env("MOLI_LAYOUT", value);
            }
            if let Some(value) = scrollbars_env {
                child.env("MOLI_SCROLLBARS", value);
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{command}/{case}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn parse_scrollbars_in_child_process() {
    let Ok(command) = std::env::var("MOLI_TEST_SCROLLBARS_COMMAND") else {
        return;
    };
    let explicit_layout = std::env::var("MOLI_TEST_SCROLLBARS_CLI_LAYOUT").unwrap() == "true";
    let expected = std::env::var("MOLI_TEST_SCROLLBARS_EXPECTED").unwrap() == "true";
    let mut args = vec!["moli", command.as_str()];
    if std::env::var("MOLI_TEST_SCROLLBARS_CLI_FLAG").unwrap() == "true" {
        args.push("--scrollbars");
    }
    if explicit_layout {
        args.push("--layout");
    }
    if command == "fetch" {
        args.push("about:blank");
    }
    let result = Cli::try_parse_from(args)
        .map_err(anyhow::Error::from)
        .and_then(|cli| AppConfig::from_cli(&cli));
    if expected {
        let config = result.unwrap();
        assert!(!config.browser.scrollbars_hidden());
        assert_eq!(
            config.browser.layout_policy(),
            moli_core::LayoutPolicy::Lazy
        );
    } else {
        assert!(result.unwrap_err().to_string().contains("--lazy"));
    }
}

#[test]
fn screencast_interval_requires_layout_and_accepts_positive_milliseconds() {
    for interval_ms in ["1", "16", "17", "33", "250", "1000", "1500", "4294967295"] {
        let cli = Cli::try_parse_from(normalize_args_for_compat([
            "moli",
            "serve",
            "--layout",
            "--screencast-interval",
            interval_ms,
        ]))
        .unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.server.screencast_interval_ms,
            interval_ms.parse::<u32>().unwrap()
        );
    }

    for args in [
        vec!["moli", "serve", "--screencast-interval", "33"],
        vec!["moli", "serve", "--layout", "--screencast-interval", "0"],
        vec!["moli", "serve", "--layout", "--screencast-interval", "-1"],
        vec!["moli", "serve", "--layout", "--screencast-interval", "1.5"],
        vec![
            "moli",
            "serve",
            "--layout",
            "--screencast-interval",
            "4294967296",
        ],
        vec!["moli", "serve", "--layout", "--cdp-screencast-fps", "30"],
    ] {
        assert!(Cli::try_parse_from(normalize_args_for_compat(args)).is_err());
    }
}

#[test]
fn screencast_interval_defaults_to_one_second() {
    for args in [vec!["moli", "serve"], vec!["moli", "serve", "--layout"]] {
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(config.server.screencast_interval_ms, 1000);
    }
}

#[test]
fn env_flags_are_fallbacks_and_cli_flags_take_priority() {
    for (case, env_value, expected, scrollbars_env, expected_scrollbars) in [
        ("env-enables", "true", true, Some("true"), true),
        ("env-disables", "false", false, Some("false"), false),
        ("env-one-enables", "1", true, Some("1"), true),
        ("env-zero-disables", "0", false, Some("0"), false),
        ("cli-overrides-env", "0", true, Some("0"), true),
        ("scrollbars-hidden", "true", true, Some("false"), false),
        ("scrollbars-hidden-zero", "true", true, Some("0"), false),
        ("scrollbars-default", "true", true, None, false),
    ] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "parse_env_flags_in_child_process", "--nocapture"])
            .env("MOLI_TEST_ENV_FLAG_CASE", case)
            .env("MOLI_TEST_ENV_FLAG_EXPECTED", expected.to_string())
            .env(
                "MOLI_TEST_ENV_FLAG_SCROLLBARS_EXPECTED",
                expected_scrollbars.to_string(),
            )
            .env("MOLI_LAYOUT", env_value)
            .env("MOLI_RESOURCE", env_value)
            .env("MOLI_BLOCK_PRIVATE_NETWORKS", env_value)
            .env_remove("MOLI_SCROLLBARS");
        if let Some(value) = scrollbars_env {
            child.env("MOLI_SCROLLBARS", value);
        }
        let output = child.output().unwrap();

        assert!(
            output.status.success(),
            "environment flag case {case:?} failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

#[test]
fn parse_env_flags_in_child_process() {
    let Ok(case) = std::env::var("MOLI_TEST_ENV_FLAG_CASE") else {
        return;
    };
    let expected = std::env::var("MOLI_TEST_ENV_FLAG_EXPECTED")
        .unwrap()
        .parse::<bool>()
        .unwrap();
    let expected_scrollbars = std::env::var("MOLI_TEST_ENV_FLAG_SCROLLBARS_EXPECTED")
        .unwrap()
        .parse::<bool>()
        .unwrap();

    for command in ["fetch", "serve"] {
        let mut args = vec!["moli", command];
        if case == "cli-overrides-env" {
            args.extend([
                "--layout",
                "--scrollbars",
                "--resource",
                "--block-private-networks",
            ]);
        }
        if command == "fetch" {
            args.push("about:blank");
        }
        let cli = Cli::try_parse_from(normalize_args_for_compat(&args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.browser.scrollbars_hidden(),
            expected && !expected_scrollbars
        );
        let common = match cli.command {
            Commands::Fetch(args) => args.common,
            Commands::Serve(args) => args.common,
            Commands::Import(_) => panic!("expected fetch or serve command"),
        };
        assert_eq!(common.lazy, expected);
        assert_eq!(common.scrollbars, expected_scrollbars);
        assert_eq!(common.resource, expected);
        assert_eq!(common.block_private_networks, expected);

        args.extend(["--block-private-networks-except", "localhost"]);
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert!(config.browser.fetch().block_private_networks());
        assert_eq!(
            config.browser.fetch().allowed_private_hosts()[0].to_string(),
            "localhost"
        );
    }
}

#[test]
fn removed_long_form_flags_are_rejected() {
    for flag in [
        "--hide-scrollbars",
        "--cdp-max-connections",
        "--cdp-max-pending-connections",
        "--no-layout",
        "--enable-all-resource-fetch",
        "--enable-image-fetch",
        "--enable-font-fetch",
        "--enable-audio-fetch",
        "--enable-video-fetch",
        "--enable-media-fetch",
        "--enable-text-track-fetch",
        "--log-format",
    ] {
        let error = Cli::try_parse_from(["moli", "serve", flag]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }
}

#[test]
fn each_optional_resource_flag_sets_exactly_one_mask_bit_for_fetch_and_serve() {
    let cases = [
        ("--image", OptionalResourceFetchMask::IMAGE),
        ("--font", OptionalResourceFetchMask::FONT),
        ("--audio", OptionalResourceFetchMask::AUDIO),
        ("--video", OptionalResourceFetchMask::VIDEO),
        ("--media", OptionalResourceFetchMask::MEDIA),
        ("--text-track", OptionalResourceFetchMask::TEXT_TRACK),
    ];

    for command in ["fetch", "serve"] {
        for (flag, expected) in cases {
            let mut args = vec!["moli", command, flag];
            if command == "fetch" {
                args.push("https://example.com");
            }
            let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
            let config = AppConfig::from_cli(&cli).unwrap();
            assert_eq!(
                config.browser.optional_resource_fetch_mask(),
                expected,
                "{command} {flag} must not alias another optional resource bit"
            );
        }
    }
}

#[test]
fn representative_optional_resource_flag_subsets_compose_for_fetch_and_serve() {
    let cases: [(&[&str], OptionalResourceFetchMask); 4] = [
        (
            &["--image", "--font"],
            OptionalResourceFetchMask::IMAGE | OptionalResourceFetchMask::FONT,
        ),
        (
            &["--audio", "--video"],
            OptionalResourceFetchMask::AUDIO | OptionalResourceFetchMask::VIDEO,
        ),
        (
            &["--font", "--media", "--text-track"],
            OptionalResourceFetchMask::FONT
                | OptionalResourceFetchMask::MEDIA
                | OptionalResourceFetchMask::TEXT_TRACK,
        ),
        (
            &["--image", "--audio", "--video", "--text-track"],
            OptionalResourceFetchMask::IMAGE
                | OptionalResourceFetchMask::AUDIO
                | OptionalResourceFetchMask::VIDEO
                | OptionalResourceFetchMask::TEXT_TRACK,
        ),
    ];

    for command in ["fetch", "serve"] {
        for (flags, expected) in cases {
            let mut args = vec!["moli", command];
            args.extend_from_slice(flags);
            if command == "fetch" {
                args.push("https://example.com");
            }
            let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
            let config = AppConfig::from_cli(&cli).unwrap();
            assert_eq!(
                config.browser.optional_resource_fetch_mask(),
                expected,
                "{command} subset {flags:?} produced the wrong optional-resource mask"
            );
        }
    }
}

#[test]
fn all_resource_flag_enables_the_full_mask_for_fetch_and_serve() {
    for command in ["fetch", "serve"] {
        let mut args = vec!["moli", command, "--resource"];
        if command == "fetch" {
            args.push("https://example.com");
        }
        let cli = Cli::try_parse_from(normalize_args_for_compat(args)).unwrap();
        let config = AppConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.browser.optional_resource_fetch_mask(),
            OptionalResourceFetchMask::ALL
        );
    }
}

#[test]
fn app_config_from_fetch_cli_disables_subframes() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--disable-subframes",
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert!(!config.browser.subframe_loading_enabled());
}

#[test]
fn app_config_from_serve_cli_disables_subframes() {
    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "serve",
        "--disable-subframes",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert!(!config.browser.subframe_loading_enabled());
}

#[test]
fn app_config_document_start_script_helpers_forward_to_browser_config() {
    let mut config = AppConfig::default();
    config.add_document_start_script("globalThis.__a = 1;");
    assert_eq!(
        config.document_start_scripts(),
        &["globalThis.__a = 1;".to_owned()]
    );

    let config = config.with_document_start_script("globalThis.__b = 2;");
    assert_eq!(
        config.document_start_scripts(),
        &[
            "globalThis.__a = 1;".to_owned(),
            "globalThis.__b = 2;".to_owned(),
        ]
    );
}

#[test]
fn app_config_from_cli_loads_document_start_scripts() {
    let path = std::env::temp_dir().join(format!("moli-doc-start-{}.js", std::process::id()));
    std::fs::write(&path, "globalThis.__fromFile = 2;").unwrap();

    let cli = Cli::try_parse_from(normalize_args_for_compat([
        "moli",
        "fetch",
        "--document-start-script",
        "globalThis.__inline = 1;",
        "--document-start-script-file",
        path.to_str().unwrap(),
        "https://example.com",
    ]))
    .unwrap();

    let config = AppConfig::from_cli(&cli).unwrap();
    assert_eq!(
        config.document_start_scripts(),
        &[
            "globalThis.__inline = 1;".to_owned(),
            "globalThis.__fromFile = 2;".to_owned(),
        ]
    );

    let _ = std::fs::remove_file(path);
}

#[cfg(any(
    target_os = "macos",
    target_env = "msvc",
    all(
        target_os = "linux",
        target_env = "gnu",
        any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "arm")
    )
))]
#[test]
fn cli_can_require_or_disable_the_partition_alloc_thread_cache() {
    for policy in ["1", "0"] {
        let output = Command::new(env!("CARGO_BIN_EXE_moli"))
            .env("MOLI_PA_THREAD_CACHE", policy)
            .arg("--version")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "MOLI_PA_THREAD_CACHE={policy}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
