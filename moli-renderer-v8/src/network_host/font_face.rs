use super::subresource::{PreparedSubresourceFetch, SubresourceFetchOptions};
use super::*;
use crate::{
    native_bridge::{PageScriptHost, WindowExecutionContextIdentity},
    types::{SubresourceRequestInitiatorType, SubresourceResourceType},
};
use anyhow::{Context, Result, anyhow, ensure};

pub(crate) enum FontFaceFetchStart {
    Local(Vec<u8>),
    Pending,
}

/// Freeze the constructor's relevant Window, independently of an enclosing
/// child request callback. The identity contains no strong V8 handles.
pub(crate) fn capture_font_face_request_context(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<WindowExecutionContextIdentity> {
    let host_ptr = crate::util::context_host_ptr_from_global_bridge(scope)?;
    let context = scope.get_current_context();
    unsafe { &*host_ptr }.window_execution_context_identity_for_v8_context(scope, context)
}

/// Resolve URL sources at construction, before a later base mutation or source
/// fallback. Invalid URLs remain unavailable sources, not CSS syntax errors;
/// source exhaustion is reported only when loading is requested.
pub(crate) fn resolve_font_face_sources(
    scope: &mut v8::PinScope<'_, '_>,
    request_context: Option<WindowExecutionContextIdentity>,
    sources: Vec<moli_css_parse::CssFontSource>,
) -> Vec<moli_css_parse::CssFontSource> {
    use moli_css_parse::CssFontSource;

    let base = crate::worker::worker_current_script_url(scope).or_else(|| {
        crate::util::context_host_ptr_from_global_bridge(scope).and_then(|host_ptr| {
            let host = unsafe { &*host_ptr };
            let identity = request_context
                .filter(|identity| host.window_execution_context_identity_is_current(*identity))?;
            subresource_api_base_url(scope, host, identity.dispatch_scope())
        })
    });
    sources
        .into_iter()
        .filter_map(|source| match source {
            CssFontSource::Local(_) => Some(source),
            CssFontSource::Url(url) => base
                .as_ref()
                .map_or_else(|| url::Url::parse(&url), |base| base.join(&url))
                .ok()
                .map(|url| CssFontSource::Url(url.into())),
        })
        .collect()
}

/// Explicit CSS Font Loading requests share document ownership, CORS and the
/// renderer network queue with other resources. Never call page-defined fetch.
pub(crate) fn start_font_face_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    face: v8::Local<'s, v8::Object>,
    request_context: Option<WindowExecutionContextIdentity>,
    source: &str,
    stylesheet_url: Option<&url::Url>,
) -> Result<FontFaceFetchStart> {
    if crate::worker::get_worker_state(scope).is_some() {
        let url =
            url::Url::parse(source).context("failed to resolve worker FontFace source URL")?;
        return crate::worker::start_worker_font_face_fetch(scope, face, url)
            .map_err(anyhow::Error::msg)
            .map(|()| FontFaceFetchStart::Pending);
    }
    let host_ptr = crate::util::context_host_ptr_from_global_bridge(scope)
        .context("FontFace URL loader is unavailable in this realm")?;
    // SAFETY: the current live realm owns the bridge. No author callback runs
    // while the host is used except its existing CSP notification boundary.
    let host: &mut PageScriptHost = unsafe { &mut *host_ptr };
    let identity = request_context
        .filter(|identity| host.window_execution_context_identity_is_current(*identity))
        .context("resource request owner is stale")?;
    let owner = identity.dispatch_scope();
    let resource_loader = host
        .document_resource_loader_for_dispatch_scope(owner)
        .context("Document resource loader is unavailable")?;
    let environment = host
        .subresource_request_environment(&resource_loader, owner)
        .context("Document request environment is unavailable")?;
    let request_url = environment.base_url.join(source)?;
    ensure!(
        host.font_request_allowed_by_csp(
            scope,
            owner,
            &environment.document_url,
            &request_url,
            crate::content_security_policy::ContentSecurityPolicyRedirectStatus::NoRedirect,
        ),
        "resource request blocked by Content Security Policy"
    );
    if let Some(response) = local_url_response(&request_url) {
        let response: crate::types::NavigationResponse = response.into();
        let result = if (200..300).contains(&response.status) {
            Ok(FontFaceFetchStart::Local(response.body_bytes().to_vec()))
        } else {
            Err(anyhow!(
                "resource request returned HTTP {}",
                response.status
            ))
        };
        host.record_get_subresource_network_result_with_initiator(
            environment.frame_id,
            environment.document_url,
            request_url,
            SubresourceResourceType::Font,
            SubresourceRequestInitiatorType::Script,
            &Ok(response),
        );
        return result;
    }
    let stylesheet_referrer =
        super::stylesheet_subresource::stylesheet_font_referrer(stylesheet_url, &environment);
    let mut prepared = PreparedSubresourceFetch::prepare(
        scope,
        host,
        owner,
        &resource_loader,
        environment,
        request_url,
        SubresourceFetchOptions::FONT,
    );
    if let Some(referrer) = stylesheet_referrer {
        prepared.use_referrer(&referrer);
    }
    let internal_id = host.record_font_face_fetch(
        v8::Global::new(scope, scope.get_current_context()),
        v8::Global::new(scope, face),
        owner,
        prepared.registration.clone(),
        &prepared.dispatch,
        prepared.network_partition_key.clone(),
        prepared.network_context.policy_context,
        prepared.pending_info.clone(),
    );
    prepared.dispatch(host, internal_id);
    Ok(FontFaceFetchStart::Pending)
}
