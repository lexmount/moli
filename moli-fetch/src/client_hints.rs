use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use moli_browser_profile::BrowserIdentityProfile;
use moli_url::{is_potentially_trustworthy_url, origin_ascii_serialization, same_origin};
use parking_lot::Mutex;
use url::Url;

use crate::{FetchConfig, Request};

pub(crate) type SharedClientHintPreferences = Arc<Mutex<ClientHintPreferences>>;
pub(crate) type SharedNavigationClientHintRestarts = Arc<Mutex<BTreeSet<String>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientHintResponseAction {
    Continue,
    RestartNavigation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ClientHint {
    PrefersColorScheme,
    Ua,
    UaArch,
    UaBitness,
    UaFormFactors,
    UaFullVersion,
    UaFullVersionList,
    UaMobile,
    UaModel,
    UaPlatform,
    UaPlatformVersion,
    UaWow64,
}

impl ClientHint {
    fn from_header_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "sec-ch-prefers-color-scheme" => Some(Self::PrefersColorScheme),
            "sec-ch-ua" => Some(Self::Ua),
            "sec-ch-ua-arch" => Some(Self::UaArch),
            "sec-ch-ua-bitness" => Some(Self::UaBitness),
            "sec-ch-ua-form-factors" => Some(Self::UaFormFactors),
            "sec-ch-ua-full-version" => Some(Self::UaFullVersion),
            "sec-ch-ua-full-version-list" => Some(Self::UaFullVersionList),
            "sec-ch-ua-mobile" => Some(Self::UaMobile),
            "sec-ch-ua-model" => Some(Self::UaModel),
            "sec-ch-ua-platform" => Some(Self::UaPlatform),
            "sec-ch-ua-platform-version" => Some(Self::UaPlatformVersion),
            "sec-ch-ua-wow64" => Some(Self::UaWow64),
            _ => None,
        }
    }

    fn header_name(self) -> &'static str {
        match self {
            Self::PrefersColorScheme => "Sec-CH-Prefers-Color-Scheme",
            Self::Ua => "Sec-CH-UA",
            Self::UaArch => "Sec-CH-UA-Arch",
            Self::UaBitness => "Sec-CH-UA-Bitness",
            Self::UaFormFactors => "Sec-CH-UA-Form-Factors",
            Self::UaFullVersion => "Sec-CH-UA-Full-Version",
            Self::UaFullVersionList => "Sec-CH-UA-Full-Version-List",
            Self::UaMobile => "Sec-CH-UA-Mobile",
            Self::UaModel => "Sec-CH-UA-Model",
            Self::UaPlatform => "Sec-CH-UA-Platform",
            Self::UaPlatformVersion => "Sec-CH-UA-Platform-Version",
            Self::UaWow64 => "Sec-CH-UA-WoW64",
        }
    }

    fn value(
        self,
        identity: &BrowserIdentityProfile,
        request: &Request,
        url: &Url,
    ) -> Option<String> {
        match self {
            Self::PrefersColorScheme => {
                let scheme = if request.prefers_dark_color_scheme {
                    "dark"
                } else {
                    "light"
                };
                allows_color_scheme_hint(request, url).then(|| scheme.to_owned())
            }
            _ if !identity.has_user_agent_metadata() => None,
            Self::Ua => identity.sec_ch_ua_value(),
            Self::UaArch => Some(quoted_header_value(identity.architecture())),
            Self::UaBitness => Some(quoted_header_value(identity.bitness())),
            Self::UaFormFactors => Some(
                identity
                    .form_factors()
                    .iter()
                    .map(|value| quoted_header_value(value))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Self::UaFullVersion => (!identity.full_version().is_empty())
                .then(|| quoted_header_value(identity.full_version())),
            Self::UaFullVersionList => identity.sec_ch_ua_full_version_list_value(),
            Self::UaMobile => Some(if identity.mobile() { "?1" } else { "?0" }.to_owned()),
            Self::UaModel => Some(quoted_header_value(identity.model())),
            Self::UaPlatform => Some(quoted_header_value(identity.platform())),
            Self::UaPlatformVersion => Some(quoted_header_value(identity.platform_version())),
            Self::UaWow64 => Some(if identity.wow64() { "?1" } else { "?0" }.to_owned()),
        }
    }

    fn is_low_entropy(self) -> bool {
        matches!(self, Self::Ua | Self::UaMobile | Self::UaPlatform)
    }
}

