use super::{WorkerGlobalKind, WorkerGlobalState, WorkerScriptResource, WorkerToParentMessage};
use crate::content_security_policy::{
    ContentSecurityPolicy, ContentSecurityPolicyDisposition, ContentSecurityPolicyRedirectStatus,
    ContentSecurityPolicyReportingEndpoints, ContentSecurityPolicyResourceKind,
    ContentSecurityPolicyUrlViolation, content_security_policy_headers,
    content_security_policy_report_only_headers,
    content_security_policy_reporting_endpoints_from_headers,
    content_security_policy_url_violation_with_redirect_status_disposition_and_reporting_endpoints as url_violation,
};
use moli_fetch::{RedirectInfo, Request, RequestCredentialsMode};
use std::{cell::RefCell, rc::Rc};
use url::Url;

/// The result of a dedicated worker main-script fetch. The exposed URL
/// can retain a fragment while the recorded response URL does not.
#[derive(Debug)]
pub(crate) struct LoadedWorkerScript {
    pub(crate) final_url: Url,
    pub(crate) source: super::WorkerScriptSource,
    pub(crate) kind: super::WorkerScriptKind,
    pub(crate) network_response: crate::protocol_types::NavigationResponse,
    pub(crate) response_referrer_policy: Option<String>,
    pub(crate) network_partition_key: Option<String>,
    pub(crate) policy_context: crate::types::SubresourcePolicyContext,
    pub(crate) csp: WorkerScriptCsp,
}

/// The policy installed on a worker global. Local dedicated workers inherit
/// this from the creator. Network scripts use their own response headers.
#[derive(Clone, Debug, Default)]
pub(crate) struct WorkerScriptCsp {
    pub(crate) enforce: Vec<ContentSecurityPolicy>,
    pub(crate) report_only: Vec<ContentSecurityPolicy>,
    pub(crate) endpoints: ContentSecurityPolicyReportingEndpoints,
}

impl WorkerScriptCsp {
    /// Check every policy, including those after a blocking one. Each creator
    /// delivers violations on its own event queue.
    #[must_use]
    pub(crate) fn allows_worker_script(
        &self,
        creator_url: &Url,
        script_url: &Url,
        mut report: impl FnMut(ContentSecurityPolicyUrlViolation),
    ) -> bool {
        use ContentSecurityPolicyDisposition::{Enforce, Report};
        let mut allowed = true;
        for (policies, disposition) in [(&self.enforce, Enforce), (&self.report_only, Report)] {
            for policy in policies {
                if let Some(violation) = url_violation(
                    std::slice::from_ref(policy),
                    creator_url,
                    script_url,
                    ContentSecurityPolicyResourceKind::WorkerConstructor,
                    ContentSecurityPolicyRedirectStatus::NoRedirect,
                    disposition,
                    &self.endpoints,
                ) {
                    allowed &= disposition != Enforce;
                    report(violation);
                }
            }
        }
        allowed
    }

    pub(crate) fn from_response(headers: &[(String, Vec<u8>)], url: &Url) -> Self {
        // Keep the original self origin and report URLs across local descendants.
        let bind = |policies: Vec<ContentSecurityPolicy>| {
            policies
                .into_iter()
                .map(|policy| policy.with_delivery_url(url))
                .collect()
        };
        Self {
            enforce: bind(content_security_policy_headers(headers)),
            report_only: bind(content_security_policy_report_only_headers(headers)),
            endpoints: content_security_policy_reporting_endpoints_from_headers(headers, url),
        }
    }
}

/// The creator supplies its execution origin separately from the base URL.
pub(crate) fn dedicated_worker_script_request(
    request_url: &Url,
    initiator_url: &Url,
    origin: moli_url::WebOrigin,
    network_partition_key: Option<String>,
    kind: super::WorkerScriptKind,
    module_credentials: RequestCredentialsMode,
) -> Result<Request, String> {
    let credentials = match kind {
        super::WorkerScriptKind::Classic => RequestCredentialsMode::SameOrigin,
        super::WorkerScriptKind::Module => module_credentials,
    };
    Ok(Request::new("GET", request_url.as_str(), None, vec![])
        .map_err(|error| error.to_string())?
        .with_request_mode(moli_fetch::RequestMode::SameOrigin)
        .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Worker)
        .with_page_network_policy()
        .with_initiator_url(initiator_url)
        .with_request_origin(origin)
        .with_network_partition_key(network_partition_key)
        .with_credentials_mode(credentials))
}

