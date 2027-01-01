use super::*;

async fn fetch(client: &FetchClient, request: Request, transport: &str) -> Result<()> {
    match transport {
        "buffered" => {
            client.fetch(request).await?;
        }
        "html" => {
            client
                .fetch_html_stream(request)
                .await?
                .into_materialized_text_response()
                .await?;
        }
        "raw" => {
            client
                .fetch_raw_stream_with_cancel(request, FetchCancelHandle::new())
                .await?
                .into_materialized_raw_response()
                .await?;
        }
        "callback" => {
            let (tx, rx) = oneshot::channel();
            client.fetch_with_cancel_callback(
                request,
                FetchCancelHandle::new(),
                move |result| {
                    let _ = tx.send(result);
                },
            )?;
            rx.await??;
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[tokio::test]
async fn redirect_policy_blocks_before_dispatch_in_every_transport_and_cached_redirect()
-> Result<()> {
    for transport in ["buffered", "html", "raw", "callback"] {
        for cached in [false, true] {
            let cache_dir = unique_test_cache_dir();
            let mut config = FetchConfig::default();
            config.set_http_cache_dir(Some(cache_dir.display().to_string()));
            let target = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("target")]);
            let origin = ScriptedHttpServer::spawn(vec![
                ScriptedResponse::status(302, "Found")
                    .with_header("Location", &target.url())
                    .with_header("Cache-Control", "max-age=600"),
            ]);
            let client = FetchClient::new(&config, new_shared_browser_cookie_store());
            let mut request = Request::get(&origin.url())?;
            if cached {
                // The callback transport reads the shared HTTP cache but does
                // not populate it. Seed through the ordinary streaming path.
                client.fetch(request.clone()).await?;
                request = request.with_cache_mode(RequestCacheMode::OnlyIfCached);
            }
            let target_url = Url::parse(&target.url())?;
            let guard = crate::RequestRedirectPolicy::new(move |url, _ordinal| {
                anyhow::ensure!(url != &target_url, "redirect denied before dispatch");
                Ok(())
            });
            let error = fetch(&client, request.with_redirect_policy(guard), transport)
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("redirect denied before dispatch"),
                "{transport}, cached={cached}: {error}"
            );
            assert_eq!(origin.hits(), 1, "{transport}, cached={cached}");
            assert_eq!(
                target.hits(),
                usize::from(cached),
                "blocked destination received a request: {transport}, cached={cached}"
            );
            assert!(client.shutdown().is_clean());
            origin.shutdown();
            target.shutdown();
            if cache_dir.exists() {
                fs::remove_dir_all(cache_dir)?;
            }
        }
    }
    Ok(())
}

#[test]
fn caller_owned_redirect_cannot_bypass_request_policy() -> Result<()> {
    let mut request = Request::get("https://allowed.test/a")?
        .with_single_hop()
        .with_redirect_policy(crate::RequestRedirectPolicy::new(|_, _ordinal| {
            anyhow::bail!("denied")
        }));
    let redirect = recorded_redirect(request.url.clone(), Url::parse("https://blocked.test/b")?);
    assert!(request.follow_redirect(redirect).is_err());
    assert_eq!(request.url.as_str(), "https://allowed.test/a");
    assert!(request.redirect_chain().is_empty());
    Ok(())
}

#[test]
fn request_mode_validation_is_pure_and_admission_rechecks_recorded_policy() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let policy_calls = Arc::clone(&calls);
    let target = Url::parse("https://allowed.test/final")?;
    let request = Request::get(target.as_str())?
        .with_request_origin(moli_url::WebOrigin::from_url(&target))
        .with_request_mode(crate::RequestMode::SameOrigin)
        .with_redirect_chain(vec![recorded_redirect(
            Url::parse("https://allowed.test/start")?,
            target.clone(),
        )])
        .with_redirect_policy(crate::RequestRedirectPolicy::new(move |_, ordinal| {
            assert_eq!(ordinal, 1);
            policy_calls.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("recorded redirect denied");
        }));
    request.validate_request_mode_for_url(&target)?;
    let cross_origin_url = Url::parse("https://cross.test/")?;
    let error = request
        .validate_request_mode_for_url(&cross_origin_url)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "same-origin request mode blocked a cross-origin URL in the fetch of {cross_origin_url}"
        )
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "mode validation must not produce policy reports"
    );
    for expected in 1..=2 {
        assert!(
            request
                .admit_request_url(&target)
                .unwrap_err()
                .to_string()
                .contains("recorded redirect denied")
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            expected,
            "each actual dispatch/retry must reapply policy"
        );
    }
    Ok(())
}

