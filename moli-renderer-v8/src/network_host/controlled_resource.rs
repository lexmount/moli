//! Native interception transport for resource loads.

mod context;
mod fetch;
mod result;
mod service_worker;
mod stream;
mod worker_service_worker;
pub(crate) use context::{ControlledXhrContext, XhrInterceptionRoute};
use result::BufferedResourceResponse;
pub(crate) use result::{BufferedXhrContext, ResourceLoadResult, start_buffered_xhr};
pub(crate) use stream::{ControlledResourceCompletion, ControlledResourceStream};
pub(crate) use service_worker::XhrServiceWorkerContext;

#[cfg(any(test, feature = "devtools"))]
use moli_fetch::ResponseHead;
use moli_fetch::{FetchCancelHandle, NetworkObservationJournal, Request};
use tokio::sync::oneshot;

use crate::{
    document_runtime::DocumentConnectPolicySnapshot,
    network::{
        ResourceRequestClient,
        interception_control::{
            InterceptionPhase, ResourceInterceptionDecision, ResourceInterceptionPause,
        },
        loads::ResourceLoadLease,
    },
    runtime::RendererOwnerAction,
    types::{
        PendingSubresourceAuthInfo, PendingSubresourceContinueEvent, PendingSubresourceFetchInfo,
        PendingSubresourceResponseInfo, SubresourceRequestInitiatorType, SubresourceResponseBody,
    },
};

pub(crate) struct ControlledResourceLoad {
    redirect_owner: Option<super::RedirectOwner>,
    blob_url_entry: Option<super::CapturedBlobUrl>,
    policy_context: crate::types::SubresourcePolicyContext,
    observe_request: bool,
    worker_service_worker: Option<worker_service_worker::WorkerServiceWorkerFetch>,
    service_worker: Option<XhrServiceWorkerContext>,
    race_response:
        Option<crate::service_worker_runtime::static_router::race::RouterRaceResponseReader>,
    response_filter: Option<crate::types::AsyncSubresourceFetchResponseFilter>,
    selected_response_head: Option<result::SelectedXhrResponseHead>,
    request: Request,
    info: PendingSubresourceFetchInfo,
    load: ResourceLoadLease,
    cancel: FetchCancelHandle,
    interception: Option<crate::network::interception_output::ResourceInterceptionContext>,
    connect_policy: Option<DocumentConnectPolicySnapshot>,
    csp_source_location: crate::content_security_policy::ContentSecurityPolicySourceLocation,
    csp_violations: Vec<crate::content_security_policy::ContentSecurityPolicyUrlViolation>,
    preflight_headers: Vec<(String, String)>,
    initial_decision: Option<oneshot::Receiver<ResourceInterceptionDecision>>,
    request_initiator_type: SubresourceRequestInitiatorType,
}

use super::loaded_response::LoadedResponse;
use moli_page_types::SubresourceRequestData;

impl LoadedResponse {
    async fn deliver(
        &mut self,
        info: &PendingSubresourceFetchInfo,
        stream: Option<&mut ControlledResourceStream>,
        network_request_headers: Option<Vec<(String, String)>>,
        cancel: &FetchCancelHandle,
    ) -> Result<Option<BufferedResourceResponse>, String> {
        if let Some(stream) = stream
            && self.body_is_null != Some(true)
        {
            if info.resource_type == crate::types::SubresourceResourceType::Xhr {
                self.body.prepare_xhr_delivery();
            }
            stream.start(
                info,
                self.head.clone(),
                network_request_headers,
                self.body.clone(),
                self.response_filter.clone(),
                self.source == moli_fetch::RedirectSource::ServiceWorker,
            )?;
            match stream {
                ControlledResourceStream::Document(stream) => {
                    stream.deliver_body(&self.body, cancel).await?;
                }
                ControlledResourceStream::WorkerFetch(stream) => {
                    let mut offset = 0;
                    loop {
                        let (bytes, eof) = self
                            .body
                            .read_chunk(offset, 64 * 1024)
                            .await
                            .map_err(|error| format!("{error:#}"))?;
                        if !bytes.is_empty() {
                            offset += bytes.len();
                            stream.chunk(bytes)?;
                        }
                        if eof {
                            break;
                        }
                    }
                }
            }
            // The stream consumer already owns delivery; no buffered Response is needed.
            return Ok(None);
        }
        let (response, body) = self.materialize().await?;
        Ok(Some(BufferedResourceResponse {
            response,
            body,
            response_filter: self.response_filter.clone(),
            body_is_null: self.body_is_null,
            skip_fetch_security_validation: self.source
                == moli_fetch::RedirectSource::ServiceWorker,
        }))
    }
}

