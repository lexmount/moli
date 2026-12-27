use super::subresource::{PreparedSubresourceFetch, SubresourceFetchOptions};
use super::{BlobUrlFetchEnvironment, CapturedBlobResource};
use crate::document_runtime::DocumentSubresourceCspKind;
use crate::native_bridge::{PageScriptHost, PendingTextTrackLoadTerminal, TextTrackLoadSequenceId};
use crate::types::{SubresourceRequestInitiatorType, SubresourceResourceType};
use anyhow::{Context, Result, ensure};
use moli_fetch::{RequestCredentialsMode, RequestMode};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TextTrackResourceFetchStart {
    Local(PendingTextTrackLoadTerminal),
    PolicySkipped,
    Pending,
}

pub(crate) fn start_text_track_resource_fetch(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    track_handle: crate::document_runtime::DomHandle,
    sequence: TextTrackLoadSequenceId,
    blob_resource: Option<CapturedBlobResource>,
) -> Result<TextTrackResourceFetchStart> {
    let pending = host
        .pending_text_track_load_sequence(track_handle)
        .filter(|pending| pending.id() == sequence)
        .context("resource load sequence is no longer pending")?;
    ensure!(
        host.pending_text_track_load_sequence_is_current(track_handle, sequence),
        "resource request owner is stale"
    );
    let target = pending.target();
    let owner = target.dispatch_scope();
    let Some(resource_loader) = host.document_resource_loader_for_window_owner(target.owner())
    else {
        return Ok(TextTrackResourceFetchStart::PolicySkipped);
    };
    let environment = host
        .subresource_request_environment(&resource_loader, owner)
        .context("Document request environment is unavailable")?;
    if pending.source().trim().is_empty() {
        return Ok(TextTrackResourceFetchStart::Local(
            PendingTextTrackLoadTerminal::FetchFailed,
        ));
    }
    let request_url = url::Url::options()
        .base_url(Some(&environment.base_url))
        .parse(pending.source())?;
    let media = host
        .dom_host()
        .node(pending.media_handle())
        .and_then(crate::dom::native::Node::as_element)
        .filter(|element| element.is_html_element("audio") || element.is_html_element("video"))
        .context("media element is unavailable")?;
    let (request_mode, credentials_mode) = text_track_cross_origin_request_modes(media);
    if !resource_loader.request_client().web_security_disabled() {
        moli_fetch::FetchUrlList::new(&request_url, &[])
            .validate_request_mode(request_mode, &environment.request_origin)?;
    }
    if host
        .check_top_document_subresource_csp(scope, &request_url, DocumentSubresourceCspKind::Media)
        .blocks_request()
    {
        return Ok(TextTrackResourceFetchStart::Local(
            PendingTextTrackLoadTerminal::FetchFailed,
        ));
    }

    // Parser-created tracks may have no wrapper when src is first populated.
    let blob = blob_resource
        .filter(|resource| resource.matches(&request_url))
        .or_else(|| CapturedBlobResource::capture(&request_url));
    let local = if let Some(blob) = blob {
        let context = host
            .current_registered_window_execution_context_identity(owner)
            .and_then(|identity| BlobUrlFetchEnvironment::for_identity(host, identity));
        blob.for_fetch_environment(context.as_ref())
            .response_blocking(&request_url)
    } else {
        resource_loader
            .request_client()
            .local_url_response_result(&request_url, "GET")
    };
    if let Some(response) = local {
        let response: crate::protocol_types::NavigationResponse = response?.into();
        let terminal = text_track_response_terminal(response.status, response.body_bytes());
        host.record_get_subresource_network_result_with_initiator(
            environment.frame_id,
            environment.document_url,
            request_url,
            SubresourceResourceType::TextTrack,
            SubresourceRequestInitiatorType::Other,
            &Ok(response),
        );
        return Ok(TextTrackResourceFetchStart::Local(terminal));
    }

    if !resource_loader
        .request_client()
        .optional_resource_fetch_enabled(SubresourceResourceType::TextTrack)
    {
        return Ok(TextTrackResourceFetchStart::PolicySkipped);
    }
    let prepared = PreparedSubresourceFetch::prepare(
        scope,
        host,
        owner,
        &resource_loader,
        environment,
        request_url,
        SubresourceFetchOptions::TEXT_TRACK.with_request_modes(request_mode, credentials_mode),
    );
    let internal_id = host
        .record_text_track_subresource_fetch(
            v8::Global::new(scope, scope.get_current_context()),
            track_handle,
            sequence,
            owner,
            prepared.registration.clone(),
            &prepared.dispatch,
            credentials_mode,
            request_mode,
            prepared.network_partition_key.clone(),
            prepared.network_context.policy_context,
            prepared.pending_info.clone(),
        )
        .context("resource owner changed before request binding")?;
    prepared.dispatch(host, internal_id);
    Ok(TextTrackResourceFetchStart::Pending)
}

pub(crate) fn text_track_response_terminal(
    status: u16,
    body: &[u8],
) -> PendingTextTrackLoadTerminal {
    if !(200..300).contains(&status) {
        return PendingTextTrackLoadTerminal::FetchFailed;
    }
    let text = String::from_utf8_lossy(body).into_owned();
    if crate::webvtt::validate_vtt_signature(&text).is_err() {
        return PendingTextTrackLoadTerminal::FetchFailed;
    }
    PendingTextTrackLoadTerminal::Ready(text)
}

fn text_track_cross_origin_request_modes(
    media: &crate::dom::native::Element,
) -> (RequestMode, RequestCredentialsMode) {
    match media
        .attribute("crossorigin")
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => (RequestMode::SameOrigin, RequestCredentialsMode::SameOrigin),
        Some("use-credentials") => (RequestMode::Cors, RequestCredentialsMode::Include),
        Some(_) => (RequestMode::Cors, RequestCredentialsMode::SameOrigin),
    }
}
