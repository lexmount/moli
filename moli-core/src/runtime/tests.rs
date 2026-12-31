use moli_test_support as support;

use super::{
    Browser, FetchDeadline, FetchReadinessTimeout, FetchTimeoutPhase, FetchedDocument,
    NavigationEngine, NavigationPageStorageHandles, NavigationResourceStorageHandles,
    RawDocumentFetchPolicy, RenderedDomWaitUntil,
    external_raw_document_body_from_streaming_response_with_body_eof_observer,
};
use crate::{
    RendererOutputItem, RendererOutputResidenceIdentity, RendererOutputTransportMessage,
    RendererOutputTransportReceiver, RendererOwnerAction,
    page::{
        DocumentNodeClientRectResolution, Page, PendingPageCommand,
        PendingSubresourceContinueOutcome, PendingSubresourceFetchInfo,
        RendererDocumentQuerySelectorNode, RendererDocumentQuerySelectorResolution,
        RendererRuntimeInspectorMessage, SubresourceInterceptionClasses, SubresourceResourceType,
        SubresourceResponseWaitCriteria,
    },
    renderer::RendererPageCommand,
    renderer::{PageId, RendererOwnerCommand, RendererOwnerHandle, materialize_page_created_reply},
    runtime::BrowserConfig as AppConfig,
};
use anyhow::{Context, Result, anyhow};
use moli_browser_profile::{BrowserProfileLock, BrowserProfilePaths};
use moli_cookie_jar::new_shared_browser_cookie_store;
use moli_fetch::{
    BrowserNavigationRequestKind, FetchCancelHandle, FetchConfig, Request, ResponseHead,
    StreamingRawResponse,
};
use moli_page_types::{LayoutPolicy, OptionalResourceFetchMask};
use moli_web_storage::new_test_web_storage_store;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use support::FixtureServer;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{Mutex, Notify, oneshot},
    task::JoinHandle,
};
use url::Url;

fn browser_navigation_request(url: &str) -> Result<Request> {
    Ok(Request::get(url)?.with_request_origin(moli_url::WebOrigin::Opaque))
}

#[test]
#[cfg(unix)]
fn browser_profile_pools_response_bodies_without_system_temp() -> Result<()> {
    // Keep the invalid TMPDIR local to this test, even under a parallel harness.
    const PROFILE: &str = "MOLI_TEST_RESPONSE_BODY_PROFILE";
    let Some(root) = std::env::var_os(PROFILE) else {
        let directory = tempfile::tempdir()?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg("runtime::tests::browser_profile_pools_response_bodies_without_system_temp")
            .env("TMPDIR", directory.path().join("missing"))
            .env(PROFILE, directory.path())
            .output()?;
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        assert!(directory.path().join("moli-profile.lock").is_file());
        assert!(!directory.path().read_dir()?.any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("moli-storage-")
        }));
        return Ok(());
    };

    assert!(tempfile::tempfile().is_err());
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(root.into()));
    let browser = Browser::new(config)?;
    let client = browser.resource_request_client();
    let mut writer =
        moli_page_types::SubresourceResponseBodyWriter::with_disk_pool(client.disk_pool());
    let bytes = vec![42; 4 * 1024 * 1024];
    writer.append(&bytes);
    let body = writer.finish();
    assert_eq!(body.materialize_bytes()?, bytes);
    assert!(body.renderer_transport_retained_memory_bytes() < 1024 * 1024);
    let pool = browser
        .partition
        .disk_pool()
        .context("missing partition disk pool")?;
    assert_eq!(pool.diagnostics().disk_footprint_bytes, bytes.len() as u64);
    Ok(())
}

#[test]
fn browser_clone_keeps_shared_renderer_and_fetch_owners_live_after_source_drop() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let expected_runtime_id = browser
        .resource_request_client()
        .resource_runtime_diagnostics()
        .runtime_id;
    let expected_renderer_owner_id = browser.js_runtime.renderer_owner_id_for_diagnostics();
    let clone = browser.clone();

    drop(browser);

    assert_eq!(
        clone
            .resource_request_client()
            .resource_runtime_diagnostics()
            .runtime_id,
        expected_runtime_id
    );
    assert_eq!(
        clone.js_runtime.renderer_owner_id_for_diagnostics(),
        expected_renderer_owner_id
    );
    Ok(())
}

#[tokio::test]
async fn raw_document_body_materialization_uses_the_fetch_deadline() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let url = Url::parse("https://deadline.test/stalled.bin")?;
    let (body_tx, body_rx) = tokio::sync::mpsc::channel(1);
    let (completion_tx, completion_rx) = oneshot::channel();
    let cancel_handle = FetchCancelHandle::new();
    // Headers are already available. This isolates the body budget from
    // transport startup while exercising the real materializer and deadline.
    let response = StreamingRawResponse::new_with_head(
        ResponseHead {
            status_text: None,
            final_url: url.clone(),
            status: 200,
            headers: vec![(
                "content-type".to_owned(),
                b"application/octet-stream".to_vec(),
            )],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            network_metadata: Default::default(),
        },
        body_rx,
        cancel_handle.clone(),
        completion_rx,
    );
    let timeout = Duration::from_millis(100);
    let error = browser
        .fetch_document_wait_timeout(
            url.as_str(),
            RenderedDomWaitUntil::Load,
            timeout,
            super::PageVmInitStage::Load,
            tokio::time::Instant::now() + timeout,
            || super::FetchTimeoutPhase::StreamingMainBody,
            browser.materialize_streaming_raw_response_raw_document(response),
        )
        .await
        .expect_err("the stalled raw body must time out");
    let timeout = error
        .downcast_ref::<super::FetchReadinessTimeout>()
        .expect("the raw body timeout must retain its typed phase");
    assert_eq!(timeout.phase(), super::FetchTimeoutPhase::StreamingMainBody);
    assert!(cancel_handle.is_cancelled());
    assert!(body_tx.is_closed());
    assert!(completion_tx.is_closed());
    Ok(())
}

#[tokio::test]
async fn external_raw_bridge_drop_after_body_eof_cancels_pending_fetch_completion() -> Result<()> {
    let (body_tx, body_rx) = tokio::sync::mpsc::channel(1);
    body_tx.try_send(b"complete body".to_vec())?;
    drop(body_tx);
    let cancel_handle = FetchCancelHandle::new();
    let (mut fetch_completion_tx, fetch_completion_rx) = oneshot::channel();
    let response = StreamingRawResponse::new_with_head(
        ResponseHead {
            status_text: None,
            final_url: Url::parse("https://bridge.test/document")?,
            status: 200,
            headers: vec![("content-type".to_owned(), b"text/html".to_vec())],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            network_metadata: Default::default(),
        },
        body_rx,
        cancel_handle.clone(),
        fetch_completion_rx,
    );
    let (body_eof_tx, body_eof_rx) = oneshot::channel();
    let outward = external_raw_document_body_from_streaming_response_with_body_eof_observer(
        response,
        Some(body_eof_tx),
    );

    body_eof_rx
        .await
        .context("external bridge should observe body EOF before fetch completion")?;
    assert!(
        !fetch_completion_tx.is_closed(),
        "the test must hold fetch completion pending at the EOF barrier"
    );

    drop(outward);
    fetch_completion_tx.closed().await;
    assert!(
        cancel_handle.is_cancelled(),
        "dropping the external bridge in the EOF-to-completion window must cancel the fetch"
    );
    Ok(())
}

async fn recv_subresource_fetch_pause_for_page(
    output_rx: &mut RendererOutputTransportReceiver,
    page: &Page,
) -> Result<PendingSubresourceFetchInfo> {
    let owner_local_host_id = page.renderer_owner_local_host_id();
    let page_id = page.renderer_page_id();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let message = output_rx
                .recv()
                .await
                .context("renderer output transport closed before Fetch pause")?;
            let RendererOutputTransportMessage::Publication(publication) = message else {
                continue;
            };
            if !matches!(
                publication.cursor().stream().residence(),
                RendererOutputResidenceIdentity::Page {
                    owner_local_host_id: output_owner,
                    page_id: output_page,
                } if output_owner == owner_local_host_id && output_page == page_id
            ) {
                continue;
            }
            if let Some(info) =
                publication
                    .records()
                    .iter()
                    .find_map(|record| match record.item() {
                        RendererOutputItem::OwnerAction(
                            RendererOwnerAction::SubresourceFetchPause { info, .. },
                        ) => Some(info.as_ref().clone()),
                        _ => None,
                    })
            {
                return Ok(info);
            }
        }
    })
    .await
    .context("timed out waiting for concrete subresource Fetch pause")?
}

async fn query_selector_node_from_live_document(
    page: &mut Page,
    selector: &str,
) -> Result<Option<RendererDocumentQuerySelectorNode>> {
    let pending = page.start_document_query_selector_for_document(selector.to_owned(), false)?;
    let completion = pending.wait().await?;
    match page.finish_document_query_selector(completion)? {
        RendererDocumentQuerySelectorResolution::Found(nodes) => Ok(nodes.into_iter().next()),
        RendererDocumentQuerySelectorResolution::MissingRoot => Ok(None),
        RendererDocumentQuerySelectorResolution::InvalidSelector(message) => {
            Err(anyhow!("invalid selector {selector:?}: {message}"))
        }
    }
}

async fn resolve_runtime_object_for_backend_node_id(
    page: &mut Page,
    backend_node_id: u32,
    execution_context_id: Option<i64>,
    object_group: Option<&str>,
) -> Result<crate::page::DocumentNodeRuntimeObjectResolution> {
    let pending = page.start_resolve_runtime_object_for_backend_node_id_in_inspector_session(
        None,
        backend_node_id,
        execution_context_id,
        object_group,
    )?;
    let completion = pending.wait().await?;
    page.finish_resolve_runtime_object_for_backend_node_id(completion)
}

#[tokio::test(flavor = "multi_thread")]
async fn page_creation_diagnostics_only_report_materialized_runtime_contexts() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let (sender, mut receiver) = crate::renderer_output_transport_channel();
    browser
        .js_runtime
        .set_renderer_output_transport_sender(sender);
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: Url = server.url("/runtime-context-diagnostics").parse()?;
    for (html, has_script) in [
        ("<!doctype html><html><body>ok</body></html>", false),
        (
            "<!doctype html><html><body>ok<script>globalThis.hasScript = true</script></body></html>",
            true,
        ),
    ] {
        let create_page_request = renderer_owner.build_create_html_page_request(
            page_url.clone(),
            None,
            false,
            0,
            200,
            vec![],
            &browser.resource_request_client(),
            moli_renderer_v8::RendererWebStorageHandles::new(
                browser.partition.web_storage_store(),
                browser.partition.new_session_storage_namespace(),
            ),
            page_url.clone(),
            html.to_owned(),
            vec![],
            vec![],
            vec![],
            Default::default(),
            false,
            Vec::new(),
            SubresourceInterceptionClasses::NONE,
            super::PageVmInitStage::Load,
        );

        let reply = renderer_owner
            .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
            .await?;
        let (handle, page_state, diagnostics, artifacts, pending_download) =
            renderer_owner.materialize_page_created_reply_parts(reply)?;
        assert!(pending_download.is_none());
        let _page = Page::from_attached_handle(handle, page_state);

        if has_script {
            let default_context = diagnostics
                .initial_runtime_realms
                .iter()
                .find(|realm| realm.is_default && realm.context_type == "default")
                .context("page creation should report the default runtime context")?;
            assert!(default_context.context_id > 0);
            assert_eq!(default_context.name, page_url.as_str());
            assert!(
                default_context
                    .realm_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty()),
                "page creation should expose the native V8 realm id"
            );
        } else {
            assert!(
                diagnostics.initial_runtime_realms.is_empty(),
                "native-only creation must not publish an execution context"
            );
        }
        assert_eq!(
            artifacts.active_document.page_id,
            artifacts.lifecycle_snapshot.frame.page_id
        );
        assert_eq!(artifacts.active_epoch, artifacts.lifecycle_snapshot.epoch);
        let mut events = Vec::new();
        while let Ok(message) = receiver.try_recv() {
            if let RendererOutputTransportMessage::Publication(publication) = message {
                for record in publication.records() {
                    if let RendererOutputItem::Observation(
                        crate::RendererProtocolObservation::DocumentLifecycle(event),
                    ) = record.item()
                        && event.document == artifacts.active_document
                    {
                        events.push(*event);
                    }
                }
            }
        }
        assert_eq!(
            events.iter().map(|event| event.kind).collect::<Vec<_>>(),
            vec![
                crate::page::RendererDocumentLifecycleEventKind::Started {
                    reason: crate::page::RendererLifecycleStartReason::InitialDocument,
                },
                crate::page::RendererDocumentLifecycleEventKind::Milestone(
                    crate::page::RendererDocumentLifecycleMilestone::DomContentLoaded,
                ),
                crate::page::RendererDocumentLifecycleEventKind::Milestone(
                    crate::page::RendererDocumentLifecycleMilestone::Load,
                ),
            ]
        );
        assert!(artifacts.lifecycle_snapshot.dom_content_loaded.is_some());
        assert!(artifacts.lifecycle_snapshot.load.is_some());
        assert!(
            events
                .windows(2)
                .all(|events| events[0].sequence < events[1].sequence
                    && events[0].timestamp_micros <= events[1].timestamp_micros)
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn page_creation_diagnostics_fence_initial_runtime_observable_output() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: Url = server.url("/runtime-observable-diagnostics").parse()?;
    let html = "<!doctype html><script>console.warn('creation warning')</script>".to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url.clone(),
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let (handle, page_state, diagnostics, _artifacts, pending_download) =
        renderer_owner.materialize_page_created_reply_parts(reply)?;
    assert!(pending_download.is_none());
    let _page = Page::from_attached_handle(handle, page_state);

    assert!(
        diagnostics.renderer_output_predecessor.is_some(),
        "page creation must fence the concrete Page-stream batch containing initial console output"
    );

    server.shutdown().await;
    Ok(())
}

struct TempProfileDir {
    path: PathBuf,
}

#[test]
fn browser_without_profile_does_not_create_indexeddb_sibling_for_http_cache() -> Result<()> {
    let profile = TempProfileDir::new("no-profile-indexeddb");
    let cache_dir = profile.path.join("http-cache");
    let indexeddb_dir = profile.path.join("indexeddb");
    let mut config = AppConfig::default();
    config
        .fetch_mut()
        .set_http_cache_dir(Some(cache_dir.to_string_lossy().into_owned()));

    let browser = Browser::new(config)?;
    drop(browser);

    assert!(
        !indexeddb_dir.exists(),
        "no-profile Browser::new should keep IndexedDB in memory, not create {}",
        indexeddb_dir.display()
    );
    Ok(())
}

impl TempProfileDir {
    fn new(name: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "moli-profile-{name}-{}-{nonce}",
            std::process::id()
        ));
        Self { path }
    }
}

impl Drop for TempProfileDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn indexed_db_origin_exists(profile: &std::path::Path, origin: &str) -> bool {
    // Reopen only after the browser owner dropped; inspect persisted SQLite
    // through the production partition rather than assuming a JSON filename.
    let partition = super::storage_partition::StoragePartitionState::open(Some(profile)).unwrap();
    let service = partition.indexed_db_manager().lock().sqlite_service();
    !service.databases(origin.as_bytes()).unwrap().is_empty()
}

fn first_party_storage_key_for_url(url: &Url) -> String {
    moli_storage_key::MoliStorageKey::first_party_from_url(url, None).serialized_storage_key()
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_version_five_profile_starts_sql_and_reopens_new_data_without_reading_legacy_idb()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile = TempProfileDir::new("v5-sql-default");
    let paths = BrowserProfilePaths::new(&profile.path);
    fs::create_dir_all(&paths.partition_root)?;
    fs::write(paths.root.join("profile.json"), br#"{"version":5}"#)?;
    let legacy = paths.partition_root.join("indexeddb");
    fs::write(&legacy, b"this is deliberately not readable IDB JSON")?;
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    for reopened in [false, true] {
        let browser = Browser::new(config.clone())?;
        assert!(
            !browser
                .partition
                .indexed_db_manager()
                .lock()
                .sqlite_service()
                .is_closed()
        );
        let mut page = browser.fetch(&server.url("/static")).await?;
        let result = page
            .evaluate_runtime_expression_with_await_async(
                r#"
            indexedDB.databases().then(databases => new Promise((resolve,reject) => {
                let upgraded = false;
                const request = indexedDB.open('sql-default',1);
                request.onerror = () => reject(request.error);
                request.onupgradeneeded = () => {
                    upgraded = true;
                    request.result.createObjectStore('records').put('kept',1);
                };
                request.onsuccess = () => {
                    const db = request.result;
                    const tx = db.transaction('records');
                    let value;
                    const get = tx.objectStore('records').get(1);
                    get.onsuccess = () => value = get.result;
                    tx.onabort = () => reject(tx.error);
                    tx.oncomplete = () => {
                        db.close();
                        resolve({value,upgraded,databases:databases.map(info => info.name)});
                    };
                };
            })).then(value => JSON.stringify(value))
        "#,
                true,
            )
            .await?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                result["value"]
                    .as_str()
                    .context("expected JSON from SQL profile probe")?
            )?,
            serde_json::json!({
                "value":"kept",
                "upgraded":!reopened,
                "databases": if reopened { vec!["sql-default"] } else { Vec::new() },
            })
        );
        drop(page);
        drop(browser);
    }
    assert!(paths.indexeddb_root.join("flat/format.json").is_file());
    assert_eq!(
        fs::read(&legacy)?,
        b"this is deliberately not readable IDB JSON"
    );
    assert_eq!(
        fs::read(paths.root.join("profile.json"))?,
        br#"{"version":5}"#
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_about_blank_case_variants_materialize_empty_documents() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    for raw_url in [
        "about:blank",
        "about:BLANK",
        "about:Blank#fragment",
        "ABOUT:bLaNk?query#fragment",
    ] {
        let expected_url = Url::parse(raw_url)?;
        let mut page = browser
            .fetch_with_wait_until(raw_url, RenderedDomWaitUntil::Load, Duration::from_secs(1))
            .await?;

        assert_eq!(page.requested_url(), &expected_url, "{raw_url}");
        assert_eq!(page.final_url(), &expected_url, "{raw_url}");
        assert_eq!(page.status(), 200, "{raw_url}");
        assert_eq!(
            page.evaluate_runtime_expression_async("document.URL")
                .await?,
            serde_json::json!({"type": "string", "value": expected_url.as_str()}),
            "{raw_url}"
        );
        assert_eq!(
            page.evaluate_runtime_expression_async("document.readyState")
                .await?,
            serde_json::json!({"type": "string", "value": "complete"}),
            "{raw_url}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_fetch_rejects_file_navigation_with_a_blocking_policy() -> Result<()> {
    let mut config = AppConfig::default();
    config
        .fetch_mut()
        .set_local_file_policy(moli_fetch::LocalFilePolicy::BlockHostFileAccess);
    let browser = Browser::new(config)?;

    let error = browser
        .fetch_with_wait_until(
            "file:///moli-policy-must-not-open",
            RenderedDomWaitUntil::Load,
            Duration::from_secs(1),
        )
        .await
        .expect_err("hosted Browser::fetch must not receive local file capability");

    assert_eq!(
        error.to_string(),
        "Navigation to a local file URL requires an explicitly granted browser capability."
    );
    Ok(())
}

#[tokio::test]
async fn fetch_done_does_not_wait_for_future_interval_timers() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/runtime/future-interval-done"),
            RenderedDomWaitUntil::Done,
            Duration::from_secs(30),
        )
        .await
        .context("fetch wait_until Done should not wait for future interval ticks")?;

    assert_eq!(
        page.evaluate_runtime_expression_async("document.body.dataset.ready")
            .await?,
        serde_json::json!({"type": "string", "value": "yes"})
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_allow_http_error_materializes_error_status_pages() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let not_found_url = server.url("/net/upstream/xhr/404");
    let server_error_url = server.url("/net/upstream/xhr/500");

    let default_error = browser
        .fetch(&not_found_url)
        .await
        .expect_err("default fetch should reject HTTP error statuses");
    assert!(
        default_error.to_string().contains("404 Not Found"),
        "{default_error:?}"
    );

    let mut not_found_page = browser.fetch_allow_http_error(&not_found_url).await?;
    assert_eq!(not_found_page.status(), 404);
    assert_eq!(
        not_found_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "Not Found"})
    );

    let mut server_error_page = browser
        .fetch_allow_http_error_with_wait_until(
            &server_error_url,
            RenderedDomWaitUntil::Load,
            Duration::from_secs(1),
        )
        .await?;
    assert_eq!(server_error_page.status(), 500);
    assert_eq!(
        server_error_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "Internal Server Error"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_upgrade_discards_legacy_service_workers() -> Result<()> {
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let profile = TempProfileDir::new("legacy-service-worker-registration");
    let paths = BrowserProfilePaths::new(&profile.path);
    fs::create_dir_all(&paths.partition_root)?;
    let scope = format!("{base_url}/app/");
    let worker_url = format!("{scope}legacy-worker.js");
    fs::write(paths.root.join("profile.json"), br#"{"version":5}"#)?;
    fs::write(
        paths.service_worker_resources_path.with_extension("json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "registrations": {"legacy": {
                "scopeUrl": scope,
                "scriptUrl": worker_url,
                "scriptKind": "classic",
                "updateViaCache": "imports",
                "lifecycleState": "activated",
                "fetchHandlerExistence": "exists",
                "fetchHandlerType": "not-skippable",
                "mainScriptResource": {
                    "requestUrl": worker_url,
                    "finalUrl": worker_url,
                    "kind": "javascript",
                    "status": 200,
                    "headers": [],
                    "bodyLen": 0,
                    "bodySha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                    "responseTimeMs": 0
                },
                "importedScriptResources": {}
            }}
        }))?,
    )?;
    {
        let sqlite = moli_sqlite::Runtime::new()?;
        let (storage, owner) = moli_web_storage::new_sqlite_web_storage_store(
            paths.local_storage_path.clone(),
            moli_sqlite::OpenMode::Create,
            sqlite.handle(),
        )?;
        let key = first_party_storage_key_for_url(&Url::parse(&scope)?);
        assert!(storage.set_item(&key, "persisted", "site-data"));
        owner.close()?;
    }

    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    let controlled_url = format!("{scope}controlled.html");
    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser.fetch(&controlled_url).await?;
        assert_eq!(
            page.evaluate_runtime_expression_async("document.body.textContent")
                .await?["value"],
            "network controlled"
        );
        assert_eq!(
            page.evaluate_runtime_expression_with_await_async(
                "navigator.serviceWorker.getRegistrations().then(
                   registrations => registrations.length + '|' + localStorage.getItem('persisted')
                 )",
                true,
            )
            .await?["value"],
            "0|site-data"
        );
        let mut registration_page = browser.fetch(&format!("{scope}register.html")).await?;
        browser
            .wait_for_script_truthy(
                &mut registration_page,
                "globalThis.__mainResourceSwReady === 'ready:true'",
                Duration::from_secs(5),
            )
            .await?;
    }

    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&controlled_url).await?;
    assert_eq!(
        page.evaluate_runtime_expression_async(
            "document.body.textContent + '|' + localStorage.getItem('persisted')"
        )
        .await?["value"],
        "sw-main:document:navigate|site-data"
    );
    assert!(
        requests
            .lock()
            .await
            .iter()
            .all(|request| { request_path(request).as_deref() != Some("/app/legacy-worker.js") })
    );
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn installed_service_worker_reopens_and_activates_waiting_with_saved_scripts() -> Result<()> {
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let profile = TempProfileDir::new("installed-service-worker-scripts");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser
            .fetch(&format!("{base_url}/installed/register.html"))
            .await?;
        browser
            .wait_for_script_truthy(
                &mut page,
                "globalThis.registrationResult !== 'pending'",
                Duration::from_secs(5),
            )
            .await?;
        assert_eq!(
            page.evaluate_runtime_expression_async("globalThis.registrationResult")
                .await?["value"],
            "ready",
        );
    }

    let paths = BrowserProfilePaths::new(&profile.path);
    let waiting_version_id = {
        let mut connection = moli_sqlite::open_disk(
            &paths.service_worker_resources_path,
            moli_sqlite::OpenMode::Existing,
            Default::default(),
        )?;
        let tx = connection.transaction()?;
        // Model a process that persisted its first install before activation.
        tx.execute(
            "UPDATE versions SET slot = 'waiting' WHERE slot = 'active'",
            [],
        )?;
        let waiting_version_id = tx.query_row(
            "SELECT version_id FROM versions WHERE slot = 'waiting'",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        tx.commit()?;
        waiting_version_id
    };

    {
        let browser = Browser::new(config.clone())?;
        // The first navigation must activate the saved Worker before it can
        // serve this document. The server closes any request for this URL.
        let mut page = tokio::time::timeout(
            Duration::from_secs(10),
            browser.fetch(&format!("{base_url}/installed/activation-probe.html")),
        )
        .await??;
        assert_eq!(
            page.evaluate_runtime_expression_async("document.body.textContent")
                .await?["value"],
            "activated:saved",
        );
        assert_eq!(
            page.evaluate_runtime_expression_with_await_async(
                "navigator.serviceWorker.ready.then(r => r.active.scriptURL === navigator.serviceWorker.controller?.scriptURL && r.active.state)",
                true,
            )
            .await?["value"],
            "activated",
        );
    }
    {
        let connection = moli_sqlite::open_disk(
            &paths.service_worker_resources_path,
            moli_sqlite::OpenMode::Existing,
            Default::default(),
        )?;
        assert_eq!(
            connection.query_row(
                "SELECT version_id FROM versions WHERE slot = 'active'",
                [],
                |row| row.get::<_, i64>(0),
            )?,
            waiting_version_id
        );
    }

    let browser = Browser::new(config)?;
    let mut page = browser
        .fetch(&format!("{base_url}/installed/probe.html"))
        .await?;
    assert_eq!(
        page.evaluate_runtime_expression_async("document.body.textContent")
            .await?["value"],
        "saved:data:blob:NetworkError:NetworkError:NetworkError",
    );
    let requests = requests.lock().await;
    for path in ["/installed/worker.js", "/installed/dep.js"] {
        assert_eq!(
            requests
                .iter()
                .filter(|request| request_path(request)
                    .as_deref()
                    .and_then(|path| path.split('?').next())
                    == Some(path))
                .count(),
            1,
            "{path} should only be downloaded at installation"
        );
    }
    assert!(!requests.iter().any(|request| matches!(
        request_path(request).as_deref(),
        Some("/installed/late.js" | "/installed/activation-probe.html")
    )));
    server.abort();
    Ok(())
}