impl ControlledResourceLoad {
    pub(crate) fn with_service_worker(mut self, worker: Option<XhrServiceWorkerContext>) -> Self {
        if self.connect_policy.is_none() {
            self.connect_policy = worker.as_ref().map(|worker| worker.connect_policy.clone());
        }
        self.service_worker = worker;
        self
    }
    pub(crate) fn with_race_response(
        mut self,
        response: Option<
            crate::service_worker_runtime::static_router::race::RouterRaceResponseReader,
        >,
    ) -> Self {
        self.race_response = response;
        self
    }
    fn native_interception(
        &self,
    ) -> &crate::network::interception_output::ResourceInterceptionContext {
        self.interception
            .as_ref()
            .expect("native pauses retain their interception owner")
    }
    fn is_worker(&self) -> bool {
        self.interception
            .as_ref()
            .is_some_and(|context| context.is_worker())
    }
    fn worker_control_closed(&self) -> bool {
        self.interception
            .as_ref()
            .is_some_and(|context| context.worker_control_closed())
    }
    async fn worker_control_shutdown(&self) {
        if let Some(context) = &self.interception {
            context.worker_control_shutdown().await;
        } else {
            std::future::pending::<()>().await;
        }
    }
    fn publish_network(&self, item: crate::types::ScriptNetworkOutputItem) -> bool {
        if self.observe_request && self.load.request_client().is_document_bound() {
            self.load.publish_network(item)
        } else {
            self.interception.as_ref().is_some_and(|output| output.publish_network(item))
        }
    }

    fn effective_credentials_mode(&self) -> moli_fetch::RequestCredentialsMode {
        self.policy_context
            .network_credentials_mode(self.request.request_mode, self.request.credentials_mode)
    }

    pub(crate) fn with_redirect_owner(mut self, owner: Option<super::RedirectOwner>) -> Self {
        self.redirect_owner = owner;
        self
    }
    pub(crate) fn with_blob_url_entry(mut self, entry: Option<super::CapturedBlobUrl>) -> Self {
        self.blob_url_entry = entry;
        self
    }

    pub(crate) fn with_policy_context(
        mut self,
        policy: crate::types::SubresourcePolicyContext,
    ) -> Self {
        self.policy_context = policy;
        self
    }

    pub(crate) fn new(
        interception: crate::network::interception_output::ResourceInterceptionContext,
        request: Request,
        mut info: PendingSubresourceFetchInfo,
        load: ResourceLoadLease,
        cancel: FetchCancelHandle,
        request_initiator_type: SubresourceRequestInitiatorType,
    ) -> Self {
        info.load_metadata = Some(request.load_metadata());
        Self {
            redirect_owner: None,
            policy_context: Default::default(),
            observe_request: interception.is_worker(),
            blob_url_entry: super::CapturedBlobUrl::capture(&request.url),
            worker_service_worker: None,
            service_worker: None,
            race_response: None,
            response_filter: None,
            selected_response_head: None,
            request,
            info,
            load,
            cancel,
            interception: Some(interception),
            connect_policy: None,
            csp_source_location: Default::default(),
            csp_violations: Vec::new(),
            preflight_headers: Vec::new(),
            initial_decision: None,
            request_initiator_type,
        }
    }

    /// The Page can publish request admission in the initiating turn. Network
    /// execution then awaits the same native port, preserving async XHR's
    /// existing request-notification boundary without running a Page task.
    pub(crate) fn prepare_initial_pause(&mut self) -> RendererOwnerAction {
        let (pause, decision) = self.pause(InterceptionPhase::Request);
        self.initial_decision = Some(decision);
        self.native_interception()
            .request_action(self.info.clone(), pause)
    }

    /// Return the response and its existing raw capture directly to the lease's
    /// Network producer, without building an intermediate aggregate record.
    pub(crate) async fn run_document_resource(
        mut self,
    ) -> (
        crate::network::ResourceLoadOutcome,
        Option<crate::types::SubresourceResponseBody>,
    ) {
        self.observe_request = true;
        let result = self.run_inner(None).await;
        let (response, body) = match self.normalize_cancellation(result) {
            Ok((Some(delivered), headers)) => {
                let BufferedResourceResponse { response, body } = delivered;
                let extra_info = headers.map(|headers| moli_fetch::NetworkRequestExtraInfo {
                    headers,
                    cookie_report: response.request_cookie_report.clone().unwrap_or_default(),
                });
                (
                    Ok(response.with_network_request_extra_info(extra_info)),
                    Some(body),
                )
            }
            Ok((None, _)) => unreachable!("Document resource has no streaming sink"),
            Err(error) => (Err(anyhow::Error::msg(error)), None),
        };
        self.publish_completed();
        let source = match self.selected_response_head.take() {
            Some(selected) if selected.skip_fetch_security_validation => {
                let response_url = selected.response_filter.as_ref()
                    .and_then(|filter| filter.service_worker_metadata())
                    .and_then(|metadata| metadata.final_url().cloned());
                crate::network::ResourceResponseSource::ServiceWorker {
                    filter: selected.response_filter,
                    response_url,
                }
            }
            _ => crate::network::ResourceResponseSource::Network,
        };
        (
            crate::network::ResourceLoadOutcome {
                response,
                source,
                native_timing: None,
                reused_in_document: false,
            },
            body,
        )
    }

