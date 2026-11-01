pub(crate) use moli_fetch::validate_cors_response_chain;

#[derive(Debug)]
pub(crate) enum OpaqueResponsePolicyViolation {
    Explicit(String),
    Defaulted { due_to_coep: bool, due_to_dip: bool },
}

impl OpaqueResponsePolicyViolation {
    pub(crate) fn is_due_to_coep(&self) -> bool {
        matches!(
            self,
            Self::Defaulted {
                due_to_coep: true,
                ..
            }
        )
    }

    pub(crate) fn is_due_to_dip(&self) -> bool {
        matches!(
            self,
            Self::Defaulted {
                due_to_dip: true,
                ..
            }
        )
    }
}

pub(crate) fn check_opaque_response_policy(
    request_origin: &WebOrigin,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
    request_include_credentials: bool,
    embedder_policy: CrossOriginEmbedderPolicy,
    document_isolation_policy: DocumentIsolationPolicy,
) -> Result<(), OpaqueResponsePolicyViolation> {
    if !matches!(response_url.scheme(), "http" | "https")
        || request_origin.same_origin_url(response_url)
    {
        return Ok(());
    }
    let policy = moli_fetch::CrossOriginResourcePolicy::from_headers(response_headers);
    if let Some(policy) = policy {
        policy
            .check(request_origin, response_url)
            .map_err(OpaqueResponsePolicyViolation::Explicit)?;
    }
    if policy.is_some() {
        return Ok(());
    }
    let due_to_coep = match embedder_policy {
        CrossOriginEmbedderPolicy::None => false,
        CrossOriginEmbedderPolicy::RequireCorp => true,
        CrossOriginEmbedderPolicy::Credentialless => request_include_credentials,
    };
    let due_to_dip = match document_isolation_policy {
        DocumentIsolationPolicy::None => false,
        DocumentIsolationPolicy::IsolateAndRequireCorp => true,
        DocumentIsolationPolicy::IsolateAndCredentialless => request_include_credentials,
    };
    if due_to_coep || due_to_dip {
        Err(OpaqueResponsePolicyViolation::Defaulted {
            due_to_coep,
            due_to_dip,
        })
    } else {
        Ok(())
    }
}
use moli_fetch::validate_cors_response_for_origin;

#[cfg(test)]
use moli_fetch::RedirectSource;
use moli_fetch::{RequestCredentialsMode, RequestMode};
use moli_url::WebOrigin;
use moli_web_mime::{
    response_header_values, should_opaque_response_be_blocked_by_orb,
    should_opaque_response_be_blocked_by_orb_with_body,
};

use crate::cross_origin_isolation::{CrossOriginEmbedderPolicy, DocumentIsolationPolicy};
use crate::network::CorsPreflightResult;

const CORS_SAFELISTED_RESPONSE_HEADER_NAMES: &[&str] = &[
    "cache-control",
    "content-language",
    "content-length",
    "content-type",
    "expires",
    "last-modified",
    "pragma",
];

#[derive(Debug)]
pub(crate) enum FetchResponseSecurityViolation {
    Rejected(String),
    OpaqueResponseBlocked(String),
}

impl FetchResponseSecurityViolation {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Rejected(message) | Self::OpaqueResponseBlocked(message) => message,
        }
    }
}

pub(crate) fn is_cors_policy_failure_message(message: &str) -> bool {
    message.contains("CORS check failed:") || message.contains("CORS preflight failed:")
}

pub(crate) fn validate_fetch_response_security_policy(
    request_origin: impl Into<WebOrigin>,
    head: &moli_fetch::ResponseHead,
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    policy_context: crate::types::SubresourcePolicyContext,
    web_security_disabled: bool,
) -> Result<(), String> {
    let request_origin = request_origin.into();
    validate_fetch_response_headers(
        &request_origin,
        head,
        request_mode,
        credentials_mode,
        policy_context,
        web_security_disabled,
    )?;
    if request_mode == RequestMode::NoCors && !web_security_disabled {
        validate_opaque_response_blocking(&request_origin, &head.final_url, &head.headers)
    } else {
        Ok(())
    }
}

/// Header policies precede response delivery; ORB gates the opaque internal
/// body separately so an unfinished download does not hold up fetch().
pub(crate) fn validate_fetch_response_headers(
    request_origin: &WebOrigin,
    head: &moli_fetch::ResponseHead,
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    policy_context: crate::types::SubresourcePolicyContext,
    web_security_disabled: bool,
) -> Result<(), String> {
    if !web_security_disabled {
        head.url_list()
            .validate_request_mode(request_mode, request_origin.clone())
            .map_err(|error| error.to_string())?;
    }
    if request_mode == RequestMode::SameOrigin {
        return Ok(());
    }
    if request_mode == RequestMode::NoCors {
        validate_cross_origin_resource_policy(request_origin, &head.final_url, &head.headers)?;
        validate_cross_origin_embedder_and_document_isolation_policy(
            request_origin,
            &head.final_url,
            &head.headers,
            request_mode,
            credentials_mode,
            policy_context.cross_origin_embedder_policy,
            policy_context.document_isolation_policy,
        )
    } else {
        validate_cors_response_chain(request_origin, head, credentials_mode, web_security_disabled)
    }
}

pub(crate) fn fetch_response_needs_orb_body_validation(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
    request_mode: RequestMode,
) -> bool {
    request_mode == RequestMode::NoCors
        && matches!(response_url.scheme(), "http" | "https")
        && !request_origin.into().same_origin_url(response_url)
        && should_opaque_response_be_blocked_by_orb(response_headers)
}

pub(crate) fn validated_opaque_response_body<'a>(
    response_headers: &[(String, Vec<u8>)],
    body: &'a crate::protocol_types::SubresourceResponseBody,
) -> Result<std::borrow::Cow<'a, [u8]>, FetchResponseSecurityViolation> {
    let bytes = body.try_bytes().map_err(|error| {
        FetchResponseSecurityViolation::Rejected(format!(
            "fetch: failed to read response body: {error}"
        ))
    })?;
    if should_opaque_response_be_blocked_by_orb_with_body(response_headers, &bytes) {
        return Err(FetchResponseSecurityViolation::OpaqueResponseBlocked(
            crate::network_host::ABORTED_ERROR_TEXT.to_owned(),
        ));
    }
    Ok(bytes)
}

pub(crate) fn validate_fetch_response_security_policy_with_body(
    request_origin: impl Into<WebOrigin>,
    head: &moli_fetch::ResponseHead,
    response_body: &[u8],
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    policy_context: crate::types::SubresourcePolicyContext,
    web_security_disabled: bool,
) -> Result<(), String> {
    let request_origin = request_origin.into();
    validate_fetch_response_security_policy_with_body_classified(
        &request_origin,
        head,
        response_body,
        request_mode,
        credentials_mode,
        policy_context,
        web_security_disabled,
    )
    .map_err(FetchResponseSecurityViolation::into_message)
}

