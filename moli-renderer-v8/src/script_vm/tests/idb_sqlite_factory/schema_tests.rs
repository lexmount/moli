use super::*;

#[tokio::test]
async fn borrowed_dom_string_lists_distinguish_database_and_transaction_names() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    run(
        &mut page,
        &loader,
        r#"
        globalThis.db = await open('names',1,db => {
            db.createObjectStore('zebra');
            db.createObjectStore('alpha');
        });
        const tx = db.transaction('zebra');
        globalThis.subset = tx.objectStoreNames;
        await complete(tx);
        return true;
    "#,
    )
    .await;
    page.eval(
        r#"
        const names = db.objectStoreNames;
        const namesProto = Object.getPrototypeOf(names);
        const subsetProto = Object.getPrototypeOf(subset);
    "#,
    )
    .unwrap();
    let result = run(&mut page, &loader, r#"
        if (Reflect.get(namesProto, 'length', names) !== 2 || namesProto.item.call(names, 0) !== 'alpha' || namesProto.item.call(names, 1) !== 'zebra') return 'order';
        if (namesProto.item.call(names, 2) !== null || !namesProto.contains.call(names, 'alpha') || namesProto.contains.call(names, 'ALPHA')) return 'lookup';
        if (Reflect.get(subsetProto, 'length', subset) !== 1 || subsetProto.contains.call(subset, 'alpha') || !subsetProto.contains.call(subset, 'zebra')) return 'scope';
        db.close();
        return true;
    "#).await;
    assert_eq!(result, "true");
}

#[tokio::test]
async fn idb_sqlite_schema_validates_key_paths_synchronously_without_poisoning_upgrade() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    let output = run(&mut page, &loader, r#"
        const errors = [];
        const check = (expected, action) => {
            let actual = 'no exception';
            try { action(); } catch (error) { actual = error.name; }
            if (actual !== expected) throw Error(`${expected}: got ${actual}`);
            errors.push(actual);
        };
        const db = await open('schema', 1, db => {
            const store = db.createObjectStore('records', {keyPath:'id'});
            store.createIndex('group','group');
            for (const keyPath of ['j a', 'a..b', []]) {
                check('SyntaxError', () => db.createObjectStore('invalid', {keyPath}));
                check('SyntaxError', () => store.createIndex('invalid', keyPath));
            }
            // createObjectStore checks syntax before duplicate names; createIndex
            // checks duplicate names first. Both check InvalidAccess afterward.
            check('SyntaxError', () => db.createObjectStore('records', {keyPath:'j a'}));
            check('ConstraintError', () => store.createIndex('group', 'j a'));
            check('SyntaxError', () => db.createObjectStore('invalid', {keyPath:['j a'], autoIncrement:true}));
            check('SyntaxError', () => store.createIndex('invalid', ['j a'], {multiEntry:true}));
            check('ConstraintError', () => db.createObjectStore('records', {keyPath:['id'], autoIncrement:true}));
            check('ConstraintError', () => store.createIndex('group', ['id'], {multiEntry:true}));
            check('InvalidAccessError', () => db.createObjectStore('invalid', {keyPath:['id'], autoIncrement:true}));
            check('InvalidAccessError', () => store.createIndex('invalid', ['id'], {multiEntry:true}));
            store.put({id:1, group:'ok'});
        });
        check('InvalidStateError', () => db.createObjectStore('invalid', {keyPath:'j a', autoIncrement:true}));
        const store = db.transaction('records').objectStore('records');
        check('InvalidStateError', () => store.createIndex('invalid', ['j a'], {multiEntry:true}));
        const value = await result(store.index('group').get('ok'));
        const names = [...db.objectStoreNames];
        db.close();
        return {errors, value, names};
    "#).await;
    assert_eq!(
        output,
        r#"{"errors":["SyntaxError","SyntaxError","SyntaxError","SyntaxError","SyntaxError","SyntaxError","SyntaxError","ConstraintError","SyntaxError","SyntaxError","ConstraintError","ConstraintError","InvalidAccessError","InvalidAccessError","InvalidStateError","InvalidStateError"],"value":{"id":1,"group":"ok"},"names":["records"]}"#
    );
}

#[tokio::test]
async fn borrowed_transactions_keep_their_store_scope_after_completion() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    run(
        &mut page,
        &loader,
        r#"
        globalThis.db = await open('scope', 1, db => {
            db.createObjectStore('first');
            db.createObjectStore('second');
        });
        globalThis.tx = db.transaction('second','readwrite');
        tx.objectStore('second').put('sample', 2);
        await complete(tx);
        return true;
    "#,
    )
    .await;
    page.eval(
        r#"
        const proto = Object.getPrototypeOf(tx);
    "#,
    )
    .unwrap();
    let result = run(&mut page, &loader, r#"
        if (Reflect.get(proto, 'db', tx) !== db || Reflect.get(proto, 'mode', tx) !== 'readwrite' || Reflect.get(proto, 'error', tx) !== null) return 'metadata';
        const names = Reflect.get(proto, 'objectStoreNames', tx);
        if (names.length !== 1 || names.item(0) !== 'second') return 'scope';
        for (const fn of [() => proto.objectStore.call(tx, 'second'), () => proto.abort.call(tx), () => proto.commit.call(tx)]) {
            try { fn(); return 'active'; }
            catch (e) { if (e.name !== 'InvalidStateError') throw e; }
        }
        db.close();
        return true;
    "#).await;
    assert_eq!(result, "true");
}
