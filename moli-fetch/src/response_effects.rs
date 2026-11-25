use std::borrow::Cow;

use anyhow::Result;
use moli_cookie_jar::{
    NetworkCookieRequestContext, SharedBrowserCookieStore, StoredCookieSetReport,
};
use url::Url;

use crate::{
    client_hints::{ClientHintResponseAction, ClientHintResponsePolicy, has_updated_accept_ch},
    clear_site_data::ClearSiteData,
};

/// Distinguishes a new intercepted response from an update to a received response.
#[derive(Clone, Copy)]
pub enum InterceptedResponseKind<'a> {
    Fulfill,
    Continue {
        previous_headers: &'a [(String, Vec<u8>)],
    },
}

impl InterceptedResponseKind<'_> {
    pub(crate) fn effect_headers<'a>(
        self,
        headers: &'a [(String, Vec<u8>)],
    ) -> Cow<'a, [(String, Vec<u8>)]> {
        match self {
            Self::Fulfill => Cow::Borrowed(headers),
            Self::Continue { previous_headers } => {
                let update_accept_ch = has_updated_accept_ch(previous_headers, headers);
                Cow::Owned(
                    headers
                        .iter()
                        .filter(|(name, value)| {
                            // Accept-CH replaces the opt-in with the complete declaration.
                            if name.eq_ignore_ascii_case("accept-ch") {
                                return update_accept_ch;
                            }
                            can_apply_response_effect(name)
                                && !previous_headers.iter().any(
                                    |(previous_name, previous_value)| {
                                        name.eq_ignore_ascii_case(previous_name)
                                            && value == previous_value
                                    },
                                )
                        })
                        .cloned()
                        .collect(),
                )
            }
        }
    }
}

pub(crate) fn can_apply_response_effect(name: &str) -> bool {
    name.eq_ignore_ascii_case("set-cookie")
        || name.eq_ignore_ascii_case("clear-site-data")
        || name.eq_ignore_ascii_case("accept-ch")
}

pub(crate) struct HttpResponseEffects {
    pub(crate) cookie_set_reports: Vec<StoredCookieSetReport>,
    pub(crate) client_hint_action: ClientHintResponseAction,
}

/// Apply the effects of newly received HTTP headers before delivering the
/// response or following a redirect. Cache replay and local responses do not
/// produce new HTTP headers.
pub(crate) fn apply_http_response_effects(
    cookie_store: &SharedBrowserCookieStore,
    response_url: &Url,
    headers: &[(String, Vec<u8>)],
    cookie_context: Option<&NetworkCookieRequestContext>,
    client_hint_policy: Option<&ClientHintResponsePolicy>,
    clear_site_storage: Option<&crate::clear_site_data::ClearSiteStorage>,
) -> Result<HttpResponseEffects> {
    let cookie_set_reports = match cookie_context {
        Some(context) => {
            let clear = ClearSiteData::from_network_response(response_url, headers);
            let reports = apply_cookie_effects(cookie_store, response_url, headers, context, clear.cookies)?;
            if clear.storage && let Some(clear_site_storage) = clear_site_storage {
                clear_site_storage.clear_for_response(response_url, context);
            }
            reports
        }
        None => Vec::new(),
    };
    let client_hint_action = client_hint_policy
        .map_or(ClientHintResponseAction::Continue, |policy| {
            policy.observe_response(response_url, headers)
        });
    Ok(HttpResponseEffects {
        cookie_set_reports,
        client_hint_action,
    })
}

fn apply_cookie_effects(
    cookie_store: &SharedBrowserCookieStore,
    response_url: &Url,
    headers: &[(String, Vec<u8>)],
    request_context: &NetworkCookieRequestContext,
    clear_cookies: bool,
) -> Result<Vec<StoredCookieSetReport>> {
    let mut store = cookie_store.lock()?;
    let reports =
        store.store_response_headers_with_context_reports(response_url, headers, request_context);
    if clear_cookies {
        store.clear_cookies_for_response_site(response_url, request_context);
    }
    Ok(reports)
}
