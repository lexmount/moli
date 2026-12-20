use super::subresource::{PreparedSubresourceFetch, SubresourceFetchOptions};
use crate::{
    document_runtime::{DocumentSubresourceCspKind, DomHandle},
    native_bridge::PageScriptHost,
    types::{
        PendingSubresourceContinuation, SubresourceRequestInitiatorType, SubresourceResourceType,
    },
};

pub(crate) fn queue_svg_use_resource(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    element: DomHandle,
    request_initiator_type: SubresourceRequestInitiatorType,
) {
    let Some(request) = host.begin_svg_use_request(element) else {
        return;
    };
    let owner = request.dispatch_scope;
    let environment = host
        .document_resource_loader_for_dispatch_scope(owner)
        .and_then(|loader| {
            let environment = host.subresource_request_environment(&loader, owner)?;
            Some((loader, environment))
        });
    let Some((resource_loader, environment)) = environment else {
        host.admit_svg_use_request(&request, false);
        return;
    };
    let url = request.load.url();
    let allowed = environment.request_origin.same_origin_url(url)
        && resource_loader
            .request_client()
            .optional_resource_fetch_enabled(SubresourceResourceType::Image)
        && !host
            .check_element_subresource_csp(scope, element, url, DocumentSubresourceCspKind::Image)
            .blocks_request();
    if !host.admit_svg_use_request(&request, allowed) {
        return;
    }
    let load = request.load;
    let timing = crate::context_bootstrap::FetchResourceTiming::capture_for_initiator_type(
        scope,
        &environment.request_origin,
        "other",
    );
    let options = SubresourceFetchOptions::SVG_USE;
    let prepared = PreparedSubresourceFetch::prepare(
        scope,
        host,
        owner,
        &resource_loader,
        environment,
        load.url().clone(),
        options,
    );
    let Some(internal_id) = host.record_document_subresource_fetch(
        v8::Global::new(scope, scope.get_current_context()),
        load.owner(),
        owner,
        prepared.registration.clone(),
        &prepared.dispatch,
        options.credentials_mode,
        options.request_mode,
        prepared.network_partition_key.clone(),
        prepared.network_context.policy_context,
        PendingSubresourceContinuation::SvgUse {
            load: load.clone(),
            request_initiator_type,
            timing: Box::new(timing),
        },
        prepared.pending_info.clone(),
    ) else {
        host.finish_svg_use_load(&load, None);
        return;
    };
    prepared.dispatch(host, internal_id);
}
