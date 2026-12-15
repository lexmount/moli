use super::cross_origin_request_modes as image_cross_origin_request_modes;
use super::*;
use crate::native_bridge::{
    ImageLoadEventId, OwnerDispatchScope, PageScriptHost, PendingImageLoadEventOwner,
};
use crate::service_worker_runtime::{
    ServiceWorkerFetchDispatch, ServiceWorkerRequestDestination,
    service_worker_fetch_request_metadata,
};
use crate::types::{
    AsyncSubresourceFetchCompletion, AsyncSubresourceFetchResult, AsyncSubresourceNetworkContext,
    ImageRequestCorsMode, ImageRequestKey, PendingSubresourceFetchInfo,
    SubresourceFetchRegistration, SubresourceResourceType,
};
use moli_fetch::{
    BrowserRequestMetadata, FetchCancelHandle, FetchPriorityHint, RequestCredentialsMode,
    RequestMode, RequestRedirectMode, RequestResourceType, SubresourceRequestMetadata,
};

#[cfg(feature = "molio")]
mod download;

fn image_request(
    request: Request,
    mode: RequestMode,
    credentials: RequestCredentialsMode,
) -> Request {
    request
        .with_resource_type(RequestResourceType::Image)
        .with_page_network_policy()
        .with_request_mode(mode)
        .with_credentials_mode(credentials)
        .with_redirect_mode(RequestRedirectMode::Follow)
        .with_browser_request_metadata(BrowserRequestMetadata::Image)
}

