mod blob_preview;

use super::cross_origin_request_modes as media_cross_origin_request_modes;
use super::subresource::{PreparedSubresourceFetch, SubresourceFetchOptions};
use super::*;
use crate::native_bridge::{
    MediaLoadSequenceId, OwnerDispatchScope, PageScriptHost, PendingMediaLoadOwner,
};
use crate::network::context::SubresourceRequestEnvironment;
use crate::types::{
    ScriptNetworkOutputItem, SubresourceRequestInitiatorType, SubresourceResponseBody,
    SubresourceResponseBodyWriter,
};
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MediaElementResourceFetchStart {
    Local { successful: bool },
    PolicySkipped,
    Pending,
}

pub(crate) fn start_media_element_resource_fetch(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    media_handle: crate::document_runtime::DomHandle,
    sequence: MediaLoadSequenceId,
    request_url: url::Url,
) -> Result<MediaElementResourceFetchStart> {
    let pending = host
        .pending_media_load_sequence(media_handle)
        .filter(|pending| pending.id() == sequence)
        .context("resource load sequence is no longer pending")?;
    ensure!(
        host.pending_media_load_sequence_is_current(media_handle, sequence),
        "resource request owner is stale"
    );
    let owner = match pending.owner() {
        PendingMediaLoadOwner::Main { owner, .. }
            if host.main_document_task_owner_is_current(owner) =>
        {
            OwnerDispatchScope::Top
        }
        PendingMediaLoadOwner::Child { child_handle, .. } => {
            OwnerDispatchScope::Child(child_handle)
        }
        _ => bail!("resource request owner is stale"),
    };
    let Some(resource_loader) = host.document_resource_loader_for_dispatch_scope(owner) else {
        return Ok(MediaElementResourceFetchStart::PolicySkipped);
    };
    let environment = host
        .subresource_request_environment(&resource_loader, owner)
        .context("Document request environment is unavailable")?;
    let element = host
        .dom_host()
        .node(media_handle)
        .and_then(crate::dom::native::Node::as_element)
        .context("media element is unavailable")?;
    let options = if element.is_html_element("audio") {
        SubresourceFetchOptions::AUDIO
    } else if element.is_html_element("video") {
        SubresourceFetchOptions::VIDEO
    } else {
        bail!("media lifecycle target is not an audio or video element");
    };
    let (request_mode, credentials_mode) = media_cross_origin_request_modes(element);

    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    if host.try_attach_media_source(scope, media_handle, sequence, &request_url)? {
        return Ok(MediaElementResourceFetchStart::Pending);
    }

    if options.resource_type == SubresourceResourceType::Video
        && request_url.scheme() == "blob"
        && let Some(preview) = blob_preview::BlobPreview::resolve(
            host,
            media_handle,
            &request_url,
            &resource_loader,
            &environment,
        )?
    {
        return preview.start(scope, host, media_handle, sequence, &resource_loader);
    }

    if let Some(media) = LocalMedia::resolve(host, media_handle, &request_url)? {
        let successful = !media.bytes.is_empty();
        media.record(
            host,
            resource_loader.request_client(),
            environment,
            request_url,
            options.resource_type,
        );
        #[cfg(all(
            feature = "media-ext",
            any(target_os = "linux", target_os = "macos"),
            target_pointer_width = "64"
        ))]
        if successful && host.manages_video(media_handle) {
            if is_mp4_video_response(&media.bytes, &media.headers) {
                ensure!(
                    host.start_buffered_video(
                        scope,
                        media_handle,
                        sequence,
                        None,
                        media.bytes.len(),
                        || media.bytes,
                    ),
                    "video resource owner changed before decoding"
                );
                return Ok(MediaElementResourceFetchStart::Pending);
            }
            host.reset_video_playback(scope, media_handle);
        }
        return Ok(MediaElementResourceFetchStart::Local { successful });
    }

    if !resource_loader
        .request_client()
        .optional_resource_fetch_enabled(options.resource_type)
    {
        return Ok(MediaElementResourceFetchStart::PolicySkipped);
    }
    let mut prepared = PreparedSubresourceFetch::prepare(
        scope,
        host,
        owner,
        &resource_loader,
        environment,
        request_url,
        options.with_request_modes(request_mode, credentials_mode),
    );
    // Chromium's media loader always asks for an open-ended byte range, so the
    // first request carries `Range: bytes=0-` (and therefore
    // `Accept-Encoding: identity`). The value is CORS-safelisted, so it adds no
    // preflight. Both answers succeed: 206 with the remaining bytes, or a
    // server that ignores ranges with 200 and the whole body.
    prepared.add_request_header("Range", "bytes=0-");
    let internal_id = host
        .record_media_subresource_fetch(
            v8::Global::new(scope, scope.get_current_context()),
            media_handle,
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
    Ok(MediaElementResourceFetchStart::Pending)
}

