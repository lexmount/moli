use std::cell::RefCell;
use std::rc::Rc;

use url::Url;

use crate::content_security_policy::{
    ContentSecurityPolicyDisposition, ContentSecurityPolicyRedirectStatus,
    ContentSecurityPolicyResourceKind, ContentSecurityPolicyUrlViolation,
    ContentSecurityPolicyViolationEventFields,
    content_security_policy_trusted_types_policy_violation_with_disposition_and_reporting_endpoints,
    content_security_policy_trusted_types_sink_violation_with_disposition_and_reporting_endpoints,
    content_security_policy_url_violation_with_redirect_status_disposition_and_reporting_endpoints,
    create_security_policy_violation_event, current_script_violation_location,
    send_content_security_policy_reports,
};
use crate::context_bootstrap::dispatch_simple_event_target_event;
use crate::network::loads::{ResourceLoadDisposition, ResourceLoadKind};
use crate::protocol_types::PendingSubresourceFetchInfo;
use crate::service_worker_runtime::service_worker_fetch_request_metadata;
use crate::types::SubresourceResourceType;
use moli_fetch::{BrowserRequestMetadata, Request};
use crate::worker::WorkerMessage;

use super::{WorkerGlobalState, get_worker_state, request_body_text};

pub(super) fn dispatch_worker_content_security_policy_violation_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request_client: &crate::network::context::WorkerResourceLoader,
    violation: &ContentSecurityPolicyUrlViolation,
) {
    let global = scope.get_current_context().global(scope);
    let Some(event) = create_worker_content_security_policy_violation_event(scope, violation)
    else {
        return;
    };
    let fields = ContentSecurityPolicyViolationEventFields::from_url_violation(violation);
    send_content_security_policy_reports(
        request_client.content_security_policy_reports(),
        request_client.request_client(),
        moli_url::WebOrigin::from_serialized(&violation.document_uri),
        &fields,
        &violation.report_uri_endpoints,
        &violation.report_to_endpoints,
    );
    dispatch_simple_event_target_event(scope, global, "securitypolicyviolation", event);
}

pub(super) fn dispatch_worker_content_security_policy_violation_event_for_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    violation: &ContentSecurityPolicyUrlViolation,
) {
    send_worker_content_security_policy_reports_for_state(state, violation);
    dispatch_worker_csp_violation_event_to_global(scope, violation);
}

pub(in crate::worker) fn dispatch_worker_csp_violation_event_to_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    violation: &ContentSecurityPolicyUrlViolation,
) {
    let global = scope.get_current_context().global(scope);
    let Some(event) = create_worker_content_security_policy_violation_event(scope, violation)
    else {
        return;
    };
    dispatch_simple_event_target_event(scope, global, "securitypolicyviolation", event);
}

pub(super) fn dispatch_worker_trusted_types_sink_violation_event_for_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    sink: &str,
    sample: &str,
) {
    let violations = {
        let state_ref = state.borrow();
        let Some(protected_url) = state_ref.current_script_url.as_ref() else {
            return;
        };
        trusted_types_policies(&state_ref)
            .filter_map(|(policy, disposition)| {
                content_security_policy_trusted_types_sink_violation_with_disposition_and_reporting_endpoints(
                    policy,
                    protected_url,
                    sink,
                    sample,
                    disposition,
                    &state_ref.script_csp.endpoints,
                )
            })
            .collect()
    };
    queue_worker_trusted_types_violations(scope, state, violations);
}

pub(super) fn allows_worker_trusted_type_policy_name_for_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    policy_name: &str,
    is_duplicate: bool,
) -> bool {
    let violations: Vec<_> = {
        let state_ref = state.borrow();
        let Some(protected_url) = state_ref.current_script_url.as_ref() else {
            return true;
        };
        trusted_types_policies(&state_ref)
            .filter_map(|(policy, disposition)| {
                content_security_policy_trusted_types_policy_violation_with_disposition_and_reporting_endpoints(
                    policy,
                    protected_url,
                    policy_name,
                    is_duplicate,
                    disposition,
                    &state_ref.script_csp.endpoints,
                )
            })
            .collect()
    };
    let allowed = !violations
        .iter()
        .any(|violation| violation.disposition == ContentSecurityPolicyDisposition::Enforce);
    queue_worker_trusted_types_violations(scope, state, violations);
    allowed
}

