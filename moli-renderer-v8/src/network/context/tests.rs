use moli_fetch::FetchConfig;
use url::Url;

use crate::network::{
    context::{WorkerResourceLoader, WorkerResourceLoaderState, WorkerResourceOwner},
    loads::{ResourceLoadDisposition, ResourceLoadKind},
};
use crate::{
    frame_owner_model::{DocumentId, FrameDocumentTaskOwner, FrameSchedulerLaneId, LocalWindowId},
    native_bridge::{
        LightweightPopupDocumentId, LightweightPopupDocumentOwner, WindowDocumentOwner,
    },
    network::ResourceRequestClient,
};

use super::{
    DocumentFetchContext, DocumentResourceLoader, DocumentResourceLoaderRegistry,
    DocumentResourceLoaderState,
};

fn owner(document_id: u64) -> FrameDocumentTaskOwner {
    FrameDocumentTaskOwner::new(
        FrameSchedulerLaneId(7),
        LocalWindowId(11),
        DocumentId(document_id),
    )
}

fn context(document_id: u64, url: &str) -> DocumentFetchContext {
    let url = Url::parse(url).expect("document URL");
    DocumentFetchContext::new(
        WindowDocumentOwner::Frame(owner(document_id)),
        url.clone(),
        url.clone(),
        moli_url::origin_ascii_serialization(&url),
    )
}

fn resource_task_runner() -> crate::network::RendererResourceTaskRunner {
    crate::network::RendererResourceTaskRunner::from_current_tokio()
        .expect("resource authority test must own a Tokio runtime")
}