// The default allowlist is 'self'. An opt-in learned in another tab must
// not expose the preference when that origin is embedded as a third party.
fn allows_color_scheme_hint(request: &Request, url: &Url) -> bool {
    request.is_top_level_navigation_request()
        || (request
            .request_origin()
            .is_some_and(|origin| origin.same_origin_url(url))
            && request
                .cookie_context
                .browser_context
                .top_frame_origin_url
                .as_ref()
                .is_none_or(|top| same_origin(top, url)))
}

#[derive(Debug, Default)]
pub(crate) struct ClientHintPreferences {
    enabled_by_origin: BTreeMap<String, BTreeSet<ClientHint>>,
}

impl ClientHintPreferences {
    fn enabled_for_url(&self, url: &Url) -> BTreeSet<ClientHint> {
        self.enabled_by_origin
            .get(&origin_ascii_serialization(url))
            .cloned()
            .unwrap_or_default()
    }

    fn replace_for_origin(&mut self, origin: String, enabled: BTreeSet<ClientHint>) {
        if enabled.is_empty() {
            self.enabled_by_origin.remove(&origin);
        } else {
            self.enabled_by_origin.insert(origin, enabled);
        }
    }

    fn clear_origin(&mut self, origin: &str) {
        self.enabled_by_origin.remove(origin);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClientHintResponsePolicy {
    preferences: SharedClientHintPreferences,
    navigation_restarts: Option<SharedNavigationClientHintRestarts>,
    sent_hints: BTreeSet<ClientHint>,
    is_top_level_navigation: bool,
}

impl ClientHintResponsePolicy {
    pub(crate) fn for_intercepted_response(
        preferences: &SharedClientHintPreferences,
        request: &Request,
    ) -> Self {
        Self {
            preferences: Arc::clone(preferences),
            navigation_restarts: None,
            sent_hints: BTreeSet::new(),
            is_top_level_navigation: request.is_top_level_navigation_request(),
        }
    }

    pub(crate) fn observe_response(
        &self,
        response_url: &Url,
        response_headers: &[(String, Vec<u8>)],
    ) -> ClientHintResponseAction {
        // Chromium only persists Accept-CH from a main-frame navigation.
        // Subresource and child-frame responses must not mutate browser-context
        // preferences for later requests.
        if !self.is_top_level_navigation || !is_potentially_trustworthy_url(response_url) {
            return ClientHintResponseAction::Continue;
        }

        let origin = origin_ascii_serialization(response_url);
        let accept_ch = parse_client_hint_header(response_headers, "accept-ch");
        let clears_client_hints = clear_site_data_clears_client_hints(response_headers);
        let Some(accepted_hints) = accept_ch else {
            if clears_client_hints {
                self.preferences.lock().clear_origin(&origin);
            }
            return ClientHintResponseAction::Continue;
        };
        // An intercepted response is already supplied by the caller. Only an
        // owning network request can be restarted with newly accepted hints.
        let restart = self.navigation_restarts.as_ref().filter(|_| {
            parse_client_hint_header(response_headers, "critical-ch").is_some_and(|critical| {
                critical
                    .intersection(&accepted_hints)
                    .any(|hint| !self.sent_hints.contains(hint))
            })
        });

        let mut preferences = self.preferences.lock();
        if clears_client_hints {
            preferences.clear_origin(&origin);
        }
        preferences.replace_for_origin(origin.clone(), accepted_hints);
        drop(preferences);

        if restart.is_some_and(|restarts| restarts.lock().insert(origin)) {
            ClientHintResponseAction::RestartNavigation
        } else {
            ClientHintResponseAction::Continue
        }
    }
}

pub(crate) struct PreparedClientHintRequest {
    pub(crate) request: Request,
    pub(crate) response_policy: ClientHintResponsePolicy,
}

pub(crate) fn prepare_client_hint_request(
    preferences: &SharedClientHintPreferences,
    navigation_restarts: &SharedNavigationClientHintRestarts,
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
) -> PreparedClientHintRequest {
    let identity = request.browser_identity(config);
    let browser_request =
        request.is_navigation_request() || request.browser_request_metadata().is_some();
    let mut effective_request = request.clone();
    let mut sent_hints = configured_client_hint_names(config, request);

    // All three low-entropy hints are present together. The transport
    // formats their values once, when it builds the outgoing headers.
    if browser_request && identity.has_user_agent_metadata() {
        sent_hints.extend([ClientHint::Ua, ClientHint::UaMobile, ClientHint::UaPlatform]);
    }

    if browser_request && is_potentially_trustworthy_url(request_url) {
        let enabled_hints = preferences.lock().enabled_for_url(request_url);
        for hint in enabled_hints {
            if hint.is_low_entropy() || sent_hints.contains(&hint) {
                continue;
            }
            let Some(value) = hint.value(identity, request, request_url) else {
                continue;
            };
            effective_request
                .request_headers
                .push((hint.header_name().to_owned(), value.into_bytes()));
            sent_hints.insert(hint);
        }
    }

    PreparedClientHintRequest {
        request: effective_request,
        response_policy: ClientHintResponsePolicy {
            preferences: Arc::clone(preferences),
            navigation_restarts: Some(Arc::clone(navigation_restarts)),
            sent_hints,
            is_top_level_navigation: request.is_top_level_navigation_request(),
        },
    }
}

fn quoted_header_value(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        if matches!(character, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

fn configured_client_hint_names(config: &FetchConfig, request: &Request) -> BTreeSet<ClientHint> {
    config
        .default_request_headers()
        .iter()
        .map(|(name, _)| name)
        .chain(request.request_headers.iter().map(|(name, _)| name))
        .filter_map(|name| ClientHint::from_header_name(name))
        .collect()
}

pub(crate) fn has_updated_accept_ch(
    previous_headers: &[(String, Vec<u8>)],
    headers: &[(String, Vec<u8>)],
) -> bool {
    // An absent field leaves the opt-in in place, while an empty field
    // explicitly declares an empty set.
    let Some(hints) = parse_client_hint_header(headers, "accept-ch") else {
        return false;
    };
    parse_client_hint_header(previous_headers, "accept-ch") != Some(hints)
}

fn parse_client_hint_header(
    headers: &[(String, Vec<u8>)],
    header_name: &str,
) -> Option<BTreeSet<ClientHint>> {
    let values = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(header_name))
        .map(|(_, value)| crate::decode_header_value(value))
        .collect::<Vec<_>>();
    if values.is_empty() {
        return None;
    }
    Some(
        values
            .iter()
            .flat_map(|value| value.split(','))
            .filter_map(ClientHint::from_header_name)
            .collect(),
    )
}

fn clear_site_data_clears_client_hints(headers: &[(String, Vec<u8>)]) -> bool {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("clear-site-data"))
        .any(|(_, value)| {
            crate::decode_header_value(value)
                .split(',')
                .map(|directive| directive.trim().trim_matches('"'))
                .any(|directive| directive.eq_ignore_ascii_case("clientHints") || directive == "*")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared_preferences() -> SharedClientHintPreferences {
        Arc::new(Mutex::new(ClientHintPreferences::default()))
    }

    fn shared_restarts() -> SharedNavigationClientHintRestarts {
        Arc::new(Mutex::new(BTreeSet::new()))
    }

    #[test]
    fn quoted_header_value_escapes_structured_header_string_delimiters() {
        assert_eq!(quoted_header_value("x86\"\\64"), "\"x86\\\"\\\\64\"");
    }

    #[test]
    fn low_entropy_hints_follow_the_request_identity() {
        let mut config = FetchConfig::default();
        let request = Request::get("https://example.test/").unwrap();
        for ua in [None, Some("PlainBrowser/1")] {
            if let Some(ua) = ua {
                config.set_user_agent(ua);
            }
            let sent = prepare_client_hint_request(
                &shared_preferences(),
                &shared_restarts(),
                &config,
                &request,
                &request.url,
            )
            .response_policy
            .sent_hints;
            for hint in [ClientHint::Ua, ClientHint::UaMobile, ClientHint::UaPlatform] {
                let value = hint.value(request.browser_identity(&config), &request, &request.url);
                assert_eq!(sent.contains(&hint), value.is_some());
            }
        }
    }

    #[test]
    fn only_clear_site_data_directives_can_reset_hints() {
        let mut headers = vec![
            ("Example".into(), b"*".to_vec()),
            ("Clear-Site-Data".into(), br#""cache", "cookies""#.to_vec()),
        ];
        assert!(!clear_site_data_clears_client_hints(&headers));
        headers.push(("cLEAR-site-data".into(), b"\xff, \"CLIENTHINTS\"".to_vec()));
        assert!(clear_site_data_clears_client_hints(&headers));
    }

    #[test]
    fn critical_hints_restart_once_and_are_added_to_the_next_request() {
        let config = FetchConfig::default();
        let request = Request::get("https://example.test/").unwrap();
        let preferences = shared_preferences();
        let restarts = shared_restarts();
        let first =
            prepare_client_hint_request(&preferences, &restarts, &config, &request, &request.url);
        let headers: Vec<(String, Vec<u8>)> = vec![
            (
                "Accept-CH".to_owned(),
                b"Sec-CH-UA-Arch, Sec-CH-UA-Full-Version-List".to_vec(),
            ),
            (
                "Critical-CH".to_owned(),
                b"Sec-CH-UA-Arch, Sec-CH-UA-Full-Version-List".to_vec(),
            ),
        ];

        assert_eq!(
            first
                .response_policy
                .observe_response(&request.url, &headers),
            ClientHintResponseAction::RestartNavigation
        );
        let second =
            prepare_client_hint_request(&preferences, &restarts, &config, &request, &request.url);
        assert!(second.request.request_headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("sec-ch-ua-arch") && value == b"\"x86\""
        }));
        assert!(second.request.request_headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("sec-ch-ua-full-version-list")
                && value
                    .windows(b"156.0.8078.74".len())
                    .any(|part| part == b"156.0.8078.74")
        }));
        assert_eq!(
            second
                .response_policy
                .observe_response(&request.url, &headers),
            ClientHintResponseAction::Continue
        );
    }

    #[test]
    fn color_scheme_hint_is_limited_to_the_opted_in_first_party() {
        let config = FetchConfig::default();
        let preferences = shared_preferences();
        let restarts = shared_restarts();
        let nav = Request::get("https://example.test/").unwrap();
        let other = Url::parse("https://other.test/").unwrap();
        let prepare = |request: &Request, url: &Url| {
            prepare_client_hint_request(&preferences, &restarts, &config, request, url)
        };
        let first = prepare(&nav, &nav.url);
        assert!(first.request.request_headers.is_empty());
        assert_eq!(
            first.response_policy.observe_response(
                &nav.url,
                &[
                    ("Accept-CH".to_owned(), b"Sec-CH-UA".to_vec()),
                    (
                        "accept-ch".to_owned(),
                        b"Sec-CH-Prefers-Color-Scheme".to_vec()
                    ),
                ],
            ),
            ClientHintResponseAction::Continue
        );
        assert!(prepare(&nav, &other).request.request_headers.is_empty());

        let fetch = nav
            .clone()
            .with_request_mode(crate::RequestMode::Cors)
            .with_browser_request_metadata(crate::BrowserRequestMetadata::Fetch)
            .with_initiator_url(&nav.url)
            .with_request_origin(moli_url::WebOrigin::from_url(&nav.url));
        let headers = |request: &Request| prepare(request, &nav.url).request.request_headers;
        assert!(
            headers(&fetch)
                .iter()
                .any(|(name, value)| name == "Sec-CH-Prefers-Color-Scheme" && value == b"light")
        );
        assert!(headers(&fetch.clone().with_top_frame_origin_url(&other)).is_empty());
        assert!(
            headers(&fetch.with_request_origin(moli_url::WebOrigin::from_url(&other))).is_empty()
        );
    }

    #[test]
    fn preferences_are_origin_scoped_and_clear_site_data_removes_them() {
        let config = FetchConfig::default();
        let request = Request::get("https://example.test/").unwrap();
        let preferences = shared_preferences();
        let restarts = shared_restarts();
        let first =
            prepare_client_hint_request(&preferences, &restarts, &config, &request, &request.url);
        assert_eq!(
            first.response_policy.observe_response(
                &request.url,
                &[("Accept-CH".to_owned(), b"Sec-CH-UA-Arch".to_vec())],
            ),
            ClientHintResponseAction::Continue
        );

        let other = Request::get("https://other.test/").unwrap();
        let other_prepared = prepare_client_hint_request(
            &preferences,
            &shared_restarts(),
            &config,
            &other,
            &other.url,
        );
        assert!(other_prepared.request.request_headers.is_empty());

        let clear = prepare_client_hint_request(
            &preferences,
            &shared_restarts(),
            &config,
            &request,
            &request.url,
        );
        clear.response_policy.observe_response(
            &request.url,
            &[("Clear-Site-Data".to_owned(), b"\"clientHints\"".to_vec())],
        );
        let after_clear = prepare_client_hint_request(
            &preferences,
            &shared_restarts(),
            &config,
            &request,
            &request.url,
        );
        assert!(after_clear.request.request_headers.is_empty());
    }

    #[test]
    fn subframe_navigation_response_does_not_persist_high_entropy_hints() {
        let config = FetchConfig::default();
        let request = Request::new("GET", "https://frame.test/", None, Vec::new())
            .unwrap()
            .with_request_mode(crate::RequestMode::Navigate)
            .with_subframe_context(true)
            .with_subframe_navigation_cookie_context();
        let preferences = shared_preferences();
        let restarts = shared_restarts();
        let prepared =
            prepare_client_hint_request(&preferences, &restarts, &config, &request, &request.url);

        assert_eq!(
            prepared.response_policy.observe_response(
                &request.url,
                &[("Accept-CH".to_owned(), b"Sec-CH-UA-Arch".to_vec())],
            ),
            ClientHintResponseAction::Continue
        );

        let next =
            prepare_client_hint_request(&preferences, &restarts, &config, &request, &request.url);
        assert!(
            !next
                .request
                .request_headers
                .iter()
                .any(|(name, _)| { name.eq_ignore_ascii_case("sec-ch-ua-arch") })
        );
    }

    #[test]
    fn high_entropy_values_are_serialized_from_the_canonical_identity() {
        let identity = BrowserIdentityProfile::new(
            "Mozilla/5.0 Chrome/146.1.2.3 Safari/537.36",
            "fr-CA,fr;q=0.8",
        );
        let request = Request::get("https://example.test/").unwrap();
        let value = |hint: ClientHint| hint.value(&identity, &request, &request.url);

        assert_eq!(
            value(ClientHint::Ua).as_deref(),
            Some("\"Chromium\";v=\"146\", \"Not-A.Brand\";v=\"24\", \"Google Chrome\";v=\"146\"")
        );
        assert_eq!(
            value(ClientHint::UaFullVersionList).as_deref(),
            Some(
                "\"Chromium\";v=\"146.1.2.3\", \"Not-A.Brand\";v=\"24.0.0.0\", \"Google Chrome\";v=\"146.1.2.3\""
            )
        );
        assert_eq!(
            value(ClientHint::UaFullVersion).as_deref(),
            Some("\"146.1.2.3\"")
        );
        assert_eq!(
            value(ClientHint::UaFormFactors).as_deref(),
            Some("\"Desktop\"")
        );
    }
}