// A fresh profile can open several on-disk databases before the first write.
// Bound the whole operation without making disk latency part of the assertion.
const PROFILE_STORAGE_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_restored_service_worker_reads_cache_storage() -> Result<()> {
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let profile = tempfile::tempdir()?;
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path().to_path_buf()));
    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser
            .fetch(&format!("{base_url}/app/register.html"))
            .await?;
        browser
            .wait_for_script_truthy(
                &mut page,
                "globalThis.__mainResourceSwReady === 'ready:true'",
                PROFILE_STORAGE_TIMEOUT,
            )
            .await?;
        let seeded = tokio::time::timeout(
            PROFILE_STORAGE_TIMEOUT,
            page.evaluate_runtime_expression_with_await_async(
                r#"(async () => {
                    const registration = await navigator.serviceWorker.ready;
                    await registration.navigationPreload.disable();
                    const cache = await caches.open("offline");
                    await cache.put(
                        "/app/persisted-cache.html",
                        new Response("<!doctype html><body>from the profile cache</body>", {
                            headers: {"Content-Type": "text/html"}
                        })
                    );
                    return true;
                })()"#,
                true,
            ),
        )
        .await
        .context("seeding the service worker cache before profile restart")??;
        assert_eq!(seeded["value"], true);
    }

    let browser = Browser::new(config)?;
    let mut page = browser
        .fetch(&format!("{base_url}/app/persisted-cache.html"))
        .await?;
    let result = page
        .evaluate_runtime_expression_async("document.body.textContent")
        .await?;
    assert_eq!(result["value"], "from the profile cache");
    assert!(
        !requests.lock().await.iter().any(|request| {
            request_path(request).as_deref() == Some("/app/persisted-cache.html")
        })
    );
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_fetch_main_resource_navigation_uses_service_worker_response() -> Result<()> {
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut registration_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/register.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "String(globalThis.__mainResourceSwReady).startsWith('ready:')",
            Duration::from_secs(5),
        )
        .await?;
    let ready_state = registration_page
        .evaluate_runtime_expression_async("String(globalThis.__mainResourceSwReady)")
        .await?;
    assert_eq!(
        ready_state,
        serde_json::json!({"type": "string", "value": "ready:true"})
    );

    let mut controlled_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/controlled.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(controlled_page.status(), 200);
    assert_eq!(
        controlled_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "sw-main:document:navigate"})
    );

    let mut fallback_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/fallback.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(
        fallback_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "network fallback"})
    );

    let mut preload_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_page.status(), 200);
    assert_eq!(
        preload_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "preload:200:preload:core-preload:network-preload-body"})
    );

    let mut preload_headers_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-headers.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_headers_page.status(), 200);
    assert_eq!(
        preload_headers_page
            .evaluate_runtime_expression_async(
                r#"
(() => {
  const headers = JSON.parse(document.body.textContent);
  return JSON.stringify({
    preload: headers["SERVICE-WORKER-NAVIGATION-PRELOAD"],
    upgrade: headers["UPGRADE-INSECURE-REQUESTS"]
  });
})()
"#
            )
            .await?,
        serde_json::json!({
            "type": "string",
            "value": "{\"preload\":[\"core-preload\"],\"upgrade\":[\"1\"]}"
        })
    );

    let mut preload_gzip_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-gzip.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_gzip_page.status(), 200);
    assert_eq!(
        preload_gzip_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "Hello World"})
    );

    let mut preload_chunked_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-chunked.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_chunked_page.status(), 200);
    assert_eq!(
        preload_chunked_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "0123456789"})
    );

    let mut preload_cookie_lax_first_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-cookie-lax.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_cookie_lax_first_page.status(), 200);
    assert_eq!(
        preload_cookie_lax_first_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "0"})
    );

    let mut preload_cookie_lax_second_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-cookie-lax.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_cookie_lax_second_page.status(), 200);
    assert_eq!(
        preload_cookie_lax_second_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "1"})
    );

    let mut preload_cookie_strict_first_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-cookie-strict.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_cookie_strict_first_page.status(), 200);
    assert_eq!(
        preload_cookie_strict_first_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "0"})
    );

    let mut preload_cookie_strict_second_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-cookie-strict.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_cookie_strict_second_page.status(), 200);
    assert_eq!(
        preload_cookie_strict_second_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "1"})
    );

    let mut preload_empty_body_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-empty-body.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_empty_body_page.status(), 200);
    assert_eq!(
        preload_empty_body_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "[]"})
    );

    let mut preload_broken_unused_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-broken-body-unused.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_broken_unused_page.status(), 200);
    assert_eq!(
        preload_broken_unused_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "PASS: preloadResponse resolved"})
    );

    let mut preload_redirect_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-redirect.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_redirect_page.status(), 200);
    assert_eq!(
        preload_redirect_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({
            "type": "string",
            "value": format!(
                "preload-redirect:0:opaqueredirect:false:{base_url}/app/preload-redirect.html:"
            )
        })
    );

    let mut preload_redirect_direct_body_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-redirect-direct-body.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(
        preload_redirect_direct_body_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "BODY"})
    );

    let mut preload_redirect_follow_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-redirect-follow.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(
        preload_redirect_follow_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "redirected\n"})
    );

    let mut preload_redirect_to_scope_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-redirect-to-scope.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await
        .context("each in-scope redirect hop should complete its own navigation preload")?;
    assert_eq!(
        preload_redirect_to_scope_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "redirected\n"})
    );

    let mut preload_body_error_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-body-error.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_body_error_page.status(), 200);
    assert_eq!(
        preload_body_error_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({
            "type": "string",
            "value": "{\"hasResponse\":true,\"status\":200,\"body\":null,\"bodyError\":{\"name\":\"TypeError\",\"message\":\"The service worker navigation preload request failed due to a network error. This may have been an actual network error, or caused by the browser simulating offline to see if the page works offline: see https://w3c.github.io/manifest/#installability-signals\",\"isTypeError\":true}}"
        })
    );

    let mut preload_cancel_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/preload-cancel.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(preload_cancel_page.status(), 200);
    assert_eq!(
        preload_cancel_page
            .evaluate_runtime_expression_async("document.body.textContent")
            .await?,
        serde_json::json!({"type": "string", "value": "preload cancel handled"})
    );
    browser
        .wait_for_script_truthy(
            &mut preload_cancel_page,
            "String(globalThis.__preloadCancelProbe).startsWith('{')",
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(
        preload_cancel_page
            .evaluate_runtime_expression_async("String(globalThis.__preloadCancelProbe)")
            .await?,
        serde_json::json!({
            "type": "string",
            "value": "{\"name\":\"NetworkError\",\"message\":\"The service worker navigation preload request was cancelled before 'preloadResponse' settled. If you intend to use 'preloadResponse', use waitUntil() or respondWith() to wait for the promise to settle.\",\"isDomException\":true}"
        })
    );

    server.abort();
    let requests = requests.lock().await.clone();
    assert!(
        requests
            .iter()
            .filter(|request| request_path(request).as_deref() == Some("/app/controlled.html"))
            .all(|request| request_has_navigation_preload_header(request, "core-preload")),
        "controlled main resource should only hit network as a navigation preload request, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(
                |request| request_path(request).as_deref() == Some("/app/fallback.html")
                    && !request_has_navigation_preload_header(request, "core-preload")
            ),
        "fallback main resource should return to network after the preload request, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(
                |request| request_path(request).as_deref() == Some("/app/preload.html")
                    && request_has_navigation_preload_header(request, "core-preload")
            ),
        "navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(
                |request| request_path(request).as_deref() == Some("/app/preload-headers.html")
                    && request_has_navigation_preload_header(request, "core-preload")
                    && request_has_header_value(request, "Upgrade-Insecure-Requests", "1")
            ),
        "preload headers path should include navigation preload and upgrade-insecure headers, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(
                |request| request_path(request).as_deref() == Some("/app/preload-gzip.html")
                    && request_has_navigation_preload_header(request, "core-preload")
            ),
        "gzip navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(
                |request| request_path(request).as_deref() == Some("/app/preload-chunked.html")
                    && request_has_navigation_preload_header(request, "core-preload")
            ),
        "chunked navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-cookie-lax.html")
                && request_has_navigation_preload_header(request, "core-preload")
                && request_has_header_containing(request, "Cookie", "preload_lax=1")),
        "same-site Lax cookie navigation preload should send the stored cookie on the second visit, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-cookie-strict.html")
                && request_has_navigation_preload_header(request, "core-preload")
                && request_has_header_containing(request, "Cookie", "preload_strict=1")),
        "same-site Strict cookie navigation preload should send the stored cookie on the second visit, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-empty-body.html")
                && request_has_navigation_preload_header(request, "core-preload")),
        "empty-body navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-broken-body-unused.html")
                && request_has_navigation_preload_header(request, "core-preload")),
        "broken-body navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(
                |request| request_path(request).as_deref() == Some("/app/preload-redirect.html")
                    && request_has_navigation_preload_header(request, "core-preload")
            ),
        "redirect navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-redirect-direct-body.html")
                && request_has_navigation_preload_header(request, "core-preload")),
        "direct no-location redirect-body navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-redirect-follow.html")
                && request_has_navigation_preload_header(request, "core-preload")),
        "direct Location redirect navigation preload should issue an initial network request with the configured header, requests: {requests:?}"
    );
    for path in [
        "/app/preload-redirect-to-scope.html",
        "/app/preload-redirect-to-scope-2.html",
        "/app/preload-redirect-to-scope-3.html",
    ] {
        assert!(
            requests
                .iter()
                .any(|request| request_path(request).as_deref() == Some(path)
                    && request_has_navigation_preload_header(request, "core-preload")),
            "same-scope redirect hop {path} should issue a navigation preload request with the configured header, requests: {requests:?}"
        );
    }
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/outside/preload-redirected.html")
                && !request_has_navigation_preload_header(request, "core-preload")),
        "direct Location redirect should follow the internal redirect to network without a preload header outside the controlled scope, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request_path(request).as_deref()
                == Some("/app/preload-body-error.html")
                && request_has_navigation_preload_header(request, "core-preload")),
        "body-error navigation preload should issue a network request with the configured header, requests: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .all(|request| request_path(request).as_deref() != Some("/app/preload-final.html")),
        "navigation preload must expose the redirect response instead of following to the final URL, requests: {requests:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_persists_local_storage_but_not_session_storage() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile = TempProfileDir::new("localstorage");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));

    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser.fetch(&server.url("/static")).await?;
        let write = page
            .evaluate_runtime_expression_async(
                "localStorage.clear(); sessionStorage.clear(); localStorage.setItem('persisted', 'yes'); sessionStorage.setItem('ephemeral', 'yes'); 'ok'",
            )
            .await?;
        assert_eq!(write["value"], serde_json::json!("ok"));
    }

    let profile_paths = BrowserProfilePaths::new(&profile.path);
    assert!(fs::read(&profile_paths.local_storage_path)?.starts_with(b"SQLite format 3\0"));
    assert!(
        !profile_paths
            .partition_root
            .join("localstorage.json")
            .exists()
    );

    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&server.url("/static")).await?;
    let read = page
        .evaluate_runtime_expression_async(
            "`${localStorage.getItem('persisted')}|${String(sessionStorage.getItem('ephemeral'))}`",
        )
        .await?;
    assert_eq!(read["value"], serde_json::json!("yes|null"));

    server.shutdown().await;
    Ok(())
}