#[tokio::test]
async fn retired_document_request_clients_cannot_start_script_transport() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let requests = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.fetch_add(1, Ordering::SeqCst);
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let body = b"globalThis.completed=true;";
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        }
    });
    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    for (index, drop_owner) in [false, true].into_iter().enumerate() {
        let loader = document_loader(
            transport.clone(),
            index as u64 + 1,
            &format!("http://{addr}/page"),
        );
        let client = loader.frozen_request_client();
        if drop_owner {
            drop(loader);
        } else {
            loader.begin_detach();
            loader.finish_detach();
        }
        let result = client
            .fetch_resource_text(
                moli_fetch::Request::new("GET", &format!("http://{addr}/app.js"), None, vec![])
                    .unwrap(),
                crate::types::SubresourceResourceType::Script,
                crate::types::SubresourceRequestInitiatorType::Script,
                None,
            )
            .await;
        assert_eq!(result.response.unwrap_err().to_string(), "net::ERR_ABORTED");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn document_creation_url_survives_history_transport_and_document_open() {
    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    let first = document_loader(transport.clone(), 1, "blob:https://example.test/creation");
    let creation = first.creation_url().clone();
    let changed = Url::parse("blob:https://example.test/history").unwrap();
    first.update_document_urls(changed.clone(), changed.clone());
    assert_eq!(first.fetch_context().document_url(), &changed);
    assert_eq!(first.creation_url(), &creation);
    let replacement = first.with_replacement_transport(transport.handle());
    assert_eq!(replacement.creation_url(), &creation);
    let opened = DocumentResourceLoader::for_document_open(
        context(2, changed.as_str()),
        super::document::DocumentResourceAuthoritySource::Inherited(replacement),
        &first,
    );
    assert_eq!(opened.creation_url(), &creation);
    let navigated = first.fork_for_document(context(3, "https://example.test/navigated"));
    assert_eq!(
        navigated.creation_url().as_str(),
        "https://example.test/navigated"
    );
}

fn document_loader(
    request_client: ResourceRequestClient,
    document_id: u64,
    url: &str,
) -> DocumentResourceLoader {
    DocumentResourceLoader::new(
        request_client,
        resource_task_runner(),
        context(document_id, url),
    )
}

#[tokio::test]
async fn admitted_load_can_start_after_its_document_authority_was_transferred_and_dropped() {
    use crate::types::{
        ScriptExecutionReport, SubresourceRequestInitiatorType, SubresourceResourceType,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: 3\r\nConnection: close\r\n\r\nold").await.unwrap();
    });
    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    let url = format!("http://{addr}/document");
    let original = document_loader(transport.handle(), 1, &url);
    let output = original.network_output();
    let request = moli_fetch::Request::get(&format!("http://{addr}/script.js"))
        .unwrap()
        .with_request_origin(original.fetch_context().request_origin());
    let load = original
        .begin_resource_load(
            &request,
            SubresourceResourceType::Script,
            SubresourceRequestInitiatorType::Script,
            None,
        )
        .unwrap();
    let client = load.request_client();
    let replacement = original.fork_for_document(context(2, &url));
    assert_eq!(original.transfer_existing_loads_to(&replacement), 1);
    drop(original);
    assert!(!load.is_cancelled());
    let response = client
        .fetch_resource_text(
            request,
            SubresourceResourceType::Script,
            SubresourceRequestInitiatorType::Script,
            Some(load),
        )
        .await
        .response
        .unwrap();
    assert_eq!(response.body_bytes(), b"old");
    let mut report = ScriptExecutionReport::default();
    report.extend_network_output(output.take());
    let records = report.take_subresource_network_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].document_url().as_str(), url);
    assert_eq!(
        records[0].url().as_str(),
        format!("http://{addr}/script.js")
    );
    server.await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn document_client_security_policy_tracks_authority_and_captured_loads() {
    use crate::cross_origin_isolation::CrossOriginEmbedderPolicy;
    use crate::types::SubresourcePolicyContext;
    use moli_fetch::{RequestCredentialsMode, RequestMode};

    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    let first = document_loader(transport.handle(), 1, "https://example.test/page");
    let cached_view = first.request_client().clone();
    let before_policy = cached_view.frozen_request_client();
    let policy = SubresourcePolicyContext {
        cross_origin_embedder_policy: CrossOriginEmbedderPolicy::Credentialless,
        ..Default::default()
    };
    let credentials = |client: &ResourceRequestClient| {
        client.network_credentials_mode(RequestMode::NoCors, RequestCredentialsMode::Include)
    };
    first.set_client_security_policy(policy);
    assert_eq!(
        credentials(&cached_view),
        RequestCredentialsMode::SameOrigin
    );
    assert_eq!(credentials(&before_policy), RequestCredentialsMode::Include);
    let accepted = first
        .register_load(
            ResourceLoadKind::Fetch,
            ResourceLoadDisposition::Ordinary,
            None,
        )
        .unwrap();
    first.set_client_security_policy(Default::default());
    assert_eq!(credentials(&cached_view), RequestCredentialsMode::Include);
    assert_eq!(
        credentials(&accepted.request_client()),
        RequestCredentialsMode::SameOrigin
    );

    first.set_client_security_policy(policy);
    let replacement_transport = first.with_replacement_transport(transport.handle());
    assert!(replacement_transport.shares_authority_with(&first));
    assert_eq!(
        credentials(replacement_transport.request_client()),
        RequestCredentialsMode::SameOrigin
    );
    let opened = DocumentResourceLoader::for_document_open(
        context(2, "https://example.test/page"),
        super::document::DocumentResourceAuthoritySource::Inherited(replacement_transport),
        &first,
    );
    assert_eq!(
        credentials(opened.request_client()),
        RequestCredentialsMode::SameOrigin
    );
    let next_document = first.fork_for_document(context(3, "https://example.test/next"));
    assert_eq!(
        credentials(next_document.request_client()),
        RequestCredentialsMode::Include
    );
    let worker = first
        .request_client()
        .fork_with_isolated_worker_network_policy();
    assert_eq!(credentials(&worker), RequestCredentialsMode::Include);
    assert_eq!(
        cached_view.network_credentials_mode(RequestMode::Cors, RequestCredentialsMode::Include),
        RequestCredentialsMode::Include
    );
    assert_eq!(
        cached_view.network_credentials_mode(RequestMode::NoCors, RequestCredentialsMode::Omit),
        RequestCredentialsMode::Omit
    );
}

