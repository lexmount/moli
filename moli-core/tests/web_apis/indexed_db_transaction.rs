use super::event_dispatch::{run_probe, run_probe_with_timeout};
use super::*;

async fn assert_multi_entry_keys(scenario: &str) -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-multientry-keys.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nmultiEntryProbe('multientry-{scenario}-{target}', '{scenario}').then(finish, error => finish({{state: 'error', error: String(error), checks: multiEntryChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{scenario}/{target}: {result}");
        assert_eq!(result["cases"], 48, "{scenario}/{target}: {result}");
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_multientry_indexes_deduplicate_equal_keys_per_record() -> Result<()> {
    assert_multi_entry_keys("duplicates").await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_multientry_unique_conflicts_preserve_transaction_outcomes() -> Result<()> {
    assert_multi_entry_keys("conflicts").await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_cursor_navigation_validates_state_in_spec_order() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-cursor-navigation.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ncursorNavigationProbe('cursor-navigation-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: navigationChecks}}));"
        );
        let result =
            run_probe_with_timeout(&browser, &server, target, &source, Duration::from_secs(60))
                .await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 2612 } else { 2621 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_cursors_protect_native_state_and_cache_values_in_getter_realms() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-cursor-state.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ncursorStateProbe('cursor-state-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: cursorChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 673 } else { 709 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_queued_collections_preserve_foreign_sources_and_transaction_owners()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-queued-foreign-sources.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nforeignQueueProbe('foreign-queue-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: foreignQueueChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 99 } else { 381 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_get_all_records_preserves_snapshots_options_and_realms() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-get-all-records.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nrecordProbe('records-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: recordChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 325 } else { 336 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_request_errors_cancel_bubble_and_abort_upgrades() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-request-errors.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nrequestErrorProbe('request-errors-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: requestErrorChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert!(
            result["checks"].as_array().unwrap().len() > 500,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_queued_transactions_preserve_foreign_sources_and_request_realms() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-queued-transaction-sources.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nforeignQueueProbe('queued-transaction-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: foreignQueueChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 65 } else { 245 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schedules_overlapping_transactions_across_connections_and_agents() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-transaction-scheduling.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nschedulingProbe('scheduling-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: schedulingChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            172,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_upgrade_metadata_tracks_handles_across_creation_realms() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-upgrade-handles.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nupgradeHandleProbe('upgrade-handles-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: upgradeHandleChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 46 } else { 47 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_compound_key_paths_bound_complete_keys_without_poisoning_commits() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-compound-key-depth.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ncompoundDepthProbe('compound-depth-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: compoundDepthChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            34,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_keys_preserve_types_order_and_binary_snapshots() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-key-model.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nkeyModelProbe('key-model-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: keyChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            288,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_key_ranges_protect_bounds_and_validate_receivers() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-key-range.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nkeyRangeProbe('key-range-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: rangeChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 341 } else { 353 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_version_change_events_preserve_native_attributes_and_dictionary_semantics()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-version-change.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nversionChangeProbe('version-change-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: versionChangeChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 144 } else { 432 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_factory_checks_native_receivers_and_rejects_promises_in_callee_realm()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-factory-receivers.js");
    for target in ["window", "child", "worker"] {
        // Allow the cross-realm checks and asynchronous factory operations
        // to make progress under CI load before the liveness watchdog fires.
        let source = format!(
            "{fixture}\nconst watchdog = setTimeout(() => finish({{state: 'timeout', checks: factoryReceiverChecks.slice(-12)}}), 20000); factoryReceiverProbe('factory-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: factoryReceiverChecks}})).finally(() => clearTimeout(watchdog));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 162 } else { 486 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_events_propagate_and_abort_only_active_transactions() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-event-propagation.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nidbEventProbe('event-propagation-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: idbEventChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            152,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_queries_snapshot_arguments_and_delete_key_ranges() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-query-snapshots.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nquerySnapshotProbe('query-snapshots-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: queryChecks}}));"
        );
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            run_probe(&browser, &server, target, &source),
        )
        .await??;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            548,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_transaction_arguments_convert_names_before_mode_and_scope_checks() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-transaction-conversion.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ntransactionConversionProbe('transaction-conversion-{target}').then(finish, error => finish({{state:'error',error:String(error)}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            9,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_database_attributes_preserve_connection_state_across_upgrade_and_close()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-database-attributes.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ndatabaseAttributesProbe('database-attributes-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: databaseAttributeChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 254 } else { 830 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_transaction_attributes_preserve_native_state_receivers_and_lifetime()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-transaction-attributes.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ntransactionAttributesProbe('transaction-attributes-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: transactionAttributeChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 199 } else { 671 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_explicit_commit_keeps_requests_inactive_and_preserves_outcomes() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-committing-lifecycle.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nidbCommittingProbe('committing-lifecycle-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: idbCommittingChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            32,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_unique_index_builds_abort_in_order_and_deduplicate_multi_entry_keys()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-index-build.js");
    for target in ["window", "child", "worker"] {
        // Each independent Realm matrix keeps the original 30-second runtime
        // command budget. Transaction ordering within a matrix is unchanged.
        let sections: &[&str] = if target == "worker" {
            &["local"]
        } else {
            &[
                "local",
                "foreign-method",
                "foreign-receiver",
                "foreign-wrapper",
            ]
        };
        let mut checks = 0;
        for section in sections {
            let source = format!(
                "{fixture}\nindexBuildProbe('index-build-{target}', '{section}').then(finish, error => finish({{state: 'error', error: String(error), checks: indexBuildChecks}}));"
            );
            let result = run_probe(&browser, &server, target, &source)
                .await
                .map_err(|error| error.context(format!("index build probe {target}/{section}")))?;
            assert_eq!(result["state"], "pass", "{target}/{section}: {result}");
            let count = result["checks"].as_array().unwrap().len();
            assert_eq!(count, 189, "{target}/{section}: {result}");
            checks += count;
        }
        assert_eq!(
            checks,
            if target == "worker" { 189 } else { 756 },
            "{target}: all original Realm matrices must run"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_rect_storage_preserves_native_snapshots_and_graph_identity() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-rect-storage.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nrectStorageProbe('rect-storage-{target}').then(finish, error => finish({{state:'error', error:String(error), checks:rectStorageChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            15,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_all_geometry_storage_preserves_native_fields_and_graphs() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-geometry-storage.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ngeometryStorageProbe('geometry-storage-{target}').then(finish, error => finish({{state:'error', error:String(error), checks:geometryStorageChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            93,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_cursors_observe_writes_without_changing_pending_values() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-cursor-live.js");
    // Each independent matrix gets its own runtime command budget. One large
    // SQL probe can exhaust the 30-second awaitPromise limit under CI load.
    let sections = [
        ("store", Some("next"), 66),
        ("store", Some("prev"), 66),
        ("store", Some("nextunique"), 66),
        ("store", Some("prevunique"), 66),
        ("index", Some("next"), 66),
        ("index", Some("prev"), 66),
        ("index", Some("nextunique"), 66),
        ("index", Some("prevunique"), 66),
        ("duplicates", None, 60),
        ("mutations", None, 48),
        ("multi-entry", None, 12),
        ("concurrent", None, 12),
    ];
    for target in ["window", "child", "worker"] {
        let mut checks = 0;
        for (section, direction, expected_checks) in sections {
            let case = format!("{target}/{section}/{}", direction.unwrap_or("all"));
            let name = format!(
                "cursor-live-{target}-{section}-{}",
                direction.unwrap_or("all")
            );
            let direction = serde_json::to_string(&direction)?;
            let source = format!(
                "{fixture}\ncursorLiveProbe('{name}', '{section}', {direction}).then(finish, error => finish({{state: 'error', error: String(error), checks: liveChecks}}));"
            );
            let result = run_probe(&browser, &server, target, &source)
                .await
                .map_err(|error| error.context(format!("cursor live probe {case}")))?;
            assert_eq!(result["state"], "pass", "{case}: {result}");
            let count = result["checks"].as_array().unwrap().len();
            assert_eq!(count, expected_checks, "{case}: {result}");
            checks += count;
        }
        assert_eq!(checks, 660, "{target}: all cursor matrices must run");
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_database_names_preserve_utf16_identity_across_realms_and_queues() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-database-names.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ndatabaseNamesProbe('database-names-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: databaseNameChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 100 } else { 303 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_names_keep_utf16_identity_through_sqlite_operations() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-schema-names.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nschemaNameProbe('schema-names-{target}').then(finish, error => finish({{state:'error',error:String(error),checks:schemaNameChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert!(
            result["checks"].as_array().unwrap().len() > 400,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

async fn assert_schema_rename(scenarios: &[&str]) -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-schema-rename.js");
    for target in ["window", "child", "worker"] {
        for scenario in scenarios {
            let case = format!("{target}/{scenario}");
            let source = format!(
                "{fixture}\nschemaRenameProbe('schema-rename-{target}-{scenario}', '{scenario}').then(finish, error => finish({{state:'error',error:String(error),checks:schemaRenameChecks}}));"
            );
            let result = run_probe(&browser, &server, target, &source)
                .await
                .map_err(|error| error.context(format!("schema rename {case}")))?;
            assert_eq!(result["state"], "pass", "{case}: {result}");
            let expected = match *scenario {
                "validation" => 53,
                "conversion-store" => 131,
                "conversion-index" => 90,
                "conversion-index-store" => 98,
                "cursor-store" | "cursor-index" => 76,
                "rollback-explicit" | "rollback-constraint" => 32,
                _ => unreachable!("unknown schema rename scenario"),
            };
            assert_eq!(
                result["checks"].as_array().unwrap().len(),
                expected,
                "{case}: {result}"
            );
        }
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_rename_validates_native_name_attributes() -> Result<()> {
    assert_schema_rename(&["validation"]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_rename_keeps_cursors_and_admitted_operations_on_original_sources()
-> Result<()> {
    assert_schema_rename(&["cursor-store", "cursor-index"]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_rename_during_key_conversion_keeps_original_stores() -> Result<()> {
    assert_schema_rename(&["conversion-store"]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_rename_during_query_conversion_keeps_original_indexes() -> Result<()> {
    assert_schema_rename(&["conversion-index", "conversion-index-store"]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_rename_abort_restores_aliases_and_reused_names() -> Result<()> {
    assert_schema_rename(&["rollback-explicit", "rollback-constraint"]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_attributes_preserve_native_state_and_handle_identity() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-schema-attributes.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nschemaAttributesProbe('schema-attributes-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: schemaAttributeChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert!(
            result["checks"].as_array().unwrap().len() > 100,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_upgrade_complete_reserves_open_delivery_and_retains_transaction() -> Result<()>
{
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-upgrade-complete-order.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nupgradeCompleteOrderProbe('upgrade-complete-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: upgradeCompleteChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            24,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_transaction_validates_arguments_and_upgrade_boundaries() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-transaction-validation.js");
    for target in ["window", "child", "worker"] {
        // This needs the production owner loop: the live upgrade pumps
        // requests while a timer checks its inactive state in another task.
        let source = format!(
            "{fixture}\ntransactionValidationProbe('transaction-validation-{target}').then(finish, error => finish({{state: 'error', error: String(error)}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(result["checks"].as_array().unwrap().len(), 55, "{target}");
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_requests_expose_native_state_and_factory_event_properties() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-request-state.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nrequestStateProbe('request-state-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: requestStateChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            167,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_request_getters_preserve_cross_realm_identity() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-request-realms.js");
    let source = format!(
        "{fixture}\nrequestRealmProbe().then(finish, error => finish({{state: 'error', error: String(error)}}));"
    );
    let result = run_probe(&browser, &server, "window", &source).await?;
    assert_eq!(result["state"], "pass", "{result}");
    assert_eq!(result["checks"].as_array().unwrap().len(), 26, "{result}");
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_clear_validates_before_requests_and_preserves_callee_errors() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-clear.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nclearProbe('clear-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: clearChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 94 } else { 282 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_schema_validation_preserves_key_paths_conversion_and_exception_order()
-> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-schema-validation.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nschemaValidationProbe('schema-validation-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: schemaChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 166 } else { 175 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_writes_clone_before_key_paths_and_snapshot_queued_values() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-write-clone.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nwriteCloneProbe('write-clone-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: writeChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            165,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_store_names_follow_upgrade_commit_abort_and_utf16_identity() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-store-rename.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nstoreRenameProbe('store-rename-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: storeRenameChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert!(
            result["checks"].as_array().unwrap().len() > 150,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_index_names_follow_upgrade_commit_abort_and_utf16_identity() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-index-rename.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\nindexRenameProbe('index-rename-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: renameChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert!(
            result["checks"].as_array().unwrap().len() > 150,
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn indexed_db_transaction_durability_preserves_options_realms_and_lifecycle() -> Result<()> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let fixture = include_str!("fixtures/indexeddb-durability.js");
    for target in ["window", "child", "worker"] {
        let source = format!(
            "{fixture}\ndurabilityProbe('durability-{target}').then(finish, error => finish({{state: 'error', error: String(error), checks: durabilityChecks}}));"
        );
        let result = run_probe(&browser, &server, target, &source).await?;
        assert_eq!(result["state"], "pass", "{target}: {result}");
        assert_eq!(
            result["checks"].as_array().unwrap().len(),
            if target == "worker" { 103 } else { 309 },
            "{target}: {result}"
        );
    }
    server.shutdown().await;
    Ok(())
}