pub(crate) fn validate_fetch_response_security_policy_with_body_classified(
    request_origin: impl Into<WebOrigin>,
    head: &moli_fetch::ResponseHead,
    response_body: &[u8],
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    policy_context: crate::types::SubresourcePolicyContext,
    web_security_disabled: bool,
) -> Result<(), FetchResponseSecurityViolation> {
    let request_origin = request_origin.into();
    if !web_security_disabled {
        head.url_list()
            .validate_request_mode(request_mode, &request_origin)
            .map_err(|error| FetchResponseSecurityViolation::Rejected(error.to_string()))?;
    }
    if request_mode == RequestMode::SameOrigin {
        return Ok(());
    }
    if request_mode == RequestMode::NoCors {
        validate_cross_origin_resource_policy(&request_origin, &head.final_url, &head.headers)
            .map_err(FetchResponseSecurityViolation::Rejected)?;
        validate_cross_origin_embedder_and_document_isolation_policy(
            &request_origin,
            &head.final_url,
            &head.headers,
            request_mode,
            credentials_mode,
            policy_context.cross_origin_embedder_policy,
            policy_context.document_isolation_policy,
        )
        .map_err(FetchResponseSecurityViolation::Rejected)?;
        if web_security_disabled {
            return Ok(());
        }
        validate_opaque_response_blocking_with_body(
            &request_origin,
            &head.final_url,
            &head.headers,
            response_body,
        )
        .map_err(FetchResponseSecurityViolation::OpaqueResponseBlocked)
    } else {
        validate_cors_response_chain(
            &request_origin,
            head,
            credentials_mode,
            web_security_disabled,
        )
        .map_err(FetchResponseSecurityViolation::Rejected)
    }
}

pub(crate) fn validate_opaque_response_blocking(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
) -> Result<(), String> {
    let request_origin = request_origin.into();
    if !matches!(response_url.scheme(), "http" | "https")
        || request_origin.same_origin(&response_url.into())
        || !should_opaque_response_be_blocked_by_orb(response_headers)
    {
        return Ok(());
    }

    Err(format!(
        "OpaqueResponseBlocking check failed: {} cannot load {response_url} as an opaque no-cors response",
        request_origin.ascii_serialization()
    ))
}

pub(crate) fn validate_opaque_response_blocking_with_body(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
    response_body: &[u8],
) -> Result<(), String> {
    let request_origin = request_origin.into();
    if !matches!(response_url.scheme(), "http" | "https")
        || request_origin.same_origin(&response_url.into())
        || !should_opaque_response_be_blocked_by_orb_with_body(response_headers, response_body)
    {
        return Ok(());
    }

    Err(format!(
        "OpaqueResponseBlocking check failed: {} cannot load {response_url} as an opaque no-cors response",
        request_origin.ascii_serialization()
    ))
}

#[cfg(test)]
fn validate_cross_origin_embedder_policy(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    embedder_policy: CrossOriginEmbedderPolicy,
) -> Result<(), String> {
    let request_origin = request_origin.into();
    validate_cross_origin_embedder_and_document_isolation_policy(
        &request_origin,
        response_url,
        response_headers,
        request_mode,
        credentials_mode,
        embedder_policy,
        DocumentIsolationPolicy::None,
    )
}

pub(crate) fn validate_cross_origin_embedder_and_document_isolation_policy(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
    request_mode: RequestMode,
    credentials_mode: RequestCredentialsMode,
    embedder_policy: CrossOriginEmbedderPolicy,
    document_isolation_policy: DocumentIsolationPolicy,
) -> Result<(), String> {
    if request_mode != RequestMode::NoCors {
        return Ok(());
    }
    let request_origin = request_origin.into();
    check_opaque_response_policy(
        &request_origin,
        response_url,
        response_headers,
        request_includes_credentials(&request_origin, response_url, credentials_mode),
        embedder_policy,
        document_isolation_policy,
    ).map_err(|violation| match violation {
        OpaqueResponsePolicyViolation::Explicit(message) => message,
        OpaqueResponsePolicyViolation::Defaulted { due_to_coep, due_to_dip } => {
            let label = defaulted_corp_policy_label(due_to_coep, embedder_policy, due_to_dip, document_isolation_policy);
            format!("{label} check failed: requires a valid Cross-Origin-Resource-Policy for {} to load {response_url}", request_origin.ascii_serialization())
        }
    })
}

fn defaulted_corp_policy_label(
    requires_corp_due_to_coep: bool,
    embedder_policy: CrossOriginEmbedderPolicy,
    requires_corp_due_to_dip: bool,
    document_isolation_policy: DocumentIsolationPolicy,
) -> String {
    match (requires_corp_due_to_coep, requires_corp_due_to_dip) {
        (true, true) => format!(
            "Cross-Origin-Embedder-Policy `{}` and Document-Isolation-Policy `{}`",
            embedder_policy.label(),
            document_isolation_policy.label()
        ),
        (true, false) => {
            format!("Cross-Origin-Embedder-Policy `{}`", embedder_policy.label())
        }
        (false, true) => format!(
            "Document-Isolation-Policy `{}`",
            document_isolation_policy.label()
        ),
        (false, false) => "No policy".to_owned(),
    }
}

fn request_includes_credentials(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    credentials_mode: RequestCredentialsMode,
) -> bool {
    let request_origin = request_origin.into();
    match credentials_mode {
        RequestCredentialsMode::Include => true,
        RequestCredentialsMode::Omit => false,
        RequestCredentialsMode::SameOrigin => request_origin.same_origin(&response_url.into()),
    }
}

pub(crate) fn validate_cross_origin_resource_policy(
    request_origin: impl Into<WebOrigin>,
    response_url: &url::Url,
    response_headers: &[(String, Vec<u8>)],
) -> Result<(), String> {
    let request_origin = request_origin.into();
    if let Some(policy) = moli_fetch::CrossOriginResourcePolicy::from_headers(response_headers) {
        policy.check(&request_origin, response_url)?;
    }
    Ok(())
}

pub(crate) fn cors_preflight_request_headers(
    cors_tainted: bool,
    request_url: &url::Url,
    method: &str,
    request_headers: &[(String, String)],
    use_cors_preflight: bool,
) -> Option<Vec<(String, String)>> {
    if !cors_tainted {
        return None;
    }
    if !matches!(request_url.scheme(), "http" | "https") {
        return None;
    }

    let unsafe_header_names = moli_fetch::cors_unsafe_request_header_names(request_headers);
    let method_requires_preflight = !moli_fetch::is_cors_safelisted_method(method);
    if !use_cors_preflight && !method_requires_preflight && unsafe_header_names.is_empty() {
        return None;
    }

    let mut headers = vec![(
        "Access-Control-Request-Method".to_owned(),
        method.to_owned(),
    )];
    if !unsafe_header_names.is_empty() {
        headers.push((
            "Access-Control-Request-Headers".to_owned(),
            unsafe_header_names.join(","),
        ));
    }
    Some(headers)
}