#[test]
fn sandboxed_fetch_context_keeps_urls_but_uses_an_opaque_origin() {
    let url = "https://example.test/document";
    let context = context(1, url).with_sandboxed_origin(true);
    assert_eq!(context.document_url().as_str(), url);
    assert_eq!(context.base_url().as_str(), url);
    assert_eq!(context.origin(), "null");
    assert!(context.request_origin().is_opaque());
    let environment = context.subresource_environment(context.base_url().clone(), None);
    assert!(
        !environment
            .request_origin
            .same_origin_url(context.document_url())
    );
    let replacement = context.for_document_open(
        WindowDocumentOwner::Frame(owner(2)),
        environment.document_url,
        environment.base_url,
    );
    assert!(replacement.request_origin().is_opaque());
}

#[test]
fn synthetic_document_context_preserves_its_inherited_origin() {
    let document_url = Url::parse("about:blank").expect("about:blank URL");
    let base_url = Url::parse("https://creator.test/base/").expect("creator base URL");
    let context = DocumentFetchContext::new(
        WindowDocumentOwner::Frame(owner(1)),
        document_url,
        base_url,
        "https://creator.test",
    );

    assert_eq!(context.origin(), "https://creator.test");
}

fn duplicate_csp_report_request_count(
    reports: &crate::content_security_policy::ContentSecurityPolicyReports,
    blocked_uri: &str,
) -> usize {
    let fields = crate::content_security_policy::ContentSecurityPolicyViolationEventFields {
        document_uri: "https://example.test/page",
        referrer: "",
        blocked_uri,
        effective_directive: "connect-src",
        violated_directive: "connect-src",
        original_policy: "connect-src 'none'; report-uri /report",
        disposition: crate::content_security_policy::ContentSecurityPolicyDisposition::Enforce,
        source_file: "https://example.test/page",
        sample: "",
        line_number: 0,
        column_number: 0,
        status_code: 200,
    };
    reports
        .requests(&fields, &["https://example.test/report".to_owned()], &[])
        .len()
}

