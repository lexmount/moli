use super::super::input::FetchInput;
use super::super::*;
use anyhow::Context as _;

pub(super) struct PreparedWindowFetchRequest {
    pub(super) mixed_content_policy: moli_fetch::RequestMixedContentPolicy,
    pub(super) frame_id: Option<String>,
    pub(super) fetch_context: crate::native_bridge::WindowFetchContext,
    pub(super) resource_loader: crate::network::context::DocumentResourceLoader,
    pub(super) connect_policy: crate::document_runtime::DocumentConnectPolicySnapshot,
    pub(super) csp_report_context: crate::network_host::WindowCspReportRequestContext,
    pub(super) document_url: url::Url,
    pub(super) request_origin: moli_url::WebOrigin,
    pub(super) resource_timing: crate::context_bootstrap::FetchResourceTiming,
    pub(super) network_partition_key: Option<String>,
    pub(super) document_referrer_policy: Option<String>,
    pub(super) policy_context: crate::types::SubresourcePolicyContext,
    pub(super) resolved_url: url::Url,
    pub(super) blob_url_entry: Option<CapturedBlobUrl>,
    pub(super) method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) cors_preflight_request_headers: Vec<(String, String)>,
    pub(super) body: Option<moli_fetch::RequestBody>,
    pub(super) body_source_is_null: bool,
    pub(super) body_stream: Option<v8::Global<v8::Object>>,
    pub(super) body_stream_locked: bool,
    pub(super) request_mode: moli_fetch::RequestMode,
    pub(super) credentials_mode: moli_fetch::RequestCredentialsMode,
    pub(super) redirect_mode: moli_fetch::RequestRedirectMode,
    pub(super) priority: Option<moli_fetch::FetchPriorityHint>,
    pub(super) cache: String,
    pub(super) referrer: String,
    pub(super) referrer_policy: String,
    pub(super) integrity: String,
    pub(super) keepalive: bool,
}

impl PreparedWindowFetchRequest {
    pub(super) fn requires_initial_preflight(&self) -> bool {
        !self
            .resource_loader
            .request_client()
            .web_security_disabled()
            && self.request_mode == moli_fetch::RequestMode::Cors
            && crate::network_host::cors_preflight_request_headers(
                !self.request_origin.same_origin_url(&self.resolved_url),
                &self.resolved_url,
                &self.method,
                &self.cors_preflight_request_headers,
                self.body_source_is_null,
            )
            .is_some()
    }

    pub(super) fn cache_mode(&self) -> moli_fetch::RequestCacheMode {
        self.cache.parse().unwrap_or_default()
    }

    pub(super) fn request_scope(&self) -> crate::native_bridge::OwnerDispatchScope {
        self.fetch_context.request_target().dispatch_scope()
    }
}

pub(super) struct WindowFetch {
    pub(super) request: PreparedWindowFetchRequest,
    pub(super) signal: Option<v8::Global<v8::Object>>,
}

pub(super) enum WindowFetchError {
    Receiver(anyhow::Error),
    Argument(FetchArgumentError),
}

impl From<anyhow::Error> for WindowFetchError {
    fn from(error: anyhow::Error) -> Self {
        Self::Receiver(error)
    }
}

pub(super) fn prepare_window_fetch_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: FetchInput<'s>,
    fetch_context: crate::native_bridge::WindowFetchContext,
    host: &PageScriptHost,
    blob_environment: &BlobUrlFetchEnvironment,
) -> Result<WindowFetch, WindowFetchError> {
    // Receiver capture and WebIDL conversion are complete before this pure
    // preparation stage. Never inspect `args.this()` here: doing so could bind
    // the operation to a replacement LocalWindow after an author getter
    // navigated the iframe.
    let request_scope = fetch_context.request_target().dispatch_scope();
    let document_target = host
        .current_window_document_task_target_for_dispatch_scope(request_scope)
        .context("fetch: Document execution context is unavailable")?;
    let resource_loader = host
        .document_resource_loader_for_window_owner(document_target.owner())
        .context("fetch: Document resource loader is unavailable")?;
    let environment = host
        .subresource_request_environment(&resource_loader, request_scope)
        .context("fetch: Window execution context owner is retired")?;
    let crate::network::context::SubresourceRequestEnvironment {
        document_url,
        base_url,
        request_origin,
        frame_id,
    } = environment;
    let input = input
        .resolve(scope, &base_url, None)
        .map_err(WindowFetchError::Argument)?;
    let connect_policy = host
        .document_connect_policy_snapshot_for_owner(request_scope)
        .context("fetch: document policy context is unavailable")?;
    let csp_report_context =
        crate::network_host::capture_window_csp_report_request_context(scope, host, request_scope)
            .context("fetch: document report context is unavailable")?;
    let document_referrer_policy = effective_subresource_referrer_policy(host, request_scope);
    let policy_context = effective_subresource_policy_context(scope, host, request_scope);
    let network_partition_key = active_subresource_network_partition_key(host, request_scope);
    let (resolved_url, parsed, upload) = input
        .into_request(scope)
        .map_err(WindowFetchError::Argument)?;
    let cache = parsed.cache_label().to_owned();
    let cors_preflight_request_headers = combined_headers_entries(&parsed.headers);
    let request_headers = merge_byte_string_request_headers(
        host.extra_http_headers(),
        &cors_preflight_request_headers,
    );
    let referrer = parsed.referrer;
    let referrer_policy = if parsed.referrer_policy.is_empty() {
        document_referrer_policy
            .clone()
            .unwrap_or_else(|| moli_fetch::DEFAULT_REFERRER_POLICY.to_owned())
    } else {
        parsed.referrer_policy
    };
    let referrer_source = match referrer.as_str() {
        "" => None,
        "about:client" => host.document_client_referrer_source(request_scope),
        _ => Some(
            resolve_context_url(&base_url, &referrer, None)
                .map_err(|error| WindowFetchError::Argument(error.into()))?,
        ),
    };
    // Fetch resolves the client referrer and policy before service-worker or
    // network dispatch. The public Request's stored "about:client" is unchanged.
    let referrer = referrer_source
        .and_then(|source| {
            moli_fetch::referrer_value(&source, &resolved_url, Some(&referrer_policy), None)
        })
        .unwrap_or_default();

    let blob_url_entry = parsed
        .blob_url_entry
        .or_else(|| CapturedBlobUrl::capture(&resolved_url))
        .map(|entry| entry.for_environment(Some(blob_environment)));
    let request = PreparedWindowFetchRequest {
        mixed_content_policy: host.window_mixed_content_policy(request_scope),
        resource_timing: crate::context_bootstrap::FetchResourceTiming::capture(
            scope,
            &request_origin,
        ),
        frame_id,
        fetch_context,
        resource_loader,
        connect_policy,
        csp_report_context,
        document_url,
        request_origin,
        network_partition_key,
        document_referrer_policy,
        policy_context,
        resolved_url,
        blob_url_entry,
        method: parsed.method,
        request_headers,
        cors_preflight_request_headers,
        body: parsed.body,
        body_stream: upload.stream,
        body_stream_locked: upload.locked,
        body_source_is_null: upload.source_is_null,
        request_mode: parsed.mode,
        credentials_mode: parsed.credentials,
        redirect_mode: parsed.redirect,
        priority: parsed.priority,
        cache,
        referrer,
        referrer_policy,
        integrity: parsed.integrity,
        keepalive: parsed.keepalive,
    };
    Ok(WindowFetch {
        request,
        signal: parsed.signal,
    })
}