pub(crate) fn validate_cors_preflight_response(
    origin: &str,
    credentials_mode: RequestCredentialsMode,
    requested_method: &str,
    request_headers: &[(String, String)],
    response_status: u16,
    response_headers: &[(String, Vec<u8>)],
    use_cors_preflight: bool,
) -> Result<CorsPreflightResult, String> {
    if !(200..300).contains(&response_status) {
        return Err(format!(
            "CORS preflight failed: response status {response_status}"
        ));
    }
    validate_cors_response_for_origin(origin, response_headers, credentials_mode)?;

    // Parse both complete lists before checking permissions, including for
    // safelisted methods and requests without unsafe header names.
    let mut allow_methods =
        parse_cors_preflight_allowlist(response_headers, "Access-Control-Allow-Methods")?;
    let allow_headers =
        parse_cors_preflight_allowlist(response_headers, "Access-Control-Allow-Headers")?;
    if allow_methods.is_none() && use_cors_preflight {
        allow_methods = Some(vec![requested_method.to_owned()]);
    }
    let result = CorsPreflightResult::new(
        credentials_mode,
        allow_methods,
        allow_headers,
        response_headers,
    );
    result.validate_request(requested_method, request_headers)?;
    Ok(result)
}

pub(crate) fn filter_cors_exposed_response_headers(
    request_origin: impl Into<WebOrigin>,
    head: &moli_fetch::ResponseHead,
    credentials_mode: RequestCredentialsMode,
    web_security_disabled: bool,
) -> Vec<(String, Vec<u8>)> {
    if needs_cors_header_filter(&request_origin.into(), head, web_security_disabled) {
        exposed_headers(&head.headers, credentials_mode)
    } else {
        head.headers.clone()
    }
}

/// Keep the original transport head for observers and reuse it for
/// script only when no CORS filtering is required.
pub(crate) fn cors_response_head<'a>(
    request_origin: &WebOrigin,
    head: &'a moli_fetch::ResponseHead,
    credentials_mode: RequestCredentialsMode,
    web_security_disabled: bool,
) -> std::borrow::Cow<'a, moli_fetch::ResponseHead> {
    if !needs_cors_header_filter(request_origin, head, web_security_disabled) {
        return std::borrow::Cow::Borrowed(head);
    }
    let mut visible = head.clone();
    visible.headers = exposed_headers(&head.headers, credentials_mode);
    std::borrow::Cow::Owned(visible)
}

fn needs_cors_header_filter(
    origin: &WebOrigin,
    head: &moli_fetch::ResponseHead,
    web_security_disabled: bool,
) -> bool {
    !web_security_disabled
        && head.url_list().has_cross_origin_url(origin)
        && matches!(head.final_url.scheme(), "http" | "https")
}

fn exposed_headers(
    response_headers: &[(String, Vec<u8>)],
    credentials_mode: RequestCredentialsMode,
) -> Vec<(String, Vec<u8>)> {
    let mut exposed_names = CORS_SAFELISTED_RESPONSE_HEADER_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    let mut wildcard = false;
    for expose_value in response_header_values(response_headers, "access-control-expose-headers") {
        for token in expose_value.split(',') {
            let name = token.trim().to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            // With credentials, `*` exposes only a header literally named `*`.
            if name == "*" && credentials_mode != RequestCredentialsMode::Include {
                wildcard = true;
            } else if !exposed_names.iter().any(|existing| existing == &name) {
                exposed_names.push(name);
            }
        }
    }

    if wildcard {
        return response_headers
            .iter()
            .filter(|(name, _)| !is_forbidden_response_header_name(name))
            .cloned()
            .collect();
    }

    response_headers
        .iter()
        .filter(|(name, _)| {
            !is_forbidden_response_header_name(name)
                && exposed_names
                    .iter()
                    .any(|exposed| name.eq_ignore_ascii_case(exposed))
        })
        .cloned()
        .collect()
}

fn parse_cors_preflight_allowlist(
    headers: &[(String, Vec<u8>)],
    name: &str,
) -> Result<Option<Vec<String>>, String> {
    let values = response_header_values(headers, name);
    if values.is_empty() {
        return Ok(None);
    }
    let mut tokens = Vec::new();
    for value in values {
        for token in value.split(',') {
            let token = token.trim_matches([' ', '\t']);
            if token.is_empty() {
                continue;
            }
            // Both method and field-name use HTTP token syntax. Preserve case
            // because method permissions require an exact match.
            if http::Method::from_bytes(token.as_bytes()).is_err() {
                return Err(format!(
                    "CORS preflight failed: invalid {name} value `{value}`"
                ));
            }
            tokens.push(token.to_owned());
        }
    }
    Ok(Some(tokens))
}

fn is_forbidden_response_header_name(name: &str) -> bool {
    parsed_header_name(name)
        .is_some_and(|name| moli_fetch::is_forbidden_response_header_name(name.as_str()))
}

