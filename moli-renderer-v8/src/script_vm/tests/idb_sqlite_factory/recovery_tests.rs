use super::*;
use std::{sync::mpsc, time::Duration};

#[tokio::test]
async fn cold_catalog_serves_waiting_factory_requests_after_one_page_retires() {
    let root = indexed_db_test_root("cold-catalog-retirement");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    {
        let manager = manager(Some(root.clone()));
        let mut seed = page(&manager, &loader);
        run(
            &mut seed,
            &loader,
            "(await open('keep', 1)).close(); (await open('remove', 2)).close(); return 'seeded';",
        )
        .await;
        drop(seed);
        manager.lock().shutdown_sqlite().unwrap();
    }

    let runtime = moli_sqlite::Runtime::new().unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let watchdog = Duration::from_secs(30);
    // Hold the single SQL scheduler thread until both pages have queued work.
    runtime
        .handle()
        .spawn(async move {
            entered.send(()).unwrap();
            let _ = resume.recv_timeout(watchdog);
        })
        .unwrap();
    waiting.recv_timeout(watchdog).unwrap();

    let manager = crate::new_sqlite_indexed_db_manager_with_runtime(
        root.clone(),
        Default::default(),
        runtime.handle(),
        false,
    )
    .unwrap();
    let mut retired = page(&manager, &loader);
    let mut live = page(&manager, &loader);
    retired
        .eval("indexedDB.open('shared', 1); 'queued'")
        .unwrap();
    live.eval(
        r#"
        globalThis.recoveryResult = 'pending';
        const open = new Promise((resolve, reject) => {
            const request = indexedDB.open('shared', 1);
            request.onerror = () => reject(request.error);
            request.onsuccess = () => {
                const db = request.result;
                resolve(db.version);
                db.close();
            };
        });
        const remove = new Promise((resolve, reject) => {
            const request = indexedDB.deleteDatabase('remove');
            request.onerror = () => reject(request.error);
            request.onsuccess = event => resolve(event.oldVersion);
        });
        const list = indexedDB.databases().then(infos => infos.some(info => info.name === 'keep'));
        Promise.all([open, remove, list]).then(
            values => recoveryResult = JSON.stringify(values),
            error => recoveryResult = String(error),
        );
        'queued';
    "#,
    )
    .unwrap();
    assert_eq!(live.eval("recoveryResult").unwrap(), "pending");
    assert!(!service(&manager).catalog_recovered());
    drop(retired);
    release.send(()).unwrap();

    // The retired request was first for the same name. The live request must
    // advance after recovery even though the earlier owner disappeared.
    advance_page_task_executor_until_eval_equals(
        &mut live,
        &loader,
        "recoveryResult",
        "[1,2,true]",
        "catalog recovery after page retirement",
    )
    .await;
    drop(live);
    manager.lock().shutdown_sqlite().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