#[tokio::test]
async fn recorded_redirect_policy_runs_before_cache_or_dispatch_in_every_transport() -> Result<()> {
    for transport in ["buffered", "html", "raw", "callback"] {
        for cached in [false, true] {
            let cache_dir = unique_test_cache_dir();
            let mut config = FetchConfig::default();
            config.set_http_cache_dir(Some(cache_dir.display().to_string()));
            let target = ScriptedHttpServer::spawn(vec![
                ScriptedResponse::ok("target").with_header("Cache-Control", "max-age=600"),
            ]);
            let client = FetchClient::new(&config, new_shared_browser_cookie_store());
            let mut request = Request::get(&target.url())?;
            if cached {
                client.fetch(request.clone()).await?;
                request = request.with_cache_mode(RequestCacheMode::OnlyIfCached);
            }
            let redirect = recorded_redirect(request.url.join("/start")?, request.url.clone());
            request = request
                .with_redirect_chain(vec![redirect])
                .with_redirect_policy(crate::RequestRedirectPolicy::new(|_, ordinal| {
                    assert_eq!(ordinal, 1);
                    anyhow::bail!("recorded redirect denied before dispatch");
                }));
            let error = fetch(&client, request, transport).await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("recorded redirect denied before dispatch"),
                "{transport}, cached={cached}: {error}"
            );
            assert_eq!(
                target.hits(),
                usize::from(cached),
                "recorded target received a forbidden request: {transport}, cached={cached}"
            );
            assert!(client.shutdown().is_clean());
            target.shutdown();
            if cache_dir.exists() {
                fs::remove_dir_all(cache_dir)?;
            }
        }
    }
    Ok(())
}

fn recorded_redirect(from_url: Url, to_url: Url) -> crate::RedirectInfo {
    crate::RedirectInfo {
        from_url,
        to_url,
        status: 302,
        source: crate::RedirectSource::ServiceWorker,
        headers: Vec::new(),
        network_extra_info_available: false,
        request_extra_info: None,
        dispatched_request: None,
        response_extra_info: None,
        redirect_has_extra_info: false,
        request_cookie_report: None,
        cookie_set_reports: Vec::new(),
        from_cache: false,
        network_metadata: Default::default(),
    }
}

#[test]
fn redirect_dispatch_snapshots_preserve_the_source_and_share_uploads() -> Result<()> {
    let mut request = Request::new(
        "POST",
        "https://example.test/start",
        Some("upload".into()),
        Vec::new(),
    )?;
    let mut redirect = recorded_redirect(request.url.clone(), request.url.join("/next")?);
    redirect.status = 307;
    request.follow_redirect(redirect)?;
    let first = request.redirect_chain()[0]
        .dispatched_request
        .clone()
        .unwrap();
    assert_eq!(first.method, "POST");
    assert_eq!(
        first.body.as_ref().unwrap().as_ptr(),
        request.body.as_ref().unwrap().as_ptr()
    );
    assert!(request.redirect_chain()[0].request_extra_info.is_none());

    let mut observed = request.redirect_chain().to_vec();
    observed[0].dispatched_request = Some(
        request
            .capture_dispatched_request(vec![("X-Transport".to_owned(), "finalized".to_owned())]),
    );
    request.observe_redirect_requests(&observed);
    assert!(std::sync::Arc::ptr_eq(
        request.redirect_chain()[0]
            .dispatched_request
            .as_ref()
            .unwrap(),
        observed[0].dispatched_request.as_ref().unwrap(),
    ));
    assert!(
        first.headers.is_empty(),
        "refinement must not mutate published snapshots"
    );

    // An incomplete/synthetic head cannot discard the followed source. A
    // different chain cannot inject its request metadata into this source.
    request.observe_redirect_requests(&[]);
    let retained = request.redirect_chain().to_vec();
    observed[0].to_url = request.url.join("/other")?;
    observed[0].dispatched_request = None;
    request.observe_redirect_requests(&observed);
    assert_eq!(request.redirect_chain(), retained);
    assert_eq!(request.method, "POST");
    Ok(())
}

