use super::*;

#[tokio::test]
async fn idb_sqlite_quota_rejects_schema_only_upgrade_and_allows_a_later_open() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    let output = run(&mut page, &loader, r#"
        const bucket = await navigator.storageBuckets.open('schema-limit',{quota:8});
        const events = [];
        await new Promise((resolve,reject) => {
            const request = bucket.indexedDB.open('records',1);
            request.onupgradeneeded = () => {
                request.result.createObjectStore('discarded');
                const tx = request.transaction;
                tx.onabort = () => events.push('abort:' + tx.error.name);
            };
            request.onsuccess = () => reject(Error('schema quota was not checked'));
            request.onerror = event => { event.preventDefault(); events.push('open-error:' + request.error.name); resolve(); };
        });
        if ((await bucket.indexedDB.databases()).length) throw Error('aborted schema was published');
        const raised = await navigator.storageBuckets.open('schema-limit',{quota:262144});
        const db = await new Promise((resolve,reject) => {
            const request = raised.indexedDB.open('records',1);
            request.onupgradeneeded = event => {
                events.push('upgrade:' + event.oldVersion + ':' + request.result.objectStoreNames.length);
                request.result.createObjectStore('kept');
            };
            request.onerror = () => reject(request.error);
            request.onsuccess = () => resolve(request.result);
        });
        events.push('success:' + db.version + ':' + Array.from(db.objectStoreNames).join(','));
        db.close();
        return events;
    "#).await;
    assert_eq!(
        output,
        r#"["abort:QuotaExceededError","open-error:AbortError","upgrade:0:0","success:1:kept"]"#
    );
}

#[tokio::test]
async fn idb_sqlite_quota_abort_rolls_back_successful_requests_and_restores_generated_keys() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    let output = run(&mut page,&loader,r#"
        const bucket = await navigator.storageBuckets.open('limited',{quota:262144});
        const errors = [], keys = [];
        for (const inline of [false,true]) {
            const db = await new Promise((resolve,reject) => {
                const request = bucket.indexedDB.open('records-' + inline,1);
                request.onerror = () => reject(request.error);
                request.onsuccess = () => resolve(request.result);
                request.onupgradeneeded = () => {
                    const store = request.result.createObjectStore('records',inline ? {keyPath:'id',autoIncrement:true} : {autoIncrement:true});
                    if (inline) store.createIndex('tag','tag');
                };
            });
            const tx = db.transaction('records','readwrite');
            const aborted = new Promise((resolve,reject) => {
                tx.oncomplete = () => reject(Error('oversized transaction committed'));
                tx.onabort = () => resolve(tx.error);
            });
            // Each write fits on its own. Both requests succeed before the commit fails.
            const payload = new Uint8Array(150000);
            const store = tx.objectStore('records');
            const writes = [1, 2].map(tag => result(store.put(inline ? {tag, payload} : payload)));
            const [first, second] = await Promise.all(writes);
            if (first !== 1 || second !== 2) throw Error('requests did not complete before commit');
            const error = await aborted;
            errors.push([error.name,error.quota === null,error.requested === null]);
            const retry = db.transaction('records','readwrite');
            const done = complete(retry);
            keys.push(await result(retry.objectStore('records').put(inline ? {tag:'kept',payload:'small'} : 'small')));
            await done;
            const values = await result(db.transaction('records').objectStore('records').getAll());
            if (values.length !== 1 || (inline && values[0].id !== 1)) throw Error('transaction rollback failed');
            db.close();
        }
        return {errors,keys};
    "#).await;
    assert_eq!(
        output,
        r#"{"errors":[["QuotaExceededError",true,true],["QuotaExceededError",true,true]],"keys":[1,1]}"#
    );
}

#[tokio::test]
async fn idb_sqlite_quota_commit_rechecks_other_databases_in_the_same_bucket() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    let output = run(&mut page,&loader,r#"
        const bucket = await navigator.storageBuckets.open('shared',{quota:1048576});
        const databases = [];
        for (const name of ['first','second']) {
            databases.push(await new Promise((resolve,reject) => {
                const request = bucket.indexedDB.open(name,1);
                request.onupgradeneeded = () => request.result.createObjectStore('records');
                request.onerror = () => reject(request.error);
                request.onsuccess = () => resolve(request.result);
            }));
        }
        const usage = (await bucket.estimate()).usage;
        await navigator.storageBuckets.open('shared',{quota:usage + 98304});
        let release = false, successful = 0, ready;
        const bothRequests = new Promise(resolve => ready = resolve);
        const outcomes = databases.map(db => new Promise(resolve => {
            const tx = db.transaction('records','readwrite'), store = tx.objectStore('records');
            tx.oncomplete = () => resolve('complete');
            tx.onabort = () => resolve(tx.error.name);
            store.put(new Uint8Array(65536),1).onsuccess = () => {
                if (++successful === 2) ready();
                const keepActive = () => { store.get(1).onsuccess = () => { if (!release) keepActive(); }; };
                keepActive();
            };
        }));
        await bothRequests;
        release = true;
        const settled = (await Promise.all(outcomes)).sort();
        let records = 0;
        for (const db of databases) { records += await result(db.transaction('records').objectStore('records').count()); db.close(); }
        return {successful,settled,records};
    "#).await;
    assert_eq!(
        output,
        r#"{"successful":2,"settled":["QuotaExceededError","complete"],"records":1}"#
    );
}