    pub(crate) async fn run(self) -> ResourceLoadResult {
        match self.run_with_stream(None).await {
            ControlledResourceCompletion::Buffered(completed) => *completed,
            ControlledResourceCompletion::Streamed { .. } => {
                unreachable!("buffered XHR has no streaming sink")
            }
        }
    }

    pub(crate) async fn run_with_stream(
        mut self,
        mut stream: Option<ControlledResourceStream>,
    ) -> ControlledResourceCompletion {
        let runtime = self
            .service_worker
            .as_ref()
            .map(|worker| worker.runtime.clone());
        let cancel = self.cancel.clone();
        let result = match runtime {
            Some(runtime) => {
                runtime
                    .await_synchronous_fetch(self.run_inner(stream.as_mut()), cancel)
                    .await
            }
            None => self.run_inner(stream.as_mut()).await,
        };
        let result = self.normalize_cancellation(result);
        self.load.finish();
        if let Some(body_source_id) = stream.as_ref().and_then(|stream| stream.body_source_id()) {
            self.publish_completed();
            return ControlledResourceCompletion::Streamed {
                internal_id: self.info.internal_id,
                body_source_id,
                result: result.map(|_| ()),
            };
        }
        let (result, network_headers) = match result {
            Ok((Some(response), headers)) => (Ok(response), headers),
            Ok((None, _)) => {
                unreachable!("streamed body requires its registered sink")
            }
            Err(error) => (Err(error), None),
        };
        let mut completed = ResourceLoadResult::new(self.info.clone(), result, network_headers);
        if let Some(selected) = self.selected_response_head.take() {
            completed.response_head = Some(selected.head);
            completed.response_filter = selected.response_filter;
            completed.skip_fetch_security_validation = selected.skip_fetch_security_validation;
        }
        completed.csp_violations = std::mem::take(&mut self.csp_violations);
        completed.network_record = completed
            .network_record
            .with_request_initiator_type(self.request_initiator_type);
        if let Some(interception) = &self.interception
            && completed.info.network_request_handle.is_some()
        {
            // The protocol skips redirect announcements already published at
            // the native boundary while retaining each hop's metadata.
            completed.publish_network(interception);
        }
        self.publish_completed();
        ControlledResourceCompletion::Buffered(Box::new(completed))
    }

    fn normalize_cancellation<T>(&self, result: Result<T, String>) -> Result<T, String> {
        if result.is_err() && (self.cancel.is_cancelled() || self.load.is_cancelled()) {
            Err("net::ERR_ABORTED".into())
        } else {
            result
        }
    }

    fn publish_completed(&self) {
        if self.interception.is_none() {
            return;
        }
        let _ = self.native_interception().publish_continue(
            PendingSubresourceContinueEvent::Completed {
                internal_id: self.info.internal_id,
            },
            None,
        );
    }

    fn pause(
        &self,
        phase: InterceptionPhase,
    ) -> (
        ResourceInterceptionPause,
        oneshot::Receiver<ResourceInterceptionDecision>,
    ) {
        let (pause, rx) = ResourceInterceptionPause::new(
            self.info.internal_id,
            phase,
            self.load.request_client().page_network_policy().clone(),
        );
        #[cfg(test)]
        let pause = {
            let mut pause = pause;
            pause.request_policy_for_test =
                Some((self.request.request_mode, self.request.credentials_mode));
            pause
        };
        let redirect = (phase == InterceptionPhase::Request)
            .then(|| self.request.redirect_chain().last().cloned())
            .flatten();
        (
            pause
                .with_native_network_observation(self.observe_request)
                .with_request_redirect(redirect)
                .with_request_initiator_type(self.request_initiator_type),
            rx,
        )
    }