struct LocalMedia {
    bytes: Bytes,
    headers: Vec<(String, Vec<u8>)>,
}

impl LocalMedia {
    // Media consumers need binary bytes only. In particular, multiple object
    // URLs for one in-memory Blob can all decode from the same backing.
    fn resolve(
        host: &mut PageScriptHost,
        handle: crate::document_runtime::DomHandle,
        url: &url::Url,
    ) -> Result<Option<Self>> {
        match url.scheme() {
            "blob" => {
                let (data, mime) = blob::object_url_data_for_node(host, handle, url.as_str())
                    .context("media Blob URL is unavailable")?;
                let bytes = match data.memory_bytes() {
                    Some(bytes) => bytes,
                    None => Bytes::from(data.read_blocking()?),
                };
                Ok(Some(Self {
                    headers: browser_response::blob_url_headers(bytes.len(), mime),
                    bytes,
                }))
            }
            "data" => {
                let (bytes, mime) = moli_web_mime::data_url_body_and_mime_type(url.as_str())
                    .context("invalid media data URL")?;
                Ok(Some(Self {
                    bytes: bytes.into(),
                    headers: browser_response::data_url_headers(&mime),
                }))
            }
            _ => Ok(None),
        }
    }

    fn record(
        &self,
        host: &mut PageScriptHost,
        client: &ResourceRequestClient,
        environment: SubresourceRequestEnvironment,
        url: url::Url,
        resource_type: SubresourceResourceType,
    ) {
        let observers = client.page_network_policy().network_event_subscription();
        let retain = observers.retain_local_media_response_bodies;
        let url = if retain {
            url
        } else {
            media_observation_url(url)
        };
        let body = if !retain && self.bytes.len() > observers.inspector_response_body_limit() {
            SubresourceResponseBody::uncaptured(self.bytes.len())
        } else {
            self.capture(client)
        };
        host.record_network_body(body, retain, |body| {
            let record = SubresourceNetworkRecord::success_with_body(
                environment.frame_id.clone(),
                environment.document_url.clone(),
                url.clone(),
                "GET".to_owned(),
                Default::default(),
                None,
                resource_type,
                None,
                Vec::new(),
                url.clone(),
                200,
                self.headers.clone(),
                body,
                Vec::new(),
            )
            .with_request_initiator_type(SubresourceRequestInitiatorType::Other);
            ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(record))
        });
    }

    fn capture(&self, client: &ResourceRequestClient) -> SubresourceResponseBody {
        // Give the inspector a tightly sized copy. A small Blob slice could
        // otherwise pin the entire original allocation beyond cache eviction.
        let mut writer = SubresourceResponseBodyWriter::with_disk_pool(client.disk_pool());
        if !writer.may_write_to_disk(self.bytes.len()) {
            return SubresourceResponseBody::from_bytes(self.bytes.to_vec());
        }
        writer.append(&self.bytes);
        writer.finish()
    }
}

fn media_observation_url(url: url::Url) -> url::Url {
    // A data URL embeds the payload again in both request and final URL.
    // Bound those diagnostic copies too. The DOM and decoder still use the
    // complete source, as do standalone Browser reports.
    if url.scheme() != "data"
        || url.as_str().len() <= moli_file_api::body_data::DEFAULT_BODY_MEMORY_LIMIT
    {
        return url;
    }
    let prefix = url
        .as_str()
        .split_once(',')
        .filter(|(prefix, _)| prefix.len() <= 1024)
        .map_or("data:", |(prefix, _)| prefix);
    url::Url::parse(&format!("{prefix},...")).expect("valid data URL prefix")
}

pub(crate) fn media_response_status_is_successful(status: u16) -> bool {
    (200..300).contains(&status)
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
pub(crate) fn is_mp4_video_response(bytes: &[u8], headers: &[(String, Vec<u8>)]) -> bool {
    matches!(bytes.get(4..8), Some(b"ftyp" | b"moov"))
        || moli_web_mime::response_header_value(headers, "content-type").is_some_and(|mime| {
            let essence = mime.split(';').next().unwrap_or_default().trim();
            essence.eq_ignore_ascii_case("video/mp4")
                || essence.eq_ignore_ascii_case("application/mp4")
        })
}