#[tokio::test]
async fn idb_sqlite_quota_commit_rechecks_cache_and_opfs_growth() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    let output = run(&mut page,&loader,r#"
        const outcomes = [];
        for (const backend of ['cache','opfs']) {
            const bucket = await navigator.storageBuckets.open(backend,{quota:1048576});
            const db = await new Promise((resolve,reject) => {
                const request = bucket.indexedDB.open('records',1);
                request.onupgradeneeded = () => request.result.createObjectStore('records');
                request.onerror = () => reject(request.error);
                request.onsuccess = () => resolve(request.result);
            });
            const usage = (await bucket.estimate()).usage;
            await navigator.storageBuckets.open(backend,{quota:usage + 98304});
            let release = false, ready;
            const written = new Promise(resolve => ready = resolve);
            const tx = db.transaction('records','readwrite'), store = tx.objectStore('records');
            const settled = new Promise(resolve => {
                tx.oncomplete = () => resolve('unexpected-complete');
                tx.onabort = () => resolve(tx.error.name);
            });
            store.put(new Uint8Array(65536),1).onsuccess = () => {
                ready();
                const keepActive = () => { store.get(1).onsuccess = () => { if (!release) keepActive(); }; };
                keepActive();
            };
            await written;
            if (backend === 'cache') {
                const cache = await bucket.caches.open('cache');
                await cache.put('/reserved',new Response('x'.repeat(65536)));
            } else {
                const root = await bucket.getDirectory(), file = await root.getFileHandle('reserved',{create:true});
                const writer = await file.createWritable();
                await writer.write('x'.repeat(65536));
                await writer.close();
            }
            release = true;
            outcomes.push([backend,await settled,await result(db.transaction('records').objectStore('records').count())]);
            db.close();
        }
        return outcomes;
    "#).await;
    assert_eq!(
        output,
        r#"[["cache","QuotaExceededError",0],["opfs","QuotaExceededError",0]]"#
    );
}

#[tokio::test]
async fn idb_sqlite_request_runs_and_can_abort_while_commit_quota_is_held() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    run(&mut page, &loader, r#"
        globalThis.quotaAbortDatabase = await open('quota-abort', 1, db => db.createObjectStore('records'));
        return 'ready';
    "#).await;
    let buckets = page.storage_bucket_store_for_test();
    let quota_owner = moli_storage_service::storage_bucket_quota_owner(
        &buckets,
        &moli_storage_service::StorageBucketLocator::default_bucket(storage_key()),
    )
    .unwrap();
    let reservation = quota_owner.reserve_commit();
    page.eval(r#"
        globalThis.quotaAbortEvents = [];
        globalThis.quotaAbortTransaction = quotaAbortDatabase.transaction('records', 'readwrite');
        const pending = quotaAbortTransaction.objectStore('records').put('discarded', 1);
        pending.onsuccess = () => { quotaAbortEvents.push('success'); quotaAbortTransaction.abort(); };
        pending.onerror = event => { event.preventDefault(); quotaAbortEvents.push('request:' + pending.error.name); };
        quotaAbortTransaction.onabort = () => quotaAbortEvents.push('abort:' + quotaAbortTransaction.error);
        quotaAbortTransaction.oncomplete = () => quotaAbortEvents.push('unexpected-complete');
    "#).unwrap();
    // A held commit reservation cannot block requests or their rollback.
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "String(quotaAbortEvents.some(event => event.startsWith('abort:')))",
        "true",
        "abort while quota is held",
    )
    .await;
    assert_eq!(
        page.eval("JSON.stringify(quotaAbortEvents)").unwrap(),
        r#"["success","abort:null"]"#
    );
    drop(reservation);
    let final_state = run(&mut page, &loader, r#"
        const next = quotaAbortDatabase.transaction('records', 'readwrite');
        const done = complete(next);
        next.objectStore('records').put('kept', 2);
        await done;
        const count = await result(quotaAbortDatabase.transaction('records').objectStore('records').count());
        quotaAbortDatabase.close();
        return {events:quotaAbortEvents, count};
    "#).await;
    assert_eq!(
        final_state,
        r#"{"events":["success","abort:null"],"count":1}"#
    );
}