#[derive(Debug)]
pub(crate) enum ImageElementResourceFetchStart {
    Local {
        descriptor: Option<crate::native_bridge::ImageResponseDescriptor>,
        encoded: crate::resource::EncodedImage,
    },
    PolicySkipped,
    Pending,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScannedImagePreloadStart {
    Admitted,
    Disabled,
    ServiceWorker,
}

pub(crate) fn start_scanned_image_preload(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    request_url: url::Url,
    fetch_priority: Option<FetchPriorityHint>,
) -> ScannedImagePreloadStart {
    if !host.layout_policy().uses_real_layout() {
        return ScannedImagePreloadStart::Disabled;
    }
    let Some(resource_loader) = host.current_main_document_resource_loader() else {
        return ScannedImagePreloadStart::Disabled;
    };
    if !resource_loader
        .request_client()
        .optional_resource_fetch_enabled(SubresourceResourceType::Image)
    {
        return ScannedImagePreloadStart::Disabled;
    }
    let Some(environment) =
        host.subresource_request_environment(&resource_loader, OwnerDispatchScope::Top)
    else {
        return ScannedImagePreloadStart::Disabled;
    };
    let document_url = environment.document_url;
    let request_origin = environment.request_origin;
    let task_runner = resource_loader.task_runner();
    let parkable_images = resource_loader
        .request_client()
        .parkable_image_manager(&task_runner);
    let client_id = host.service_worker_client_id_for_subresource_owner(OwnerDispatchScope::Top);
    if host
        .service_worker_controller_for_fetch(client_id, &document_url, &request_url)
        .is_some()
    {
        return ScannedImagePreloadStart::ServiceWorker;
    }

    let request_key = ImageRequestKey::with_density(
        request_url.as_str().to_owned(),
        ImageRequestCorsMode::NoCors,
        1.0,
    );
    let load = match host.admit_scanned_image_preload(request_key) {
        crate::native_bridge::ScannedImagePreloadAdmission::Fetch(load) => load,
        crate::native_bridge::ScannedImagePreloadAdmission::Reused => {
            return ScannedImagePreloadStart::Admitted;
        }
        crate::native_bridge::ScannedImagePreloadAdmission::Untracked => {
            return ScannedImagePreloadStart::Disabled;
        }
    };
    let request_headers = merge_subresource_request_headers(host.extra_http_headers(), &[]);
    let policy_context = effective_subresource_policy_context(scope, host, OwnerDispatchScope::Top);
    let request = match Request::new("GET", request_url.as_str(), None, request_headers) {
        Ok(request) => image_request(
            request
                .with_initiator_url(&document_url)
                .with_request_origin(request_origin.clone()),
            RequestMode::NoCors,
            RequestCredentialsMode::Include,
        )
        .with_network_partition_key(active_subresource_network_partition_key(
            host,
            OwnerDispatchScope::Top,
        ))
        .with_fetch_priority_hint(fetch_priority),
        Err(error) => {
            load.finish_network_result(
                task_runner,
                std::sync::Arc::new(Err(error.to_string())),
                None,
                false,
                false,
            );
            return ScannedImagePreloadStart::Admitted;
        }
    };
    let loader = resource_loader.request_client().clone();
    let decode_runner = task_runner.clone();
    let cancel_handle = load.cancel_handle();
    let network_credentials_mode =
        loader.network_credentials_mode(RequestMode::NoCors, RequestCredentialsMode::Include);
    task_runner.spawn(async move {
        let result = match super::async_fetch::fetch_browser_subresource_raw_stream_with_preflight_headers_and_observer(
            &loader, request, Some(cancel_handle), Vec::new(), None, None)
            .await
        {
            Ok(observed) => {
                crate::network_host::collect_image_response_into_parkable(observed, parkable_images)
                    .await
                    .map_err(|error| format!("scanned image preload body failed: {error}"))
            }
            Err(error) => Err(format!("scanned image preload failed: {error:#}")),
        };
        let (result, encoded) = match result {
            Ok((response, encoded)) => (Ok(response), Some(encoded)),
            Err(error) => (Err(error), None),
        };
        let response_is_decode_eligible = result.as_ref().is_ok_and(|response| {
            let Some(encoded) = encoded.as_ref() else {
                return false;
            };
            let Ok(snapshot) = encoded.payload.snapshot() else {
                return false;
            };
            response.redirect_chain.is_empty()
                && validate_fetch_response_security_policy_with_body(
                    &request_origin,
                    &response.head(),
                    &snapshot,
                    RequestMode::NoCors,
                    network_credentials_mode,
                    policy_context,
                    loader.web_security_disabled(),
                )
                .is_ok()
        });
        let origin_clean = result.as_ref().is_ok_and(|response| {
            image_response_origin_clean(
                response,
                &request_origin,
                RequestMode::NoCors,
                RequestCredentialsMode::Include,
                None,
                loader.web_security_disabled(),
            )
        });
        load.finish_network_result(
            decode_runner,
            std::sync::Arc::new(result),
            encoded,
            response_is_decode_eligible,
            origin_clean,
        );
    });
    ScannedImagePreloadStart::Admitted
}

pub(crate) fn start_image_element_resource_fetch(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    image_handle: crate::document_runtime::DomHandle,
    sequence: ImageLoadEventId,
    request_url: url::Url,
) -> Result<ImageElementResourceFetchStart, String> {
    let pending = host
        .pending_image_load_event(image_handle)
        .filter(|pending| pending.id() == sequence)
        .ok_or_else(|| "image lifecycle sequence is no longer pending".to_owned())?;
    if !host.pending_image_load_event_is_current(image_handle, &pending) {
        return Err("image lifecycle sequence owner is stale".to_owned());
    }
    if pending
        .request_key()
        .is_none_or(|request_key| request_key.url() != request_url.as_str())
    {
        return Err("image lifecycle request identity changed before fetch".to_owned());
    }
    let owner = match pending.owner() {
        PendingImageLoadEventOwner::Main(binding)
            if host.main_document_task_owner_is_current(binding.owner()) =>
        {
            OwnerDispatchScope::Top
        }
        PendingImageLoadEventOwner::Child(binding) => {
            OwnerDispatchScope::Child(binding.child_handle())
        }
        PendingImageLoadEventOwner::Main(_) => {
            return Err("image request owner is stale".to_owned());
        }
    };
    let resource_loader = host
        .document_resource_loader_for_dispatch_scope(owner)
        .ok_or_else(|| "image resource loader is unavailable".to_owned())?;
    let environment = host
        .subresource_request_environment(&resource_loader, owner)
        .ok_or_else(|| "image Document request environment is unavailable".to_owned())?;
    let crate::network::context::SubresourceRequestEnvironment {
        document_url,
        request_origin,
        frame_id,
        ..
    } = environment;
    let loader = resource_loader.request_client();
    let network_enabled = loader.optional_resource_fetch_enabled(SubresourceResourceType::Image);
    if !matches!(request_url.scheme(), "blob" | "data") && !network_enabled {
        return Ok(ImageElementResourceFetchStart::PolicySkipped);
    }
    let element = host
        .dom_host()
        .node(image_handle)
        .and_then(crate::dom::native::Node::as_element)
        .filter(|element| {
            element.is_image_resource_element()
                || pending
                    .request_key()
                    .is_some_and(|key| key.navigation_destination().is_some())
        })
        .ok_or_else(|| "image element is unavailable".to_owned())?;
    let request_initiator_type = pending.request_initiator_type();
    let embedded = match pending
        .request_key()
        .and_then(|key| key.navigation_destination())
    {
        Some(_) => Some(
            host.embedded_image_request_configuration(image_handle, &document_url, &request_url)
                .ok_or_else(|| "embedded image admission is no longer current".to_owned())?,
        ),
        None => None,
    };
    let (request_mode, credentials_mode) = if embedded.is_some() {
        (RequestMode::Navigate, RequestCredentialsMode::Include)
    } else {
        image_cross_origin_request_modes(element)
    };
    let fetch_priority = FetchPriorityHint::from_attribute(element.attribute("fetchpriority"));
    let request_metadata = SubresourceRequestMetadata {
        referrer_policy: element
            .attribute_ns("", "referrerpolicy")
            .filter(|_| element.is_html_element("img"))
            .map(crate::native_bridge::element::canonical_referrer_policy_value)
            .filter(|policy| !policy.is_empty())
            .map(str::to_owned),
        document_referrer_policy: effective_subresource_referrer_policy(host, owner),
        integrity: None,
    };

    if let Some(response) = loader
        .local_url_response(&request_url)
        .map_err(|error| error.to_string())?
    {
        let mut response: crate::protocol_types::NavigationResponse = response.into();
        let manager = loader.parkable_image_manager(&resource_loader.task_runner());
        let encoded = manager.from_frozen_bytes(response.take_body_bytes());
        let descriptor =
            local_image_response_descriptor(&request_url, &request_origin, &response, &encoded);
        let result = Ok(response);
        host.record_get_subresource_network_result_with_body_and_initiator(
            frame_id,
            document_url,
            request_url,
            SubresourceResourceType::Image,
            request_initiator_type,
            &result,
            crate::types::SubresourceResponseBody::from_parkable_image(encoded.clone()),
        );
        return result.map(|_| ImageElementResourceFetchStart::Local {
            descriptor,
            encoded: crate::resource::EncodedImage::uncached(encoded),
        });
    }

    let loader = loader.clone();

    let in_document_image_priority_boost =
        owner == OwnerDispatchScope::Top && host.claim_main_image_priority_boost(image_handle);
    let network_partition_key = active_subresource_network_partition_key(host, owner);
    let policy_context = effective_subresource_policy_context(scope, host, owner);
    let request_cookie_report = observe_subresource_request_cookie_report(
        &loader,
        &document_url,
        &request_origin,
        &request_url,
        "GET",
        request_mode,
        credentials_mode,
    );
    let request_headers = merge_subresource_request_headers(host.extra_http_headers(), &[]);
    let info = PendingSubresourceFetchInfo {
        load_metadata: None,
        internal_id: 0,
        network_request_handle: None,
        frame_id: frame_id.clone(),
        document_url: document_url.clone(),
        url: request_url.clone(),
        websocket_socket_id: None,
        method: "GET".to_owned(),
        request_headers: request_headers.clone(),
        request_body: None,
        resource_type: SubresourceResourceType::Image,
        request_cookie_report: request_cookie_report.clone(),
    };

    if host.should_intercept_subresource(SubresourceResourceType::Image) {
        let Some(_) = host.record_image_subresource_fetch(
            v8::Global::new(scope, scope.get_current_context()),
            image_handle,
            sequence,
            owner,
            request_initiator_type,
            request_metadata,
            SubresourceFetchRegistration::Intercepted,
            credentials_mode,
            request_mode,
            network_partition_key,
            policy_context,
            info,
        ) else {
            return Err("image lifecycle sequence changed before interception binding".to_owned());
        };
        return Ok(ImageElementResourceFetchStart::Pending);
    }

    let request = Request::new("GET", request_url.as_str(), None, request_headers.clone())
        .map_err(|error| error.to_string())?
        .with_initiator_url(&document_url)
        .with_request_origin(request_origin.clone());
    let request = image_request(request, request_mode, credentials_mode)
        .with_subresource_request_metadata(request_metadata.clone())
        .with_network_partition_key(network_partition_key.clone())
        .with_fetch_priority_hint(fetch_priority)
        .with_in_document_image_priority_boost(in_document_image_priority_boost)
        .with_subframe_context(frame_id.is_some());
    let request = match &embedded {
        Some(embedded) => embedded.apply(request),
        None => request,
    };
    let client_id = host.service_worker_client_id_for_subresource_owner(owner);
    let service_worker_controller = (embedded.is_none()
        && matches!(request_url.scheme(), "http" | "https"))
    .then(|| host.service_worker_controller_for_fetch(client_id, &document_url, &request_url))
    .flatten();
    let scanned_preload = (embedded.is_none() && service_worker_controller.is_none())
        .then(|| host.claim_scanned_image_preload_for_element(image_handle))
        .flatten();
    // Claiming an in-flight or completed preload must not move its queue
    // time past the transport start reported in response.timing.
    let (cancel_handle, queued_at) = match &scanned_preload {
        Some(load) => (load.cancel_handle(), load.queued_at()),
        None => (FetchCancelHandle::new(), std::time::Instant::now()),
    };
    let Some(internal_id) = host.record_image_subresource_fetch(
        v8::Global::new(scope, scope.get_current_context()),
        image_handle,
        sequence,
        owner,
        request_initiator_type,
        request_metadata,
        SubresourceFetchRegistration::Direct {
            cancel_handle: cancel_handle.clone(),
            queued_at,
        },
        credentials_mode,
        request_mode,
        network_partition_key,
        policy_context,
        info,
    ) else {
        return Err("image lifecycle sequence changed before request binding".to_owned());
    };

    if service_worker_controller.is_some() {
        let dispatch = ServiceWorkerFetchDispatch {
            request_body_owner: None,
            redirect_check: None,
            internal_id,
            request: host.service_worker_fetch_request(
                client_id,
                request_url.clone(),
                "GET".to_owned(),
                request_headers.clone(),
                None,
                ServiceWorkerRequestDestination::Image,
                request_mode,
                credentials_mode,
                RequestRedirectMode::Follow,
                request.priority_hints.fetch_priority,
                service_worker_fetch_request_metadata(&request),
            ),
            cors_preflight_request_headers: Vec::new(),
            request_cookie_report,
            network_context: AsyncSubresourceNetworkContext {
                frame_id,
                request_origin: request_origin.clone(),
                document_url,
                resource_type: SubresourceResourceType::Image,
                policy_context,
            },
            completion_tx: host.resource_completion_sender(),
            request_client: loader,
            resource_task_runner: resource_loader.task_runner(),
            cancel_handle,
            direct_completion_tx: None,
        };
        if !host.dispatch_service_worker_fetch(dispatch) {
            let _ = host.resource_completion_sender().send_async_subresource(
                AsyncSubresourceFetchCompletion {
                    body_is_null: None,
                    internal_id,
                    request_url,
                    request_method: "GET".to_owned(),
                    request_headers: request_headers.clone(),
                    request_body: None,
                    response_status_text: None,
                    skip_fetch_security_validation: false,
                    response_filter: None,
                    network_error_text: None,
                    result: AsyncSubresourceFetchResult::Failure(
                        "service worker image fetch dispatch failed".to_owned(),
                    ),
                },
            );
        }
        return Ok(ImageElementResourceFetchStart::Pending);
    }

    if let Some(scanned_preload) = scanned_preload {
        debug_assert_eq!(scanned_preload.request_key().url(), request_url.as_str());
        let completion_tx = host.resource_completion_sender();
        resource_loader.task_runner().spawn(async move {
            let outcome = scanned_preload.wait_outcome().await;
            let _ = completion_tx.send_async_subresource(AsyncSubresourceFetchCompletion {
                body_is_null: None,
                internal_id,
                request_url,
                request_method: "GET".to_owned(),
                request_headers,
                request_body: None,
                response_status_text: None,
                skip_fetch_security_validation: false,
                response_filter: None,
                network_error_text: None,
                result: AsyncSubresourceFetchResult::from_image_parts(
                    outcome.network_result().as_ref().clone(),
                    outcome.encoded(),
                ),
            });
        });
        return Ok(ImageElementResourceFetchStart::Pending);
    }

    spawn_async_subresource_fetch(
        resource_loader.task_runner(),
        host.resource_completion_sender(),
        loader,
        request,
        Some(cancel_handle),
        request_headers.to_byte_strings(),
        internal_id,
        AsyncSubresourceNetworkContext {
            frame_id,
            request_origin: request_origin.clone(),
            document_url,
            resource_type: SubresourceResourceType::Image,
            policy_context,
        },
        request_url,
        "GET".to_owned(),
        Default::default(),
        None,
    );
    Ok(ImageElementResourceFetchStart::Pending)
}

/// Elements and stylesheets share a Document's decoded images. Use the local
/// loader's result for both, including blobs from an opaque creator. Only the
/// loader can resolve a blob with the creator's object URL access key.
pub(super) fn local_image_response_descriptor(
    request_url: &url::Url,
    request_origin: &moli_url::WebOrigin,
    response: &crate::protocol_types::NavigationResponse,
    encoded: &moli_parkable_image::ParkableImage,
) -> Option<crate::native_bridge::ImageResponseDescriptor> {
    let origin_clean = match request_url.scheme() {
        "data" => true,
        "blob" => {
            moli_url::WebOrigin::from_url(request_url).ascii_serialization()
                == request_origin.ascii_serialization()
        }
        _ => false,
    };
    image_response_descriptor_from_parkable(response, encoded, origin_clean)
}

pub(crate) fn image_response_descriptor_from_parkable(
    response: &crate::protocol_types::NavigationResponse,
    encoded: &moli_parkable_image::ParkableImage,
    origin_clean: bool,
) -> Option<crate::native_bridge::ImageResponseDescriptor> {
    let snapshot = encoded.snapshot().ok()?;
    let descriptor = image_response_descriptor_from_bytes(&response.headers, &snapshot)?
        .with_response_url(&response.final_url)
        .with_origin_clean(origin_clean);
    #[cfg(feature = "molio")]
    let descriptor = descriptor.with_download(&response.final_url, &response.headers, encoded);
    Some(descriptor)
}

pub(crate) fn image_response_origin_clean(
    response: &crate::protocol_types::NavigationResponse,
    request_origin: &moli_url::WebOrigin,
    mode: RequestMode,
    credentials: RequestCredentialsMode,
    response_filter: Option<&crate::types::AsyncSubresourceFetchResponseFilter>,
    web_security_disabled: bool,
) -> bool {
    match response_filter {
        Some(filter) => filter.is_readable(),
        None => FetchResponseRequest {
            method: "GET",
            mode,
            redirect_mode: RequestRedirectMode::Follow,
        }
        .network_response_filter(
            request_origin,
            &response.head(),
            credentials,
            web_security_disabled,
        )
        .is_readable(),
    }
}

pub(crate) fn image_response_descriptor_from_bytes(
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Option<crate::native_bridge::ImageResponseDescriptor> {
    // HTTP error responses can still contain usable image data.
    let computed_mime_type = moli_web_mime::computed_response_mime_type(
        headers,
        moli_web_mime::MimeSniffingContext::Image,
        body,
    );
    if moli_web_mime::is_svg_image_mime_essence(&computed_mime_type) {
        let metadata = moli_image::probe_svg_image(body).ok()?;
        return crate::native_bridge::ImageResponseDescriptor::svg(metadata);
    }
    // A raster decoder determines usability from the encoded bytes, even when
    // the computed MIME preserves a supplied XML type.
    let metadata = moli_image::probe_raster_image(body).ok()?;
    Some(crate::native_bridge::ImageResponseDescriptor::raster(
        metadata,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_response_decodes_raster_and_svg_at_non_success_http_statuses() {
        let pixels = moli_image::RgbaImage::try_new(2, 1, vec![255; 8]).unwrap();
        let png = moli_image::encode_png(&pixels).unwrap().bytes;
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"/>"#;
        let manager = moli_parkable_image::ParkableImageManager::default();
        for (mime, bytes) in [
            ("image/png", png.as_slice()),
            ("image/svg+xml", svg.as_slice()),
            ("application/xml", png.as_slice()),
            ("text/xml", png.as_slice()),
            ("application/blah+xml", png.as_slice()),
        ] {
            let encoded = manager.from_frozen_bytes(bytes.to_vec());
            for nosniff in [false, true] {
                let mut headers = vec![("Content-Type".to_owned(), mime.as_bytes().to_vec())];
                if nosniff {
                    headers.push(("X-Content-Type-Options".to_owned(), b"nosniff".to_vec()));
                }
                for status in [200, 206, 301, 302, 400, 404, 410, 500, 503] {
                    let response = crate::protocol_types::NavigationResponse::from_text_body(
                        url::Url::parse("https://images.test/image").unwrap(),
                        status,
                        headers.clone(),
                        String::new(),
                    );
                    for origin_clean in [false, true] {
                        let descriptor = image_response_descriptor_from_parkable(
                            &response,
                            &encoded,
                            origin_clean,
                        )
                        .unwrap_or_else(|| {
                            panic!("{mime} image rejected at HTTP {status}, nosniff={nosniff}")
                        });
                        assert_eq!((descriptor.width, descriptor.height), (2, 1));
                        assert_eq!(descriptor.origin_clean, origin_clean);
                    }
                }
            }
        }
    }

    #[test]
    fn image_response_rejects_empty_and_invalid_data_at_any_http_status() {
        let manager = moli_parkable_image::ParkableImageManager::default();
        let png =
            moli_image::encode_png(&moli_image::RgbaImage::try_new(2, 1, vec![255; 8]).unwrap())
                .unwrap()
                .bytes;
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"/>"#;
        for (mime, bytes) in [
            ("image/png", b"".as_slice()),
            ("image/png", b"\x89PNG\r\n\x1a\n".as_slice()),
            ("image/png", b"not an image".as_slice()),
            ("image/svg+xml", b"<html>Not Found</html>".as_slice()),
            ("text/html", b"<html>Not Found</html>".as_slice()),
            ("application/xml", b"\x89PNG\r\n\x1a\n".as_slice()),
            (
                "application/xml",
                b"<?xml version='1.0'?><not-an-image/>".as_slice(),
            ),
            ("application/blah+xml", b"<html>Not Found</html>".as_slice()),
            ("image/svg+xml", png.as_slice()),
            ("application/xml", svg.as_slice()),
            ("application/blah+xml", svg.as_slice()),
        ] {
            let encoded = manager.from_frozen_bytes(bytes.to_vec());
            for status in [200, 404, 500] {
                let response = crate::protocol_types::NavigationResponse::from_text_body(
                    url::Url::parse("https://images.test/image").unwrap(),
                    status,
                    vec![("Content-Type".to_owned(), mime.as_bytes().to_vec())],
                    String::new(),
                );
                assert!(
                    image_response_descriptor_from_parkable(&response, &encoded, true).is_none(),
                    "invalid {mime} image accepted at HTTP {status}"
                );
            }
        }
    }

    #[test]
    fn canvas_image_taint_retains_fetch_filters_and_redirect_history() {
        let document = url::Url::parse("https://document.test/").unwrap();
        let origin = moli_url::WebOrigin::from_url(&document);
        let response = |url: &str| {
            crate::protocol_types::NavigationResponse::from_text_body(
                url::Url::parse(url).unwrap(),
                200,
                Vec::new(),
                String::new(),
            )
        };
        let same = response("https://document.test/image.png");
        let cross = response("https://images.test/image.png");
        let readable = |response: &crate::protocol_types::NavigationResponse, mode, filter| {
            image_response_origin_clean(
                response,
                &origin,
                mode,
                RequestCredentialsMode::Include,
                filter,
                false,
            )
        };
        assert!(readable(&same, RequestMode::NoCors, None));
        assert!(!readable(&cross, RequestMode::NoCors, None));
        assert!(readable(&cross, RequestMode::Cors, None));
        assert!(readable(
            &response("data:image/png;base64,AA=="),
            RequestMode::NoCors,
            None
        ));
        let opaque = crate::types::FetchResponseType::Opaque.into();
        let basic = crate::types::FetchResponseType::Basic.into();
        assert!(!readable(&same, RequestMode::NoCors, Some(&opaque)));
        assert!(readable(&cross, RequestMode::NoCors, Some(&basic)));
        let mut returned = same.clone();
        let redirect = |from_url: url::Url, to_url: url::Url| crate::types::NavigationRedirect {
            source: moli_fetch::RedirectSource::Network,
            from_url,
            to_url,
            status: 302,
            headers: Vec::new(),
            network_extra_info_available: true,
            request_extra_info: None,
            response_extra_info: None,
            redirect_has_extra_info: true,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            network_metadata: Default::default(),

            dispatched_request: None,
        };
        returned.redirected = true;
        returned.redirect_chain = vec![
            redirect(same.head().final_url, cross.head().final_url),
            redirect(cross.head().final_url, same.head().final_url),
        ];
        assert!(!readable(&returned, RequestMode::NoCors, None));
    }
}
