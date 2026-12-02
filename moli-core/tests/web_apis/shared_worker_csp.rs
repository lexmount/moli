use super::{AppConfig, Browser, Duration, FixtureServer, Result, evaluated_string};

#[tokio::test]
async fn shared_worker_strict_dynamic_respects_explicit_worker_src() -> Result<()> {
    let server = FixtureServer::spawn().await?;

    for (block_workers, expected) in [(false, "ready|ready"), (true, "blocked|blocked")] {
        let browser = Browser::new(AppConfig::default())?;
        let url = server.url(&format!("/compat/shared-worker-csp/{block_workers}"));
        let mut page = browser.fetch(&url).await?;
        browser
            .wait_for_script_truthy(
                &mut page,
                "Boolean(document.body.dataset.workerResults)",
                Duration::from_secs(8),
            )
            .await?;
        let result = page
            .evaluate_runtime_expression_async("document.body.dataset.workerResults")
            .await?;
        assert_eq!(evaluated_string(result).as_deref(), Some(expected));
    }

    server.shutdown().await;
    Ok(())
}