#[tokio::test(flavor = "current_thread")]
async fn document_csp_report_history_survives_open_but_not_navigation_or_inheritance() {
    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    let first = document_loader(transport.clone(), 1, "https://example.test/page");
    let captured = first.clone();
    assert_eq!(
        duplicate_csp_report_request_count(first.content_security_policy_reports(), "eval"),
        1
    );
    assert_eq!(
        duplicate_csp_report_request_count(captured.content_security_policy_reports(), "eval"),
        0
    );
    let replacement_transport = first.with_replacement_transport(transport.handle());
    assert_eq!(
        duplicate_csp_report_request_count(
            replacement_transport.content_security_policy_reports(),
            "eval"
        ),
        0
    );

    let opened = DocumentResourceLoader::for_document_open(
        context(2, "https://example.test/page"),
        super::document::DocumentResourceAuthoritySource::Inherited(first.clone()),
        &first,
    );
    assert_eq!(
        duplicate_csp_report_request_count(opened.content_security_policy_reports(), "eval"),
        0
    );
    // A late response using the captured source context shares the history
    // with work started after document.open().
    assert_eq!(
        duplicate_csp_report_request_count(
            captured.content_security_policy_reports(),
            "https://example.test/late"
        ),
        1
    );
    assert_eq!(
        duplicate_csp_report_request_count(
            opened.content_security_policy_reports(),
            "https://example.test/late"
        ),
        0
    );

    for document_id in [3, 4] {
        let next = opened.fork_for_document(context(document_id, "https://example.test/page"));
        assert_eq!(
            duplicate_csp_report_request_count(next.content_security_policy_reports(), "eval"),
            1
        );
        assert_eq!(
            duplicate_csp_report_request_count(next.content_security_policy_reports(), "eval"),
            0
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn worker_csp_report_history_is_shared_only_within_one_global() {
    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    for _ in 0..2 {
        let worker = WorkerResourceLoader::new(
            transport.clone(),
            WorkerResourceOwner::Dedicated {
                name: "same-worker".into(),
            },
            resource_task_runner(),
        );
        assert_eq!(
            duplicate_csp_report_request_count(worker.content_security_policy_reports(), "eval"),
            1
        );
        assert_eq!(
            duplicate_csp_report_request_count(
                worker.clone().content_security_policy_reports(),
                "eval"
            ),
            0
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn file_display_access_is_bound_to_a_committed_document_and_its_inheritors()
-> anyhow::Result<()> {
    use super::DocumentResourceAuthoritySource;
    use crate::network::navigation::NavigationResourceLoader;
    use moli_fetch::{BrowserRequestMetadata, LocalFileNavigationAccess, Request, RequestMode};

    let directory = tempfile::tempdir()?;
    let file = directory.path().join("page.html");
    std::fs::write(&file, "<p>file fixture</p>")?;
    std::fs::write(directory.path().join("style.css"), "p { color: green }")?;
    let url = Url::from_file_path(file).expect("temporary path is absolute");
    let style = url.join("style.css")?;
    let stylesheet = Request::new_browser_bytes(
        "GET",
        style.as_str(),
        None,
        vec![],
        moli_url::WebOrigin::Opaque,
    )?
    .with_initiator_url(&url)
    .with_request_mode(RequestMode::NoCors)
    .with_browser_request_metadata(BrowserRequestMetadata::Style);

    let client = ResourceRequestClient::new(&FetchConfig::default())?;
    let synthetic = document_loader(client.handle(), 1, url.as_str());
    assert!(
        synthetic
            .request_client()
            .fetch_text_stream(stylesheet.clone())
            .await
            .is_err()
    );

    let navigation =
        NavigationResourceLoader::new(client.handle(), url.clone(), resource_task_runner());
    let request = Request::new_browser_bytes(
        "GET",
        url.as_str(),
        None,
        vec![],
        moli_url::WebOrigin::Opaque,
    )?
    .with_request_mode(RequestMode::Navigate)
    .with_local_file_navigation_access(LocalFileNavigationAccess::BrowserGranted);
    navigation.fetch(request).await?;
    let source = DocumentResourceAuthoritySource::Navigation(navigation.commit(url.clone())?);
    let document = DocumentResourceLoader::for_committed_document(context(2, url.as_str()), source);
    let inherited = document.fork_for_document(context(3, "about:srcdoc"));
    let replacement = document.fork_for_document(context(4, "https://example.test/"));
    for loader in [&document, &inherited] {
        let response = loader
            .request_client()
            .fetch_text_stream(stylesheet.clone())
            .await?;
        assert_eq!(response.body_text(), "p { color: green }");
        let script_read = stylesheet
            .clone()
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
        assert!(
            loader
                .request_client()
                .fetch_text_stream(script_read)
                .await
                .is_err()
        );
    }
    assert!(
        replacement
            .request_client()
            .fetch_text_stream(stylesheet.clone())
            .await
            .is_err()
    );

    let frozen = document.frozen_request_client();
    document.begin_detach();
    assert!(frozen.fetch_text_stream(stylesheet).await.is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn document_authorities_share_backend_but_not_lifecycle() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let task_runner = resource_task_runner();
    let first = DocumentResourceLoader::new(
        transport.clone(),
        task_runner.clone(),
        context(1, "https://example.test/a"),
    );
    let second = first.fork_for_document(context(2, "https://example.test/b"));

    assert_ne!(
        first.loader_id_for_diagnostics(),
        second.loader_id_for_diagnostics()
    );
    assert!(
        first
            .request_client()
            .shares_resource_runtime_with(second.request_client())
    );
    assert!(first.task_runner().shares_executor_with(&task_runner));
    assert!(
        second
            .task_runner()
            .shares_executor_with(&first.task_runner())
    );
    assert_eq!(first.state(), DocumentResourceLoaderState::Active);
    assert_eq!(second.state(), DocumentResourceLoaderState::Active);

    first.begin_detach();
    first.finish_detach();
    assert_eq!(first.state(), DocumentResourceLoaderState::Detached);
    assert_eq!(second.state(), DocumentResourceLoaderState::Active);
    assert!(second.accepts_ordinary_loads());
}

#[tokio::test(flavor = "current_thread")]
async fn inherited_child_document_loader_preserves_top_frame_site_context() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let top = document_loader(transport.handle(), 1, "https://top.test/page");
    let child = top.fork_for_document(context(2, "https://frame.test/challenge"));

    let top_context = top
        .request_client()
        .browser_site_context()
        .expect("top Document browser-site context");
    let child_context = child
        .request_client()
        .browser_site_context()
        .expect("child Document browser-site context");

    assert_eq!(
        top_context.site_for_cookies_url.as_ref(),
        Some(&Url::parse("https://top.test/page").unwrap())
    );
    assert_eq!(
        child_context.site_for_cookies_url,
        top_context.site_for_cookies_url
    );
    assert_eq!(
        child_context.top_frame_origin_url,
        top_context.top_frame_origin_url
    );
}

#[tokio::test(flavor = "current_thread")]
async fn registry_rejects_retired_generation_without_hiding_current_generation() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let first = document_loader(transport.handle(), 1, "https://example.test/one");
    let second = first.fork_for_document(context(2, "https://example.test/two"));
    let registry = DocumentResourceLoaderRegistry::default();
    registry.register(WindowDocumentOwner::Frame(owner(1)), first.clone());
    registry.register(WindowDocumentOwner::Frame(owner(2)), second.clone());

    let retired = registry
        .retire(WindowDocumentOwner::Frame(owner(1)))
        .expect("first authority");
    assert_eq!(retired.state(), DocumentResourceLoaderState::Detached);
    assert!(registry.get(WindowDocumentOwner::Frame(owner(1))).is_none());
    assert_eq!(
        registry
            .get(WindowDocumentOwner::Frame(owner(2)))
            .expect("current authority")
            .loader_id_for_diagnostics(),
        second.loader_id_for_diagnostics()
    );
    assert_eq!(registry.len(), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn registry_replaces_future_transport_without_rebinding_existing_loads() {
    let original = ResourceRequestClient::new(&FetchConfig::default()).expect("original transport");
    original.set_extra_http_headers(
        &vec![("x-request-policy".to_owned(), "original".to_owned())].into(),
    );
    let original_runtime = original.browser_resource_runtime();
    let mut authority = document_loader(original.handle(), 1, "https://example.test/one");
    let runtime = crate::runtime::RendererBrowserContextRuntime::new();
    let key = crate::blob::ObjectUrlAccessKey::new(
        runtime.handle().storage_partition_identity(),
        moli_storage_key::MoliStorageKey::first_party_from_url(
            authority.fetch_context().document_url(),
            None,
        ),
        None,
    );
    authority.bind_object_url_access_key(key);
    let existing_load = authority
        .register_load(
            ResourceLoadKind::Fetch,
            ResourceLoadDisposition::Ordinary,
            None,
        )
        .expect("active original authority");
    let mut replacement_config = FetchConfig::default();
    replacement_config.set_user_agent("replacement-resource-client");
    let replacement =
        ResourceRequestClient::new(&replacement_config).expect("replacement resource transport");
    let replacement_runtime = replacement.browser_resource_runtime();
    let replacement_view = authority.with_replacement_transport(replacement.handle());
    replacement_view.request_client().set_extra_http_headers(
        &vec![("x-request-policy".to_owned(), "replacement".to_owned())].into(),
    );
    let registry = DocumentResourceLoaderRegistry::default();
    let document_owner = WindowDocumentOwner::Frame(owner(1));
    registry.register(document_owner, authority.clone());

    registry.replace_transport_view(document_owner, replacement_view);

    let installed = registry.get(document_owner).expect("installed authority");
    assert!(installed.shares_authority_with(&authority));
    assert_eq!(
        installed.loader_id_for_diagnostics(),
        authority.loader_id_for_diagnostics()
    );
    assert_eq!(
        installed.request_client().user_agent(),
        "replacement-resource-client"
    );
    let replacement_load = installed
        .register_load(
            ResourceLoadKind::Fetch,
            ResourceLoadDisposition::Ordinary,
            None,
        )
        .expect("active replacement transport view");
    let key = authority.request_client().object_url_access_key().unwrap();
    for load in [&existing_load, &replacement_load] {
        assert_eq!(load.request_client().object_url_access_key(), Some(key));
    }
    let next = installed.fork_for_document(context(2, "https://example.test/two"));
    assert!(next.request_client().object_url_access_key().is_none());
    assert!(
        existing_load
            .request_client()
            .browser_resource_runtime()
            .shares_state_with(&original_runtime)
    );
    assert!(
        !existing_load
            .request_client()
            .browser_resource_runtime()
            .shares_state_with(&replacement_runtime),
        "an in-flight request keeps the backend captured when it started"
    );
    assert!(
        replacement_load
            .request_client()
            .browser_resource_runtime()
            .shares_state_with(&replacement_runtime),
        "new requests use the replacement transport"
    );
    let existing_request = existing_load
        .request_client()
        .page_network_policy()
        .snapshot()
        .apply_to_request(
            moli_fetch::Request::get("https://example.test/existing")
                .expect("existing request")
                .with_page_network_policy(),
        )
        .expect("existing request policy");
    let replacement_request = replacement_load
        .request_client()
        .page_network_policy()
        .snapshot()
        .apply_to_request(
            moli_fetch::Request::get("https://example.test/replacement")
                .expect("replacement request")
                .with_page_network_policy(),
        )
        .expect("replacement request policy");
    assert_eq!(
        existing_request.request_headers.to_byte_strings(),
        vec![("x-request-policy".to_owned(), "original".to_owned())],
        "an in-flight request keeps its prepared configuration"
    );
    assert_eq!(
        replacement_request.request_headers.to_byte_strings(),
        vec![("x-request-policy".to_owned(), "replacement".to_owned())],
        "new requests use the replacement configuration"
    );

    installed.request_client().set_network_offline(true);
    assert!(existing_load.network_offline());
    assert!(replacement_load.network_offline());
}

#[tokio::test(flavor = "current_thread")]
#[should_panic(expected = "cannot replace transport for unknown Document")]
async fn registry_rejects_transport_replacement_without_registered_authority() {
    let request_client =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let replacement = document_loader(
        request_client.handle(),
        1,
        "https://example.test/replacement",
    );

    DocumentResourceLoaderRegistry::default()
        .replace_transport_view(WindowDocumentOwner::Frame(owner(1)), replacement);
}

#[tokio::test(flavor = "current_thread")]
#[should_panic(expected = "cannot be rebound to a second resource authority")]
async fn registry_rejects_transport_replacement_with_different_authority() {
    let request_client =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let registered = document_loader(request_client.clone(), 1, "https://example.test/registered");
    let replacement = document_loader(
        request_client.handle(),
        1,
        "https://example.test/replacement-authority",
    );
    let registry = DocumentResourceLoaderRegistry::default();
    let document_owner = WindowDocumentOwner::Frame(owner(1));
    registry.register(document_owner, registered);

    registry.replace_transport_view(document_owner, replacement);
}

#[tokio::test(flavor = "current_thread")]
async fn detached_document_can_spawn_network_only_keepalive_from_captured_context() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let loader = document_loader(transport.handle(), 1, "https://example.test/source");
    let request_client = loader.frozen_request_client();
    let runtime = request_client.browser_resource_runtime();
    let cancel = moli_fetch::FetchCancelHandle::new();

    assert!(loader.begin_detach());
    loader.finish_detach();
    let load = loader
        .register_network_only_keepalive_load(
            ResourceLoadKind::CspReport,
            0,
            request_client,
            Some(cancel.clone()),
        )
        .expect("captured detached context should retain network-only authority");

    assert!(load.is_detached_keepalive());
    assert!(!cancel.is_cancelled());
    assert_eq!(
        runtime.detached_keepalive_diagnostics().active_load_count,
        1
    );
    load.finish();
    assert_eq!(
        runtime.detached_keepalive_diagnostics().active_load_count,
        0
    );
}

#[tokio::test(flavor = "current_thread")]
async fn popup_and_frame_documents_have_independent_authorities() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let frame = document_loader(transport.handle(), 1, "https://example.test/frame");
    let popup_owner = WindowDocumentOwner::LightweightPopup(LightweightPopupDocumentOwner::new(
        23,
        LightweightPopupDocumentId::new(41),
    ));
    let popup_url = Url::parse("https://example.test/popup").expect("popup URL");
    let popup = frame.fork_for_document(DocumentFetchContext::new(
        popup_owner,
        popup_url.clone(),
        popup_url.clone(),
        moli_url::origin_ascii_serialization(&popup_url),
    ));
    let registry = DocumentResourceLoaderRegistry::default();
    registry.register(WindowDocumentOwner::Frame(owner(1)), frame.clone());
    registry.register(popup_owner, popup.clone());

    let retired = registry.retire(popup_owner).expect("popup authority");

    assert_eq!(retired.state(), DocumentResourceLoaderState::Detached);
    assert!(registry.get(popup_owner).is_none());
    assert!(registry.get(WindowDocumentOwner::Frame(owner(1))).is_some());
    assert_eq!(frame.state(), DocumentResourceLoaderState::Active);
}

#[tokio::test(flavor = "current_thread")]
async fn worker_retirement_cancels_ordinary_and_transfers_keepalive_loads() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let loader = WorkerResourceLoader::new(
        transport.handle(),
        WorkerResourceOwner::Dedicated {
            name: "owner".into(),
        },
        resource_task_runner(),
    );
    let ordinary_cancel = moli_fetch::FetchCancelHandle::new();
    let keepalive_cancel = moli_fetch::FetchCancelHandle::new();
    let ordinary = loader
        .register_load(
            ResourceLoadKind::Fetch,
            ResourceLoadDisposition::Ordinary,
            Some(ordinary_cancel.clone()),
        )
        .expect("active worker ordinary load");
    let keepalive = loader
        .register_load(
            ResourceLoadKind::Fetch,
            ResourceLoadDisposition::Keepalive { body_bytes: 0 },
            Some(keepalive_cancel.clone()),
        )
        .expect("active worker keepalive load");

    assert!(loader.begin_detach());
    loader.finish_detach();

    assert_eq!(loader.state(), WorkerResourceLoaderState::Detached);
    assert!(ordinary_cancel.is_cancelled());
    assert!(ordinary.is_cancelled());
    assert!(!keepalive_cancel.is_cancelled());
    assert!(keepalive.is_detached_keepalive());
    keepalive.finish();
}

#[tokio::test(flavor = "current_thread")]
async fn dropping_unpublished_worker_authority_cancels_ordinary_loads() {
    let transport =
        ResourceRequestClient::new(&FetchConfig::default()).expect("resource transport");
    let loader = WorkerResourceLoader::new(
        transport.handle(),
        WorkerResourceOwner::Dedicated {
            name: "bootstrap-failure".into(),
        },
        resource_task_runner(),
    );
    let cancel = moli_fetch::FetchCancelHandle::new();
    let load = loader
        .register_load(
            ResourceLoadKind::Script,
            ResourceLoadDisposition::Ordinary,
            Some(cancel.clone()),
        )
        .expect("active worker load");

    drop(loader);

    assert!(cancel.is_cancelled());
    assert!(load.is_cancelled());
}

#[tokio::test]
async fn document_preloads_survive_transport_replacement_and_open_but_not_new_documents() {
    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    let first = document_loader(transport.clone(), 1, "https://example.test/page");
    let request = moli_fetch::Request::new("GET", "https://example.test/asset", None, vec![])
        .unwrap()
        .with_page_network_policy()
        .with_request_mode(moli_fetch::RequestMode::NoCors)
        .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Script);
    let producer = first
        .request_client()
        .register_document_preload(&request)
        .unwrap();
    // A preload lookup is independent of whether the network transport can
    // currently make a request, both on a miss and when consuming a response.
    transport.set_network_offline(true);
    let other = first.fork_for_document(context(2, "https://example.test/page"));
    assert!(
        other
            .request_client()
            .consume_document_preload(&request)
            .is_none()
    );
    let replaced = first.with_replacement_transport(transport.handle());
    let opened = DocumentResourceLoader::for_document_open(
        context(3, "https://example.test/page"),
        super::document::DocumentResourceAuthoritySource::Inherited(replaced.clone()),
        &replaced,
    );
    first.begin_detach();
    let captured = opened.request_client().frozen_request_client();
    let consumer = captured.consume_document_preload(&request).unwrap();
    producer.complete(Err("retained preload failure".to_owned()));
    assert_eq!(
        consumer.response().await.unwrap_err(),
        "retained preload failure"
    );
    let producer = opened
        .request_client()
        .register_document_preload(&request)
        .unwrap();
    let consumer = captured.consume_document_preload(&request).unwrap();
    opened.begin_detach();
    assert_eq!(
        consumer.response().await.unwrap_err(),
        "preload Document retired"
    );
    drop(producer);
}

#[tokio::test(flavor = "current_thread")]
async fn subresource_response_links_follow_exact_authorities_and_exclude_worker_requests() {
    use crate::page_task_queue::RendererResourceCompletionTestHarness;
    use crate::types::AsyncSubresourceFetchEvent;

    let transport = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    let first = document_loader(transport.clone(), 1, "https://example.test/page");
    let captured = first.request_client().frozen_request_client();
    let request = moli_fetch::Request::get_with_url(Url::parse("https://cdn.test/image").unwrap())
        .with_request_mode(moli_fetch::RequestMode::NoCors);
    let head = crate::protocol_types::NavigationResponse::from_text_body(
        request.url.clone(),
        200,
        vec![("Link".into(), b"</script>;rel=preload;as=script".to_vec())],
        String::new(),
    )
    .head();
    let mut queue = RendererResourceCompletionTestHarness::new();
    let registry = DocumentResourceLoaderRegistry::with_response_link_sender(queue.sender());
    registry.register(WindowDocumentOwner::Frame(owner(1)), first.clone());
    let replaced = first.with_replacement_transport(transport.handle());
    registry.replace_transport_view(WindowDocumentOwner::Frame(owner(1)), replaced.clone());
    replaced
        .request_client()
        .observe_service_worker_response_links(&request, &head);
    let Some(AsyncSubresourceFetchEvent::ResponseLinks(links)) =
        queue.pop_next_async_subresource_event()
    else {
        panic!("response hint must reach its Document's resource task route");
    };
    assert_eq!(links.owner, WindowDocumentOwner::Frame(owner(1)));
    assert_eq!(links.loader, first.identity());
    assert_eq!(
        links.request_origin,
        context(1, "https://example.test/page").request_origin()
    );

    let opened = DocumentResourceLoader::for_document_open(
        context(2, "https://example.test/page"),
        super::document::DocumentResourceAuthoritySource::Inherited(replaced),
        &first,
    );
    registry
        .retire(WindowDocumentOwner::Frame(owner(1)))
        .unwrap();
    registry.register(WindowDocumentOwner::Frame(owner(2)), opened.clone());
    captured.observe_service_worker_response_links(&request, &head);
    assert!(queue.pop_next_async_subresource_event().is_none());
    opened
        .request_client()
        .observe_service_worker_response_links(&request, &head);
    let Some(AsyncSubresourceFetchEvent::ResponseLinks(links)) =
        queue.pop_next_async_subresource_event()
    else {
        panic!("new Document authority must retain its own response hint route");
    };
    assert_eq!(links.owner, WindowDocumentOwner::Frame(owner(2)));
    assert_eq!(links.loader, opened.identity());
    assert_ne!(links.loader, first.identity());

    let mut final_head = head.clone();
    final_head.status = 302;
    opened
        .request_client()
        .observe_service_worker_response_links(&request, &final_head);
    assert!(matches!(
        queue.pop_next_async_subresource_event(),
        Some(AsyncSubresourceFetchEvent::ResponseLinks(_))
    ));
    final_head
        .headers
        .push(("Location".into(), b"/redirect".to_vec()));
    opened
        .request_client()
        .observe_service_worker_response_links(&request, &final_head);
    assert!(queue.pop_next_async_subresource_event().is_none());
    let navigation = request
        .clone()
        .with_request_mode(moli_fetch::RequestMode::Navigate);
    opened
        .request_client()
        .observe_service_worker_response_links(&navigation, &head);
    assert!(queue.pop_next_async_subresource_event().is_none());

    let worker = WorkerResourceLoader::new(
        opened.request_client().clone(),
        WorkerResourceOwner::Dedicated {
            name: "worker".into(),
        },
        resource_task_runner(),
    );
    worker
        .request_client()
        .observe_service_worker_response_links(&request, &head);
    assert!(queue.pop_next_async_subresource_event().is_none());
}