#[test]
fn redirect_body_text_tracks_replacements_without_exposing_multipart_files() -> Result<()> {
    let upload = bytes::Bytes::from_static(b"field=value&file=UNIQUE-FILE-PAYLOAD\xff");
    let text: std::sync::Arc<str> = "field=value&file=".into();
    let mut request = Request::new_bytes("POST", "https://example.test/start", None, Vec::new())?
        .with_body(Some(
            crate::RequestBody::new(upload.clone(), crate::UploadSource::ContainsBlob)
                .with_text(Some(text.clone())),
        ));
    let mut redirect = recorded_redirect(request.url.clone(), request.url.join("/first")?);
    redirect.status = 307;
    request.follow_redirect(redirect)?;
    let original = request.redirect_chain()[0]
        .dispatched_request
        .clone()
        .unwrap();
    assert_eq!(original.body.as_ref().unwrap().as_ptr(), upload.as_ptr());
    assert!(original.body.as_ref().unwrap().has_blob_upload());
    assert_eq!(original.body_text().unwrap().as_ptr(), text.as_ptr());
    assert_eq!(original.body_text().as_deref(), Some(text.as_ref()));
    assert!(matches!(
        original.body_text(),
        Some(std::borrow::Cow::Borrowed(_))
    ));

    // Header refinement must retain the serializer's view, not regenerate it
    // from the binary upload (which also contains invalid UTF-8).
    let refined = request.capture_dispatched_request(vec![("X-Wire".into(), "yes".into())]);
    assert!(refined.body.as_ref().unwrap().has_blob_upload());
    assert_eq!(refined.body_text().unwrap().as_ptr(), text.as_ptr());

    // A CDP body override replaces this view as well as the transmitted bytes.
    // Already published snapshots still refer to the previous upload/view.
    request.set_body(Some(bytes::Bytes::from_static(b"replacement")), None);
    let mut redirect = recorded_redirect(request.url.clone(), request.url.join("/second")?);
    redirect.status = 308;
    request.follow_redirect(redirect)?;
    let replaced = request.redirect_chain()[1]
        .dispatched_request
        .as_ref()
        .unwrap();
    assert!(!replaced.body.as_ref().unwrap().has_blob_upload());
    assert_eq!(replaced.body_text().as_deref(), Some("replacement"));
    assert_eq!(original.body_text().as_deref(), Some(text.as_ref()));

    let mut redirect = recorded_redirect(request.url.clone(), request.url.join("/get")?);
    redirect.status = 303;
    request.follow_redirect(redirect)?;
    let get = request.redirect_chain()[2]
        .dispatched_request
        .as_ref()
        .unwrap();
    assert_eq!(get.method, "GET");
    assert!(get.body.is_none());
    assert!(get.body_text().is_none());
    Ok(())
}

#[tokio::test]
async fn redirect_dispatch_metadata_survives_failure_before_transport_setup() -> Result<()> {
    let server = ScriptedHttpServer::spawn(vec![
        ScriptedResponse::status(303, "See Other")
            .with_header("Location", "http://127.0.0.1:25/blocked"),
    ]);
    let client = FetchClient::new(&FetchConfig::default(), new_shared_browser_cookie_store());
    let error = client
        .fetch_raw_with_network_metadata(Request::new(
            "POST",
            &server.url(),
            Some("upload".into()),
            vec![("Content-Type".to_owned(), "text/plain".to_owned())],
        )?)
        .await
        .expect_err("bad port must fail before the next transport is configured");
    let context = error
        .downcast_ref::<NetworkFetchFailureContext>()
        .and_then(NetworkFetchFailureContext::request_context)
        .expect("failed navigation retains the attempted request");
    let redirect = &context.redirect_chain()[0];
    let request = redirect
        .dispatched_request
        .as_ref()
        .expect("accepted next-hop metadata");
    assert_eq!(request.method, "GET");
    assert!(request.body.is_none());
    assert!(
        !request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("Content-Type"))
    );
    assert_eq!(server.hits(), 1);
    assert!(client.shutdown().is_clean());
    server.shutdown();
    Ok(())
}