fn trusted_types_policies(
    state: &WorkerGlobalState,
) -> impl Iterator<Item = (&str, ContentSecurityPolicyDisposition)> {
    // Preserve the same partition ordering as document reporting. Identical
    // policies remain distinct entries and each can produce a violation event.
    [
        (
            &state.script_csp.enforce,
            ContentSecurityPolicyDisposition::Enforce,
        ),
        (
            &state.script_csp.report_only,
            ContentSecurityPolicyDisposition::Report,
        ),
    ]
    .into_iter()
    .flat_map(|(policies, disposition)| {
        policies
            .iter()
            .map(move |policy| (policy.as_str(), disposition))
    })
}

fn queue_worker_trusted_types_violations(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    violations: Vec<ContentSecurityPolicyUrlViolation>,
) {
    if violations.is_empty() {
        return;
    }
    // Capture the caller before returning from the sink, but deliver events
    // in a later task. In particular, a listener must not reenter createPolicy
    // before the original call has recorded the newly created policy name.
    let location = current_script_violation_location(scope);
    let wake_tx = state.borrow().worker_wake_tx.clone();
    for mut violation in violations {
        if let Some((source_file, line_number, column_number)) = &location {
            violation.source_file.clone_from(source_file);
            violation.line_number = *line_number;
            violation.column_number = *column_number;
        }
        let _ = wake_tx.send(WorkerMessage::DispatchContentSecurityPolicyViolation(
            Box::new(violation),
        ));
    }
}

fn create_worker_content_security_policy_violation_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    violation: &ContentSecurityPolicyUrlViolation,
) -> Option<v8::Local<'s, v8::Object>> {
    let fields = ContentSecurityPolicyViolationEventFields::from_url_violation(violation);
    crate::content_security_policy::notify_content_security_policy_reporting_observers(
        scope, &fields,
    );
    create_security_policy_violation_event(scope, &fields)
}

impl super::NestedWorkerContext {
    pub(crate) fn check_script_csp(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        script_url: &Url,
    ) -> Result<(), String> {
        let state = get_worker_state(scope).expect("nested worker has a creator");
        let allowed =
            self.creator_csp
                .allows_worker_script(&self.base_url, script_url, |violation| {
                    queue_worker_csp_violation(scope, &state, violation, true);
                });
        if !allowed {
            return Err("Failed to load worker script: blocked by the parent worker's Content Security Policy.".into());
        }
        Ok(())
    }
}

fn queue_worker_csp_violation(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    mut violation: ContentSecurityPolicyUrlViolation,
    include_location: bool,
) {
    if include_location
        && let Some((source, line, column)) =
            crate::content_security_policy::current_script_violation_location(scope)
    {
        violation.source_file = source;
        violation.line_number = line;
        violation.column_number = column;
    }
    // Submit keepalive reports before a queued listener can close the worker.
    send_worker_content_security_policy_reports_for_state(state, &violation);
    let _ = state.borrow().worker_wake_tx.send(
        crate::worker::handle::WorkerMessage::DispatchContentSecurityPolicyViolation(Box::new(
            violation,
        )),
    );
}

fn send_worker_content_security_policy_reports_for_state(
    state: &Rc<RefCell<WorkerGlobalState>>,
    violation: &ContentSecurityPolicyUrlViolation,
) {
    let fields = ContentSecurityPolicyViolationEventFields::from_url_violation(violation);
    let requests = state
        .borrow()
        .loader
        .content_security_policy_reports()
        .requests(
            &fields,
            &violation.report_uri_endpoints,
            &violation.report_to_endpoints,
        );
    for request in requests {
        send_worker_content_security_policy_report_for_state(state, request);
    }
}