pub(crate) fn ensure_worker_script_redirect_chain_same_origin(
    initiator_url: &Url,
    redirect_chain: &[RedirectInfo],
    final_url: &Url,
) -> Result<(), String> {
    if !matches!(initiator_url.scheme(), "http" | "https") {
        return Ok(());
    }
    for redirect in redirect_chain {
        if !moli_url::same_origin(initiator_url, &redirect.from_url) {
            return Err(format!(
                "cross-origin redirect from `{}` is not allowed.",
                redirect.from_url
            ));
        }
        if !moli_url::same_origin(initiator_url, &redirect.to_url) {
            return Err(format!(
                "cross-origin redirect to `{}` is not allowed.",
                redirect.to_url
            ));
        }
    }
    if !moli_url::same_origin(initiator_url, final_url) {
        return Err(format!(
            "cross-origin redirect to `{final_url}` is not allowed."
        ));
    }
    Ok(())
}

pub(super) fn report_service_worker_script_resource(
    state: &Rc<RefCell<WorkerGlobalState>>,
    resource: WorkerScriptResource,
) {
    let state = state.borrow();
    let WorkerGlobalKind::Service {
        registration_id,
        version_id,
        ..
    } = &state.global_kind
    else {
        return;
    };
    let _ = state
        .parent_tx
        .send(WorkerToParentMessage::ServiceWorkerImportedScriptLoaded {
            registration_id: *registration_id,
            version_id: *version_id,
            resource,
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    fn redirect(from_url: &Url, to_url: &Url) -> RedirectInfo {
        RedirectInfo {
            source: moli_fetch::RedirectSource::Network,
            from_url: from_url.clone(),
            to_url: to_url.clone(),
            status: 302,
            headers: Vec::new(),
            network_extra_info_available: true,
            request_extra_info: None,
            dispatched_request: None,
            response_extra_info: None,
            redirect_has_extra_info: true,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            network_metadata: Default::default(),
        }
    }

    #[test]
    fn worker_script_redirect_chain_rejects_cross_origin_final_url() {
        let initiator = url("https://app.test/page.html");
        let same_origin = url("https://app.test/worker.js");
        let cross_origin = url("https://evil.test/worker.js");

        assert!(
            ensure_worker_script_redirect_chain_same_origin(&initiator, &[], &same_origin).is_ok()
        );
        assert!(
            ensure_worker_script_redirect_chain_same_origin(&initiator, &[], &cross_origin)
                .is_err()
        );
    }

    #[test]
    fn worker_script_redirect_chain_rejects_cross_origin_intermediate_hop() {
        let initiator = url("https://app.test/page.html");
        let same_origin_redirect = url("https://app.test/redirect");
        let cross_origin_redirect = url("https://evil.test/redirect");
        let same_origin_final = url("https://app.test/worker.js");
        let chain = vec![
            redirect(&same_origin_redirect, &cross_origin_redirect),
            redirect(&cross_origin_redirect, &same_origin_final),
        ];

        assert!(
            ensure_worker_script_redirect_chain_same_origin(&initiator, &chain, &same_origin_final)
                .is_err()
        );
    }

    #[test]
    fn worker_script_redirect_chain_accepts_same_origin_hops() {
        let initiator = url("https://app.test/page.html");
        let same_origin_redirect = url("https://app.test/redirect");
        let same_origin_middle = url("https://app.test/middle");
        let same_origin_final = url("https://app.test/worker.js");
        let chain = vec![
            redirect(&same_origin_redirect, &same_origin_middle),
            redirect(&same_origin_middle, &same_origin_final),
        ];

        assert!(
            ensure_worker_script_redirect_chain_same_origin(&initiator, &chain, &same_origin_final)
                .is_ok()
        );
    }

    #[test]
    fn worker_script_redirect_chain_skips_opaque_initiators() {
        let initiator = url("data:text/html,hello");
        let cross_origin = url("https://evil.test/worker.js");

        assert!(
            ensure_worker_script_redirect_chain_same_origin(&initiator, &[], &cross_origin).is_ok()
        );
    }
}