fn open_bucket_metadata_for_test(
    path: &Path,
) -> Result<moli_storage_service::SharedStorageBucketStore> {
    moli_storage_service::new_test_sqlite_storage_bucket_store(
        path,
        None,
        moli_storage_service::StorageService::in_memory_for_test(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_persists_storage_bucket_names() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile = TempProfileDir::new("storage-buckets");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    let page_url = server.url("/static");
    let page_url = Url::parse(&page_url)?;
    let storage_key = first_party_storage_key_for_url(&page_url);
    let page_url = page_url.to_string();

    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser.fetch(&page_url).await?;
        let write = page
            .evaluate_runtime_expression_with_await_async(
                r#"
(async () => {
  await navigator.storageBuckets.open("bucket-b");
  await navigator.storageBuckets.open("bucket-a");
  return (await navigator.storageBuckets.keys()).join("|");
})()
"#,
                true,
            )
            .await?;
        assert_eq!(write["value"], serde_json::json!("bucket-a|bucket-b"));
    }

    let profile_paths = BrowserProfilePaths::new(&profile.path);
    let (bucket_a_id, bucket_b_id) = {
        assert!(
            !profile_paths
                .storage_buckets_path
                .with_extension("json")
                .exists()
        );
        let registry = open_bucket_metadata_for_test(&profile_paths.storage_buckets_path)?;
        let registry = registry.lock();
        (
            registry
                .bucket_id(&storage_key, "bucket-a")
                .context("missing bucket-a ID")?,
            registry
                .bucket_id(&storage_key, "bucket-b")
                .context("missing bucket-b ID")?,
        )
    };
    assert_ne!(bucket_a_id, bucket_b_id);

    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&page_url).await?;
    let read = page
        .evaluate_runtime_expression_with_await_async(
            r#"
(async () => (await navigator.storageBuckets.keys()).join("|"))()
"#,
            true,
        )
        .await?;
    assert_eq!(read["value"], serde_json::json!("bucket-a|bucket-b"));

    let registry = browser.partition.storage_bucket_store();
    assert_eq!(
        registry.lock().bucket_id(&storage_key, "bucket-a"),
        Some(bucket_a_id)
    );
    assert_eq!(
        registry.lock().bucket_id(&storage_key, "bucket-b"),
        Some(bucket_b_id)
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_persists_storage_bucket_indexeddb_separately() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile = TempProfileDir::new("storage-bucket-indexeddb");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    let page_url = server.url("/static");
    let page_url = Url::parse(&page_url)?;
    let origin = page_url.origin().ascii_serialization();
    let storage_key = first_party_storage_key_for_url(&page_url);
    let page_url = page_url.to_string();
    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser.fetch(&page_url).await?;
        let write = page
            .evaluate_runtime_expression_with_await_async(
                r#"
(async () => {
  const bucket = await navigator.storageBuckets.open("idbbucket");
  const db = await new Promise((resolve, reject) => {
    const open = bucket.indexedDB.open("bucket-db", 1);
    open.onerror = () => reject(`open:${open.error && open.error.name}`);
    open.onupgradeneeded = () => {
      open.result.createObjectStore("kv");
    };
    open.onsuccess = () => resolve(open.result);
  });
  await new Promise((resolve, reject) => {
    const tx = db.transaction("kv", "readwrite");
    tx.objectStore("kv").put("bucket-value", "key");
    tx.onerror = () => reject(`tx:${tx.error && tx.error.name}`);
    tx.oncomplete = resolve;
  });
  db.close();
  return "stored";
})()
"#,
                true,
            )
            .await?;
        assert_eq!(write["value"], serde_json::json!("stored"));
    }

    let profile_paths = BrowserProfilePaths::new(&profile.path);
    let bucket_id = {
        let registry = open_bucket_metadata_for_test(&profile_paths.storage_buckets_path)?;
        registry
            .lock()
            .bucket_id(&storage_key, "idbbucket")
            .context("missing idbbucket ID")?
    };
    let bucket_storage_key =
        crate::storage::storage_bucket_indexed_db_storage_key(&storage_key, bucket_id);
    assert!(
        indexed_db_origin_exists(&profile.path, &bucket_storage_key),
        "bucket IndexedDB should write under its bucket storage key"
    );
    assert!(
        !indexed_db_origin_exists(&profile.path, &origin),
        "bucket IndexedDB should not write under the origin-wide IndexedDB key"
    );

    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&page_url).await?;
    let read = page
        .evaluate_runtime_expression_with_await_async(
            r#"
(async () => {
  const bucket = await navigator.storageBuckets.open("idbbucket");
  const bucketValue = await new Promise((resolve, reject) => {
    const open = bucket.indexedDB.open("bucket-db", 1);
    open.onerror = () => reject(`bucket-open:${open.error && open.error.name}`);
    open.onupgradeneeded = () => reject("bucket-missing");
    open.onsuccess = () => {
      const db = open.result;
      const tx = db.transaction("kv", "readonly");
      const get = tx.objectStore("kv").get("key");
      get.onerror = () => reject(`bucket-get:${get.error && get.error.name}`);
      get.onsuccess = () => {
        const value = get.result;
        db.close();
        resolve(value);
      };
    };
  });
  const globalState = await new Promise((resolve, reject) => {
    const open = indexedDB.open("bucket-db", 1);
    let upgraded = false;
    open.onerror = () => reject(`global-open:${open.error && open.error.name}`);
    open.onupgradeneeded = () => {
      upgraded = true;
      open.result.createObjectStore("kv");
    };
    open.onsuccess = () => {
      open.result.close();
      resolve(upgraded ? "missing" : "leaked");
    };
  });
  return `${bucketValue}|${globalState}`;
})()
"#,
            true,
        )
        .await?;
    assert_eq!(read["value"], serde_json::json!("bucket-value|missing"));

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_prunes_expired_storage_bucket_indexeddb_on_first_use() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile = TempProfileDir::new("storage-bucket-expired-indexeddb");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    let page_url = server.url("/static");
    let page_url = Url::parse(&page_url)?;
    let storage_key = first_party_storage_key_for_url(&page_url);
    let page_url = page_url.to_string();
    let bucket_name = "expired-idbbucket";
    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser.fetch(&page_url).await?;
        let write = page
            .evaluate_runtime_expression_with_await_async(
                r#"
(async () => {
  const bucket = await navigator.storageBuckets.open("expired-idbbucket", {
    expires: Date.now() + 60000
  });
  const db = await new Promise((resolve, reject) => {
    const open = bucket.indexedDB.open("bucket-db", 1);
    open.onerror = () => reject(`open:${open.error && open.error.name}`);
    open.onupgradeneeded = () => {
      open.result.createObjectStore("kv");
    };
    open.onsuccess = () => resolve(open.result);
  });
  await new Promise((resolve, reject) => {
    const tx = db.transaction("kv", "readwrite");
    tx.objectStore("kv").put("expired-bucket-value", "key");
    tx.onerror = () => reject(`tx:${tx.error && tx.error.name}`);
    tx.oncomplete = resolve;
  });
  db.close();
  return "stored";
})()
"#,
                true,
            )
            .await?;
        assert_eq!(write["value"], serde_json::json!("stored"));
    }

    let profile_paths = BrowserProfilePaths::new(&profile.path);
    let bucket_id = {
        let registry = open_bucket_metadata_for_test(&profile_paths.storage_buckets_path)?;
        registry
            .lock()
            .bucket_id(&storage_key, bucket_name)
            .context("missing expired bucket ID")?
    };
    let bucket_storage_key =
        crate::storage::storage_bucket_indexed_db_storage_key(&storage_key, bucket_id);
    assert!(
        indexed_db_origin_exists(&profile.path, &bucket_storage_key),
        "bucket IndexedDB should exist before profile-open pruning"
    );
    {
        let registry = open_bucket_metadata_for_test(&profile_paths.storage_buckets_path)?;
        registry
            .lock()
            .set_bucket_expires(&storage_key, bucket_name, 0.0)?;
    }

    {
        let browser = Browser::new(config)?;
        let mut page = browser.fetch(&page_url).await?;
        let keys = page
            .evaluate_runtime_expression_with_await_async(
                "navigator.storageBuckets.keys().then(keys => keys.join(','))",
                true,
            )
            .await?;
        assert_eq!(keys["value"], serde_json::json!(""));
        drop(page);
        drop(browser);
    }

    assert!(
        !indexed_db_origin_exists(&profile.path, &bucket_storage_key),
        "first use should remove expired bucket IndexedDB backing"
    );
    let registry = open_bucket_metadata_for_test(&profile_paths.storage_buckets_path)?;
    assert!(
        registry
            .lock()
            .bucket_id(&storage_key, bucket_name)
            .is_none()
    );
    assert!(registry.lock().pending_deletions().is_empty());

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_persists_storage_bucket_cache_entries() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile = TempProfileDir::new("storage-bucket-cache");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    let page_url = server.url("/static");

    {
        let browser = Browser::new(config.clone())?;
        let mut page = browser.fetch(&page_url).await?;
        let write = page
            .evaluate_runtime_expression_with_await_async(
                r#"
(async () => {
  const bucket = await navigator.storageBuckets.open("cachebucket");
  const cache = await bucket.caches.open("receipts");
  await cache.put("receipt.txt", new Response("profile cache body", {
    status: 202,
    statusText: "Accepted",
    headers: [["x-profile-cache", "hit"]]
  }));
  const estimate = await bucket.estimate();
  return estimate.usageDetails.caches > 0;
})()
"#,
                true,
            )
            .await?;
        assert_eq!(write["value"], serde_json::json!(true));
    }

    let profile_paths = BrowserProfilePaths::new(&profile.path);
    assert!(
        profile_paths.storage_buckets_path.is_file(),
        "StorageBucket CacheStorage should use the profile's SQLite database"
    );

    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&page_url).await?;
    let read = page
        .evaluate_runtime_expression_with_await_async(
            r#"
(async () => {
  const bucket = await navigator.storageBuckets.open("cachebucket");
  const cache = await bucket.caches.open("receipts");
  const matched = await cache.match("receipt.txt");
  const missing = await cache.match("missing.txt");
  const estimate = await bucket.estimate();
  return JSON.stringify({
    keys: await bucket.caches.keys(),
    status: matched.status,
    statusText: matched.statusText,
    header: matched.headers.get("x-profile-cache"),
    text: await matched.text(),
    missing: typeof missing,
    cacheUsage: estimate.usageDetails.caches > 0
  });
})()
"#,
            true,
        )
        .await?;
    assert_eq!(
        read["value"],
        serde_json::json!(
            r#"{"keys":["receipts"],"status":202,"statusText":"Accepted","header":"hit","text":"profile cache body","missing":"undefined","cacheUsage":true}"#
        )
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_does_not_create_manifest() -> Result<()> {
    let profile = TempProfileDir::new("manifest");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));
    let profile_paths = BrowserProfilePaths::new(&profile.path);

    {
        let browser = Browser::new(config)?;
        drop(browser);
    }

    assert!(!profile_paths.root.join("profile.json").exists());
    Ok(())
}

#[test]
fn browser_profile_dir_supplies_default_http_cache_root_without_overriding_explicit_cache()
-> Result<()> {
    let profile = TempProfileDir::new("partition-http-cache");
    let explicit_cache = TempProfileDir::new("explicit-http-cache");
    let profile_paths = BrowserProfilePaths::new(&profile.path);

    let mut default_config = AppConfig::default();
    default_config.set_profile_dir(Some(profile.path.clone()));
    let browser = Browser::new(default_config)?;
    assert_eq!(
        browser.config().fetch().http_cache_dir(),
        Some(profile_paths.http_cache_root.to_string_lossy().as_ref())
    );
    drop(browser);

    let mut explicit_config = AppConfig::default();
    explicit_config.set_profile_dir(Some(profile.path.clone()));
    explicit_config
        .fetch_mut()
        .set_http_cache_dir(Some(explicit_cache.path.to_string_lossy().into_owned()));
    let browser = Browser::new(explicit_config)?;
    assert_eq!(
        browser.config().fetch().http_cache_dir(),
        Some(explicit_cache.path.to_string_lossy().as_ref())
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_dir_refuses_second_writer_until_first_browser_drops() -> Result<()> {
    let profile = TempProfileDir::new("writer-lock");
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));

    let first = Browser::new(config.clone())?;
    let error = Browser::new(config.clone()).expect_err("second profile writer should fail");
    let error_chain = format!("{error:?}");
    assert!(error_chain.contains("already locked"), "error: {error:?}");

    drop(first);
    let second = Browser::new(config)?;
    drop(second);

    Ok(())
}