fn parsed_header_name(name: &str) -> Option<http::HeaderName> {
    http::HeaderName::from_bytes(name.as_bytes()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_url::origin_ascii_serialization;
    use moli_web_mime::response_header_value;

    fn url(value: &str) -> url::Url {
        url::Url::parse(value).expect("valid URL")
    }

    fn header_response(
        final_url: url::Url,
        headers: Vec<(String, Vec<u8>)>,
    ) -> moli_fetch::ResponseHead {
        moli_fetch::ResponseHead {
            final_url,
            status: 200,
            status_text: None,
            headers,
            request_cookie_report: None,
            request_include_credentials: false,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            preload_state: Default::default(),
            network_metadata: Default::default(),
        }
    }

    #[test]
    fn cors_response_chain_checks_network_redirects_without_extra_info() {
        for from_cache in [false, true] {
            let mut head = moli_fetch::ResponseHead {
                final_url: url("https://final.test/script.js"),
                status: 200,
                status_text: None,
                headers: vec![("Access-Control-Allow-Origin".to_owned(), b"*".to_vec())],
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: true,
                redirect_chain: vec![moli_fetch::RedirectInfo {
                    source: RedirectSource::Network,
                    from_url: url("https://redirect.test/script.js"),
                    to_url: url("https://final.test/script.js"),
                    status: 302,
                    headers: Vec::new(),
                    network_extra_info_available: false,
                    request_extra_info: None,
                    dispatched_request: None,
                    response_extra_info: None,
                    redirect_has_extra_info: false,
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    from_cache,
                    network_metadata: Default::default(),
                }],
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            };
            let document_url = url("https://document.test/page.html");
            validate_cors_response_chain(
                &document_url,
                &head,
                RequestCredentialsMode::SameOrigin,
                false,
            )
            .expect_err("HTTP redirects require ACAO even without network ExtraInfo");
            validate_cors_response_chain(
                &document_url,
                &head,
                RequestCredentialsMode::SameOrigin,
                true,
            )
            .expect("disabling CORS also applies to cached network redirects");

            head.redirect_chain[0].headers.push((
                "Access-Control-Allow-Origin".to_owned(),
                b"https://document.test".to_vec(),
            ));
            validate_cors_response_chain(
                &document_url,
                &head,
                RequestCredentialsMode::SameOrigin,
                false,
            )
            .expect("authorized HTTP redirect should pass");
        }
    }

    #[test]
    fn disabled_web_security_preserves_corp_but_allows_cross_origin_request_modes() {
        let origin = url("https://document.test/");
        let mut head = header_response(url("https://cross-origin.test/data"), Vec::new());
        for mode in [
            RequestMode::SameOrigin,
            RequestMode::NoCors,
            RequestMode::Cors,
        ] {
            assert!(
                validate_fetch_response_security_policy(
                    &origin,
                    &head,
                    mode,
                    RequestCredentialsMode::Omit,
                    Default::default(),
                    true
                )
                .is_ok()
            );
        }
        head.headers.push((
            "Cross-Origin-Resource-Policy".into(),
            b"same-origin".to_vec(),
        ));
        assert!(
            validate_fetch_response_security_policy(
                &origin,
                &head,
                RequestMode::NoCors,
                RequestCredentialsMode::Omit,
                Default::default(),
                true
            )
            .is_err()
        );
    }

    #[test]
    fn cors_response_fields_require_a_single_origin_value() {
        let response_url = url("https://other.test/data");
        for (origin, matching) in [
            (
                WebOrigin::from_url(&url("https://page.test/a")),
                "https://page.test",
            ),
            (WebOrigin::Opaque, "null"),
        ] {
            for mode in [
                RequestCredentialsMode::Omit,
                RequestCredentialsMode::SameOrigin,
                RequestCredentialsMode::Include,
            ] {
                for (values, allowed) in [
                    (vec![], false),
                    (vec![""], false),
                    (vec![matching], true),
                    (vec!["*"], mode != RequestCredentialsMode::Include),
                    (vec!["https://wrong.test"], false),
                    (vec![matching, matching], false),
                    (vec![matching, ""], false),
                    (vec!["", matching], false),
                    (vec!["*", matching], false),
                    (vec!["*", ""], false),
                    (vec!["*, *"], false),
                ] {
                    let mut headers = vec![(
                        "Access-Control-Allow-Credentials".to_owned(),
                        "true".to_owned(),
                    )];
                    headers.extend(values.iter().enumerate().map(|(index, value)| {
                        (
                            if index == 0 {
                                "Access-Control-Allow-Origin"
                            } else {
                                "access-control-allow-origin"
                            }
                            .to_owned(),
                            (*value).to_owned(),
                        )
                    }));
                    assert_eq!(
                        validate_cors_response_chain(
                            &origin,
                            &header_response(
                                response_url.clone(),
                                moli_fetch::headers_from_byte_strings(&headers).unwrap()
                            ),
                            mode
                        )
                        .is_ok(),
                        allowed,
                        "origin={matching}, mode={mode:?}, values={values:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn cors_response_fields_check_credentials_only_when_included() {
        let document_url = url("https://page.test/a");
        let response_url = url("https://other.test/data");
        for values in [
            vec![],
            vec![""],
            vec!["true"],
            vec!["TRUE"],
            vec!["True"],
            vec!["false"],
            vec!["true, true"],
            vec!["true", "true"],
            vec!["true", "false"],
            vec!["true", ""],
            vec!["", "true"],
        ] {
            let mut headers = vec![(
                "Access-Control-Allow-Origin".to_owned(),
                "https://page.test".to_owned(),
            )];
            headers.extend(values.iter().enumerate().map(|(index, value)| {
                (
                    if index == 0 {
                        "Access-Control-Allow-Credentials"
                    } else {
                        "ACCESS-CONTROL-ALLOW-CREDENTIALS"
                    }
                    .to_owned(),
                    (*value).to_owned(),
                )
            }));
            for mode in [
                RequestCredentialsMode::Omit,
                RequestCredentialsMode::SameOrigin,
                RequestCredentialsMode::Include,
            ] {
                assert_eq!(
                    validate_cors_response_chain(
                        &document_url,
                        &header_response(
                            response_url.clone(),
                            moli_fetch::headers_from_byte_strings(&headers).unwrap()
                        ),
                        mode
                    )
                    .is_ok(),
                    mode != RequestCredentialsMode::Include || values == ["true"],
                    "mode={mode:?}, values={values:?}"
                );
                assert!(
                    validate_cors_response_chain(
                        &document_url,
                        &header_response(
                            document_url.clone(),
                            moli_fetch::headers_from_byte_strings(&headers).unwrap()
                        ),
                        mode
                    )
                    .is_ok(),
                    "same-origin responses do not require CORS permission"
                );
            }
        }
    }

    #[test]
    fn cors_response_validation_uses_the_redirect_tainted_origin() {
        let home = url("https://page.test/a");
        let away = url("https://script.test/b");
        let elsewhere = url("https://other.test/c");
        let origin = WebOrigin::from_url(&home);
        for (redirects, serialized_origin) in [
            (vec![(&home, &away)], origin.ascii_serialization()),
            (vec![(&away, &elsewhere)], "null"),
            (vec![(&home, &away), (&away, &home)], "null"),
        ] {
            let final_url = redirects.last().expect("redirect target").1.clone();
            let mut head = header_response(
                final_url,
                vec![(
                    "Access-Control-Allow-Origin".to_owned(),
                    serialized_origin.as_bytes().to_vec(),
                )],
            );
            head.redirected = true;
            head.redirect_chain = redirects
                .into_iter()
                .map(|(from, to)| moli_fetch::RedirectInfo {
                    source: RedirectSource::Network,
                    from_url: from.clone(),
                    to_url: to.clone(),
                    status: 302,
                    headers: vec![(
                        "Access-Control-Allow-Origin".to_owned(),
                        origin.ascii_serialization().as_bytes().to_vec(),
                    )],
                    network_extra_info_available: false,
                    request_extra_info: None,
                    response_extra_info: None,
                    redirect_has_extra_info: false,
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    from_cache: false,
                    negotiated_http_version: None,

                    dispatched_request: None,
                })
                .collect();
            assert_eq!(
                head.url_list().serialized_origin(&origin),
                serialized_origin
            );
            validate_cors_response_chain(&origin, &head, RequestCredentialsMode::SameOrigin)
                .expect("each response must be authorized against its own request hop origin");
            head.headers.clear();
            assert!(
                validate_cors_response_chain(&origin, &head, RequestCredentialsMode::SameOrigin)
                    .is_err(),
                "returning to the initial origin must not bypass CORS"
            );
        }
    }

    #[test]
    fn cors_preflight_request_headers_detect_unsafe_method_and_headers() {
        let headers = vec![
            ("Accept".to_owned(), "*/*".to_owned()),
            (
                "Content-Type".to_owned(),
                "text/plain;charset=UTF-8".to_owned(),
            ),
            ("X-Test".to_owned(), "yes".to_owned()),
            ("x-test".to_owned(), "again".to_owned()),
            ("X-Other".to_owned(), "ok".to_owned()),
        ];

        let preflight = cors_preflight_request_headers(
            true,
            &url("http://other.test/data"),
            "PUT",
            &headers,
            false,
        );

        assert_eq!(
            preflight,
            Some(vec![
                ("Access-Control-Request-Method".to_owned(), "PUT".to_owned()),
                (
                    "Access-Control-Request-Headers".to_owned(),
                    "x-other,x-test".to_owned()
                ),
            ])
        );
    }

    #[test]
    fn cors_preflight_request_headers_skip_simple_cross_origin_request() {
        let headers = vec![
            ("Accept".to_owned(), "*/*".to_owned()),
            ("Range".to_owned(), "bytes=0-1".to_owned()),
            (
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded;charset=UTF-8".to_owned(),
            ),
        ];

        assert_eq!(
            cors_preflight_request_headers(
                true,
                &url("http://other.test/data"),
                "POST",
                &headers,
                false
            ),
            None
        );
    }

    #[test]
    fn opaque_request_origin_requires_null_cors_opt_in_for_same_url_origin() {
        let response_url = url("https://example.test/data");
        let response = header_response(response_url.clone(), Vec::new());

        assert!(
            validate_cors_response_chain(
                &WebOrigin::Opaque,
                &response,
                RequestCredentialsMode::SameOrigin,
                false,
            )
            .is_err()
        );

        let allowed_response = header_response(
            response_url,
            vec![("Access-Control-Allow-Origin".to_owned(), b"null".to_vec())],
        );
        assert!(
            validate_cors_response_chain(
                &WebOrigin::Opaque,
                &allowed_response,
                RequestCredentialsMode::SameOrigin,
                false,
            )
            .is_ok()
        );
    }

    #[test]
    fn validate_cors_preflight_response_checks_method_and_headers() {
        let request_headers = vec![
            ("X-Test".to_owned(), "yes".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ];
        let response_headers: Vec<(String, Vec<u8>)> = vec![
            (
                "Access-Control-Allow-Origin".to_owned(),
                b"http://example.test".to_vec(),
            ),
            (
                "Access-Control-Allow-Methods".to_owned(),
                b"POST, PUT".to_vec(),
            ),
            (
                "Access-Control-Allow-Headers".to_owned(),
                b"content-type, x-test".to_vec(),
            ),
        ];

        assert_eq!(
            validate_cors_preflight_response(
                "http://example.test",
                RequestCredentialsMode::SameOrigin,
                "POST",
                &request_headers,
                204,
                &response_headers,
                false,
            )
            .map(|_| ()),
            Ok(())
        );
    }

    #[test]
    fn validate_cors_preflight_response_allows_safelisted_methods_without_allow_methods() {
        let document_url = url::Url::parse("https://origin.test/page").unwrap();
        let response_headers: Vec<(String, Vec<u8>)> = vec![
            ("Access-Control-Allow-Origin".to_owned(), b"*".to_vec()),
            (
                "Access-Control-Allow-Headers".to_owned(),
                b"content-type".to_vec(),
            ),
        ];

        for method in ["GET", "HEAD", "POST"] {
            validate_cors_preflight_response(
                &origin_ascii_serialization(&document_url),
                RequestCredentialsMode::SameOrigin,
                method,
                &[("Content-Type".to_owned(), "custom/type".to_owned())],
                200,
                &response_headers,
                false,
            )
            .unwrap_or_else(|error| {
                panic!(
                    "safelisted {method} preflight should not require Access-Control-Allow-Methods: {error}"
                )
            });
        }
    }

    #[test]
    fn validate_cors_preflight_response_rejects_unsafelisted_method_without_allow_methods() {
        let document_url = url::Url::parse("https://origin.test/page").unwrap();
        let response_headers: Vec<(String, Vec<u8>)> = vec![
            ("Access-Control-Allow-Origin".to_owned(), b"*".to_vec()),
            (
                "Access-Control-Allow-Headers".to_owned(),
                b"content-type".to_vec(),
            ),
        ];

        let error = validate_cors_preflight_response(
            &origin_ascii_serialization(&document_url),
            RequestCredentialsMode::SameOrigin,
            "PUT",
            &[("Content-Type".to_owned(), "custom/type".to_owned())],
            200,
            &response_headers,
            false,
        )
        .expect_err("unsafelisted PUT preflight should require Access-Control-Allow-Methods");
        assert!(error.contains("no Access-Control-Allow-Methods for PUT"));
    }

    fn preflight_permissions(
        method: &str,
        request_headers: &[(&str, &str)],
        permissions: &[(&str, &str)],
        credentials_mode: RequestCredentialsMode,
    ) -> Result<(), String> {
        let request_headers = request_headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<Vec<_>>();
        let mut response_headers = vec![
            (
                "Access-Control-Allow-Origin".to_owned(),
                "https://origin.test".to_owned(),
            ),
            (
                "Access-Control-Allow-Credentials".to_owned(),
                "true".to_owned(),
            ),
        ];
        response_headers.extend(
            permissions
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        let response_headers = moli_fetch::headers_from_byte_strings(&response_headers).unwrap();
        let origin = WebOrigin::from_url(&url("https://origin.test/page"));
        validate_cors_preflight_response(
            origin.ascii_serialization(),
            credentials_mode,
            method,
            &request_headers,
            204,
            &response_headers,
            false,
        )
        .map(|_| ())
    }

    #[test]
    fn cors_preflight_permissions_combine_fields_without_folding_method_case() {
        let permissions = [
            ("Access-Control-Allow-Methods", "POST,,"),
            ("access-control-allow-methods", "\t patcH, \t"),
            ("Access-Control-Allow-Headers", "X-First"),
            ("ACCESS-CONTROL-ALLOW-HEADERS", ",\t X-SECOND,,"),
        ];
        for credentials in [
            RequestCredentialsMode::Omit,
            RequestCredentialsMode::Include,
        ] {
            let headers = [("x-first", "1"), ("x-second", "2")];
            assert_eq!(
                preflight_permissions("patcH", &headers, &permissions, credentials),
                Ok(())
            );
            assert!(preflight_permissions("PATCH", &headers, &permissions, credentials).is_err());
        }
    }

    #[test]
    fn cors_preflight_permissions_validate_both_complete_lists_before_safelists() {
        for field in [
            "Access-Control-Allow-Methods",
            "Access-Control-Allow-Headers",
        ] {
            for invalid in [
                "Bad value",
                "\"GET\"",
                "GET:POST",
                "GET;POST",
                "GET\u{00a0}",
                "\u{000b}GET",
                "GET\r\n",
                "GÉT",
            ] {
                let fields = [(field, "GET, X-Test"), (field, invalid)];
                assert!(
                    preflight_permissions("GET", &[], &fields, RequestCredentialsMode::Omit)
                        .is_err(),
                    "a later malformed {field} must reject even a safelisted request: {invalid:?}"
                );
                assert!(
                    preflight_permissions(
                        "GET",
                        &[("X-Test", "1")],
                        &fields,
                        RequestCredentialsMode::Omit
                    )
                    .is_err(),
                    "an earlier matching token must not hide a malformed {field}: {invalid:?}"
                );
            }
        }
    }

    #[test]
    fn cors_preflight_permissions_wildcards_respect_credentials_and_authorization() {
        let wildcards = [
            ("Access-Control-Allow-Methods", "*"),
            ("Access-Control-Allow-Headers", "*"),
        ];
        for credentials in [
            RequestCredentialsMode::Omit,
            RequestCredentialsMode::SameOrigin,
            RequestCredentialsMode::Include,
        ] {
            assert_eq!(
                preflight_permissions("PUT", &[("X-Test", "1")], &wildcards, credentials).is_ok(),
                credentials != RequestCredentialsMode::Include
            );
            assert_eq!(
                preflight_permissions("*", &[("*", "1")], &wildcards, credentials),
                Ok(())
            );
            assert!(
                preflight_permissions(
                    "POST",
                    &[("aUtHoRiZaTiOn", "secret")],
                    &wildcards,
                    credentials
                )
                .is_err()
            );
            assert_eq!(
                preflight_permissions(
                    "POST",
                    &[("Authorization", "secret")],
                    &[
                        ("Access-Control-Allow-Headers", "*"),
                        ("Access-Control-Allow-Headers", "AUTHORIZATION"),
                    ],
                    credentials
                ),
                Ok(())
            );
        }
    }

    #[test]
    fn cors_preflight_permissions_accept_http_tokens_and_empty_lists() {
        let token = "!#$%&'*+-.^_`|~0123456789AZaz";
        assert_eq!(
            preflight_permissions(
                token,
                &[(token, "1")],
                &[
                    ("Access-Control-Allow-Methods", token),
                    ("Access-Control-Allow-Headers", token),
                ],
                RequestCredentialsMode::Include
            ),
            Ok(())
        );
        for empty in ["", " \t ", ",, \t,"] {
            let fields = [
                ("Access-Control-Allow-Methods", empty),
                ("Access-Control-Allow-Headers", empty),
            ];
            assert_eq!(
                preflight_permissions("GET", &[], &fields, RequestCredentialsMode::Omit),
                Ok(())
            );
            assert!(
                preflight_permissions("PUT", &[], &fields, RequestCredentialsMode::Omit).is_err()
            );
            assert!(
                preflight_permissions(
                    "GET",
                    &[("X-Test", "1")],
                    &fields,
                    RequestCredentialsMode::Omit
                )
                .is_err()
            );
        }
    }

    #[test]
    fn script_view_borrows_only_unfiltered_heads_and_preserves_the_transport() {
        let response = header_response(
            url("https://a.test/data"),
            vec![
                ("Content-Type".into(), b"text/plain".to_vec()),
                ("X-Hidden".into(), b"private".to_vec()),
                ("Set-Cookie".into(), b"id=1".to_vec()),
            ],
        );
        let original = response.headers.clone();
        for (origin, disabled, filtered) in [
            ("https://a.test:443/page", false, false),
            ("https://b.test/page", false, true),
            ("https://a.test:444/page", false, true),
            ("https://b.test/page", true, false),
        ] {
            let visible = cors_response_head(
                &WebOrigin::from_url(&url(origin)),
                &response,
                RequestCredentialsMode::Include,
                disabled,
            );
            assert_eq!(matches!(visible, std::borrow::Cow::Owned(_)), filtered);
            assert_eq!(
                visible.headers,
                if filtered {
                    &original[..1]
                } else {
                    &original[..]
                }
            );
            assert_eq!(response.headers, original);
        }
    }

    #[test]
    fn cors_exposed_headers_keep_safelisted_and_explicit_names() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("Content-Type".to_owned(), b"text/plain".to_vec()),
            ("Content-Language".to_owned(), b"en".to_vec()),
            ("X-Visible".to_owned(), b"yes".to_vec()),
            ("X-Hidden".to_owned(), b"no".to_vec()),
            (
                "Access-Control-Expose-Headers".to_owned(),
                b"X-Visible".to_vec(),
            ),
            ("Set-Cookie".to_owned(), b"secret=1".to_vec()),
        ];

        let filtered = filter_cors_exposed_response_headers(
            &url("http://example.test/page"),
            &header_response(url("http://other.test/data"), headers.clone()),
            RequestCredentialsMode::SameOrigin,
            false,
        );

        assert_eq!(
            filtered,
            vec![
                ("Content-Type".to_owned(), b"text/plain".to_vec()),
                ("Content-Language".to_owned(), b"en".to_vec()),
                ("X-Visible".to_owned(), b"yes".to_vec()),
            ]
        );
    }

    #[test]
    fn cors_exposed_headers_wildcard_does_not_apply_to_credentials_include() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("Content-Type".to_owned(), b"text/plain".to_vec()),
            ("X-Wildcard".to_owned(), b"yes".to_vec()),
            ("Access-Control-Expose-Headers".to_owned(), b"*".to_vec()),
        ];

        let non_credentialed = filter_cors_exposed_response_headers(
            &url("http://example.test/page"),
            &header_response(url("http://other.test/data"), headers.clone()),
            RequestCredentialsMode::SameOrigin,
            false,
        );
        assert_eq!(non_credentialed, headers);

        let credentialed = filter_cors_exposed_response_headers(
            &url("http://example.test/page"),
            &header_response(url("http://other.test/data"), headers.clone()),
            RequestCredentialsMode::Include,
            false,
        );
        assert_eq!(
            credentialed,
            vec![("Content-Type".to_owned(), b"text/plain".to_vec())]
        );
    }

    #[test]
    fn cors_exposed_headers_star_matches_literal_field_with_credentials() {
        for expose_values in [
            &["*", "*"][..],
            &["X-Visible, *", "*, x-visible, Set-Cookie, set-cookie2"][..],
        ] {
            let fields = |pairs: &[(&str, &str)]| {
                pairs
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec()))
                    .collect::<Vec<_>>()
            };
            let all_exposed = fields(&[
                ("Content-Type", "text/plain"),
                ("*", "literal"),
                ("X-Visible", "explicit"),
                ("X-Hidden", "private"),
                ("Access-Control-Expose-Headers", expose_values[0]),
                ("access-control-expose-headers", expose_values[1]),
            ]);
            let mut headers = all_exposed.clone();
            headers.extend(fields(&[
                ("Set-Cookie", "secret=1"),
                ("set-cookie2", "secret=2"),
            ]));
            let response = header_response(url("http://other.test/data"), headers);
            let mut credentialed = fields(&[("Content-Type", "text/plain"), ("*", "literal")]);
            if expose_values[0] == "X-Visible, *" {
                credentialed.extend(fields(&[("X-Visible", "explicit")]));
            }

            for (credentials, expected) in [
                (RequestCredentialsMode::Include, &credentialed),
                (RequestCredentialsMode::Omit, &all_exposed),
                (RequestCredentialsMode::SameOrigin, &all_exposed),
            ] {
                assert_eq!(
                    &filter_cors_exposed_response_headers(
                        &url("http://example.test/page"),
                        &response,
                        credentials,
                        false,
                    ),
                    expected,
                    "credentials={credentials:?}, expose_values={expose_values:?}"
                );
            }
        }
    }

    #[test]
    fn cors_exposed_headers_same_origin_keeps_existing_surface() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("X-Internal".to_owned(), b"ok".to_vec()),
            (
                "Set-Cookie".to_owned(),
                b"kept-for-current-surface".to_vec(),
            ),
        ];

        let filtered = filter_cors_exposed_response_headers(
            &url("http://example.test/page"),
            &header_response(url("http://example.test/data"), headers.clone()),
            RequestCredentialsMode::Include,
            false,
        );

        assert_eq!(filtered, headers);
    }

    #[test]
    fn cors_response_fields_require_a_single_origin_value() {
        let response_url = url("https://other.test/data");
        for (origin, matching) in [
            (
                WebOrigin::from_url(&url("https://page.test/a")),
                "https://page.test",
            ),
            (WebOrigin::Opaque, "null"),
        ] {
            for mode in [
                RequestCredentialsMode::Omit,
                RequestCredentialsMode::SameOrigin,
                RequestCredentialsMode::Include,
            ] {
                for (values, allowed) in [
                    (vec![], false),
                    (vec![""], false),
                    (vec![matching], true),
                    (vec!["*"], mode != RequestCredentialsMode::Include),
                    (vec!["https://wrong.test"], false),
                    (vec![matching, matching], false),
                    (vec![matching, ""], false),
                    (vec!["", matching], false),
                    (vec!["*", matching], false),
                    (vec!["*", ""], false),
                    (vec!["*, *"], false),
                ] {
                    let mut headers = vec![(
                        "Access-Control-Allow-Credentials".to_owned(),
                        b"true".to_vec(),
                    )];
                    headers.extend(values.iter().enumerate().map(|(index, value)| {
                        (
                            if index == 0 {
                                "Access-Control-Allow-Origin"
                            } else {
                                "access-control-allow-origin"
                            }
                            .to_owned(),
                            value.as_bytes().to_vec(),
                        )
                    }));
                    assert_eq!(
                        validate_cors_response_chain(
                            &origin,
                            &header_response(response_url.clone(), headers.clone()),
                            mode,
                            false,
                        )
                        .is_ok(),
                        allowed,
                        "origin={matching}, mode={mode:?}, values={values:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn cors_response_fields_check_credentials_only_when_included() {
        let document_url = url("https://page.test/a");
        let response_url = url("https://other.test/data");
        for values in [
            vec![],
            vec![""],
            vec!["true"],
            vec!["TRUE"],
            vec!["True"],
            vec!["false"],
            vec!["true, true"],
            vec!["true", "true"],
            vec!["true", "false"],
            vec!["true", ""],
            vec!["", "true"],
        ] {
            let mut headers = vec![(
                "Access-Control-Allow-Origin".to_owned(),
                b"https://page.test".to_vec(),
            )];
            headers.extend(values.iter().enumerate().map(|(index, value)| {
                (
                    if index == 0 {
                        "Access-Control-Allow-Credentials"
                    } else {
                        "ACCESS-CONTROL-ALLOW-CREDENTIALS"
                    }
                    .to_owned(),
                    value.as_bytes().to_vec(),
                )
            }));
            for mode in [
                RequestCredentialsMode::Omit,
                RequestCredentialsMode::SameOrigin,
                RequestCredentialsMode::Include,
            ] {
                assert_eq!(
                    validate_cors_response_chain(
                        WebOrigin::from_url(&document_url),
                        &header_response(response_url.clone(), headers.clone()),
                        mode,
                        false,
                    )
                    .is_ok(),
                    mode != RequestCredentialsMode::Include || values == ["true"],
                    "mode={mode:?}, values={values:?}"
                );
                assert!(
                    validate_cors_response_chain(
                        WebOrigin::from_url(&document_url),
                        &header_response(document_url.clone(), headers.clone()),
                        mode,
                        false,
                    )
                    .is_ok(),
                    "same-origin responses do not require CORS permission"
                );
            }
        }
    }

    #[test]
    fn cors_response_header_lookup_uses_http_header_names() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("Access-Control-Allow-Origin".to_owned(), b"*".to_vec()),
            ("Bad Header".to_owned(), b"ignored".to_vec()),
        ];

        assert_eq!(
            response_header_value(&headers, "access-control-allow-origin"),
            Some("*".to_owned())
        );
        assert_eq!(response_header_value(&headers, "Bad Header"), None);
        assert!(is_forbidden_response_header_name("Set-Cookie"));
        assert!(is_forbidden_response_header_name("set-cookie2"));
    }

    #[test]
    fn corp_same_origin_blocks_cross_origin_no_cors_response() {
        let error = validate_cross_origin_resource_policy(
            &url("https://example.test/page"),
            &url("https://cdn.test/data"),
            &[(
                "Cross-Origin-Resource-Policy".to_owned(),
                b"same-origin".to_vec(),
            )],
        )
        .expect_err("cross-origin response should be blocked");

        assert!(error.contains("Cross-Origin-Resource-Policy"));
    }

    #[test]
    fn corp_same_site_uses_schemeless_site_with_asymmetric_https_requirement() {
        let same_site = validate_cross_origin_resource_policy(
            &url("https://app.example.test/page"),
            &url("https://cdn.example.test/data"),
            &[(
                "Cross-Origin-Resource-Policy".to_owned(),
                b"same-site".to_vec(),
            )],
        );
        assert!(same_site.is_ok());

        let cross_scheme = validate_cross_origin_resource_policy(
            &url("https://app.example.test/page"),
            &url("http://cdn.example.test/data"),
            &[(
                "Cross-Origin-Resource-Policy".to_owned(),
                b"same-site".to_vec(),
            )],
        );
        assert!(cross_scheme.is_ok());
        assert!(
            validate_cross_origin_resource_policy(
                &url("http://app.example.test/page"),
                &url("https://cdn.example.test/data"),
                &[(
                    "Cross-Origin-Resource-Policy".to_owned(),
                    b"same-site".to_vec()
                )],
            )
            .is_err()
        );
    }

    #[test]
    fn coep_credentialless_requires_corp_only_when_request_includes_credentials() {
        let document_url = url("https://example.test/page");
        let response_url = url("https://cdn.test/data");

        let non_credentialed = validate_cross_origin_embedder_policy(
            &document_url,
            &response_url,
            &[],
            RequestMode::NoCors,
            RequestCredentialsMode::SameOrigin,
            CrossOriginEmbedderPolicy::Credentialless,
        );
        assert!(non_credentialed.is_ok());

        let credentialed = validate_cross_origin_embedder_policy(
            &document_url,
            &response_url,
            &[],
            RequestMode::NoCors,
            RequestCredentialsMode::Include,
            CrossOriginEmbedderPolicy::Credentialless,
        )
        .expect_err("credentialed no-cors response should require CORP");
        assert!(credentialed.contains("credentialless"));
    }

    #[test]
    fn document_isolation_policy_requires_corp_for_cross_origin_no_cors_responses() {
        let document_url = url("https://example.test/page");
        let response_url = url("https://cdn.test/data");

        let error = validate_cross_origin_embedder_and_document_isolation_policy(
            &document_url,
            &response_url,
            &[],
            RequestMode::NoCors,
            RequestCredentialsMode::SameOrigin,
            CrossOriginEmbedderPolicy::None,
            DocumentIsolationPolicy::IsolateAndRequireCorp,
        )
        .expect_err("DIP isolate-and-require-corp should require CORP");
        assert!(error.contains("Document-Isolation-Policy"));
        assert!(error.contains("isolate-and-require-corp"));
    }

    #[test]
    fn document_isolation_policy_credentialless_requires_corp_only_with_credentials() {
        let document_url = url("https://example.test/page");
        let response_url = url("https://cdn.test/data");

        let non_credentialed = validate_cross_origin_embedder_and_document_isolation_policy(
            &document_url,
            &response_url,
            &[],
            RequestMode::NoCors,
            RequestCredentialsMode::SameOrigin,
            CrossOriginEmbedderPolicy::None,
            DocumentIsolationPolicy::IsolateAndCredentialless,
        );
        assert!(non_credentialed.is_ok());

        let credentialed = validate_cross_origin_embedder_and_document_isolation_policy(
            &document_url,
            &response_url,
            &[],
            RequestMode::NoCors,
            RequestCredentialsMode::Include,
            CrossOriginEmbedderPolicy::None,
            DocumentIsolationPolicy::IsolateAndCredentialless,
        )
        .expect_err("DIP isolate-and-credentialless should require CORP for credentials");
        assert!(credentialed.contains("Document-Isolation-Policy"));
        assert!(credentialed.contains("isolate-and-credentialless"));
    }

    #[test]
    fn orb_blocks_cross_origin_no_cors_blocklisted_mime_types() {
        let error = validate_opaque_response_blocking(
            &url("https://example.test/page"),
            &url("https://cdn.test/data.json"),
            &[("Content-Type".to_owned(), b"application/json".to_vec())],
        )
        .expect_err("cross-origin opaque JSON response should be blocked");

        assert!(error.contains("OpaqueResponseBlocking"));
    }

    #[test]
    fn orb_body_validation_allows_mislabeled_png_and_javascript() {
        assert!(
            validate_opaque_response_blocking_with_body(
                &url("https://example.test/page"),
                &url("https://cdn.test/image"),
                &[("Content-Type".to_owned(), b"text/html".to_vec())],
                b"\x89PNG\r\n\x1A\nrest",
            )
            .is_ok()
        );
        assert!(
            validate_opaque_response_blocking_with_body(
                &url("https://example.test/page"),
                &url("https://cdn.test/script"),
                &[("Content-Type".to_owned(), b"application/json".to_vec())],
                b"function fn() { return 42; }",
            )
            .is_ok()
        );
        assert!(
            validate_opaque_response_blocking_with_body(
                &url("https://example.test/page"),
                &url("https://cdn.test/data.json"),
                &[("Content-Type".to_owned(), b"application/json".to_vec())],
                br#"{"hello":"world"}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn orb_allows_same_origin_and_safelisted_mime_types() {
        assert!(
            validate_opaque_response_blocking(
                &url("https://example.test/page"),
                &url("https://example.test/data.json"),
                &[("Content-Type".to_owned(), b"application/json".to_vec())],
            )
            .is_ok()
        );
        assert!(
            validate_opaque_response_blocking(
                &url("https://example.test/page"),
                &url("https://cdn.test/image.png"),
                &[("Content-Type".to_owned(), b"image/png".to_vec())],
            )
            .is_ok()
        );
    }

    #[test]
    fn opaque_response_policy_distinguishes_explicit_corp_and_policy_defaulting() {
        let origin = WebOrigin::from_url(&url("https://example.test/"));
        let target = url("https://cdn.test/body");
        let explicit = [(
            "Cross-Origin-Resource-Policy".to_owned(),
            b"same-origin".to_vec(),
        )];
        let violation = check_opaque_response_policy(
            &origin,
            &target,
            &explicit,
            true,
            CrossOriginEmbedderPolicy::RequireCorp,
            DocumentIsolationPolicy::None,
        )
        .unwrap_err();
        assert!(!violation.is_due_to_coep());
        for headers in [
            Vec::new(),
            vec![(
                "Cross-Origin-Resource-Policy".to_owned(),
                b"Cross-Origin".to_vec(),
            )],
            vec![(
                "Cross-Origin-Resource-Policy".to_owned(),
                b"cross-origin, cross-origin".to_vec(),
            )],
            vec![
                (
                    "Cross-Origin-Resource-Policy".to_owned(),
                    b"cross-origin".to_vec(),
                ),
                (
                    "Cross-Origin-Resource-Policy".to_owned(),
                    b"cross-origin".to_vec(),
                ),
            ],
            vec![(
                "Cross-Origin-Resource-Policy".to_owned(),
                b"\xa0cross-origin\xa0".to_vec(),
            )],
        ] {
            let violation = check_opaque_response_policy(
                &origin,
                &target,
                &headers,
                true,
                CrossOriginEmbedderPolicy::RequireCorp,
                DocumentIsolationPolicy::None,
            )
            .unwrap_err();
            assert!(violation.is_due_to_coep());
            assert!(
                check_opaque_response_policy(
                    &origin,
                    &target,
                    &headers,
                    false,
                    CrossOriginEmbedderPolicy::Credentialless,
                    DocumentIsolationPolicy::None
                )
                .is_ok()
            );
            assert!(
                check_opaque_response_policy(
                    &origin,
                    &target,
                    &headers,
                    true,
                    CrossOriginEmbedderPolicy::None,
                    DocumentIsolationPolicy::None
                )
                .is_ok()
            );
        }
        assert!(
            check_opaque_response_policy(
                &origin,
                &target,
                &[(
                    "Cross-Origin-Resource-Policy".to_owned(),
                    b"\tcross-origin \t".to_vec()
                )],
                true,
                CrossOriginEmbedderPolicy::RequireCorp,
                DocumentIsolationPolicy::IsolateAndRequireCorp
            )
            .is_ok()
        );
        assert!(
            check_opaque_response_policy(
                &origin,
                &url("https://example.test/body"),
                &[],
                true,
                CrossOriginEmbedderPolicy::RequireCorp,
                DocumentIsolationPolicy::IsolateAndRequireCorp
            )
            .is_ok()
        );
        let violation = check_opaque_response_policy(
            &origin,
            &target,
            &[],
            true,
            CrossOriginEmbedderPolicy::None,
            DocumentIsolationPolicy::IsolateAndRequireCorp,
        )
        .unwrap_err();
        assert!(matches!(
            violation,
            OpaqueResponsePolicyViolation::Defaulted {
                due_to_coep: false,
                due_to_dip: true
            }
        ));
        assert!(!violation.is_due_to_coep());
    }
}