fn send_worker_content_security_policy_report_for_state(
    state: &Rc<RefCell<WorkerGlobalState>>,
    request: Request,
) {
    if !matches!(request.url.scheme(), "http" | "https") {
        return;
    }
    let (loader, document_url, partition, policy_context, runtime, client_id) = {
        let state = state.borrow();
        let Some(document_url) = state.current_script_url.clone() else {
            return;
        };
        (
            state.loader.clone(),
            document_url,
            state.network_partition_key.clone(),
            state.policy_context,
            state.service_worker_runtime.clone(),
            state.service_worker_client_id,
        )
    };
    let request = request
        .with_initiator_url(&document_url)
        .with_request_origin(moli_url::WebOrigin::from_url(&document_url))
        .with_network_partition_key(partition)
        .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
    let cancel = moli_fetch::FetchCancelHandle::new();
    let Some(load) = loader.register_load(
        ResourceLoadKind::CspReport,
        ResourceLoadDisposition::Keepalive,
        Some(cancel.clone()),
    ) else {
        return;
    };
    let info = PendingSubresourceFetchInfo {
        load_metadata: None,
        internal_id: crate::network::interception_control::next_subresource_request_id(),
        network_request_handle: Some(
            crate::network::interception_control::next_subresource_network_handle(),
        ),
        frame_id: None,
        document_url,
        url: request.url.clone(),
        websocket_socket_id: None,
        method: request.method.clone(),
        request_headers: request.interception_request_headers(),
        request_body: request_body_text(&request.body),
        request_body_bytes: request.body.clone(),
        resource_type: SubresourceResourceType::CspReport,
        request_cookie_report: None,
    };
    let interception = state
        .borrow()
        .interception_context
        .clone()
        .expect("Worker resource output");
    let metadata = service_worker_fetch_request_metadata(&request);
    let runner = load.task_runner();
    runner.spawn(async move {
        crate::network_host::controlled_resource::ControlledResourceLoad::new(
            interception,
            request,
            info,
            load,
            cancel,
            crate::types::SubresourceRequestInitiatorType::Script,
        )
        .with_policy_context(policy_context)
        .with_service_worker(runtime, client_id, metadata)
        .run()
        .await;
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn worker_content_security_policy_violation(
    state: &WorkerGlobalState,
    protected_url: &Url,
    request_url: &Url,
    kind: ContentSecurityPolicyResourceKind,
) -> Option<ContentSecurityPolicyUrlViolation> {
    worker_content_security_policy_violation_with_redirect_status(
        state,
        protected_url,
        request_url,
        kind,
        ContentSecurityPolicyRedirectStatus::NoRedirect,
    )
}

pub(super) fn worker_content_security_policy_violation_with_redirect_status(
    state: &WorkerGlobalState,
    protected_url: &Url,
    request_url: &Url,
    kind: ContentSecurityPolicyResourceKind,
    redirect_status: ContentSecurityPolicyRedirectStatus,
) -> Option<ContentSecurityPolicyUrlViolation> {
    content_security_policy_url_violation_with_redirect_status_disposition_and_reporting_endpoints(
        &state.script_csp.enforce,
        protected_url,
        request_url,
        kind,
        redirect_status,
        ContentSecurityPolicyDisposition::Enforce,
        &state.script_csp.endpoints,
    )
}

pub(super) fn worker_content_security_policy_report_only_violation(
    state: &WorkerGlobalState,
    protected_url: &Url,
    request_url: &Url,
    kind: ContentSecurityPolicyResourceKind,
) -> Option<ContentSecurityPolicyUrlViolation> {
    worker_content_security_policy_report_only_violation_with_redirect_status(
        state,
        protected_url,
        request_url,
        kind,
        ContentSecurityPolicyRedirectStatus::NoRedirect,
    )
}

pub(super) fn worker_content_security_policy_report_only_violation_with_redirect_status(
    state: &WorkerGlobalState,
    protected_url: &Url,
    request_url: &Url,
    kind: ContentSecurityPolicyResourceKind,
    redirect_status: ContentSecurityPolicyRedirectStatus,
) -> Option<ContentSecurityPolicyUrlViolation> {
    content_security_policy_url_violation_with_redirect_status_disposition_and_reporting_endpoints(
        &state.script_csp.report_only,
        protected_url,
        request_url,
        kind,
        redirect_status,
        ContentSecurityPolicyDisposition::Report,
        &state.script_csp.endpoints,
    )
}

pub(super) fn dispatch_worker_content_security_policy_report_only_violation_for_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    protected_url: &Url,
    request_url: &Url,
    kind: ContentSecurityPolicyResourceKind,
) {
    dispatch_worker_content_security_policy_report_only_violation_with_redirect_status_for_state(
        scope,
        state,
        protected_url,
        request_url,
        kind,
        ContentSecurityPolicyRedirectStatus::NoRedirect,
    );
}

pub(super) fn dispatch_worker_content_security_policy_report_only_violation_with_redirect_status_for_state<
    's,
>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    protected_url: &Url,
    request_url: &Url,
    kind: ContentSecurityPolicyResourceKind,
    redirect_status: ContentSecurityPolicyRedirectStatus,
) {
    let violation = {
        let state_ref = state.borrow();
        worker_content_security_policy_report_only_violation_with_redirect_status(
            &state_ref,
            protected_url,
            request_url,
            kind,
            redirect_status,
        )
    };
    if let Some(violation) = violation {
        dispatch_worker_content_security_policy_violation_event_for_state(scope, state, &violation);
    }
}

pub(super) fn worker_content_security_policy_error_message(
    violation: &ContentSecurityPolicyUrlViolation,
    operation: &'static str,
) -> String {
    format!(
        "{operation}: blocked by Content Security Policy for `{}`.",
        violation.blocked_uri
    )
}

pub(in crate::worker) fn dispatch_worker_csp_violation_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loader: &crate::network::context::WorkerResourceLoader,
    violation: &crate::content_security_policy::ContentSecurityPolicyUrlViolation,
) {
    self::dispatch_worker_content_security_policy_violation_event(scope, loader, violation);
}