#[test]
fn browser_profile_lock_refuses_browser_start_when_external_guard_is_held() -> Result<()> {
    let profile = TempProfileDir::new("external-lock");
    let paths = BrowserProfilePaths::new(&profile.path);
    let _lock = BrowserProfileLock::acquire(&paths)?;
    let mut config = AppConfig::default();
    config.set_profile_dir(Some(profile.path.clone()));

    let error = Browser::new(config).expect_err("held profile lock should reject Browser::new");
    let error_chain = format!("{error:?}");

    assert!(error_chain.contains("already locked"), "error: {error:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_engine_keeps_network_runtime_when_web_storage_changes() -> Result<()> {
    let mut engine = NavigationEngine::new();
    let cookie_store = new_shared_browser_cookie_store();
    let session_storage_store = new_test_web_storage_store();
    let first_store = new_test_web_storage_store();
    let second_store = new_test_web_storage_store();
    let url = Url::parse("http://example.test/")?;

    let mut first_page = engine
        .build_inline_html_document_page_with_storage_best_effort_async(
            NavigationPageStorageHandles::new(
                cookie_store.clone(),
                first_store,
                session_storage_store.clone(),
                None,
                None,
            ),
            url.clone(),
            None,
            "<!doctype html><html><body>first</body></html>".to_owned(),
            Vec::new(),
            Vec::new(),
            Default::default(),
            false,
            Default::default(),
            None,
            false,
            Vec::new(),
            SubresourceInterceptionClasses::NONE,
        )
        .await?
        .page;
    first_page
        .evaluate_runtime_expression_async("localStorage.clear(); localStorage.setItem('ctx', 'a')")
        .await?;
    let first_resource_runtime_id = engine
        .resource_request_client()
        .expect("first page should initialize the resource runtime")
        .resource_runtime_diagnostics()
        .runtime_id;

    let mut second_page = engine
        .build_inline_html_document_page_with_storage_best_effort_async(
            NavigationPageStorageHandles::new(
                cookie_store,
                second_store,
                session_storage_store,
                None,
                None,
            ),
            url,
            None,
            "<!doctype html><html><body>second</body></html>".to_owned(),
            Vec::new(),
            Vec::new(),
            Default::default(),
            false,
            Default::default(),
            None,
            false,
            Vec::new(),
            SubresourceInterceptionClasses::NONE,
        )
        .await?
        .page;

    first_page
        .evaluate_runtime_expression_async("window.name = 'first-only'")
        .await?;
    assert_eq!(
        second_page
            .evaluate_runtime_expression_async("window.name")
            .await?,
        serde_json::json!({"type": "string", "value": ""}),
        "independent Pages built by one engine must not share window.name",
    );
    second_page
        .evaluate_runtime_expression_async("window.name = 'second-only'")
        .await?;
    assert_eq!(
        first_page
            .evaluate_runtime_expression_async("window.name")
            .await?,
        serde_json::json!({"type": "string", "value": "first-only"}),
        "renaming the second Page must not mutate the first Page",
    );

    assert_eq!(
        engine
            .resource_request_client()
            .expect("second page should retain the resource runtime")
            .resource_runtime_diagnostics()
            .runtime_id,
        first_resource_runtime_id,
        "changing only Web Storage identity must not rebuild the browser network runtime",
    );
    assert_eq!(
        second_page
            .evaluate_runtime_expression_async("String(localStorage.getItem('ctx'))")
            .await?,
        serde_json::json!({"type": "string", "value": "null"})
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_engine_bypasses_service_worker_for_main_resource() -> Result<()> {
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut registration_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/register.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "String(globalThis.__mainResourceSwReady).startsWith('ready:')",
            Duration::from_secs(5),
        )
        .await?;

    let mut engine = NavigationEngine::new_with_fetch_config_and_browser_context_access(
        FetchConfig::default(),
        browser._lifetime_owner.browser_context_owner.owner_access(),
        OptionalResourceFetchMask::NONE,
        true,
    )?;
    engine.set_bypass_service_worker(true);
    engine.network_event_subscription().set_enabled(true);
    let navigation = engine
        .fetch_navigation_streaming_raw_response_with_storage_async(
            NavigationResourceStorageHandles::new(
                browser.partition.cookie_store(),
                browser.partition.web_storage_store(),
                browser.partition.new_session_storage_namespace(),
            ),
            None,
            BrowserNavigationRequestKind::Navigate,
            false,
            None,
            None,
            "GET",
            &format!("{base_url}/app/controlled.html"),
            None,
            Vec::new().into(),
            None,
        )
        .await?;
    assert!(
        navigation.resource.reserved_service_worker_client.is_some(),
        "bypass should retain an uncontrolled client reservation for document commit"
    );
    assert!(
        navigation
            .resource
            .fetch_result
            .request_observation()
            .is_some(),
        "the bypassed main resource should retain direct network transport metadata"
    );
    let response = navigation
        .resource
        .fetch_result
        .into_response()
        .into_lossy_materialized_text_response()
        .await?;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body_text(),
        "<!doctype html><body>network controlled</body>"
    );

    server.abort();
    let requests = requests.lock().await.clone();
    assert!(
        requests.iter().any(|request| {
            request_path(request).as_deref() == Some("/app/controlled.html")
                && !request_has_navigation_preload_header(request, "core-preload")
        }),
        "bypassed main resource should use a direct network request, requests: {requests:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_engine_service_worker_main_resource_has_no_network_transport_metadata()
-> Result<()> {
    let (base_url, _requests, server) = spawn_main_resource_service_worker_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut registration_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/register.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "String(globalThis.__mainResourceSwReady).startsWith('ready:')",
            Duration::from_secs(5),
        )
        .await?;

    let mut engine = NavigationEngine::new_with_fetch_config_and_browser_context_access(
        FetchConfig::default(),
        browser._lifetime_owner.browser_context_owner.owner_access(),
        OptionalResourceFetchMask::NONE,
        true,
    )?;
    let navigation = engine
        .fetch_navigation_streaming_raw_response_with_storage_async(
            NavigationResourceStorageHandles::new(
                browser.partition.cookie_store(),
                browser.partition.web_storage_store(),
                browser.partition.new_session_storage_namespace(),
            ),
            None,
            BrowserNavigationRequestKind::Navigate,
            false,
            None,
            None,
            "GET",
            &format!("{base_url}/app/controlled.html"),
            None,
            Vec::new().into(),
            None,
        )
        .await?;
    assert!(
        navigation
            .resource
            .fetch_result
            .request_observation()
            .is_none(),
        "a Service Worker synthetic response must not look like a network-service raw callback"
    );
    let response = navigation
        .resource
        .fetch_result
        .into_response()
        .into_lossy_materialized_text_response()
        .await?;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body_text(),
        "<!doctype html><body>sw-main:document:navigate</body>"
    );

    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_engine_service_worker_multipart_redirect_preserves_protocol_body_text()
-> Result<()> {
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut registration_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/register.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "globalThis.__mainResourceSwReady === 'ready:true'",
            Duration::from_secs(5),
        )
        .await?;
    registration_page
        .evaluate_runtime_expression_async(
            "navigator.serviceWorker.ready.then(registration => registration.navigationPreload.disable()).then(() => { globalThis.__multipartPreloadDisabled = true; })",
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "globalThis.__multipartPreloadDisabled === true",
            Duration::from_secs(5),
        )
        .await?;

    let mut engine = NavigationEngine::new_with_fetch_config_and_browser_context_access(
        FetchConfig::default(),
        browser._lifetime_owner.browser_context_owner.owner_access(),
        OptionalResourceFetchMask::NONE,
        true,
    )?;
    let initiator_url = Url::parse(&format!("{base_url}/app/register.html"))?;
    let body_text = Arc::<str>::from(concat!(
        "--upload\r\nContent-Disposition: form-data; name=\"field\"\r\n\r\nvalue\r\n",
        "--upload\r\nContent-Disposition: form-data; name=\"file\"; filename=\"data.txt\"\r\n",
        "Content-Type: text/plain\r\n\r\n\r\n--upload--\r\n"
    ));
    let body = bytes::Bytes::from(body_text.replace(
        "\r\n\r\n\r\n--upload--",
        "\r\n\r\nUNIQUE-SERVICE-WORKER-FILE-PAYLOAD\r\n--upload--",
    ));

    for status in [307, 308] {
        for final_handler in ["worker", "fallback"] {
            let final_path = format!("/app/multipart/{status}/{final_handler}");
            let upload_path = format!("{final_path}/upload");
            let navigation = engine
                .fetch_navigation_streaming_raw_response_bytes_with_storage_async(
                    NavigationResourceStorageHandles::new(
                        browser.partition.cookie_store(),
                        browser.partition.web_storage_store(),
                        browser.partition.new_session_storage_namespace(),
                    ),
                    Some(&initiator_url),
                    BrowserNavigationRequestKind::Navigate,
                    true,
                    None,
                    None,
                    moli_fetch::LocalFileNavigationAccess::Denied,
                    "POST",
                    &format!("{base_url}{upload_path}"),
                    Some(
                        moli_fetch::RequestBody::from(body.clone())
                            .with_text(Some(body_text.clone())),
                    ),
                    vec![(
                        "Content-Type".to_owned(),
                        "multipart/form-data; boundary=upload".to_owned(),
                    )]
                    .into(),
                    None,
                    FetchCancelHandle::new(),
                )
                .await?;
            let response = navigation
                .resource
                .fetch_result
                .into_response()
                .into_lossy_materialized_text_response()
                .await?;
            assert_eq!(response.status, 200);
            assert_eq!(
                response.final_url.as_str(),
                format!("{base_url}{final_path}")
            );
            assert_eq!(response.body_text(), "<body>multipart-final</body>");
            assert_eq!(response.redirect_chain.len(), 1);
            let redirect = &response.redirect_chain[0];
            assert_eq!(redirect.status, status);
            assert_eq!(redirect.source, moli_fetch::RedirectSource::ServiceWorker);
            let dispatched = redirect
                .dispatched_request
                .as_ref()
                .context("Service Worker navigation must retain its redirected request")?;
            assert_eq!(dispatched.method, "POST");
            assert_eq!(dispatched.body.as_ref().unwrap().bytes(), &body);
            assert_eq!(dispatched.body_text().as_deref(), Some(body_text.as_ref()));

            let observed = requests.lock().await;
            for path in [&upload_path, &final_path] {
                let hops = observed
                    .iter()
                    .filter(|request| request_path(request).as_ref() == Some(path))
                    .collect::<Vec<_>>();
                assert_eq!(hops.len(), 1, "exactly one network request for {path}");
                assert!(hops[0].starts_with(&format!("POST {path} HTTP/1.1\r\n")));
                assert_eq!(
                    hops[0]
                        .split_once("\r\n\r\n")
                        .map(|(_, body)| body.as_bytes()),
                    Some(body.as_ref()),
                    "the server must receive the complete file upload at {path}"
                );
            }
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_engine_cookie_scope_is_bound_before_service_worker_interception() -> Result<()>
{
    let (base_url, requests, server) = spawn_main_resource_service_worker_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut registration_page = browser
        .fetch_allow_http_error_with_wait_until(
            &format!("{base_url}/app/register.html"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "String(globalThis.__mainResourceSwReady).startsWith('ready:')",
            Duration::from_secs(5),
        )
        .await?;

    // This fixture enables navigation preload by default. Disable it so the
    // first scoped navigation never reaches the HTTP runtime, even speculatively.
    registration_page
        .evaluate_runtime_expression_async(
            "navigator.serviceWorker.ready.then(registration => registration.navigationPreload.disable()).then(() => { globalThis.__scopePreloadDisabled = true; })",
        )
        .await?;
    browser
        .wait_for_script_truthy(
            &mut registration_page,
            "globalThis.__scopePreloadDisabled === true",
            Duration::from_secs(5),
        )
        .await?;

    let mut config = FetchConfig::default();
    config.set_additional_cookies(Some("session=literal".to_owned()));
    config.set_http_no_proxy(Some("*".to_owned()));
    let mut engine = NavigationEngine::new_with_fetch_config_and_browser_context_access(
        config,
        browser._lifetime_owner.browser_context_owner.owner_access(),
        OptionalResourceFetchMask::NONE,
        true,
    )?;
    let storage = || {
        NavigationResourceStorageHandles::new(
            browser.partition.cookie_store(),
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        )
    };
    let navigation = engine
        .fetch_navigation_streaming_raw_response_with_storage_async(
            storage(),
            None,
            BrowserNavigationRequestKind::Navigate,
            false,
            None,
            None,
            "GET",
            &format!("{base_url}/app/controlled.html"),
            None,
            Vec::new().into(),
            None,
        )
        .await?;
    assert!(
        navigation
            .resource
            .fetch_result
            .request_observation()
            .is_none()
    );
    let response = navigation
        .resource
        .fetch_result
        .into_response()
        .into_lossy_materialized_text_response()
        .await?;
    assert_eq!(
        response.body_text(),
        "<!doctype html><body>sw-main:document:navigate</body>"
    );

    engine.set_bypass_service_worker(true);
    for (host, path) in [
        ("localhost", "/foreign-after-service-worker"),
        ("127.0.0.1", "/home-after-service-worker"),
    ] {
        let mut url = Url::parse(&base_url)?;
        url.set_host(Some(host))?;
        url.set_path(path);
        engine
            .fetch_navigation_streaming_raw_response_with_storage_async(
                storage(),
                None,
                BrowserNavigationRequestKind::Navigate,
                false,
                None,
                None,
                "GET",
                url.as_str(),
                None,
                Vec::new().into(),
                None,
            )
            .await?
            .resource
            .fetch_result
            .into_response()
            .into_lossy_materialized_text_response()
            .await?;
    }

    server.abort();
    let requests = requests.lock().await.clone();
    assert!(
        !requests
            .iter()
            .any(|request| { request_path(request).as_deref() == Some("/app/controlled.html") }),
        "the first navigation must be served without an HTTP request: {requests:?}"
    );
    for (path, expected_cookie) in [
        ("/foreign-after-service-worker", false),
        ("/home-after-service-worker", true),
    ] {
        let request = requests
            .iter()
            .find(|request| request_path(request).as_deref() == Some(path))
            .context("missing post-Service Worker network request")?;
        assert_eq!(
            request_has_header_value(request, "Cookie", "session=literal"),
            expected_cookie,
            "Cookie scope must follow the initial navigation, including when intercepted: {request}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_profile_indexeddb_root_is_page_local_when_default_changes() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let profile_a = TempProfileDir::new("indexeddb-a");
    let profile_b = TempProfileDir::new("indexeddb-b");
    let mut config_a = AppConfig::default();
    config_a.set_profile_dir(Some(profile_a.path.clone()));
    let mut config_b = AppConfig::default();
    config_b.set_profile_dir(Some(profile_b.path.clone()));

    let browser_a = Browser::new(config_a)?;
    let _browser_b = Browser::new(config_b)?;
    let page_url = server.url("/static");
    let origin = Url::parse(&page_url)?.origin().ascii_serialization();
    let mut page = browser_a.fetch(&page_url).await?;

    let result = page
        .evaluate_runtime_expression_with_await_async(
            r#"
new Promise((resolve, reject) => {
  const open = indexedDB.open("app", 1);
  open.onerror = () => reject(open.error);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    open.result.close();
    resolve("ok");
  };
})
"#,
            true,
        )
        .await?;
    assert_eq!(result["value"], "ok", "IndexedDB open failed: {result}");

    drop(page);
    drop(browser_a);
    drop(_browser_b);
    let storage_key = first_party_storage_key_for_url(&Url::parse(&format!("{origin}/"))?);
    assert!(
        indexed_db_origin_exists(&profile_a.path, &storage_key),
        "browser A page should write IndexedDB under browser A profile"
    );
    assert!(
        !indexed_db_origin_exists(&profile_b.path, &storage_key),
        "browser B default root should not receive browser A page writes"
    );

    server.shutdown().await;
    Ok(())
}

async fn wait_for_renderer_owner_state(
    renderer_owner: &RendererOwnerHandle,
    mut ready: impl FnMut(&RendererOwnerHandle) -> bool,
    context: &str,
) {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if ready(renderer_owner) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{context}; final owner state len={}", renderer_owner.len()));
}

async fn wait_for_renderer_owner_page_removed(
    renderer_owner: &RendererOwnerHandle,
    page_id: PageId,
    context: &str,
) {
    wait_for_renderer_owner_state(
        renderer_owner,
        |renderer_owner| renderer_owner.record(page_id).is_none(),
        context,
    )
    .await;
}

async fn assert_unrelated_evaluate_runs_while_wait_command_is_pending(
    page: &mut Page,
    pending_wait: PendingPageCommand,
    marker: &str,
) -> Result<()> {
    let expression = format!("document.body.dataset.{marker} = 'ok'; 'ok'");
    let value = tokio::time::timeout(
        Duration::from_secs(2),
        page.evaluate_runtime_expression_async(&expression),
    )
    .await
    .context("unrelated evaluate timed out behind a pending wait command")??;
    assert_eq!(value["value"], serde_json::json!("ok"));
    drop(pending_wait);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn networkidle_times_out_while_intercepted_fetch_request_is_paused() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let (output_tx, mut output_rx) = crate::renderer_output_transport_channel();
    browser
        .js_runtime
        .set_renderer_output_transport_sender(output_tx);

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.set_fetch_subresource_interception_async(
        SubresourceInterceptionClasses::for_resource_type(SubresourceResourceType::Fetch),
    )
    .await?;
    page.evaluate_runtime_expression_async(
        "fetch('/wait-until-data').then(r => r.text()).then(text => { document.body.setAttribute('data-state', text); }); 'scheduled';",
    )
    .await?;

    let error = page
        .wait_for_network_idle(
            &browser.resource_request_client(),
            Duration::from_millis(100),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("timed out"));
    let _pending = recv_subresource_fetch_pause_for_page(&mut output_rx, &page).await?;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn networkidle_recovers_after_continuing_intercepted_fetch_request() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let (output_tx, mut output_rx) = crate::renderer_output_transport_channel();
    browser
        .js_runtime
        .set_renderer_output_transport_sender(output_tx);

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.set_fetch_subresource_interception_async(
        SubresourceInterceptionClasses::for_resource_type(SubresourceResourceType::Fetch),
    )
    .await?;
    page.evaluate_runtime_expression_async(
        "fetch('/wait-until-data').then(r => r.text()).then(text => { document.body.setAttribute('data-state', text); }); 'scheduled';",
    )
    .await?;

    let pending = recv_subresource_fetch_pause_for_page(&mut output_rx, &page).await?;
    let outcome = page
        .continue_pending_subresource_fetch_async(
            pending.internal_id,
            None,
            None,
            None,
            None,
            false,
            false,
        )
        .await?;
    assert!(matches!(
        outcome,
        PendingSubresourceContinueOutcome::Started
    ));

    page.wait_for_network_idle(&browser.resource_request_client(), Duration::from_secs(2))
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-state=\"settled\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_selector_finds_late_element_via_renderer_wait_loop() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-delayed-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let node = browser
        .wait_for_selector(&mut page, "#late", Duration::from_secs(2))
        .await?;
    assert_eq!(
        query_selector_node_from_live_document(&mut page, "#late")
            .await?
            .map(|node| node.backend_node_id),
        Some(node.backend_node_id)
    );
    assert!(crate::page::is_renderer_backend_node_id(
        node.backend_node_id
    ));
    assert!(page.serialize_html_async().await?.contains("id=\"late\""));
    assert!(page.serialize_html_async().await?.contains("settled"));

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_selector_observes_attribute_mutation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.evaluate_runtime_expression_async(
        "setTimeout(() => { document.body.classList.add('ready'); }, 50); 'scheduled';",
    )
    .await?;

    let node = browser
        .wait_for_selector(&mut page, "body.ready", Duration::from_secs(2))
        .await?;
    assert_eq!(
        query_selector_node_from_live_document(&mut page, "body.ready")
            .await?
            .map(|node| node.backend_node_id),
        Some(node.backend_node_id)
    );
    assert!(crate::page::is_renderer_backend_node_id(
        node.backend_node_id
    ));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("<body class=\"ready\">")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_selector_times_out_for_missing_selector() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let error = browser
        .wait_for_selector(&mut page, "#does-not-exist", Duration::from_millis(150))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("timed out waiting for selector `#does-not-exist`")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_selector_cancellation_restores_entry_for_close() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let canceled = tokio::time::timeout(
        Duration::from_millis(150),
        browser.wait_for_selector(&mut page, "#never-appears", Duration::from_secs(5)),
    )
    .await;
    assert!(
        canceled.is_err(),
        "selector wait should be cancelled by the test timeout"
    );
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after cancelled selector wait should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

// The fixture spends 10 seconds on the main response and 24 on a subresource.
// Waiting on the shared budget leaves the activity pending. A renewed budget
// is long enough to observe the activity completing.
const SHARED_READINESS_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn fetch_deadline_spans_lifecycle_selector_and_script_without_reset() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let deadline = FetchDeadline::new(SHARED_READINESS_TIMEOUT)?;
    let fetched = browser
        .fetch_request_document_allow_http_error_with_wait_until_deadline(
            browser_navigation_request(&server.url("/wait-until-shared-deadline"))?,
            RenderedDomWaitUntil::Load,
            deadline,
            RawDocumentFetchPolicy::Materialize,
        )
        .await?;
    let FetchedDocument::Page(mut page) = fetched else {
        panic!("readiness fixture unexpectedly produced a raw document");
    };
    let page_id = page.renderer_page_id();

    browser
        .wait_for_selector_with_deadline(&mut page, "body", deadline)
        .await?;
    let error = browser
        .wait_for_script_truthy_with_deadline(
            &mut page,
            "document.body.dataset.activity === 'complete'",
            deadline,
        )
        .await
        .unwrap_err();

    assert_eq!(
        error
            .downcast_ref::<FetchReadinessTimeout>()
            .map(|timeout| timeout.phase()),
        Some(FetchTimeoutPhase::WaitingForScript),
        "unexpected deadline error: {error:?}"
    );
    tokio::time::timeout(Duration::from_secs(30), page.close_async()).await??;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "a deadline-cancelled wait must return the Page owner entry for close"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn best_effort_page_readiness_consumes_only_the_remaining_fetch_deadline() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let url = server.url("/wait-until-shared-deadline");

    for wait_until in [
        RenderedDomWaitUntil::NetworkIdle,
        RenderedDomWaitUntil::DomStable,
    ] {
        let deadline = FetchDeadline::new(SHARED_READINESS_TIMEOUT)?;
        let fetched = browser
            .fetch_request_document_allow_http_error_with_wait_until_deadline(
                browser_navigation_request(&url)?,
                wait_until,
                deadline,
                RawDocumentFetchPolicy::Materialize,
            )
            .await?;
        let FetchedDocument::Page(mut page) = fetched else {
            panic!("HTML fixture unexpectedly produced a raw document");
        };
        let page_id = page.renderer_page_id();

        assert!(
            page.serialize_html_async()
                .await?
                .contains("data-activity=\"pending\""),
            "{wait_until:?} must return a usable page before the activity completes"
        );

        // Even a selector that is already present must honor the spent budget.
        let error = browser
            .wait_for_selector_with_deadline(&mut page, "body", deadline)
            .await
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<FetchReadinessTimeout>()
                .map(|timeout| timeout.phase()),
            Some(FetchTimeoutPhase::WaitingForSelector),
            "unexpected exhausted-deadline error: {error:?}"
        );

        tokio::time::timeout(Duration::from_secs(30), page.close_async()).await??;
        assert!(
            renderer_owner.record(page_id).is_none(),
            "best-effort deadline cancellation must return the Page entry for close"
        );
    }

    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn page_fetch_wait_until_apis_do_not_restart_best_effort_timeout() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let url = server.url("/wait-until-shared-deadline");

    for wait_until in [
        RenderedDomWaitUntil::NetworkIdle,
        RenderedDomWaitUntil::DomStable,
    ] {
        let mut page = browser
            .fetch_with_wait_until(&url, wait_until, SHARED_READINESS_TIMEOUT)
            .await?;

        assert!(
            page.serialize_html_async()
                .await?
                .contains("data-activity=\"pending\""),
            "the Page-returning {wait_until:?} API waited for activity beyond the shared deadline"
        );
        page.close_async().await?;
    }

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn best_effort_readiness_does_not_soften_a_base_lifecycle_timeout() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    for wait_until in [
        RenderedDomWaitUntil::NetworkIdle,
        RenderedDomWaitUntil::DomStable,
    ] {
        // No Page exists at 200 ms because the main response itself takes
        // 500 ms. Best effort applies only after the Load/DCL base boundary.
        let started = std::time::Instant::now();
        let error = browser
            .fetch_request_document_allow_http_error_with_wait_until(
                browser_navigation_request(&server.url("/wait-until-slow-static"))?,
                wait_until,
                Duration::from_millis(200),
            )
            .await
            .unwrap_err();

        assert!(
            error
                .chain()
                .any(|cause| cause.to_string().contains("timed out")),
            "unexpected base lifecycle error: {error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "{wait_until:?} incorrectly softened or extended the base lifecycle timeout"
        );
    }

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_selector_wait_allows_unrelated_evaluate_while_pending() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let pending_wait = page.start_page_command(RendererPageCommand::WaitForSelector {
        selector: "#never-appears".to_owned(),
        timeout_ms: 10_000,
        loader: browser.resource_request_client(),
    })?;
    assert_unrelated_evaluate_runs_while_wait_command_is_pending(
        &mut page,
        pending_wait,
        "selectorWaitProbe",
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_selector_reports_invalid_selector_errors() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let error = browser
        .wait_for_selector(&mut page, "div[", Duration::from_secs(2))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("wait_for_selector `div[` failed inside renderer")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_observes_delayed_fetch_state_change() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-delayed-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    browser
        .wait_for_script_truthy(
            &mut page,
            "document.body.getAttribute('data-state') === 'settled'",
            Duration::from_secs(2),
        )
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-state=\"settled\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_advances_slow_runtime_script_started_from_domcontentloaded()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-domcontentloaded-runtime-script-very-slow"),
            RenderedDomWaitUntil::DomContentLoaded,
            Duration::from_secs(5),
        )
        .await?;
    assert!(
        !page
            .serialize_html_async()
            .await?
            .contains("id=\"late-dcl-script-very-slow\"")
    );

    browser
        .wait_for_script_truthy(
            &mut page,
            "document.querySelector('#late-dcl-script-very-slow') !== null",
            Duration::from_secs(7),
        )
        .await?;

    assert!(
        page.serialize_html_async()
            .await?
            .contains("id=\"late-dcl-script-very-slow\"")
    );
    assert!(
        page.serialize_html_async()
            .await?
            .contains(">script-loaded-very-slow<")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_observes_attribute_mutation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.evaluate_runtime_expression_async(
        "setTimeout(() => { document.body.dataset.ready = 'yes'; }, 50); 'scheduled';",
    )
    .await?;

    browser
        .wait_for_script_truthy(
            &mut page,
            "document.body.dataset.ready === 'yes'",
            Duration::from_secs(2),
        )
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-ready=\"yes\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_page_delay_advances_runtime_work() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.evaluate_runtime_expression_async(
        "setTimeout(() => { document.body.dataset.delayReady = 'yes'; }, 50); 'scheduled';",
    )
    .await?;

    browser
        .wait_for_page_delay(&mut page, Duration::from_millis(100))
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-delay-ready=\"yes\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_page_turn_follows_post_load_cookie_reload() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/location-nav/post-load-cookie-reload-challenge"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    browser
        .wait_for_page_delay(&mut page, Duration::from_millis(400))
        .await?;
    let html = page.serialize_html_async().await?;

    assert!(
        html.contains("post-load-cookie-reload=done"),
        "standalone owner left the post-load reload pending: {html}"
    );
    assert!(
        html.contains("data-final-script=\"done\""),
        "observer command ran before the replacement document committed: {html}"
    );
    assert!(
        !html.contains("post-load-cookie-reload=source"),
        "challenge document survived its post-load reload: {html}"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[cfg(feature = "devtools")]
async fn standalone_selector_observes_replacement_document_before_load() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind replacement document commit fixture")?;
    let addr = listener
        .local_addr()
        .context("read replacement document commit fixture address")?;
    let (blocking_script_requested_tx, blocking_script_requested_rx) = oneshot::channel();
    let blocking_script_requested_tx = Arc::new(Mutex::new(Some(blocking_script_requested_tx)));
    let (release_blocking_script_tx, release_blocking_script_rx) = oneshot::channel();
    let release_blocking_script_rx = Arc::new(Mutex::new(Some(release_blocking_script_rx)));
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = match listener.accept().await {
                Ok(connection) => connection,
                Err(_) => break,
            };
            let blocking_script_requested_tx = blocking_script_requested_tx.clone();
            let release_blocking_script_rx = release_blocking_script_rx.clone();
            tokio::spawn(async move {
                let request = match read_http_request_head(&mut stream).await {
                    Ok(request) => request,
                    Err(_) => return,
                };
                let path = request_path(&request).unwrap_or_else(|| "/".to_owned());
                if path == "/replacement-document-blocking.js" {
                    if let Some(requested) = blocking_script_requested_tx.lock().await.take() {
                        let _ = requested.send(());
                    }
                    if let Some(release) = release_blocking_script_rx.lock().await.take() {
                        let _ = release.await;
                    }
                    let body = "document.documentElement.dataset.finalScript = 'done';";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }

                let replacement = request_has_header_containing(
                    &request,
                    "Cookie",
                    "replacement_document_commit=1",
                );
                let (body, document_header) = if replacement {
                    (
                        concat!(
                            "<!doctype html><html><body>",
                            "<main id=\"replacement-target\">replacement</main>",
                            "<script src=\"/replacement-document-blocking.js\"></script>",
                            "</body></html>"
                        ),
                        "replacement",
                    )
                } else {
                    (
                        "<!doctype html><html><body><main id=\"source-target\">source</main></body></html>",
                        "source",
                    )
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nX-Fixture-Document: {document_header}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });

    let browser = Browser::new(AppConfig::default())?;
    let url = format!("http://127.0.0.1:{}/replacement-document", addr.port());
    let mut page = browser
        .fetch_with_wait_until(&url, RenderedDomWaitUntil::Load, Duration::from_secs(5))
        .await?;
    let initial_view = page.handle_for_testing().renderer_page_view_async().await?;
    let pending_selector = page.start_page_command(RendererPageCommand::WaitForSelector {
        selector: "#replacement-target".to_owned(),
        timeout_ms: 5_000,
        loader: browser.resource_request_client(),
    })?;

    page.evaluate_runtime_expression_async(
        "setTimeout(() => { document.cookie = 'replacement_document_commit=1; path=/'; location.reload(); }, 0); 'scheduled';",
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(2), blocking_script_requested_rx)
        .await
        .context("replacement document did not request its parser-blocking script")?
        .context("replacement document fixture dropped the script-request signal")?;

    let selector_completion = tokio::time::timeout(Duration::from_secs(2), pending_selector.wait())
        .await
        .context("selector remained blocked behind replacement load")??;
    assert!(matches!(
        page.finish_page_command(selector_completion),
        crate::renderer::RendererPageReply::DocumentQuerySelectorNode(_)
    ));
    let committed_view = page.handle_for_testing().renderer_page_view_async().await?;
    assert_ne!(committed_view.vm_creation_id, initial_view.vm_creation_id);
    assert!(committed_view.view_generation > initial_view.view_generation);
    assert_eq!(committed_view.page_state.requested_url.as_str(), url);
    assert_eq!(committed_view.page_state.status, 200);
    assert!(
        committed_view
            .page_state
            .headers
            .iter()
            .any(|(name, value)| {
                name.eq_ignore_ascii_case("X-Fixture-Document") && value == b"replacement"
            })
    );

    release_blocking_script_tx
        .send(())
        .map_err(|()| anyhow!("blocking script response was no longer waiting"))?;
    browser
        .wait_for_script_truthy(
            &mut page,
            "document.documentElement.dataset.finalScript === 'done' && document.readyState === 'complete'",
            Duration::from_secs(5),
        )
        .await?;

    page.close_async().await?;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_location_navigation_keeps_entries_added_before_its_request() -> Result<()> {
    let (base_url, server) = spawn_non_document_navigation_server().await?;
    let browser = Browser::new(AppConfig::default())?;

    for (change, added_path) in [
        ("history.pushState(null, '', 'x')", "/x"),
        ("location.hash = 'x'", "/source#x"),
    ] {
        let mut page = browser
            .fetch_with_wait_until(
                &format!("{base_url}/source"),
                RenderedDomWaitUntil::Load,
                Duration::from_secs(5),
            )
            .await?;
        page.evaluate_runtime_expression_async(&format!(
            "location.href = '/late'; {change}; 'requested'"
        ))
        .await?;
        browser
            .wait_for_script_truthy(
                &mut page,
                "location.pathname === '/late'",
                Duration::from_secs(5),
            )
            .await?;

        let entries = page
            .evaluate_runtime_expression_async(
                "JSON.stringify(navigation.entries().map(entry => entry.url.slice(location.origin.length)))",
            )
            .await?;
        assert_eq!(
            entries["value"],
            serde_json::json!(serde_json::to_string(&["/source", added_path, "/late"])?),
            "{change}"
        );

        page.close_async().await?;
    }

    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_no_document_response_keeps_current_document() -> Result<()> {
    let (base_url, server) = spawn_non_document_navigation_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser
        .fetch_with_wait_until(
            &format!("{base_url}/source"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let initial_view = page.handle_for_testing().renderer_page_view_async().await?;

    for path in ["/no-document", "/reset-content"] {
        let expression = format!(
            "location.assign({}); 'requested'",
            serde_json::to_string(path)?
        );
        let value = page.evaluate_runtime_expression_async(&expression).await?;
        assert_eq!(value["value"], serde_json::json!("requested"));
        let settled_view = page.handle_for_testing().renderer_page_view_async().await?;
        assert_eq!(settled_view.vm_creation_id, initial_view.vm_creation_id);
        assert_eq!(
            settled_view.page_state.requested_url,
            initial_view.page_state.requested_url
        );
        assert_eq!(
            page.evaluate_runtime_expression_async("location.href")
                .await?["value"],
            serde_json::json!(initial_view.page_state.requested_url.as_str())
        );
        assert!(
            page.serialize_html_async()
                .await?
                .contains("source-document")
        );
    }

    page.close_async().await?;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_precommit_navigation_failure_keeps_current_document() -> Result<()> {
    let (base_url, server) = spawn_non_document_navigation_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser
        .fetch_with_wait_until(
            &format!("{base_url}/source"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let initial_view = page.handle_for_testing().renderer_page_view_async().await?;
    let unused_listener = TcpListener::bind("127.0.0.1:0").await?;
    let unavailable_url = format!("http://{}/unavailable", unused_listener.local_addr()?);
    drop(unused_listener);
    let expression = format!(
        "location.assign({}); 'requested'",
        serde_json::to_string(&unavailable_url)?
    );

    let error = page
        .evaluate_runtime_expression_async(&expression)
        .await
        .expect_err("connection failure should reject the navigation initiator");
    let message = format!("{error:#}");
    assert!(
        message.contains("Cannot navigate")
            || message.contains("curl request failed")
            || message.contains("connect")
            || message.contains("Connection"),
        "unexpected navigation failure: {message}"
    );
    let settled_view = page.handle_for_testing().renderer_page_view_async().await?;
    assert_eq!(settled_view.vm_creation_id, initial_view.vm_creation_id);
    assert_eq!(
        page.evaluate_runtime_expression_async("location.href")
            .await?["value"],
        serde_json::json!(initial_view.page_state.requested_url.as_str())
    );
    assert!(
        page.serialize_html_async()
            .await?
            .contains("source-document")
    );

    page.close_async().await?;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_download_response_keeps_current_document() -> Result<()> {
    let (base_url, server) = spawn_non_document_navigation_server().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser
        .fetch_with_wait_until(
            &format!("{base_url}/source"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let initial_view = page.handle_for_testing().renderer_page_view_async().await?;

    page.evaluate_runtime_expression_async("location.assign('/download'); 'requested'")
        .await?;
    let settled_view = page.handle_for_testing().renderer_page_view_async().await?;
    assert_eq!(settled_view.vm_creation_id, initial_view.vm_creation_id);
    assert_eq!(
        page.evaluate_runtime_expression_async("location.href")
            .await?["value"],
        serde_json::json!(initial_view.page_state.requested_url.as_str())
    );
    assert!(
        page.serialize_html_async()
            .await?
            .contains("source-document")
    );

    page.evaluate_runtime_expression_async("location.assign('/truncated-download'); 'requested'")
        .await
        .expect_err("a standalone client must consume and check the download body");
    assert_eq!(
        page.handle_for_testing()
            .renderer_page_view_async()
            .await?
            .vm_creation_id,
        initial_view.vm_creation_id
    );

    page.close_async().await?;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_awaits_promise_result() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.evaluate_runtime_expression_async(
        "globalThis.__waitTruthy = new Promise(resolve => setTimeout(() => resolve(true), 50)); 'scheduled';",
    )
    .await?;

    browser
        .wait_for_script_truthy(&mut page, "globalThis.__waitTruthy", Duration::from_secs(2))
        .await?;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_invokes_function_predicate_each_poll() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.evaluate_runtime_expression_async("globalThis.__waitPredicateCalls = 0")
        .await?;
    browser
        .wait_for_script_truthy(
            &mut page,
            "globalThis.__waitPredicateCalls += 1, globalThis.__waitPredicateCalls >= 2",
            Duration::from_secs(2),
        )
        .await?;
    let expression_calls = page
        .evaluate_runtime_expression_async("globalThis.__waitPredicateCalls")
        .await?["value"]
        .as_f64()
        .expect("expression call count should be numeric");
    assert!(
        expression_calls >= 2.0,
        "comma expression changed meaning inside the predicate wrapper: {expression_calls}"
    );

    page.evaluate_runtime_expression_async("globalThis.__waitPredicateCalls = 0")
        .await?;
    browser
        .wait_for_script_truthy(
            &mut page,
            "() => ++globalThis.__waitPredicateCalls >= 2",
            Duration::from_secs(2),
        )
        .await?;

    let calls = page
        .evaluate_runtime_expression_async("globalThis.__waitPredicateCalls")
        .await?["value"]
        .as_f64()
        .expect("predicate call count should be numeric");
    assert!(calls >= 2.0, "function predicate was not polled: {calls}");

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_wakes_after_async_wasm_compile_tasks() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    page.evaluate_runtime_expression_async(
        r#"
        globalThis.__wasmCompileDone = false;
        (async () => {
          const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
          for (let index = 0; index < 5; index += 1) {
            await WebAssembly.compile(bytes);
          }
          globalThis.__wasmCompileDone = true;
        })();
        "scheduled";
        "#,
    )
    .await?;

    browser
        .wait_for_script_truthy(
            &mut page,
            "globalThis.__wasmCompileDone === true",
            Duration::from_millis(300),
        )
        .await?;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_times_out_for_false_expression_and_function_predicate() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    for predicate in ["false", "() => false", "async () => false"] {
        let error = browser
            .wait_for_script_truthy(&mut page, predicate, Duration::from_millis(150))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("timed out waiting for script to become truthy"),
            "unexpected error for `{predicate}`: {error:#}"
        );
    }

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_cancellation_restores_entry_for_close() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let canceled = tokio::time::timeout(
        Duration::from_millis(150),
        browser.wait_for_script_truthy(&mut page, "false", Duration::from_secs(5)),
    )
    .await;
    assert!(
        canceled.is_err(),
        "script truthy wait should be cancelled by the test timeout"
    );
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after cancelled script-truthy wait should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_script_truthy_reports_invalid_expression_errors() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let error = browser
        .wait_for_script_truthy(&mut page, "(() => {", Duration::from_secs(2))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("wait_for_script_truthy `(() => {` failed inside renderer")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_script_truthy_wait_allows_unrelated_evaluate_while_pending() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let pending_wait = page.start_page_command(RendererPageCommand::WaitForScriptTruthy {
        expression: "false".to_owned(),
        timeout_ms: 10_000,
        loader: browser.resource_request_client(),
    })?;
    assert_unrelated_evaluate_runs_while_wait_command_is_pending(
        &mut page,
        pending_wait,
        "scriptTruthyWaitProbe",
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_network_idle_waits_for_delayed_fetch_completion() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-delayed-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    browser
        .wait_for_page_network_idle(&mut page, Duration::from_secs(2))
        .await?;
    assert!(page.serialize_html_async().await?.contains("id=\"late\""));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-state=\"settled\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_subresource_response_wait_allows_unrelated_evaluate_while_pending() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let pending_wait =
        page.start_page_command(RendererPageCommand::WaitForSubresourceResponse {
            criteria: SubresourceResponseWaitCriteria {
                url_contains: Some("/never-matches-this-response".to_owned()),
                ..SubresourceResponseWaitCriteria::default()
            },
            timeout_ms: 10_000,
            loader: browser.resource_request_client(),
        })?;
    assert_unrelated_evaluate_runs_while_wait_command_is_pending(
        &mut page,
        pending_wait,
        "subresourceResponseWaitProbe",
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;

    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn location_navigation_yields_the_renderer_before_response_headers() -> Result<()> {
    check_location_navigation_progress(&Browser::new(AppConfig::default())?).await
}

#[cfg(feature = "molio")]
#[tokio::test]
async fn viewport_location_navigation_yields_the_renderer_before_response_headers() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let _actions = browser.subscribe_viewport_actions();
    check_location_navigation_progress(&browser).await
}

async fn check_location_navigation_progress(browser: &Browser) -> Result<()> {
    let mut other = browser.fetch("data:text/html,<title>Other</title>").await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/slow", listener.local_addr()?);
    for timer in [false, true] {
        let mut page = browser
            .fetch("data:text/html,<title>Source</title>")
            .await?;
        let pending = if timer {
            page.start_evaluate_runtime_expression_without_navigation_follow(
                &format!("setTimeout(() => location.assign('{url}'), 0); 42"),
                false,
            )?
        } else {
            page.start_evaluate_runtime_expression(&format!("location.assign('{url}'); 42"), false)?
        };
        let mut socket = accept_location_request(&listener, "/slow").await?;
        // The server cannot reply until another Page on the same renderer has made progress.
        let value = tokio::time::timeout(
            Duration::from_secs(5),
            other.evaluate_runtime_expression_async("document.title"),
        )
        .await
        .context("a navigation on another Page blocked the renderer")??;
        assert_eq!(value["value"], "Other");
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<title>Loaded</title>").await?;
        socket.shutdown().await?;
        let completion = tokio::time::timeout(Duration::from_secs(5), pending.wait()).await??;
        assert_eq!(
            page.finish_evaluate_runtime_expression(completion)?["value"],
            42
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while page
                .evaluate_runtime_expression_async("document.title")
                .await?["value"]
                != "Loaded"
            {
                tokio::task::yield_now().await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
    Ok(())
}

async fn accept_location_request(
    listener: &TcpListener,
    expected: &str,
) -> Result<tokio::net::TcpStream> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut socket, _) = listener.accept().await?;
        assert_eq!(
            request_path(&read_http_request_head(&mut socket).await?).as_deref(),
            Some(expected)
        );
        Ok(socket)
    })
    .await?
}

#[tokio::test]
async fn creation_follows_load_handler_navigation_without_blocking_a_sibling() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let mut sibling = browser.fetch("data:text/html,<title>Other</title>").await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let target = format!("http://{}/destination", listener.local_addr()?);
    let source = format!(
        "data:text/html,<title>Source</title><script>onload = () => location.assign('{target}')</script>"
    );
    let creation =
        browser.fetch_with_wait_until(&source, RenderedDomWaitUntil::Load, Duration::from_secs(10));
    let serve = async {
        let mut document = accept_location_request(&listener, "/destination").await?;
        assert_eq!(
            sibling
                .evaluate_runtime_expression_async("document.title")
                .await?["value"],
            "Other"
        );
        document.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<script src='/blocking.js'></script>").await?;
        document.shutdown().await?;
        let mut script = accept_location_request(&listener, "/blocking.js").await?;
        assert_eq!(
            sibling.evaluate_runtime_expression_async("6 * 7").await?["value"],
            42
        );
        script.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nConnection: close\r\n\r\ndocument.title = 'Loaded'").await?;
        script.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    let (mut page, ()) = tokio::time::timeout(Duration::from_secs(12), async {
        tokio::try_join!(creation, serve)
    })
    .await??;
    assert_eq!(
        page.evaluate_runtime_expression_async("document.title")
            .await?["value"],
        "Loaded"
    );
    Ok(())
}

#[tokio::test]
async fn superseding_and_stopping_navigation_settle_each_evaluation_once() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser
        .fetch("data:text/html,<title>Source</title>")
        .await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let first = page.start_evaluate_runtime_expression(
        &format!("location.assign('{origin}/first'); 41"),
        false,
    )?;
    let mut first_request = accept_location_request(&listener, "/first").await?;
    let second = page.start_evaluate_runtime_expression(
        &format!("location.assign('{origin}/second'); 42"),
        false,
    )?;
    let mut second_request = accept_location_request(&listener, "/second").await?;
    // The superseded caller should be independent of the second response.
    tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(
            page.finish_evaluate_runtime_expression(first.wait().await?)?["value"],
            41
        );
        assert_eq!(first_request.read(&mut [0]).await?, 0);
        page.stop_document_lifecycle_async().await?;
        assert_eq!(
            page.finish_evaluate_runtime_expression(second.wait().await?)?["value"],
            42
        );
        assert_eq!(second_request.read(&mut [0]).await?, 0);
        assert_eq!(
            page.evaluate_runtime_expression_async("document.title")
                .await?["value"],
            "Source"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn releasing_an_evaluation_observer_keeps_the_navigation_alive() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser
        .fetch("data:text/html,<title>Source</title>")
        .await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let pending = page.start_evaluate_runtime_expression(
        &format!(
            "location.assign('http://{}/detached'); 42",
            listener.local_addr()?
        ),
        false,
    )?;
    let mut request = accept_location_request(&listener, "/detached").await?;
    drop(pending);
    tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(page.evaluate_runtime_expression_async("document.title").await?["value"], "Source");
        request.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<title>Detached</title>").await?;
        request.shutdown().await?;
        browser.wait_for_script_truthy(&mut page, "document.title === 'Detached'", Duration::from_secs(5)).await?;
        Ok::<_, anyhow::Error>(())
    }).await?
}

async fn spawn_gated_async_response_server() -> Result<(String, Arc<Notify>, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let release = Arc::new(Notify::new());
    let server_release = release.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let release = server_release.clone();
            tokio::spawn(async move {
                let Ok(request) = read_http_request_head(&mut stream).await else {
                    return;
                };
                let (content_type, body) =
                    if request_path(&request).as_deref() == Some("/wait-until-slow-data") {
                        release.notified().await;
                        ("text/plain", "settled-slow")
                    } else {
                        ("text/html", "<!doctype html><html><body>ok</body></html>")
                    };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok((url, release, server))
}

#[tokio::test(flavor = "multi_thread")]
async fn window_fetch_returns_before_slow_network_response() -> Result<()> {
    let (url, release_response, server) = spawn_gated_async_response_server().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &format!("{url}/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let value = tokio::time::timeout(
        Duration::from_secs(2),
        page.evaluate_runtime_expression_async(
            "fetch('/wait-until-slow-data').then(r => r.text()).then(text => { document.body.setAttribute('data-fetch-state', text); }); document.body.setAttribute('data-fetch-returned', '1'); 'returned';",
        ),
    )
    .await
    .inspect_err(|_| release_response.notify_one())
    .context("fetch() must return while its network response is gated")??;
    assert_eq!(value["value"], serde_json::json!("returned"));
    let before_response = page.serialize_html_async().await?;
    assert!(before_response.contains("data-fetch-returned=\"1\""));
    assert!(!before_response.contains("data-fetch-state="));

    release_response.notify_one();
    browser
        .wait_for_page_network_idle(&mut page, Duration::from_secs(2))
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-fetch-state=\"settled-slow\"")
    );

    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn async_xhr_send_returns_before_slow_network_response() -> Result<()> {
    let (url, release_response, server) = spawn_gated_async_response_server().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &format!("{url}/static"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let value = tokio::time::timeout(
        Duration::from_secs(2),
        page.evaluate_runtime_expression_async(
            "const xhr = new XMLHttpRequest(); xhr.open('GET', '/wait-until-slow-data'); xhr.onload = () => { document.body.setAttribute('data-xhr-state', xhr.responseText); }; xhr.send(); document.body.setAttribute('data-xhr-returned', '1'); 'returned';",
        ),
    )
    .await
    .inspect_err(|_| release_response.notify_one())
    .context("async XMLHttpRequest.send() must return while its response is gated")??;
    assert_eq!(value["value"], serde_json::json!("returned"));
    let before_response = page.serialize_html_async().await?;
    assert!(before_response.contains("data-xhr-returned=\"1\""));
    assert!(!before_response.contains("data-xhr-state="));

    release_response.notify_one();
    browser
        .wait_for_page_network_idle(&mut page, Duration::from_secs(2))
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-xhr-state=\"settled-slow\"")
    );
    // Rust callers can first choose a body matcher after the XHR has finished.
    browser
        .wait_for_subresource_response(
            &mut page,
            SubresourceResponseWaitCriteria {
                url_contains: Some("/wait-until-slow-data".to_owned()),
                body_contains: Some("settled-slow".to_owned()),
                ..Default::default()
            },
            Duration::from_secs(2),
        )
        .await?;

    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_network_idle_times_out_on_interval_fetch_page() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    let error = browser
        .wait_for_page_network_idle(&mut page, Duration::from_millis(700))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("timed out waiting for networkidle")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_networkidle_timeout_restores_entry_for_close() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let error = browser
        .wait_for_page_network_idle(&mut page, Duration::from_millis(700))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("timed out waiting for networkidle")
    );
    assert!(
        renderer_owner.record(page_id).is_some(),
        "networkidle timeout should restore the owner-local page entry"
    );

    page.close_async().await?;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after networkidle timeout should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_networkidle_cancellation_restores_entry_for_close() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let canceled = tokio::time::timeout(
        Duration::from_millis(150),
        browser.wait_for_page_network_idle(&mut page, Duration::from_secs(5)),
    )
    .await;
    assert!(
        canceled.is_err(),
        "networkidle wait should be cancelled by the test timeout"
    );
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after cancelled networkidle wait should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_networkidle_cancellation_allows_detached_drop_cleanup() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let canceled = tokio::time::timeout(
        Duration::from_millis(150),
        browser.wait_for_page_network_idle(&mut page, Duration::from_secs(5)),
    )
    .await;
    assert!(
        canceled.is_err(),
        "networkidle wait should be cancelled by the test timeout"
    );

    drop(page);
    wait_for_renderer_owner_page_removed(
        &renderer_owner,
        page_id,
        "dropping page after cancelled networkidle wait should eventually remove the owner entry",
    )
    .await;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "detached drop cleanup after cancelled networkidle wait should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_domstable_timeout_restores_entry_for_close() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-dom-mutation"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let error = browser
        .wait_for_page_dom_stable(&mut page, Duration::from_millis(700))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("timed out waiting for domstable")
    );
    assert!(
        renderer_owner.record(page_id).is_some(),
        "domstable timeout should restore the owner-local page entry"
    );

    page.close_async().await?;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after domstable timeout should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_domstable_cancellation_restores_entry_for_close() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-dom-mutation"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let canceled = tokio::time::timeout(
        Duration::from_millis(150),
        browser.wait_for_page_dom_stable(&mut page, Duration::from_secs(5)),
    )
    .await;
    assert!(
        canceled.is_err(),
        "domstable wait should be cancelled by the test timeout"
    );
    tokio::time::timeout(Duration::from_secs(3), page.close_async()).await??;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after cancelled domstable wait should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_domstable_wait_parks_entry_while_pending() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-interval-dom-mutation"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;
    let page_id = page.renderer_page_id();

    let mut wait_future =
        Box::pin(browser.wait_for_page_dom_stable(&mut page, Duration::from_secs(5)));
    tokio::select! {
        result = &mut wait_future => panic!("domstable unexpectedly completed before the interval page became stable: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(150)) => {}
    }

    wait_for_renderer_owner_state(
        &renderer_owner,
        |renderer_owner| renderer_owner.record(page_id).is_some(),
        "pending domstable wait should park the page entry back in the owner store",
    )
    .await;

    drop(wait_future);
    tokio::time::timeout(Duration::from_secs(1), page.close_async()).await??;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after cancelled parked domstable wait should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_network_idle_resets_quiet_window_when_new_fetch_starts() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch_with_wait_until(
            &server.url("/wait-until-staggered-fetch"),
            RenderedDomWaitUntil::Load,
            Duration::from_secs(5),
        )
        .await?;

    browser
        .wait_for_page_network_idle(&mut page, Duration::from_secs(2))
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-first=\"settled\"")
    );
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-second=\"settled-second\"")
    );
    assert!(
        page.serialize_html_async()
            .await?
            .contains("id=\"late-second\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_registers_page_in_renderer_registry_until_page_is_dropped() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    assert_eq!(renderer_owner.len(), 0);

    let page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let record = renderer_owner
        .record(page_id)
        .expect("page should be registered");
    assert_eq!(record.requested_url, server.url("/static").parse()?);
    assert_eq!(record.final_url, page.final_url().clone());
    assert_eq!(record.status, 200);
    assert_eq!(renderer_owner.len(), 1);

    drop(page);
    wait_for_renderer_owner_page_removed(
        &renderer_owner,
        page_id,
        "dropping page should eventually remove the renderer owner entry",
    )
    .await;
    assert!(renderer_owner.record(page_id).is_none());
    assert_eq!(renderer_owner.len(), 0);

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_registers_page_in_renderer_registry_until_page_is_closed_async() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    assert_eq!(renderer_owner.len(), 0);

    let page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    assert!(
        renderer_owner.record(page_id).is_some(),
        "page should be registered before explicit close"
    );
    assert_eq!(renderer_owner.len(), 1);

    page.close_async().await?;

    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit async close should remove the owner entry immediately"
    );
    assert_eq!(renderer_owner.len(), 0);

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_http_errors_only_replace_empty_documents_and_invalid_downloads() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"><title>Missing</title></svg>"#;
    for (path, mime, body, expected_error) in [
        ("/empty", "image/svg+xml", Some(""), Some("HTTP ERROR 404")),
        ("/source", "image/svg+xml", Some(svg), None),
        (
            "/invalid",
            "application/octet-stream",
            None,
            Some("net::ERR_INVALID_RESPONSE"),
        ),
    ] {
        let url = format!("http://{}{path}", listener.local_addr()?);
        let mut page = browser
            .fetch("data:text/html,<title>Source</title>")
            .await?;
        let pending = page
            .start_evaluate_runtime_expression(&format!("location.assign('{url}'); 42"), false)?;
        let mut socket = accept_location_request(&listener, path).await?;
        if path == "/invalid" {
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /failed-download\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            socket.shutdown().await?;
            socket = accept_location_request(&listener, "/failed-download").await?;
        }
        // Withhold the invalid download body and leave its connection open.
        // Its headers alone determine the error document.
        let response = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.map_or(64, str::len),
            body.unwrap_or_default(),
        );
        socket.write_all(response.as_bytes()).await?;
        let completion = tokio::time::timeout(Duration::from_secs(5), pending.wait()).await??;
        page.finish_evaluate_runtime_expression(completion)?;
        if path == "/invalid" {
            assert!(page.navigation_redirected());
            assert_eq!(page.navigation_redirect_count(), 1);
            assert_eq!(
                page.navigation_redirect_chain()[0].to_url.path(),
                "/failed-download"
            );
        }
        if let Some(error) = expected_error {
            assert_eq!(
                page.final_url().as_str(),
                moli_page_types::navigation::NETWORK_ERROR_PAGE_URL
            );
            let text = page
                .evaluate_runtime_expression_async("document.body.textContent")
                .await?;
            assert!(
                text["value"].as_str().is_some_and(|s| s.contains(error)),
                "{text}"
            );
        } else {
            assert_eq!(page.final_url().as_str(), url);
            assert_eq!(
                page.evaluate_runtime_expression_async(
                    "document.contentType + ':' + document.documentElement.localName"
                )
                .await?["value"],
                "image/svg+xml:svg"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn standalone_cancelled_download_does_not_wait_for_the_body() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/cancel", listener.local_addr()?);
    let mut page = browser
        .fetch("data:text/html,<title>Source</title>")
        .await?;
    let pending =
        page.start_evaluate_runtime_expression(&format!("location.assign('{url}'); 42"), false)?;
    let mut socket = accept_location_request(&listener, "/cancel").await?;
    socket.write_all(b"HTTP/1.1 205 Reset Content\r\nContent-Disposition: attachment\r\nContent-Length: 64\r\nConnection: close\r\n\r\n").await?;
    let completion = tokio::time::timeout(Duration::from_secs(5), pending.wait()).await??;
    page.finish_evaluate_runtime_expression(completion)?;
    assert_eq!(
        page.evaluate_runtime_expression_async("document.title")
            .await?["value"],
        "Source"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_data_image_navigation_wraps_png_and_parses_svg() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M/wHwAF/gL+3MxZ5wAAAABJRU5ErkJggg==";
    let svg = "data:image/svg+xml,%3Csvg%20xmlns=%22http://www.w3.org/2000/svg%22/%3E";
    let mut page = browser
        .fetch("data:text/html,<title>Source</title>")
        .await?;
    page.evaluate_runtime_expression_async(&format!("location.assign('{png}')"))
        .await?;
    assert_eq!(page.final_url().as_str(), png);
    assert_eq!(
        page.evaluate_runtime_expression_async("document.querySelector('img').getAttribute('src')")
            .await?["value"],
        png
    );
    page.evaluate_runtime_expression_async(&format!("location.assign('{svg}')"))
        .await?;
    assert_eq!(page.final_url().as_str(), svg);
    assert_eq!(
        page.evaluate_runtime_expression_async(
            "document.contentType + ':' + document.documentElement.localName"
        )
        .await?["value"],
        "image/svg+xml:svg"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn svg_is_raw_for_document_fetch_and_xml_for_location_navigation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let svg = server.url("/assets/parser-image-fetch-policy.svg");
    let fetched = browser
        .fetch_request_document_allow_http_error(browser_navigation_request(&svg)?)
        .await?;
    assert!(matches!(fetched, FetchedDocument::Raw(_)));

    let mut page = browser.fetch(&server.url("/static")).await?;
    page.evaluate_runtime_expression_with_await_async(&format!("location.assign('{svg}')"), false)
        .await?;
    assert_eq!(page.final_url().as_str(), svg);
    assert_eq!(
        page.evaluate_runtime_expression_async(
            "document.contentType + ':' + document.documentElement.localName"
        )
        .await?["value"],
        "image/svg+xml:svg"
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn location_navigation_keeps_same_renderer_page_id() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let page = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;
    let page_id = page.renderer_page_id();
    let record = renderer_owner
        .record(page_id)
        .expect("page should remain registered");

    assert_eq!(page.final_url().path(), "/location-nav/target");
    assert_eq!(page.final_url().query(), Some("from=assign"));
    assert_eq!(record.final_url, page.final_url().clone());
    assert_eq!(record.requested_url, page.requested_url().clone());

    drop(page);
    wait_for_renderer_owner_page_removed(
        &renderer_owner,
        page_id,
        "dropping navigated page should eventually remove the renderer owner entry",
    )
    .await;
    assert!(renderer_owner.record(page_id).is_none());

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn location_navigation_refreshes_owner_vm_incarnation_for_dispatch() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;

    assert_eq!(page.final_url().path(), "/location-nav/target");
    assert_eq!(
        page.evaluate_runtime_expression_async("location.pathname")
            .await?,
        serde_json::json!({"type": "string", "value": "/location-nav/target"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_create_page_command_produces_page() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let request = browser_navigation_request(&server.url("/static"))?;
    let requested_url = request.url.clone();
    let response = browser.resource_request_client().fetch(request).await?;
    let (response_head, response_body) = response.into_text_parts();
    let create_page_request = renderer_owner.build_create_html_page_request(
        requested_url.clone(),
        None,
        false,
        0,
        response_head.status,
        response_head.headers,
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        response_head.final_url,
        response_body,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    assert_eq!(
        renderer_owner.len(),
        1,
        "owner create-page should register the page before the reply is consumed"
    );
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    assert_eq!(page.requested_url(), &requested_url);
    assert_eq!(page.status(), 200);
    assert_eq!(page.final_url().path(), "/static");
    let creation_artifacts = page
        .take_page_creation_artifacts()
        .expect("directly materialized page should retain creation artifacts");
    assert_eq!(
        creation_artifacts.active_document.page_id.as_u64(),
        page.page_id()
    );
    assert!(creation_artifacts.lifecycle_snapshot.load.is_some());
    assert!(page.take_page_creation_artifacts().is_none());

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_common_page_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let request = browser_navigation_request(&server.url("/static"))?;
    let requested_url = request.url.clone();
    let response = browser.resource_request_client().fetch(request).await?;
    let (response_head, response_body) = response.into_text_parts();
    let create_page_request = renderer_owner.build_create_html_page_request(
        requested_url,
        None,
        false,
        0,
        response_head.status,
        response_head.headers,
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        response_head.final_url,
        response_body,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    assert_eq!(
        page.evaluate_runtime_expression_async("1 + 2").await?,
        serde_json::json!({"type": "number", "value": 3, "description": "3"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn page_runtime_evaluation_can_return_json_compatible_objects_by_value() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser.fetch(&server.url("/static")).await?;

    let by_value = page
        .evaluate_runtime_expression_by_value_async("({ title: 'Moli', count: 2 })")
        .await?;
    assert_eq!(
        by_value["value"],
        serde_json::json!({ "title": "Moli", "count": 2 })
    );

    let by_reference = page
        .evaluate_runtime_expression_async("({ title: 'Moli' })")
        .await?;
    assert!(by_reference.get("objectId").is_some());
    assert!(by_reference.get("value").is_none());

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn by_value_evaluation_preserves_the_result_across_load_handler_navigations() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser.fetch(&server.url("/static")).await?;
    let result = page
        .evaluate_runtime_expression_by_value_async(
            r#"Promise.resolve().then(() => {
                location.assign('/location-nav/load-chain?remaining=2');
                return {source: document.querySelector('main').textContent};
            })"#,
        )
        .await?;

    assert_eq!(
        result["value"],
        serde_json::json!({"source": "fixture static"})
    );
    assert_eq!(
        page.final_url().as_str(),
        server.url("/location-nav/target?from=load-chain")
    );
    assert!(
        page.serialize_html_async()
            .await?
            .contains("location-target=load-chain")
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn async_page_command_snapshot_follow_can_adopt_pending_location_navigation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser.fetch(&server.url("/static")).await?;
    let _ = page
        .evaluate_runtime_expression_with_await_async(
            "location.assign('/location-nav/target?from=async-eval')",
            false,
        )
        .await?;

    assert_eq!(page.final_url().path(), "/location-nav/target");
    assert_eq!(page.final_url().query(), Some("from=async-eval"));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("location-target=async-eval")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn async_page_command_snapshot_follows_chained_location_navigation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser.fetch(&server.url("/static")).await?;
    let _ = page
        .evaluate_runtime_expression_with_await_async(
            "location.assign('/location-nav/chain-source')",
            false,
        )
        .await?;

    assert_eq!(page.final_url().path(), "/location-nav/target");
    assert_eq!(page.final_url().query(), Some("from=chain-mid"));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("location-target=chain-mid")
    );
    assert!(!page.serialize_html_async().await?.contains("chain-source"));
    assert!(
        !page
            .serialize_html_async()
            .await?
            .contains("<main id=\"mid\">chain-mid</main>")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn async_page_command_snapshot_rejects_chained_location_navigation_loop() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let error = match page
        .evaluate_runtime_expression_with_await_async(
            "location.assign('/location-nav/loop-a')",
            false,
        )
        .await
    {
        Ok(_) => panic!("location navigation loop should fail"),
        Err(error) => error,
    };
    let error_message = format!("{error:#}");
    assert!(
        error_message.contains("too many chained location navigations"),
        "unexpected error: {error:#}"
    );
    assert!(
        renderer_owner.record(page_id).is_some(),
        "failed navigation follow should restore the owner-local page entry"
    );

    page.close_async().await?;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after failed navigation follow should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

// One deadline covers all 32 document loads needed to reach the navigation
// limit. Use the same budget as the location loop tests in tests/fetch.rs.
const LOCATION_NAVIGATION_LOOP_TIMEOUT: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread")]
async fn live_page_networkidle_rejects_chained_location_navigation_loop_and_restores_entry()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let _ = page
        .evaluate_runtime_expression_with_await_async(
            "setTimeout(() => location.assign('/location-nav/loop-a'), 0)",
            false,
        )
        .await?;
    let error = match browser
        .wait_for_page_network_idle(&mut page, LOCATION_NAVIGATION_LOOP_TIMEOUT)
        .await
    {
        Ok(_) => panic!("location navigation loop should fail during live networkidle wait"),
        Err(error) => error,
    };
    let error_message = format!("{error:#}");
    assert!(
        error_message.contains("too many chained location navigations"),
        "unexpected error: {error:#}"
    );
    assert!(
        renderer_owner.record(page_id).is_some(),
        "failed live networkidle navigation follow should restore the owner-local page entry"
    );

    page.close_async().await?;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after failed live networkidle follow should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_networkidle_follows_chained_location_navigation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser.fetch(&server.url("/static")).await?;
    let _ = page
        .evaluate_runtime_expression_with_await_async(
            "setTimeout(() => location.assign('/location-nav/chain-source'), 0)",
            false,
        )
        .await?;
    browser
        .wait_for_page_network_idle(&mut page, Duration::from_secs(5))
        .await?;

    assert_eq!(page.final_url().path(), "/location-nav/target");
    assert_eq!(page.final_url().query(), Some("from=chain-mid"));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("location-target=chain-mid")
    );
    assert!(!page.serialize_html_async().await?.contains("chain-source"));
    assert!(
        !page
            .serialize_html_async()
            .await?
            .contains("<main id=\"mid\">chain-mid</main>")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_domstable_rejects_chained_location_navigation_loop_and_restores_entry()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let _ = page
        .evaluate_runtime_expression_with_await_async(
            "setTimeout(() => location.assign('/location-nav/loop-a'), 0)",
            false,
        )
        .await?;
    let error = match browser
        .wait_for_page_dom_stable(&mut page, LOCATION_NAVIGATION_LOOP_TIMEOUT)
        .await
    {
        Ok(_) => panic!("location navigation loop should fail during live domstable wait"),
        Err(error) => error,
    };
    let error_message = format!("{error:#}");
    assert!(
        error_message.contains("too many chained location navigations"),
        "unexpected error: {error:#}"
    );
    assert!(
        renderer_owner.record(page_id).is_some(),
        "failed live domstable navigation follow should restore the owner-local page entry"
    );

    page.close_async().await?;
    assert!(
        renderer_owner.record(page_id).is_none(),
        "explicit close after failed live domstable follow should remove the page entry"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_domstable_follows_chained_location_navigation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser.fetch(&server.url("/static")).await?;
    let _ = page
        .evaluate_runtime_expression_with_await_async(
            "setTimeout(() => location.assign('/location-nav/chain-source'), 0)",
            false,
        )
        .await?;
    browser
        .wait_for_page_dom_stable(&mut page, Duration::from_secs(5))
        .await?;

    assert_eq!(page.final_url().path(), "/location-nav/target");
    assert_eq!(page.final_url().query(), Some("from=chain-mid"));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("location-target=chain-mid")
    );
    assert!(!page.serialize_html_async().await?.contains("chain-source"));
    assert!(
        !page
            .serialize_html_async()
            .await?
            .contains("<main id=\"mid\">chain-mid</main>")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_tracks_page_command_epoch_progress() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();

    assert_eq!(
        renderer_owner.command_epoch(page_id),
        Some(0),
        "freshly adopted pages should start with command epoch 0"
    );

    let _ = page.evaluate_runtime_expression_async("1 + 2").await?;
    assert_eq!(
        renderer_owner.command_epoch(page_id),
        Some(1),
        "first page command should advance owner-side command epoch"
    );

    let _ = page.runtime_enable_events_async().await?;
    assert_eq!(
        renderer_owner.command_epoch(page_id),
        Some(2),
        "subsequent page commands should keep advancing owner-side command epoch"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn page_html_serializes_on_demand_from_renderer_owner() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser.fetch(&server.url("/static")).await?;

    let initial_html = page.serialize_html_async().await?;
    assert!(initial_html.contains("<html"));

    let _ = page
        .evaluate_runtime_expression_async(
            "document.body.innerHTML = '<main id=\"owner-slot-state\">updated</main>'; true",
        )
        .await?;

    let updated_html = page.serialize_html_async().await?;
    assert!(updated_html.contains("owner-slot-state"));
    assert!(updated_html.contains("updated"));

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_reuses_shared_local_host_for_pages_on_same_owner() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let page_a = browser.fetch(&server.url("/static")).await?;
    let page_b = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;

    let handle_a = page_a.handle_for_testing();
    let handle_b = page_b.handle_for_testing();

    assert!(
        handle_a.shares_local_host(&handle_b),
        "pages created by the same renderer owner on the same thread should share one local host"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_does_not_share_local_host_across_owners() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser_a = Browser::new(AppConfig::default())?;
    let browser_b = Browser::new(AppConfig::default())?;

    let page_a = browser_a.fetch(&server.url("/static")).await?;
    let page_b = browser_b
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;

    let handle_a = page_a.handle_for_testing();
    let handle_b = page_b.handle_for_testing();

    assert!(
        !handle_a.shares_local_host(&handle_b),
        "pages created by different renderer owners should not share one local host"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_can_create_isolated_world_on_older_page_after_second_page_exists()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page_a = browser.fetch(&server.url("/static")).await?;
    let _page_b = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;

    let world_id = page_a
        .create_isolated_world_async("reactivated-world", false)
        .await?;
    assert!(
        page_a
            .has_isolated_execution_context_id_async(world_id)
            .await?
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_can_evaluate_on_older_page_after_second_page_exists() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page_a = browser.fetch(&server.url("/static")).await?;
    let _page_b = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;

    assert_eq!(
        page_a.evaluate_runtime_expression_async("1 + 1").await?,
        serde_json::json!({"type": "number", "value": 2, "description": "2"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_page_only_removes_its_entry_from_shared_local_host() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let page_a = browser.fetch(&server.url("/static")).await?;
    let page_b = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;

    let page_a_id = page_a.renderer_page_id();
    let page_b_id = page_b.renderer_page_id();

    assert_eq!(renderer_owner.len(), 2);

    drop(page_a);

    wait_for_renderer_owner_state(
        &renderer_owner,
        |renderer_owner| {
            renderer_owner.record(page_a_id).is_none()
                && renderer_owner.record(page_b_id).is_some()
                && renderer_owner.len() == 1
        },
        "dropping one shared-host page should eventually remove only that page entry",
    )
    .await;
    assert!(
        renderer_owner.record(page_a_id).is_none(),
        "dropping one page should remove its owner entry"
    );
    assert!(
        renderer_owner.record(page_b_id).is_some(),
        "dropping one shared-host page should keep the other page registered"
    );
    assert_eq!(renderer_owner.len(), 1);

    drop(page_b);
    wait_for_renderer_owner_state(
        &renderer_owner,
        |renderer_owner| renderer_owner.is_empty(),
        "dropping the last shared-host page should eventually empty the renderer owner table",
    )
    .await;
    assert_eq!(renderer_owner.len(), 0);

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_recreates_local_host_after_last_page_drops() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let page_a = browser.fetch(&server.url("/static")).await?;
    let host_instance_a = page_a
        .handle_for_testing()
        .host_instance_key_async()
        .await?;
    drop(page_a);
    wait_for_renderer_owner_state(
        &browser.js_runtime.renderer_owner_handle(),
        |renderer_owner| renderer_owner.is_empty(),
        "dropping the last page should eventually release the current renderer owner host",
    )
    .await;

    let page_b = browser
        .fetch(&server.url("/location-nav/assign-source"))
        .await?;
    let host_instance_b = page_b
        .handle_for_testing()
        .host_instance_key_async()
        .await?;

    assert_ne!(
        host_instance_a, host_instance_b,
        "dropping the last page should let the local runtime recreate a fresh host instance"
    );

    drop(page_b);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn aborting_async_page_command_restores_local_host_entry() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let loader = browser.resource_request_client();
    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    {
        let future = page.wait_for_script_truthy(&loader, "false", Duration::from_millis(100));
        tokio::pin!(future);
        tokio::select! {
            result = &mut future => panic!("wait_for_script_truthy unexpectedly completed early: {result:?}"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
        }
    }

    assert!(
        renderer_owner.record(page_id).is_some(),
        "dropping an in-flight async page command should restore the page entry into the shared local host"
    );
    let value = page.evaluate_runtime_expression_async("1 + 1").await?;
    assert_eq!(value["value"], 2);

    drop(page);
    server.shutdown().await;
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn panicking_async_page_command_restores_local_host_entry() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let error = page
        .panic_renderer_command_for_testing()
        .await
        .expect_err("test panic command should surface as a page command error");
    assert!(
        error
            .to_string()
            .contains("ended before restoring its page entry"),
        "unexpected panic command error: {error:#}"
    );

    assert!(
        renderer_owner.record(page_id).is_some(),
        "a panicking spawned local task should restore the page entry into the shared local host"
    );
    let value = page.evaluate_runtime_expression_async("1 + 1").await?;
    assert_eq!(value["value"], 2);

    drop(page);
    server.shutdown().await;
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn panicking_wait_for_selector_restores_local_host_entry() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let loader = browser.resource_request_client();
    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let error = page
        .panic_wait_for_selector_for_testing(&loader)
        .await
        .expect_err("test selector wait panic should surface as a page command error");
    assert!(
        error
            .to_string()
            .contains("ended before restoring its page entry"),
        "unexpected selector wait panic error: {error:#}"
    );

    assert!(
        renderer_owner.record(page_id).is_some(),
        "a panicking wait-for-selector local task should restore the page entry into the shared local host"
    );
    let value = page.evaluate_runtime_expression_async("1 + 1").await?;
    assert_eq!(value["value"], 2);

    drop(page);
    server.shutdown().await;
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn panicking_wait_for_script_truthy_restores_local_host_entry() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let loader = browser.resource_request_client();
    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let error = page
        .panic_wait_for_script_truthy_for_testing(&loader)
        .await
        .expect_err("test script wait panic should surface as a page command error");
    assert!(
        error
            .to_string()
            .contains("ended before restoring its page entry"),
        "unexpected script wait panic error: {error:#}"
    );

    assert!(
        renderer_owner.record(page_id).is_some(),
        "a panicking wait-for-script-truthy local task should restore the page entry into the shared local host"
    );
    let value = page.evaluate_runtime_expression_async("1 + 1").await?;
    assert_eq!(value["value"], 2);

    drop(page);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn renderer_page_testing_handle_page_state_refresh_works_on_current_thread_runtime()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let page = browser.fetch(&server.url("/static")).await?;
    let handle = page.handle_for_testing();

    let page_state = handle.current_page_state_async().await?;
    let view = handle.renderer_page_view_async().await?;
    let _owner_slot = handle.owner_slot_async().await?;
    let _host_instance_key = handle.host_instance_key_async().await?;

    assert_eq!(page_state.requested_url, page.requested_url().clone());
    assert_eq!(page_state.status, page.status());
    assert_eq!(view.page_id.as_u64(), page.page_id());
    assert_eq!(view.page_state.requested_url, page.requested_url().clone());

    server.shutdown().await;
    Ok(())
}

#[cfg(feature = "molio")]
#[tokio::test]
async fn viewport_display_ticks_do_not_capture_idle_page_state() -> Result<()> {
    let browser = Browser::new(AppConfig::default().with_layout_policy(LayoutPolicy::Realtime))?;
    let url = concat!(
        "data:text/html,<body><script>",
        "document.body.innerHTML='<main hidden>'+'<span data-item=1>text</span>'.repeat(4096)+'</main>'",
        "</script>",
    );
    let mut page = browser.fetch(url).await?;
    let mut frames = page
        .subscribe_viewport_frames(Default::default(), 1)
        .await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        frames
            .updates
            .wait_for(|frame| frame.as_ref().is_some_and(|frame| frame.snapshot.is_some())),
    )
    .await??;
    tokio::time::timeout(
        Duration::from_secs(5),
        frames.display_tick_requests.wait_for(Option::is_none),
    )
    .await??;

    let handle = page.handle_for_testing();
    let before = handle.current_page_state_async().await?.snapshot_revision;
    for _ in 0..4 {
        page.viewport_display_tick(1, std::time::Instant::now())
            .await?;
    }
    assert_eq!(
        handle.current_page_state_async().await?.snapshot_revision,
        before
    );
    assert!(!frames.display_tick_requests.has_changed()?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_removed_page_releases_last_page_state() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();

    let _ = page
        .evaluate_runtime_expression_async(
            "document.body.innerHTML = '<main id=\"removed-owner-slot-state\">removed</main>'; true",
        )
        .await?;

    let page_state = page.handle_for_testing().current_page_state_async().await?;
    let page_state_weak = Arc::downgrade(&page_state);
    drop(page_state);

    page.close_async().await?;

    assert!(renderer_owner.record(page_id).is_none());
    assert!(
        page_state_weak.upgrade().is_none(),
        "removed-page tombstones must not retain the full page state"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_clears_in_flight_command_after_successful_dispatch() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();

    assert_eq!(renderer_owner.in_flight_command_epoch(page_id), None);

    let _ = page.evaluate_runtime_expression_async("1 + 2").await?;
    assert_eq!(
        renderer_owner.in_flight_command_epoch(page_id),
        None,
        "successful page commands should still clear owner-side in-flight bookkeeping"
    );
    assert_eq!(
        renderer_owner.command_epoch(page_id),
        Some(1),
        "successful page commands should advance owner-side command epoch"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_rejects_commands_for_removed_page() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();

    renderer_owner.remove_page_for_testing(page_id);
    let error = page
        .evaluate_runtime_expression_async("1 + 2")
        .await
        .expect_err("removed pages should not keep dispatching through the owner surface");
    assert!(
        error
            .to_string()
            .contains("renderer owner no longer tracks active page"),
        "unexpected error: {error:#}"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn page_renderer_page_record_returns_error_for_removed_owner_entry() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let page = browser.fetch(&server.url("/static")).await?;
    let handle = page.handle_for_testing();
    let page_id = page.renderer_page_id();

    renderer_owner.remove_page_for_testing(page_id);

    let error = handle
        .current_page_state_async()
        .await
        .expect_err("removed owner entry should fail page-view refresh");
    assert!(
        error
            .to_string()
            .contains("failed to refresh renderer owner page view"),
        "unexpected error: {error:#}"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_does_not_revive_removed_page_from_plain_view_refresh() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let page = browser.fetch(&server.url("/static")).await?;
    let handle = page.handle_for_testing();
    let page_id = page.renderer_page_id();
    let page_view = handle
        .renderer_page_view_async()
        .await
        .expect("renderer owner should provide current page view for testing");

    renderer_owner.remove_page_for_testing(page_id);
    let error = renderer_owner
        .refresh_page_view_for_testing(page_view)
        .expect_err("removed pages should not be reactivated by plain view refresh");
    assert!(
        error
            .to_string()
            .contains("renderer owner no longer tracks active page"),
        "unexpected error: {error:#}"
    );
    assert!(
        renderer_owner.record(page_id).is_none(),
        "removed page metadata should remain inactive after failed refresh"
    );
    assert_eq!(renderer_owner.len(), 0);

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_rejects_stale_page_view_refresh_generation() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let mut page = browser.fetch(&server.url("/static")).await?;
    let handle = page.handle_for_testing();
    let stale_view = handle
        .renderer_page_view_async()
        .await
        .expect("renderer owner should provide current page view for testing");

    let _ = page.evaluate_runtime_expression_async("1 + 2").await?;

    let error = renderer_owner
        .refresh_page_view_for_testing(stale_view)
        .expect_err("owner should reject stale page-view refresh generations");
    assert!(
        error
            .to_string()
            .contains("renderer owner received stale page view refresh"),
        "unexpected error: {error:#}"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_remove_unknown_page_keeps_never_tracked_state() -> Result<()> {
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let unknown_page_id = crate::renderer::PageId::new_for_testing(999_999);

    renderer_owner.remove_page_for_testing(unknown_page_id);

    let error = renderer_owner
        .refresh_page_view_for_testing(crate::renderer::RendererPageView {
            page_id: unknown_page_id,
            vm_creation_id: 0,
            view_generation: 0,
            page_state: std::sync::Arc::new(crate::renderer::RendererPageState {
                snapshot_revision: Default::default(),
                root_document: None,
                requested_url: Url::parse("https://example.com/requested")?,
                navigation_initiator_url: None,
                navigation_redirected: false,
                navigation_redirect_count: 0,
                navigation_redirect_chain: Vec::new(),
                final_url: Url::parse("https://example.com/final")?,
                document_title: String::new(),
                document_content_type: "text/html".to_owned(),
                document_activity: Default::default(),
                status: 200,
                headers: Vec::new(),
                idle_override: None,
                service_worker_client_id: 0,
                document_isolate_identity: 0,
                dedicated_worker_running_worker_isolate_count: 0,
                performance_metric_snapshot: Default::default(),
                script_execution: Arc::new(crate::page::ScriptExecutionReport::default()),
            }),
        })
        .expect_err("removing an unknown page should not create a removed tombstone");
    assert!(
        error
            .to_string()
            .contains("renderer owner has never tracked page"),
        "unexpected error: {error:#}"
    );
    assert!(renderer_owner.record(unknown_page_id).is_none());
    assert_eq!(renderer_owner.len(), 0);

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn page_drop_removes_owner_entry_via_bound_slot() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let page = browser.fetch(&server.url("/static")).await?;
    let page_id = page.renderer_page_id();
    assert_eq!(renderer_owner.len(), 1);
    assert!(
        renderer_owner.record(page_id).is_some(),
        "fetched page should register an active owner entry before drop"
    );

    drop(page);

    wait_for_renderer_owner_state(
        &renderer_owner,
        |renderer_owner| renderer_owner.is_empty() && renderer_owner.record(page_id).is_none(),
        "dropping page should eventually remove its bound-slot owner entry",
    )
    .await;
    assert_eq!(
        renderer_owner.len(),
        0,
        "dropping page should remove its owner entry through the bound slot"
    );
    assert!(
        renderer_owner.record(page_id).is_none(),
        "dropped page should no longer expose an active owner record"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_rejects_slot_owned_by_another_renderer() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser_a = Browser::new(AppConfig::default())?;
    let browser_b = Browser::new(AppConfig::default())?;
    let renderer_owner_b = browser_b.js_runtime.renderer_owner_handle();

    let page = browser_a.fetch(&server.url("/static")).await?;
    let handle = page.handle_for_testing();
    let foreign_slot = handle.owner_slot_async().await?;
    let error = renderer_owner_b
        .refresh_page_view_on_slot_for_testing(
            &foreign_slot,
            handle
                .renderer_page_view_async()
                .await
                .expect("renderer owner should provide current page view for testing"),
        )
        .expect_err("owner should reject slot belonging to another renderer");
    assert!(
        error
            .to_string()
            .contains("renderer owner does not own slot"),
        "unexpected error: {error:#}"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_runtime_protocol_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let request = browser_navigation_request(&server.url("/static"))?;
    let response = browser.resource_request_client().fetch(request).await?;
    let (response_head, response_body) = response.into_text_parts();
    let create_page_request = renderer_owner.build_create_html_page_request(
        server.url("/static").parse()?,
        None,
        false,
        0,
        response_head.status,
        response_head.headers,
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        response_head.final_url,
        response_body,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let runtime_messages = page.runtime_enable_events_async().await?;
    assert!(
        !runtime_messages.is_empty(),
        "runtime enable should emit at least one event-like message"
    );

    let world_id = page
        .create_isolated_world_async("test-world", false)
        .await?;
    assert!(
        page.has_isolated_execution_context_id_async(world_id)
            .await?
    );

    page.add_runtime_binding_async("testBinding", None, None)
        .await?;
    let binding_type = page
        .evaluate_runtime_expression_async("typeof globalThis.testBinding")
        .await?;
    assert_eq!(binding_type["value"], serde_json::json!("function"));
    page.remove_runtime_binding_async("testBinding").await?;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_document_start_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let request = browser_navigation_request(&server.url("/static"))?;
    let response = browser.resource_request_client().fetch(request).await?;
    let (response_head, response_body) = response.into_text_parts();
    let create_page_request = renderer_owner.build_create_html_page_request(
        server.url("/static").parse()?,
        None,
        false,
        0,
        response_head.status,
        response_head.headers,
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        response_head.final_url,
        response_body,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    page.run_page_surface_override_script_async(
        "document.body.setAttribute('data-doc-start', 'ran');",
    )
    .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-doc-start=\"ran\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_with_document_start_script_keeps_bootstrap_bridge_safe_for_core_window_reads()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(
        AppConfig::default().with_document_start_script("window.__docStartBridgeOk = 'ok';"),
    )?;

    let mut page = browser.fetch(&server.url("/static")).await?;

    assert_eq!(
        page.evaluate_runtime_expression_async("window.__docStartBridgeOk")
            .await?,
        serde_json::json!({"type": "string", "value": "ok"})
    );
    assert_eq!(
        page.evaluate_runtime_expression_async("location.href")
            .await?,
        serde_json::json!({"type": "string", "value": server.url("/static")})
    );
    assert_eq!(
        page.evaluate_runtime_expression_async("typeof navigator.userAgent")
            .await?,
        serde_json::json!({"type": "string", "value": "string"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_document_start_keeps_live_document_html_surface_stable() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default().with_document_start_script(
        r#"
        const snap = () => JSON.stringify({
          ctor: document.constructor && document.constructor.name,
          tag: Object.prototype.toString.call(document),
          contentType: document.contentType
        });
        window.__docStartShape = snap();
        document.addEventListener("DOMContentLoaded", () => {
          window.__docDomContentLoadedShape = snap();
        });
        window.addEventListener("load", () => {
          window.__docLoadShape = snap();
        });
        "#,
    ))?;

    let mut page = browser.fetch(&server.url("/static")).await?;

    let expected = serde_json::json!({
        "type": "string",
        "value": r#"{"ctor":"HTMLDocument","tag":"[object HTMLDocument]","contentType":"text/html"}"#
    });
    assert_eq!(
        page.evaluate_runtime_expression_async("window.__docStartShape")
            .await?,
        expected
    );
    assert_eq!(
        page.evaluate_runtime_expression_async("window.__docDomContentLoadedShape")
            .await?,
        expected
    );
    assert_eq!(
        page.evaluate_runtime_expression_async("window.__docLoadShape")
            .await?,
        expected
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_streaming_chunked_html_parses_incrementally_across_utf8_boundaries() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;

    let mut page = browser
        .fetch(&server.url("/streaming/chunked-html"))
        .await?;

    assert!(page.serialize_html_async().await?.contains("naive-你好"));
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-stream-script=\"seen\"")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn canvas_get_context_reuses_same_context_object_and_state() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser.fetch(&server.url("/static")).await?;

    let value = page
        .evaluate_runtime_expression_async(
            "(() => { const canvas = document.createElement('canvas'); const first = canvas.getContext('2d'); first.fillStyle = 'red'; const second = canvas.getContext('2d'); return JSON.stringify([first === second, second.fillStyle, canvas.getContext('webgl') === null]); })()",
        )
        .await?;
    assert_eq!(
        value,
        serde_json::json!({"type": "string", "value": "[true,\"#ff0000\",true]"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_input_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: url::Url = server.url("/input-commands").parse()?;
    let html = r#"
        <!doctype html>
        <html>
          <body style="margin:0">
            <button id="mouse" style="position:absolute;left:0;top:0;width:80px;height:40px"
              onclick="document.body.dataset.clicked='yes'">mouse</button>
            <div id="touch" style="position:absolute;left:0;top:50px;width:80px;height:40px"
              ontouchstart="document.body.dataset.touched='yes'">touch</div>
            <input id="field" style="position:absolute;left:0;top:100px;width:120px;height:24px"
              onkeydown="document.body.dataset.key=event.key">
          </body>
        </html>
    "#
    .to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url,
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let _ = page
        .dispatch_mouse_event_at_point_async(10.0, 10.0, "mousedown", 0, None, 0.0, 0.0)
        .await?;
    let _ = page
        .dispatch_touch_event_at_point_async(10.0, 60.0, "touchstart", false)
        .await?;

    page.evaluate_runtime_expression_async("document.getElementById('field').focus(); 'focused';")
        .await?;
    assert!(page.insert_text_into_active_control_async("abc").await?);
    assert_eq!(
        page.evaluate_runtime_expression_async("document.getElementById('field').value")
            .await?,
        serde_json::json!({"type": "string", "value": "abc"})
    );

    assert!(
        page.dispatch_key_event_async("keydown", "Enter", "Enter", "", 0, false, false)
            .await?
    );
    assert_eq!(
        page.evaluate_runtime_expression_async("document.body.dataset.key || ''")
            .await?,
        serde_json::json!({"type": "string", "value": "Enter"})
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_input_query_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default().with_layout_policy(LayoutPolicy::Lazy))?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: url::Url = server.url("/input-query-commands").parse()?;
    let html = r#"
        <!doctype html>
        <html>
          <body style="margin:0">
            <input id="field" style="box-sizing:border-box;position:absolute;left:12px;top:8px;width:120px;height:24px" value="seed">
          </body>
        </html>
    "#
    .to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url,
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let capture = page.start_capture_screenshot()?;
    let captured = capture.wait().await?;
    page.finish_capture_screenshot(captured)?;

    let input_backend_node_id = query_selector_node_from_live_document(&mut page, "#field")
        .await?
        .expect("input node should exist")
        .backend_node_id;
    let rect_pending = page.start_client_rect_for_backend_node_id(input_backend_node_id)?;
    let rect_completion = rect_pending.wait().await?;
    let rect = match page
        .finish_client_rect_for_backend_node_id(rect_completion)?
        .expect("input rect should be available")
    {
        DocumentNodeClientRectResolution::Found(rect) => rect,
        DocumentNodeClientRectResolution::FoundNonElement(_) => {
            panic!("input node should be an element")
        }
        DocumentNodeClientRectResolution::NotElement => {
            panic!("input node should be an element")
        }
    };
    assert_eq!(rect.left, 12.0);
    assert_eq!(rect.top, 8.0);
    assert_eq!(rect.width, 120.0);
    assert_eq!(rect.height, 24.0);

    let _ = page.runtime_enable_events_async().await?;
    let default_context_id = page
        .default_execution_context_id_async()
        .await?
        .expect("default execution context should exist");
    assert_eq!(
        page.evaluate_runtime_expression_in_execution_context_with_await_async(
            default_context_id,
            "1 + 4",
            false,
        )
        .await?,
        serde_json::json!({"type": "number", "value": 5, "description": "5"})
    );

    let isolated_world_id = page
        .create_isolated_world_async("query-world", false)
        .await?;
    assert!(
        page.has_isolated_execution_context_id_async(isolated_world_id)
            .await?
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_reports_real_client_rect_for_positioned_node() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default().with_layout_policy(LayoutPolicy::Lazy))?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: url::Url = server.url("/input-query-geometry").parse()?;
    let html = r#"
        <!doctype html>
        <html>
          <body style="margin:0">
            <div id="target"
              style="position:absolute;left:12px;top:8px;width:120px;height:24px;margin:0;padding:0;border:none;background:#c00"></div>
          </body>
        </html>
    "#
    .to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url,
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let capture = page.start_capture_screenshot()?;
    let captured = capture.wait().await?;
    page.finish_capture_screenshot(captured)?;

    let target_backend_node_id = query_selector_node_from_live_document(&mut page, "#target")
        .await?
        .expect("target div should exist")
        .backend_node_id;
    let rect_pending = page.start_client_rect_for_backend_node_id(target_backend_node_id)?;
    let rect_completion = rect_pending.wait().await?;
    let rect = match page
        .finish_client_rect_for_backend_node_id(rect_completion)?
        .expect("target rect should be available")
    {
        DocumentNodeClientRectResolution::Found(rect) => rect,
        DocumentNodeClientRectResolution::FoundNonElement(_) => {
            panic!("target node should be an element")
        }
        DocumentNodeClientRectResolution::NotElement => {
            panic!("target node should be an element")
        }
    };

    let assert_close = |actual: f64, expected: f64, label: &str| {
        let delta = (actual - expected).abs();
        assert!(
            delta <= 0.01,
            "{label} expected {expected}, got {actual} (delta {delta})"
        );
    };

    assert_close(rect.left, 12.0, "left");
    assert_close(rect.top, 8.0, "top");
    assert_close(rect.right, 132.0, "right");
    assert_close(rect.bottom, 32.0, "bottom");
    assert_close(rect.width, 120.0, "width");
    assert_close(rect.height, 24.0, "height");

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_resolves_backend_node_runtime_object() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: url::Url = server.url("/object-resolution-commands").parse()?;
    let html = r#"
        <!doctype html>
        <html>
          <body>
            <div id="target">ok</div>
          </body>
        </html>
    "#
    .to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url,
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let backend_node_id = query_selector_node_from_live_document(&mut page, "#target")
        .await?
        .context("target div should exist")?
        .backend_node_id;
    let _ = page.runtime_enable_events_async().await?;
    let execution_context_id = page
        .default_execution_context_id_async()
        .await?
        .context("default execution context should exist")?;
    let resolved_object = resolve_runtime_object_for_backend_node_id(
        &mut page,
        backend_node_id,
        Some(execution_context_id),
        Some("roundtrip"),
    )
    .await?;
    let resolved_object = match resolved_object {
        crate::page::DocumentNodeRuntimeObjectResolution::Found(value) => {
            value.into_protocol_value()
        }
        crate::page::DocumentNodeRuntimeObjectResolution::MissingContext => {
            return Err(anyhow!(
                "document node resolution unexpectedly lost its context"
            ));
        }
        crate::page::DocumentNodeRuntimeObjectResolution::MissingNode => {
            return Err(anyhow!(
                "document node should resolve back to a runtime object"
            ));
        }
    };
    assert_eq!(resolved_object["type"], serde_json::json!("object"));
    resolved_object["objectId"]
        .as_str()
        .context("resolved runtime object should carry an objectId")?;

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_object_resolve_uses_live_backend_node_for_stale_snapshot_path() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: url::Url = server.url("/object-resolution-live-node-id").parse()?;
    let html = r#"
        <!doctype html>
        <html>
          <body>
            <div id="target">target</div>
          </body>
        </html>
    "#
    .to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url,
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let backend_node_id = query_selector_node_from_live_document(&mut page, "#target")
        .await?
        .context("target div should exist")?
        .backend_node_id;
    let _ = page.runtime_enable_events_async().await?;
    let execution_context_id = page
        .default_execution_context_id_async()
        .await?
        .context("default execution context should exist")?;

    let mutation = serde_json::json!({
        "id": 91,
        "method": "Runtime.evaluate",
        "params": {
            "expression": "const target = document.getElementById('target'); const inserted = document.createElement('div'); inserted.id = 'inserted'; target.before(inserted); 'mutated';",
            "returnByValue": true
        }
    });
    let mutation_pending =
        page.start_runtime_protocol_message(serde_json::to_string(&mutation)?)?;
    let mutation_completion = mutation_pending.wait().await?;

    let resolved_object = resolve_runtime_object_for_backend_node_id(
        &mut page,
        backend_node_id,
        Some(execution_context_id),
        Some("stale-path-probe"),
    )
    .await?;
    let resolved_object = match resolved_object {
        crate::page::DocumentNodeRuntimeObjectResolution::Found(value) => {
            value.into_protocol_value()
        }
        crate::page::DocumentNodeRuntimeObjectResolution::MissingContext => {
            return Err(anyhow!(
                "document node resolution unexpectedly lost its context"
            ));
        }
        crate::page::DocumentNodeRuntimeObjectResolution::MissingNode => {
            return Err(anyhow!(
                "document node should resolve back to a runtime object"
            ));
        }
    };
    let object_id = resolved_object["objectId"]
        .as_str()
        .context("resolved runtime object should carry an objectId")?;

    let _mutation_messages = page.finish_runtime_protocol_message(mutation_completion)?;
    let call = serde_json::json!({
        "id": 92,
        "method": "Runtime.callFunctionOn",
        "params": {
            "objectId": object_id,
            "functionDeclaration": "function () { return this.id; }",
            "returnByValue": true
        }
    });
    let messages = page
        .dispatch_runtime_protocol_message_async(&serde_json::to_string(&call)?)
        .await?;
    let response =
        runtime_protocol_response_by_id(&messages, 92).context("callFunctionOn should respond")?;
    assert_eq!(
        response["result"]["result"]["value"],
        serde_json::json!("target"),
        "backend-node runtime object resolution must follow the live node, not the stale document path"
    );

    server.shutdown().await;
    Ok(())
}

fn runtime_protocol_response_by_id(
    messages: &[RendererRuntimeInspectorMessage],
    response_id: i64,
) -> Option<&serde_json::Value> {
    messages.iter().find_map(|message| match message {
        RendererRuntimeInspectorMessage::Protocol(value)
            if value.payload().id_i64() == Some(response_id) =>
        {
            Some(value.value())
        }
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_inline_stylesheet_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let renderer_owner = browser.js_runtime.renderer_owner_handle();
    let page_url: url::Url = server.url("/stylesheet-commands").parse()?;
    let html = r#"
        <!doctype html>
        <html>
          <head>
            <style id="sheet">#target { display: block; }</style>
          </head>
          <body>
            <div id="target" style="width:120px;height:24px">styled text</div>
          </body>
        </html>
    "#
    .to_owned();
    let create_page_request = renderer_owner.build_create_html_page_request(
        page_url.clone(),
        None,
        false,
        0,
        200,
        vec![],
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        page_url,
        html,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    let style_sheet_inventory_pending = page.start_style_sheet_inventory_for_document()?;
    let style_sheet_inventory_completion = style_sheet_inventory_pending.wait().await?;
    let style_sheet_id = page
        .finish_style_sheet_inventory_for_document(style_sheet_inventory_completion)?
        .added
        .into_iter()
        .find(|header| header.is_inline)
        .map(|header| header.style_sheet_id)
        .context("inline stylesheet header should be available")?;
    let target_backend_node_id = query_selector_node_from_live_document(&mut page, "#target")
        .await?
        .expect("target div should exist")
        .backend_node_id;

    let computed_before_pending =
        page.start_computed_style_properties_for_backend_node_id(target_backend_node_id)?;
    let computed_before_completion = computed_before_pending.wait().await?;
    let computed_before = page
        .finish_computed_style_properties(computed_before_completion)?
        .unwrap_or_default();
    let display_before = computed_before
        .iter()
        .find(|(name, _)| name == "display")
        .map(|(_, value)| value.clone())
        .expect("computed display should exist before stylesheet edit");
    let width_before = computed_before
        .iter()
        .find(|(name, _)| name == "width")
        .map(|(_, value)| value.clone())
        .expect("computed width should exist before stylesheet edit");
    let height_before = computed_before
        .iter()
        .find(|(name, _)| name == "height")
        .map(|(_, value)| value.clone())
        .expect("computed height should exist before stylesheet edit");
    assert_eq!(display_before, "block");
    assert_eq!(width_before, "120px");
    assert_eq!(height_before, "24px");

    let payload_before_pending =
        page.start_style_sheet_payload_for_style_sheet_id(&style_sheet_id)?;
    let payload_before_completion = payload_before_pending.wait().await?;
    assert_eq!(
        page.finish_style_sheet_payload(payload_before_completion)?
            .expect("inline stylesheet payload should be available")
            .text,
        "#target { display: block; }"
    );

    let edit_pending = page.start_set_inline_style_sheet_text_for_style_sheet_id(
        &style_sheet_id,
        "#target { display: none; }",
    )?;
    let edit_completion = edit_pending.wait().await?;
    assert!(page.finish_set_inline_style_sheet_text(edit_completion)?);

    let payload_after_pending =
        page.start_style_sheet_payload_for_style_sheet_id(&style_sheet_id)?;
    let payload_after_completion = payload_after_pending.wait().await?;
    assert_eq!(
        page.finish_style_sheet_payload(payload_after_completion)?
            .expect("inline stylesheet payload should still be available")
            .text,
        "#target { display: none; }"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_owner_created_page_runs_subresource_interception_commands() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let (output_tx, mut output_rx) = crate::renderer_output_transport_channel();
    browser
        .js_runtime
        .set_renderer_output_transport_sender(output_tx);
    let renderer_owner = browser.js_runtime.renderer_owner_handle();

    let request = browser_navigation_request(&server.url("/static"))?;
    let requested_url = request.url.clone();
    let response = browser.resource_request_client().fetch(request).await?;
    let (response_head, response_body) = response.into_text_parts();
    let create_page_request = renderer_owner.build_create_html_page_request(
        requested_url,
        None,
        false,
        0,
        response_head.status,
        response_head.headers,
        &browser.resource_request_client(),
        moli_renderer_v8::RendererWebStorageHandles::new(
            browser.partition.web_storage_store(),
            browser.partition.new_session_storage_namespace(),
        ),
        response_head.final_url,
        response_body,
        vec![],
        vec![],
        vec![],
        Default::default(),
        false,
        Vec::new(),
        SubresourceInterceptionClasses::NONE,
        super::PageVmInitStage::Load,
    );

    let reply = renderer_owner
        .dispatch_command(RendererOwnerCommand::CreateHtmlPage(create_page_request))
        .await?;
    let mut page = materialize_page_created_reply(&renderer_owner, reply)?;

    page.set_fetch_subresource_interception_async(
        SubresourceInterceptionClasses::for_resource_type(SubresourceResourceType::Fetch),
    )
    .await?;
    page.evaluate_runtime_expression_async(
        "fetch('/wait-until-data').then(r => r.text()).then(text => { document.body.setAttribute('data-state', text); }); 'scheduled';",
    )
    .await?;

    let pending = recv_subresource_fetch_pause_for_page(&mut output_rx, &page).await?;
    let outcome = page
        .continue_pending_subresource_fetch_async(
            pending.internal_id,
            None,
            None,
            None,
            None,
            false,
            false,
        )
        .await?;
    assert!(matches!(
        outcome,
        PendingSubresourceContinueOutcome::Started
    ));

    page.wait_for_network_idle(&browser.resource_request_client(), Duration::from_secs(2))
        .await?;
    assert!(
        page.serialize_html_async()
            .await?
            .contains("data-state=\"settled\"")
    );

    server.shutdown().await;
    Ok(())
}

async fn spawn_main_resource_service_worker_server()
-> Result<(String, Arc<Mutex<Vec<String>>>, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind main-resource service worker test server")?;
    let addr = listener
        .local_addr()
        .context("main-resource service worker test server addr")?;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = match listener.accept().await {
                Ok(connection) => connection,
                Err(_) => break,
            };
            let requests = requests_for_server.clone();
            tokio::spawn(async move {
                let request = match read_http_request_head(&mut stream).await {
                    Ok(request) => request,
                    Err(_) => return,
                };
                let path = request_path(&request).unwrap_or_else(|| "/".to_owned());
                if let Some(multipart_path) = path.strip_prefix("/app/multipart/") {
                    let content_length = request
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let mut body = vec![0; content_length];
                    if stream.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    requests.lock().await.push(format!(
                        "{request}{}",
                        String::from_utf8(body).expect("multipart fixture uses ASCII file content")
                    ));
                    let response = if let Some(destination) = path.strip_suffix("/upload") {
                        let (status, _) = multipart_path.split_once('/').unwrap();
                        format!(
                            "HTTP/1.1 {status} Redirect\r\nLocation: {destination}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                    } else {
                        let body = "<body>multipart-final</body>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                let preload_header_value = request
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("Service-Worker-Navigation-Preload")
                                .then(|| value.trim().to_owned())
                        })
                    })
                    .unwrap_or_else(|| "missing".to_owned());
                let response_path = path.split_once('?').map_or(path.as_str(), |(path, _)| path);
                let installed_script_unavailable = {
                    let mut requests = requests.lock().await;
                    let unavailable =
                        matches!(response_path, "/installed/worker.js" | "/installed/dep.js")
                            && requests.iter().any(|previous| {
                                request_path(previous).is_some_and(|path| {
                                    path.split('?').next() == Some(response_path)
                                })
                            });
                    requests.push(request.clone());
                    unavailable
                };
                if response_path == "/installed/activation-probe.html" {
                    return;
                }
                if path == "/app/preload-cancel.html" && preload_header_value != "missing" {
                    let mut buf = [0_u8; 1024];
                    while matches!(stream.read(&mut buf).await, Ok(n) if n != 0) {}
                    return;
                }
                if path == "/app/preload-headers.html" && preload_header_value != "missing" {
                    let mut headers: std::collections::BTreeMap<String, Vec<String>> =
                        std::collections::BTreeMap::new();
                    for line in request.lines().skip(1) {
                        let Some((name, value)) = line.split_once(':') else {
                            continue;
                        };
                        headers
                            .entry(name.trim().to_ascii_uppercase())
                            .or_default()
                            .push(value.trim().to_owned());
                    }
                    let body = serde_json::to_string(&headers)
                        .expect("preload request headers should serialize");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                if path == "/app/preload-gzip.html" && preload_header_value != "missing" {
                    let body = [
                        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 243, 72, 205, 201, 201, 87, 8, 207, 47,
                        202, 73, 1, 0, 86, 177, 23, 74, 11, 0, 0, 0,
                    ];
                    let response_head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(response_head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    return;
                }
                if path == "/app/preload-chunked.html" && preload_header_value != "missing" {
                    let response_head = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/html; charset=UTF-8\r\n",
                        "Transfer-Encoding: chunked\r\n",
                        "Connection: close\r\n",
                        "\r\n"
                    );
                    let _ = stream.write_all(response_head.as_bytes()).await;
                    for digit in 0..10 {
                        let chunk = format!("1\r\n{digit}\r\n");
                        let _ = stream.write_all(chunk.as_bytes()).await;
                    }
                    let _ = stream.write_all(b"0\r\n\r\n").await;
                    return;
                }
                if path == "/app/preload-cookie-lax.html" && preload_header_value != "missing" {
                    let response =
                        navigation_preload_cookie_response(&request, "preload_lax", "Lax");
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                if path == "/app/preload-cookie-strict.html" && preload_header_value != "missing" {
                    let response =
                        navigation_preload_cookie_response(&request, "preload_strict", "Strict");
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                if path == "/app/preload-empty-body.html" && preload_header_value != "missing" {
                    let response = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/html\r\n",
                        "Content-Length: 0\r\n",
                        "Connection: close\r\n",
                        "\r\n"
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                if path == "/app/preload-broken-body-unused.html"
                    && preload_header_value != "missing"
                {
                    let response = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/html\r\n",
                        "Content-Length: 64\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "partial unused preload body"
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                if path == "/app/preload-body-error.html" && preload_header_value != "missing" {
                    let response = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/html\r\n",
                        "Content-Length: 64\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "partial preload body"
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                if path == "/app/preload-redirect-direct-body.html"
                    && preload_header_value != "missing"
                {
                    let body = "<body>BODY</body>";
                    let response = format!(
                        "HTTP/1.1 302 Found\r\nContent-Type: text/html\r\nCustom-Header: hello\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                let (status, content_type, body) = if installed_script_unavailable {
                    (
                        "503 Service Unavailable",
                        "text/plain",
                        "installation endpoints are offline",
                    )
                } else {
                    main_resource_service_worker_response(response_path)
                };
                let extra_headers = match path.as_str() {
                    "/app/preload.html" => {
                        format!("X-Network: preload\r\nX-Seen-Preload: {preload_header_value}\r\n")
                    }
                    "/app/preload-redirect.html" => {
                        format!(
                            "Location: /app/preload-final.html\r\nX-Seen-Preload: {preload_header_value}\r\n"
                        )
                    }
                    "/app/preload-redirect-follow.html" => {
                        "Location: /outside/preload-redirected.html\r\n".to_owned()
                    }
                    "/app/preload-redirect-to-scope.html" => {
                        "Location: /app/preload-redirect-to-scope-2.html\r\n".to_owned()
                    }
                    "/app/preload-redirect-to-scope-2.html" => {
                        "Location: /app/preload-redirect-to-scope-3.html\r\n".to_owned()
                    }
                    "/app/preload-redirect-to-scope-3.html" => {
                        "Location: /outside/preload-redirected.html\r\n".to_owned()
                    }
                    _ => String::new(),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok((
        format!("http://127.0.0.1:{}", addr.port()),
        requests,
        server,
    ))
}

async fn spawn_non_document_navigation_server() -> Result<(String, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind no-Document navigation fixture")?;
    let addr = listener
        .local_addr()
        .context("read no-Document navigation fixture address")?;
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = match listener.accept().await {
                Ok(connection) => connection,
                Err(_) => break,
            };
            tokio::spawn(async move {
                let request = match read_http_request_head(&mut stream).await {
                    Ok(request) => request,
                    Err(_) => return,
                };
                if request_path(&request).as_deref() == Some("/no-document") {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }
                if request_path(&request).as_deref() == Some("/reset-content") {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 205 Reset Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }
                if let Some(path @ ("/download" | "/truncated-download")) =
                    request_path(&request).as_deref()
                {
                    let body = "download";
                    let length = body.len() + usize::from(path == "/truncated-download");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=fixture.txt\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    return;
                }
                let body = "<!doctype html><body><main id=\"source-document\">source</main></body>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok((format!("http://127.0.0.1:{}", addr.port()), server))
}

fn request_path(request: &str) -> Option<String> {
    request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .map(ToOwned::to_owned)
}

fn request_has_navigation_preload_header(request: &str, expected_value: &str) -> bool {
    request_has_header_value(request, "Service-Worker-Navigation-Preload", expected_value)
}

fn request_has_header_value(request: &str, expected_name: &str, expected_value: &str) -> bool {
    request.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case(expected_name) && value.trim() == expected_value
        })
    })
}

fn request_has_header_containing(request: &str, expected_name: &str, expected_value: &str) -> bool {
    request.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case(expected_name) && value.contains(expected_value)
        })
    })
}

fn navigation_preload_cookie_response(request: &str, cookie_name: &str, same_site: &str) -> String {
    let body = if request_has_header_containing(request, "Cookie", &format!("{cookie_name}=1")) {
        "1"
    } else {
        "0"
    };
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: {cookie_name}=1; Path=/app; SameSite={same_site}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn read_http_request_head(stream: &mut tokio::net::TcpStream) -> Result<String> {
    let mut bytes = Vec::new();
    let mut buf = [0_u8; 1];
    while !bytes.ends_with(b"\r\n\r\n") {
        let read = stream
            .read(&mut buf)
            .await
            .context("read service worker test request")?;
        if read == 0 {
            break;
        }
        bytes.push(buf[0]);
        if bytes.len() > 16 * 1024 {
            return Err(anyhow!("service worker test request head too large"));
        }
    }
    String::from_utf8(bytes).context("service worker test request should be utf-8")
}

fn main_resource_service_worker_response(path: &str) -> (&'static str, &'static str, &'static str) {
    match path {
        "/installed/register.html" => (
            "200 OK",
            "text/html",
            r#"<!doctype html><script>
globalThis.registrationResult = "pending";
const installedBlob = URL.createObjectURL(new Blob(["self.blobSaved = 'blob';"], {type: "text/javascript"}));
const lateBlob = URL.createObjectURL(new Blob(["self.late = true;"], {type: "text/javascript"}));
navigator.serviceWorker.register("worker.js?" + new URLSearchParams({installedBlob, lateBlob}))
  .then(() => navigator.serviceWorker.ready)
  .then(async ({active}) => {
    if (active.state !== "activated") {
      await new Promise(resolve => active.addEventListener("statechange", resolve, {once: true}));
    }
    URL.revokeObjectURL(installedBlob);
    globalThis.registrationResult = "ready";
  })
  .catch(error => { globalThis.registrationResult = String(error); });
</script>"#,
        ),
        "/installed/worker.js" => (
            "200 OK",
            "text/javascript",
            r#"const {installedBlob, lateBlob} = Object.fromEntries(new URL(self.location.href).searchParams);
importScripts("./dep.js", "data:text/javascript,self.dataSaved='data';", installedBlob);
self.addEventListener("activate", () => { self.activatedThisRun = true; });
self.addEventListener("fetch", event => {
  if (event.request.url.endsWith("/activation-probe.html") && self.activatedThisRun) {
    event.respondWith(new Response("activated:" + self.saved, {headers: {"Content-Type": "text/html"}}));
    return;
  }
  if (!event.request.url.endsWith("/probe.html")) return;
  const lateResults = ["./late.js", "data:text/javascript,self.late=true;", lateBlob].map(url => {
    try { importScripts(url); return "loaded"; } catch (error) { return error.name; }
  });
  event.respondWith(new Response([self.saved, self.dataSaved, self.blobSaved, ...lateResults].join(":"), {
    headers: {"Content-Type": "text/html"}
  }));
});"#,
        ),
        "/installed/dep.js" => ("200 OK", "text/javascript", "self.saved = 'saved';"),
        "/installed/late.js" => ("200 OK", "text/javascript", "self.late = true;"),
        "/app/register.html" => (
            "200 OK",
            "text/html",
            r#"<!doctype html><script>
	globalThis.__mainResourceSwReady = "pending";
	(async () => {
	  const registration = await navigator.serviceWorker.register("worker.js", { scope: "./" });
	  await navigator.serviceWorker.ready;
	  await registration.navigationPreload.setHeaderValue("core-preload");
	  await registration.navigationPreload.enable();
	  globalThis.__mainResourceSwReady =
	    "ready:" + String(Boolean(navigator.serviceWorker.controller));
	})().catch(error => {
  globalThis.__mainResourceSwReady = "error:" + error.name + ":" + error.message;
});
</script>"#,
        ),
        "/app/worker.js" => (
            "200 OK",
            "text/javascript",
            r#"let preloadCancelProbe = Promise.resolve(null);
let preloadCancelProbeResolve = null;
function resetPreloadCancelProbe() {
  preloadCancelProbe = new Promise(resolve => {
    preloadCancelProbeResolve = resolve;
  });
}
resetPreloadCancelProbe();
self.addEventListener("install", event => {
  event.waitUntil(self.skipWaiting());
});
self.addEventListener("activate", event => {
  event.waitUntil(clients.claim());
});
self.addEventListener("message", event => {
  if (event.data !== "preload-cancel-error") {
    return;
  }
  event.waitUntil(preloadCancelProbe.then(result => {
    event.source.postMessage(JSON.stringify(result));
  }));
});
self.addEventListener("fetch", event => {
  const url = new URL(event.request.url);
	  if (url.pathname.startsWith("/app/multipart/")) {
        if (event.request.redirect !== "manual") {
          event.respondWith(Promise.reject(new Error("navigation redirect mode must remain manual")));
        } else if (url.pathname.endsWith("/upload")) {
          event.respondWith(fetch(event.request).then(response => {
            if (response.type !== "opaqueredirect") {
              throw new Error("navigation must follow the worker's opaqueredirect response");
            }
            return response;
          }));
        } else if (url.pathname.endsWith("/worker")) {
          event.respondWith(fetch(event.request));
        }
	  } else if (url.pathname === "/app/persisted-cache.html") {
	    event.respondWith(caches.match(event.request));
	  } else if (url.pathname === "/app/controlled.html") {
	    event.respondWith(new Response(
	      "<!doctype html><body>sw-main:" +
	        event.request.destination + ":" + event.request.mode +
	      "</body>",
	      { headers: { "Content-Type": "text/html" } }
	    ));
	  } else if (url.pathname === "/app/preload.html") {
	    event.respondWith((async () => {
	      const preload = await event.preloadResponse;
	      return new Response(
	        "<!doctype html><body>preload:" +
	          preload.status + ":" +
	          preload.headers.get("x-network") + ":" +
	          preload.headers.get("x-seen-preload") + ":" +
	          await preload.text() +
	        "</body>",
	        { headers: { "Content-Type": "text/html" } }
	      );
	    })());
	  } else if (url.pathname === "/app/preload-headers.html") {
	    event.respondWith(event.preloadResponse);
	  } else if (url.pathname === "/app/preload-gzip.html") {
	    event.respondWith(event.preloadResponse);
	  } else if (url.pathname === "/app/preload-chunked.html") {
	    event.respondWith(event.preloadResponse);
	  } else if (url.pathname === "/app/preload-cookie-lax.html") {
	    event.respondWith(event.preloadResponse);
	  } else if (url.pathname === "/app/preload-cookie-strict.html") {
	    event.respondWith(event.preloadResponse);
	  } else if (url.pathname === "/app/preload-empty-body.html") {
	    event.respondWith((async () => {
	      const preload = await event.preloadResponse;
	      return new Response(
	        "<!doctype html><body>[" + await preload.text() + "]</body>",
	        { headers: { "Content-Type": "text/html" } }
	      );
	    })());
	  } else if (url.pathname === "/app/preload-broken-body-unused.html") {
	    event.respondWith(event.preloadResponse.then(
	      _ => new Response(
	        "<!doctype html><body>PASS: preloadResponse resolved</body>",
	        { headers: { "Content-Type": "text/html" } }
	      ),
	      _ => new Response(
	        "<!doctype html><body>FAIL: preloadResponse rejected</body>",
	        { headers: { "Content-Type": "text/html" } }
	      )
	    ));
	  } else if (url.pathname === "/app/preload-redirect.html") {
	    event.respondWith((async () => {
	      const preload = await event.preloadResponse;
	      return new Response(
	        "<!doctype html><body>preload-redirect:" +
	          preload.status + ":" +
	          preload.type + ":" +
	          preload.redirected + ":" +
	          preload.url + ":" +
	          await preload.text() +
	        "</body>",
	        { headers: { "Content-Type": "text/html" } }
	      );
	    })());
	  } else if (url.pathname === "/app/preload-redirect-direct-body.html") {
	    event.respondWith(event.preloadResponse);
	  } else if (url.pathname === "/app/preload-redirect-follow.html") {
	    event.respondWith(event.preloadResponse);
	  } else if ([
	    "/app/preload-redirect-to-scope.html",
	    "/app/preload-redirect-to-scope-2.html",
	    "/app/preload-redirect-to-scope-3.html"
	  ].includes(url.pathname)) {
	    event.respondWith(event.preloadResponse.then(preload => {
	      if (preload.type !== "opaqueredirect" || preload.redirected || preload.url !== url.href) {
	        throw new Error("expected an unfollowed preload response for " + url.href);
	      }
	      return preload;
	    }));
	  } else if (url.pathname === "/app/preload-body-error.html") {
	    event.respondWith((async () => {
	      const preload = await event.preloadResponse;
	      let body = null;
	      let bodyError = null;
	      try {
	        body = await preload.text();
	      } catch (error) {
	        bodyError = {
	          name: error && error.name,
	          message: error && error.message,
	          isTypeError: error instanceof TypeError
	        };
	      }
	      return new Response(
	        "<!doctype html><body>" +
	          JSON.stringify({
	            hasResponse: preload instanceof Response,
	            status: preload.status,
	            body,
	            bodyError
	          }) +
	        "</body>",
	        { headers: { "Content-Type": "text/html" } }
	      );
	    })());
	  } else if (url.pathname === "/app/preload-cancel.html") {
	    resetPreloadCancelProbe();
	    event.preloadResponse.catch(error => {
	      preloadCancelProbeResolve({
	        name: error && error.name,
	        message: error && error.message,
	        isDomException: error instanceof DOMException
	      });
	    });
	    event.respondWith(new Response(`<!doctype html><script>
globalThis.__preloadCancelProbe = "pending";
navigator.serviceWorker.onmessage = event => {
  globalThis.__preloadCancelProbe = event.data;
};
(async () => {
  await navigator.serviceWorker.ready;
  const controller = navigator.serviceWorker.controller;
  if (!controller) {
    globalThis.__preloadCancelProbe = "missing-controller";
    return;
  }
  controller.postMessage("preload-cancel-error");
})().catch(error => {
  globalThis.__preloadCancelProbe = "error:" + error.name + ":" + error.message;
});
</script><body>preload cancel handled</body>`,
	      { headers: { "Content-Type": "text/html" } }
	    ));
	  }
	});
	"#,
        ),
        "/app/controlled.html" => (
            "200 OK",
            "text/html",
            "<!doctype html><body>network controlled</body>",
        ),
        "/app/fallback.html" => (
            "200 OK",
            "text/html",
            "<!doctype html><body>network fallback</body>",
        ),
        "/app/preload.html" => ("200 OK", "text/plain", "network-preload-body"),
        "/app/preload-redirect.html" => ("302 Found", "text/plain", ""),
        "/app/preload-redirect-follow.html" => ("302 Found", "text/plain", ""),
        "/app/preload-redirect-to-scope.html" => ("302 Found", "text/plain", ""),
        "/app/preload-redirect-to-scope-2.html" => ("302 Found", "text/plain", ""),
        "/app/preload-redirect-to-scope-3.html" => ("302 Found", "text/plain", ""),
        "/app/preload-final.html" => ("200 OK", "text/plain", "preload-final-body"),
        "/outside/preload-redirected.html" => (
            "200 OK",
            "text/html",
            "<!doctype html><body>redirected\n</body>",
        ),
        _ => ("404 Not Found", "text/plain", "not found"),
    }
}