    async fn decision(
        &self,
        rx: oneshot::Receiver<ResourceInterceptionDecision>,
        phase: InterceptionPhase,
    ) -> Result<ResourceInterceptionDecision, String> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err("net::ERR_ABORTED".into()),
            () = self.worker_control_shutdown() => if !self.load.disposition().is_keepalive() {
                Err("net::ERR_ABORTED".into())
            } else { Ok(match phase {
                InterceptionPhase::Request => ResourceInterceptionDecision::ContinueRequest {url:None,method:None,body:None,headers:None,intercept_response:false,handle_auth_requests:false},
                InterceptionPhase::Response => ResourceInterceptionDecision::ContinueResponse {status:None,headers:None},
                InterceptionPhase::Auth => ResourceInterceptionDecision::CancelAuth,
            }) },
            result = rx => result.map_err(|_| "network interception owner was dropped".into()),
        }
    }

    fn sync_info(&mut self) {
        self.info.url = self.request.url.clone();
        self.info.method = self.request.method.clone();
        self.info.request_headers = self.request.interception_request_headers_with_web_security(
            self.load.request_client().web_security_disabled(),
        );
        self.info.request_body_bytes = self.request.body.clone();
        self.info.load_metadata = Some(self.request.load_metadata());
        self.info.request_body = self
            .request
            .body
            .as_ref()
            .map(|body| String::from_utf8_lossy(body).into_owned());
    }

    fn apply_request_overrides(&mut self, overrides: moli_fetch::RequestOverrides) {
        let request_changed = overrides.url.is_some()
            || overrides.method.is_some()
            || overrides.body.is_some()
            || overrides.headers.is_some();
        // CDP edits the outgoing hop after the author's CORS headers have been
        // captured. Only a persistent override changes the underlying request.
        let persistent_headers = matches!(
            overrides.headers,
            Some(moli_fetch::RequestHeaderOverride::RedirectChain(_))
        );
        overrides.apply(&mut self.request);
        if !self
            .blob_url_entry
            .as_ref()
            .is_some_and(|entry| entry.matches(&self.request.url))
        {
            self.blob_url_entry = super::CapturedBlobUrl::capture(&self.request.url);
        }
        if persistent_headers {
            self.preflight_headers = self.request.request_headers.to_byte_strings();
            if self.info.resource_type == crate::types::SubresourceResourceType::EventSource {
                self.preflight_headers
                    .retain(|(name, _)| !name.eq_ignore_ascii_case("Last-Event-ID"));
            }
        }
        self.sync_info();
        if request_changed && self.observe_request {
            self.publish_network(
                crate::types::ScriptNetworkOutputItem::SubresourceRequestUpdated(Box::new(
                    self.request_snapshot(None),
                )),
            );
        }
    }

    fn publish_request_observation(&self, redirect: Option<crate::types::NavigationRedirect>) {
        self.publish_network(
            crate::types::ScriptNetworkOutputItem::SubresourceRequestStarted(Box::new(
                self.request_snapshot(redirect),
            )),
        );
    }

    fn request_snapshot(
        &self,
        redirect: Option<crate::types::NavigationRedirect>,
    ) -> crate::types::SubresourceRequestSnapshot {
        self.info
            .request_snapshot(
                self.request_initiator_type,
                matches!(
                    self.load.disposition(),
                    crate::network::loads::ResourceLoadDisposition::Keepalive { .. }
                ),
            )
            .expect("native resource load has a handle")
            .with_redirect(redirect)
    }

    fn response_pause_request(&self, head: &moli_fetch::ResponseHead) -> SubresourceRequestData {
        SubresourceRequestData {
            url: self.request.url.clone(),
            method: self.request.method.clone(),
            headers: self.request.request_headers.clone(),
            body: self.info.request_body.clone(),
            body_bytes: None,
            load_metadata: Some(self.request.load_metadata()),
            cookie_report: head.request_cookie_report.clone(),
        }
    }

    fn check_request(&mut self) -> Result<(), String> {
        let redirect_status = if self.request.redirect_count() == 0 {
            crate::content_security_policy::ContentSecurityPolicyRedirectStatus::NoRedirect
        } else {
            crate::content_security_policy::ContentSecurityPolicyRedirectStatus::FollowedRedirect
        };
        if let Some(policy) = &self.connect_policy {
            let (reports, enforced) = policy
                .check_url(&self.info.document_url, &self.request.url, redirect_status)
                .into_violations();
            let failure = enforced.first().map(|violation| {
                crate::document_runtime::document_content_security_policy_error_message(
                    violation,
                    "XMLHttpRequest",
                )
            });
            if self.is_worker() {
                // Initial report-only checks run at JS admission. Each native
                // redirect must report every policy, preserving the original URL.
                for mut violation in reports
                    .into_iter()
                    .filter(|_| self.request.redirect_count() != 0)
                    .chain(enforced)
                {
                    if let Some(redirect) = self.request.redirect_chain().first() {
                        violation.blocked_uri =
                            crate::content_security_policy::csp_url_for_report(&redirect.from_url);
                    }
                    self.csp_source_location.apply_to(&mut violation);
                    self.csp_violations.push(violation);
                }
            }
            if let Some(message) = failure {
                return Err(message);
            }
        }
        if self.connect_policy.is_none() {
            self.request
                .admit_request_url_with_web_security(
                    &self.request.url,
                    self.load.request_client().web_security_disabled(),
                )
                .map_err(|error| error.to_string())?;
        }
        if matches!(self.request.url.scheme(), "blob" | "data") {
            return Ok(());
        }
        moli_url_policy::ensure_http_network_transport_url(&self.request.url)
            .map_err(|error| error.to_string())
    }

    #[cfg(any(test, feature = "devtools"))]
    fn fulfilled_response(
        &self,
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
        body: crate::RendererSyntheticResponseBody,
    ) -> Result<LoadedResponse, String> {
        let cookie_set_reports = self
            .load
            .request_client()
            .apply_intercepted_response_effects(
                || self.request.clone(),
                &self.request.url,
                status,
                &headers,
                moli_fetch::InterceptedResponseKind::Fulfill,
            )
            .map_err(|error| error.to_string())?;
        Ok(LoadedResponse {
            response_filter: None,
            body_is_null: None,
            source: moli_fetch::RedirectSource::Network,
            head: ResponseHead {
                final_url: self.request.url.clone(),
                status,
                status_text: None,
                headers,
                request_cookie_report: None,
                request_include_credentials: self
                    .request
                    .allows_credentials_for_url(&self.request.url),
                cookie_set_reports,
                redirected: self.request.redirect_count() != 0,
                redirect_chain: self.request.redirect_chain().to_vec(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            },
            body: crate::network::ResourceInterceptionBody::from_complete(
                body.into_subresource_response_body(),
            ),
        })
    }

    async fn run_inner(
        &mut self,
        mut stream: Option<&mut ControlledResourceStream>,
    ) -> Result<
        (
            Option<BufferedResourceResponse>,
            Option<Vec<(String, String)>>,
        ),
        String,
    > {
        use ResourceInterceptionDecision as D;
        let mut next_request_pause = self.interception.is_some()
            && (self.initial_decision.is_some()
                || self
                    .load
                    .request_client()
                    .page_network_policy()
                    .should_intercept_subresource(self.info.resource_type));
        let mut select_service_worker = true;
        // Document resources publish admission through their lease before
        // transport starts. Worker admission still happens on its native lane.
        let mut announce_request =
            self.observe_request && !self.load.request_client().is_document_bound();
        let mut intercept_response = false;
        let mut handle_auth_requests = false;
        let mut synthetic = None;
        let mut network_request_headers = None;
        let preflight_observer = self.interception.as_ref().map(|context| {
            super::preflight_events::CorsPreflightNetworkObserver::for_native_xhr(
                context.clone(),
                &self.info,
            )
        });
        loop {
            self.response_filter = None;
            if self.cancel.is_cancelled() || self.load.is_cancelled() {
                return Err("net::ERR_ABORTED".into());
            }
            if announce_request {
                self.sync_info();
                self.publish_request_observation(self.request.redirect_chain().last().cloned());
            }
            if self.worker_control_closed() {
                if !matches!(
                    self.load.disposition(),
                    crate::network::loads::ResourceLoadDisposition::Keepalive { .. }
                ) {
                    return Err("net::ERR_ABORTED".into());
                }
                next_request_pause = false;
            }
            if next_request_pause {
                self.sync_info();
                let rx = if let Some(rx) = self.initial_decision.take() {
                    rx
                } else {
                    let (pause, rx) = self.pause(InterceptionPhase::Request);
                    if !self
                        .native_interception()
                        .publish_request(self.info.clone(), pause)
                        && !self.worker_control_closed()
                    {
                        return Err("network interception output owner is closed".into());
                    }
                    rx
                };
                match self.decision(rx, InterceptionPhase::Request).await? {
                    D::ContinueRequest {
                        url,
                        method,
                        body,
                        headers,
                        intercept_response: response,
                        handle_auth_requests: auth,
                    } => {
                        self.apply_request_overrides(moli_fetch::RequestOverrides {
                            url,
                            method,
                            body,
                            headers,
                        });
                        intercept_response = response;
                        handle_auth_requests = auth;
                    }
                    #[cfg(any(test, feature = "devtools"))]
                    D::Fail(error) => return Err(error),
                    #[cfg(any(test, feature = "devtools"))]
                    D::Fulfill {
                        request_overrides,
                        status,
                        headers,
                        body,
                    } => {
                        if let Some(overrides) = request_overrides {
                            self.apply_request_overrides(*overrides);
                        }
                        self.check_request()?;
                        synthetic = Some(self.fulfilled_response(status, headers, body)?);
                        intercept_response = false;
                        handle_auth_requests = false;
                    }
                    _ => unreachable!("request pause accepts only request decisions"),
                }
            }
            if synthetic.is_none() {
                self.check_request()?;
            }
            if synthetic.is_none() && matches!(self.request.url.scheme(), "blob" | "data") {
                synthetic = Some(LoadedResponse::from_response(
                    crate::network_host::local_url_response_with_blob_entry(
                        &self.request.url,
                        &self.request.method,
                        &self.request.request_headers.to_byte_strings(),
                        self.blob_url_entry.as_ref(),
                    )
                    .expect("local resource routing")
                    .map_err(|error| error.to_string())?,
                ));
            }
            if self
                .blob_url_entry
                .as_ref()
                .is_some_and(|entry| entry.is_authorized_fetch(&self.request.url))
            {
                self.response_filter = Some(crate::types::FetchResponseType::Basic.into());
            }
            if synthetic.is_none()
                && select_service_worker
                && self.race_response.is_none()
                && let Some(source) = self.worker_service_worker.clone()
                && let Some(response) = self.fetch_service_worker_hop(source).await?
            {
                synthetic = Some(response);
            }
            if synthetic.is_none()
                && select_service_worker
                && self.race_response.is_none()
                && let Some(worker) = &self.service_worker
            {
                synthetic = worker
                    .load_hop(
                        &self.load,
                        &mut self.request,
                        &self.info,
                        &self.cancel,
                        &mut self.preflight_headers,
                    )
                    .await?;
            }
            let loader: ResourceRequestClient = self.load.request_client();
            let hop_cancel = self.cancel.child_for_subrequest();
            let (response, is_synthetic, observations) = match synthetic.take() {
                Some(response) => (response, true, NetworkObservationJournal::default()),
                None if self.race_response.is_some() => {
                    let raced = self.race_response.take().unwrap();
                    let observed = raced.head(&self.cancel).await?;
                    let mut head = observed.head.clone();
                    head.request_cookie_report = None;
                    head.cookie_set_reports.clear();
                    let filter = observed.response_filter.clone();
                    let cancel = self.cancel.clone();
                    let chunks =
                        futures_util::stream::unfold(Some((raced, cancel)), |state| async move {
                            let (mut response, cancel) = state?;
                            match response.next_chunk(&cancel).await {
                                Ok(Some(bytes)) => {
                                    Some((Ok(bytes.to_vec()), Some((response, cancel))))
                                }
                                Ok(None) => None,
                                Err(error) => Some((Err(error), None)),
                            }
                        });
                    (
                        LoadedResponse {
                            head,
                            body: crate::network::ResourceInterceptionBody::from_stream(
                                chunks,
                                self.cancel.clone(),
                                loader.disk_pool(),
                            ),
                            response_filter: filter,
                            body_is_null: None,
                            source: moli_fetch::RedirectSource::Network,
                        },
                        true,
                        NetworkObservationJournal::default(),
                    )
                }
                None => {
                    if self.load.network_offline() {
                        return Err("Network emulation offline".into());
                    }
                    let mut request = self
                        .request
                        .clone()
                        .with_credentials_mode(self.effective_credentials_mode());
                    if next_request_pause || intercept_response || handle_auth_requests {
                        request.network_observation = moli_fetch::NetworkObservationMode::Headers;
                    }
                    if loader.network_events_enabled()
                        && let Some(output) = self.interception.as_ref()
                        && output.observes_request_headers()
                        && let Some(handle) = self.info.network_request_handle
                    {
                        let output = output.clone();
                        let document_load = (self.observe_request
                            && self.load.request_client().is_document_bound())
                        .then(|| self.load.clone());
                        let snapshot = (!output.is_worker())
                            .then(|| {
                                self.info.request_snapshot(
                                    self.request_initiator_type,
                                    self.load.disposition().is_keepalive(),
                                )
                            })
                            .flatten()
                            .map(Box::new);
                        request = request.with_network_request_observer(move |redirects, info| {
                            let item = crate::types::ScriptNetworkOutputItem::SubresourceRequestExtraInfo {
                                    handle,
                                    request: snapshot.clone(),
                                    redirects,
                                    info: Box::new(info),
                                };
                            if let Some(load) = &document_load { load.publish_network(item); }
                            else { output.publish_network(item); }
                        });
                    }
                    let observed = super::async_fetch::fetch_subresource_hop(
                        &loader,
                        request,
                        hop_cancel.clone(),
                        self.preflight_headers.clone(),
                        preflight_observer.as_ref(),
                    )
                    .await?;
                    super::async_fetch::wait_for_request_upload(&self.request, &hop_cancel).await?;
                    let (response, observations) = observed.into_parts_with_observation_journal();
                    (response, false, observations)
                }
            };
            #[cfg(any(test, feature = "devtools"))]
            let mut is_synthetic = is_synthetic;
            if network_request_headers.is_none() {
                network_request_headers = observations
                    .final_request_observation()
                    .map(|request| request.headers().to_vec());
            }
            let network_response_extra_info =
                super::response_hop::network_response_extra_info(&response.head, &observations);
            let mut response = response;
            if response.response_filter.is_some() {
                self.response_filter = response.response_filter.clone();
            }
            if handle_auth_requests
                && self
                    .response_filter
                    .as_ref()
                    .is_none_or(|filter| filter.service_worker_metadata().is_none())
                && matches!(response.head.status, 401 | 407)
                && let Some(challenge) = crate::protocol_types::extract_subresource_auth_challenge(
                    &response.head.headers,
                )
            {
                let (pause, rx) = self.pause(InterceptionPhase::Auth);
                let pause = pause.with_response_body(response.body.clone());
                if !self.native_interception().publish_continue(
                    PendingSubresourceContinueEvent::AuthRequired(PendingSubresourceAuthInfo {
                        response_preload_state: response.head.preload_state.clone(),
                        request_include_credentials: response.head.request_include_credentials,
                        internal_id: self.info.internal_id,
                        request: self.response_pause_request(&response.head),
                        resource_type: self.info.resource_type,
                        network_request_headers: network_request_headers.clone(),
                        challenge,
                        intercept_response,
                        response_final_url: response.head.final_url.clone(),
                        response_status: response.head.status,
                        response_headers: response.head.headers.clone(),
                        response_body: SubresourceResponseBody::from_bytes(Vec::new()),
                        response_from_cache: response.head.from_cache,
                        response_cache_state: response.head.cache_state,
                    }),
                    Some(pause),
                ) && !self.worker_control_closed()
                {
                    return Err("network authentication output owner is closed".into());
                }
                match self.decision(rx, InterceptionPhase::Auth).await? {
                    #[cfg(any(test, feature = "devtools"))]
                    D::Auth(auth) => {
                        if !self.load.try_restart_with_auth() {
                            return Err(moli_fetch::AuthRetryBudget::ERROR_TEXT.into());
                        }
                        self.request = self.request.clone().with_auth(auth.into());
                        announce_request = false;
                        select_service_worker = false;
                        next_request_pause = false;
                        continue;
                    }
                    D::CancelAuth => {}
                    #[cfg(any(test, feature = "devtools"))]
                    D::Fail(error) => return Err(error),
                    _ => unreachable!("auth pause accepts only auth decisions"),
                }
            }
            if intercept_response {
                let (pause, rx) = self.pause(InterceptionPhase::Response);
                let pause = pause.with_response_body(response.body.clone());
                if !self.native_interception().publish_continue(
                    PendingSubresourceContinueEvent::ResponsePaused(
                        PendingSubresourceResponseInfo {
                            preload_state: response.head.preload_state.clone(),
                            request_include_credentials: response.head.request_include_credentials,
                            internal_id: self.info.internal_id,
                            request: self.response_pause_request(&response.head),
                            final_url: response.head.final_url.clone(),
                            resource_type: self.info.resource_type,
                            network_request_headers: network_request_headers.clone(),
                            response_status: response.head.status,
                            response_headers: response.head.headers.clone(),
                            response_body: SubresourceResponseBody::from_bytes(Vec::new()),
                            from_cache: response.head.from_cache,
                            cache_state: response.head.cache_state,
                        },
                    ),
                    Some(pause),
                ) && !self.worker_control_closed()
                {
                    return Err("network response output owner is closed".into());
                }
                match self.decision(rx, InterceptionPhase::Response).await? {
                    D::ContinueResponse { status, headers } => {
                        if let Some(status) = status {
                            response.head.status = status;
                            response.head.status_text = None;
                        }
                        if let Some(headers) = headers {
                            let reports = loader
                                .apply_intercepted_response_effects(
                                    || self.request.clone(),
                                    &response.head.final_url,
                                    response.head.status,
                                    &headers,
                                    moli_fetch::InterceptedResponseKind::Continue {
                                        previous_headers: &response.head.headers,
                                    },
                                )
                                .map_err(|error| error.to_string())?;
                            response.head.cookie_set_reports.extend(reports);
                            response.head.headers = headers;
                        }
                    }
                    #[cfg(any(test, feature = "devtools"))]
                    D::Fulfill {
                        request_overrides: _,
                        status,
                        headers,
                        body,
                    } => {
                        response = self.fulfilled_response(status, headers, body)?;
                        self.response_filter = None;
                        is_synthetic = true;
                    }
                    #[cfg(any(test, feature = "devtools"))]
                    D::Fail(error) => return Err(error),
                    _ => unreachable!("response pause accepts only response decisions"),
                }
            }
            if let Some(worker) = &self.service_worker {
                worker.check_response(&response.head, response.source)?;
            }
            use super::response_hop::{
                SubresourceResponseTransition, advance_subresource_response,
            };
            let redirect_source = if is_synthetic {
                moli_fetch::RedirectSource::SyntheticResponse
            } else {
                response.source
            };
            let transition = if is_synthetic
                && self.request.redirect_mode() == moli_fetch::RequestRedirectMode::Error
                && !response
                    .head
                    .headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("location"))
            {
                if self.response_filter.as_ref().is_none()
                    && !self.load.request_client().web_security_disabled()
                {
                    self.request.validate_cors_response_for_url(
                        &response.head.final_url,
                        &response.head.headers,
                    )?;
                }
                SubresourceResponseTransition::FinalResponse
            } else if self.response_filter.as_ref().is_some() {
                super::response_hop::advance_validated_subresource_response(
                    &mut self.request,
                    response.head.clone(),
                    redirect_source,
                    network_response_extra_info,
                    self.load.request_client().web_security_disabled(),
                )?
            } else {
                advance_subresource_response(
                    &mut self.request,
                    response.head.clone(),
                    redirect_source,
                    network_response_extra_info,
                    self.load.request_client().web_security_disabled(),
                )?
            };
            let manual = matches!(
                transition,
                SubresourceResponseTransition::ManualResponse { .. }
            );
            if manual || transition == SubresourceResponseTransition::FinalResponse {
                response.head.redirect_chain = self.request.redirect_chain().to_vec();
                response.head.redirected = !response.head.redirect_chain.is_empty();
                // Client-provided responses have the same CORS obligations as
                // transport responses. Validate before any success is published.
                if self.response_filter.as_ref().is_none()
                    && self.request.request_mode == moli_fetch::RequestMode::Cors
                {
                    super::validate_cors_response_chain(
                        self.request
                            .request_origin()
                            .expect("XHR has a requesting origin"),
                        &response.head,
                        self.request.credentials_mode,
                        self.load.request_client().web_security_disabled(),
                    )?;
                }
                if !is_synthetic {
                    self.cancel.adopt_response_progress(&hop_cancel);
                }
                if let Some(stream) = stream.as_deref_mut() {
                    stream.policy_violations(std::mem::take(&mut self.csp_violations));
                }
                if response.response_filter.is_none() {
                    response.response_filter = self.response_filter.clone();
                }
                self.selected_response_head = Some(result::SelectedXhrResponseHead {
                    head: response.head.clone(),
                    response_filter: response.response_filter.clone(),
                    skip_fetch_security_validation: response.source
                        == moli_fetch::RedirectSource::ServiceWorker,
                });
                // Whole-body security checks are needed for opaque responses,
                // not for every request authored with mode: "no-cors".
                let buffer_for_delivery = stream.as_ref().is_some_and(|stream| {
                    stream.requires_buffered_response(
                        &self.request,
                        &response.head,
                        self.load.request_client().web_security_disabled(),
                    )
                });
                let synthetic_without_worker_filter = is_synthetic
                    && self.response_filter.as_ref().is_none_or(|filter| {
                        filter.service_worker_metadata().is_none()
                    });
                let delivered = response
                    .deliver(
                        &self.info,
                        if synthetic_without_worker_filter || manual || buffer_for_delivery {
                            None
                        } else {
                            stream.as_deref_mut()
                        },
                        network_request_headers.clone(),
                        &self.cancel,
                    )
                    .await?;
                return Ok((delivered, network_request_headers));
            }
            if let Some(owner) = &self.redirect_owner {
                owner.admit(&self.cancel).await?;
            }
            self.preflight_headers = self.request.request_headers.to_byte_strings();
            if self.info.resource_type == crate::types::SubresourceResourceType::EventSource {
                self.preflight_headers
                    .retain(|(name, _)| !name.eq_ignore_ascii_case("Last-Event-ID"));
            }
            // ExtraInfo describes the first on-wire request of the current hop.
            // Authentication retries retain it; a redirect starts a new hop.
            network_request_headers = None;
            select_service_worker = true;
            if self.interception.is_some() {
                // Retire the previous hop's protocol correlation before installing
                // its next one. The stable native network handle keeps Network ID.
                self.native_interception().publish_continue(
                    PendingSubresourceContinueEvent::Completed {
                        internal_id: self.info.internal_id,
                    },
                    None,
                );
            }
            next_request_pause = self.interception.is_some()
                && self
                    .load
                    .request_client()
                    .page_network_policy()
                    .should_intercept_subresource(self.info.resource_type);
            announce_request = self.observe_request;
        }
    }
}