pub(crate) fn worker_allows_trusted_type_policy_name_by_csp(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
    is_duplicate: bool,
) -> Option<bool> {
    let state = get_worker_state(scope)?;
    Some(self::allows_worker_trusted_type_policy_name_for_state(
        scope,
        &state,
        name,
        is_duplicate,
    ))
}

pub(crate) fn worker_trusted_types_for_script_requirements(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::content_security_policy::TrustedTypesForScriptRequirements> {
    let state = get_worker_state(scope)?;
    let state = state.borrow();
    Some(
        crate::content_security_policy::TrustedTypesForScriptRequirements::new(
            crate::content_security_policy::content_security_policy_requires_trusted_types_for_script(
                &state.script_csp.enforce,
            ),
            crate::content_security_policy::content_security_policy_requires_trusted_types_for_script(
                &state.script_csp.report_only,
            ),
        ),
    )
}

pub(crate) fn worker_allows_trusted_types_eval(scope: &mut v8::PinScope<'_, '_>) -> Option<bool> {
    Some(
        crate::content_security_policy::content_security_policy_allows_trusted_types_eval(
            &get_worker_state(scope)?.borrow().script_csp.enforce,
        ),
    )
}

pub(crate) fn dispatch_worker_trusted_types_sink_violation_event(
    scope: &mut v8::PinScope<'_, '_>,
    sink: &str,
    sample: &str,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    self::dispatch_worker_trusted_types_sink_violation_event_for_state(scope, &state, sink, sample);
}

pub(super) fn worker_compilation_content_security_policy_violations(
    state: &WorkerGlobalState,
    protected_url: &Url,
    kind: crate::content_security_policy::ContentSecurityPolicyNonUrlKind,
    source: Option<&str>,
    disposition: ContentSecurityPolicyDisposition,
) -> Vec<ContentSecurityPolicyUrlViolation> {
    let policies = match disposition {
        ContentSecurityPolicyDisposition::Enforce => &state.script_csp.enforce,
        ContentSecurityPolicyDisposition::Report => &state.script_csp.report_only,
    };
    policies
        .iter()
        .filter_map(|policy| {
            crate::content_security_policy::content_security_policy_non_url_violation_with_source(
                policy,
                protected_url,
                kind,
                source,
                disposition,
                &state.script_csp.endpoints,
            )
        })
        .collect()
}

pub(crate) fn worker_allows_eval_code_generation_by_csp(
    scope: &mut v8::PinScope<'_, '_>,
    allow_trusted_types_eval: bool,
    source: Option<&str>,
) -> Option<bool> {
    use crate::content_security_policy::ContentSecurityPolicyNonUrlKind;
    let kind = if allow_trusted_types_eval {
        ContentSecurityPolicyNonUrlKind::TrustedTypesEval
    } else {
        ContentSecurityPolicyNonUrlKind::Eval
    };
    worker_allows_compilation_by_csp(scope, kind, source)
}

fn worker_allows_compilation_by_csp(
    scope: &mut v8::PinScope<'_, '_>,
    kind: crate::content_security_policy::ContentSecurityPolicyNonUrlKind,
    source: Option<&str>,
) -> Option<bool> {
    let state = get_worker_state(scope)?;
    let (report_only_violations, enforce_violations) = {
        let state = state.borrow();
        let Some(protected_url) = state.current_script_url.as_ref() else {
            return Some(true);
        };
        (
            worker_compilation_content_security_policy_violations(
                &state,
                protected_url,
                kind,
                source,
                crate::content_security_policy::ContentSecurityPolicyDisposition::Report,
            ),
            worker_compilation_content_security_policy_violations(
                &state,
                protected_url,
                kind,
                source,
                crate::content_security_policy::ContentSecurityPolicyDisposition::Enforce,
            ),
        )
    };
    let include_location =
        kind != crate::content_security_policy::ContentSecurityPolicyNonUrlKind::WasmEval;
    let allowed = enforce_violations.is_empty();
    for violation in report_only_violations.into_iter().chain(enforce_violations) {
        queue_worker_csp_violation(scope, &state, violation, include_location);
    }
    Some(allowed)
}

pub(crate) fn worker_allows_wasm_code_generation_by_csp(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<bool> {
    worker_allows_compilation_by_csp(
        scope,
        crate::content_security_policy::ContentSecurityPolicyNonUrlKind::WasmEval,
        None,
    )
}
