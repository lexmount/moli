use super::*;
use moli_url::origin_ascii_serialization;

#[test]
fn indexed_db_first_use_ignores_public_constructor_overrides() {
    let fixture = include_str!("../../../tests/fixtures/indexeddb-first-use.js");
    for mode in ["number", "function", "getter", "delete"] {
        let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-first-use.test/");
        assert_eq!(
            vm.lazy_constructor_materialization_count_for_test("IDBFactory")
                .expect("initial IDBFactory materialization count"),
            0,
            "{mode}: IDBFactory must remain lazy before the probe"
        );
        assert_eq!(
            vm.eval(&format!("({fixture})({mode:?})"))
                .unwrap_or_else(|error| panic!("{mode}: first IndexedDB access failed: {error}")),
            "ok"
        );
        assert_eq!(
            vm.lazy_constructor_materialization_count_for_test("IDBFactory")
                .expect("final IDBFactory materialization count"),
            1,
            "{mode}: first IndexedDB access must materialize the intrinsic exactly once"
        );
    }
}

#[test]
fn indexed_db_runtime_state_is_created_on_first_use_without_window_slots() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-lazy-runtime.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const slots = [
    "__moliWindowIndexedDB",
    "__moliIndexedDbTaskQueue",
    "__moliIndexedDbOpenDatabases",
    "__moliIndexedDbBlockedOpenQueue",
    "__moliIndexedDbReadwriteTransactionQueue"
  ];
  const before = slots.map((name) => Object.prototype.hasOwnProperty.call(window, name));
  const descriptor = Object.getOwnPropertyDescriptor(window, "indexedDB");
  const factory = indexedDB;
  const after = slots.map((name) => Object.prototype.hasOwnProperty.call(window, name));
  return JSON.stringify({
    before,
    after,
    descriptor: {
      present: !!descriptor,
      enumerable: !!descriptor?.enumerable,
      configurable: !!descriptor?.configurable,
      hasGetter: typeof descriptor?.get === "function"
    },
    constructors: [typeof IDBFactory, typeof IDBRequest, typeof IDBDatabase],
    factory: {
      type: typeof factory,
      open: typeof factory.open,
      branded: factory instanceof IDBFactory
    }
  });
})()
"#,
        )
        .expect("indexeddb runtime state probe should evaluate");

    assert_eq!(
        result,
        r#"{"before":[false,false,false,false,false],"after":[false,false,false,false,false],"descriptor":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true},"constructors":["function","function","function"],"factory":{"type":"object","open":"function","branded":true}}"#
    );
}

#[test]
fn indexed_db_ignores_legacy_window_slot_names() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-legacy-slot-poison.test/");

    vm.eval(
        r#"
(() => {
  const poisonFactory = { open: () => { throw new Error("poisoned factory"); } };
  window.__moliWindowIndexedDB = poisonFactory;
  window.__moliIndexedDbTaskQueue = [{ __poisoned: "task" }];
  window.__moliIndexedDbOpenDatabases = [{ __poisoned: "open" }];
  window.__moliIndexedDbBlockedOpenQueue = [{ __poisoned: "blocked" }];
  window.__moliIndexedDbReadwriteTransactionQueue = [{ __poisoned: "readwrite" }];

  const factory = indexedDB;
  globalThis.__indexedDbLegacySlotResult = "pending";
  const open = factory.open("app", 1);
  open.onerror = () => {
    globalThis.__indexedDbLegacySlotResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    globalThis.__indexedDbLegacySlotResult = JSON.stringify({
      ignoredFactory: factory !== poisonFactory,
      sameFactory: indexedDB === factory,
      brandedFactory: factory instanceof IDBFactory,
      brandedDatabase: open.result instanceof IDBDatabase,
      poisonedTaskSlotStillPageOwned: window.__moliIndexedDbTaskQueue?.[0]?.__poisoned === "task"
    });
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb legacy slot poison workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbLegacySlotResult)")
        .expect("indexeddb legacy slot poison result should be readable");

    assert_eq!(
        result,
        r#"{"ignoredFactory":true,"sameFactory":true,"brandedFactory":true,"brandedDatabase":true,"poisonedTaskSlotStillPageOwned":true}"#
    );
}

#[tokio::test]
async fn indexed_db_databases_returns_committed_name_version_snapshot() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-databases-list.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbDatabasesResult = "pending";
  function openDb(name, version) {
    return new Promise((resolve, reject) => {
      const request = indexedDB.open(name, version);
      request.onupgradeneeded = () => {};
      request.onerror = () => reject(request.error && request.error.name);
      request.onsuccess = () => {
        request.result.close();
        resolve();
      };
    });
  }
  Promise.resolve()
    .then(() => openDb("beta", 2))
    .then(() => openDb("alpha", 1))
    .then(() => {
      const setterHits = [];
      for (const key of ["name", "version"]) {
        Object.defineProperty(Object.prototype, key, {
          configurable: true,
          set(value) { setterHits.push(`${key}:${typeof value}`); }
        });
      }
      return indexedDB.databases().finally(() => {
        for (const key of ["name", "version"]) {
          delete Object.prototype[key];
        }
      }).then(databases => ({ databases, setterHits }));
    })
    .then(({ databases, setterHits }) => {
      const firstNameDescriptor = Object.getOwnPropertyDescriptor(databases[0], "name");
      const firstVersionDescriptor = Object.getOwnPropertyDescriptor(databases[0], "version");
      globalThis.__indexedDbDatabasesResult = JSON.stringify({
        promiseBrand: indexedDB.databases() instanceof Promise,
        entries: databases.map(database => `${database.name}:${database.version}`),
        objectKeys: databases.map(database => Object.keys(database).join(",")),
        firstNameDescriptor,
        firstVersionDescriptor,
        setterHits
      });
    }, error => {
      globalThis.__indexedDbDatabasesResult = `rejected:${error && error.name}`;
    });
  return "scheduled";
})()
"#,
    )
    .expect("indexedDB databases list workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbDatabasesResult !== 'pending')",
        "true",
        "IndexedDB databases list should advance",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__indexedDbDatabasesResult)")
        .expect("indexedDB databases list result should be readable");

    assert_eq!(
        result,
        r#"{"promiseBrand":true,"entries":["alpha:1","beta:2"],"objectKeys":["name,version","name,version"],"firstNameDescriptor":{"value":"alpha","writable":true,"enumerable":true,"configurable":true},"firstVersionDescriptor":{"value":1,"writable":true,"enumerable":true,"configurable":true},"setterHits":[]}"#
    );
}

#[tokio::test]
async fn indexed_db_databases_resolves_from_child_message_handler() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-child-databases-message.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbChildDatabasesMessages = [];
  globalThis.__indexedDbChildDatabasesReady = false;
  const frame = document.createElement("iframe");
  frame.srcdoc = `
    <script>
      window.onmessage = () => {
        indexedDB.databases().then(
          () => parent.postMessage({ result: "resolved" }, "*"),
          error => parent.postMessage({ result: error && error.name }, "*")
        );
      };
      parent.postMessage({ kind: "ready" }, "*");
    </` + `script>`;
  window.onmessage = event => {
    if (event.data && event.data.kind === "ready") {
      globalThis.__indexedDbChildDatabasesReady = true;
      return;
    }
    globalThis.__indexedDbChildDatabasesMessages.push({
      data: event.data,
      sourceIsChild: event.source === frame.contentWindow
    });
  };
  (document.body || document.documentElement || document).appendChild(frame);
  globalThis.__indexedDbChildDatabasesFrame = frame;
  return "ready";
})()
"#,
    )
    .expect("child databases message setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbChildDatabasesReady)",
        "true",
        "srcdoc IndexedDB child should publish its ready fact",
    )
    .await;
    vm.eval("__indexedDbChildDatabasesFrame.contentWindow.postMessage({}, '*')")
        .expect("child databases message should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbChildDatabasesMessages.length)",
        "1",
        "child IndexedDB databases response should arrive",
    )
    .await;

    let result = vm
        .eval("JSON.stringify(globalThis.__indexedDbChildDatabasesMessages)")
        .expect("child databases message result should evaluate");
    assert_eq!(
        result,
        r#"[{"data":{"result":"resolved"},"sourceIsChild":true}]"#
    );
}

#[test]
fn indexed_db_internal_slots_are_not_object_own_properties() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-private-slots.test/");

    vm.eval(
        r#"
(() => {
  const hiddenPrefixes = ["__moliIndexedDb", "moli.IndexedDb"];
  const leaks = {};
  function remember(name, value) {
    if (value === null || (typeof value !== "object" && typeof value !== "function")) {
      return value;
    }
    const own = Reflect.ownKeys(value)
      .map((key) => String(key))
      .filter((key) => hiddenPrefixes.some((prefix) => key.startsWith(prefix)));
    if (own.length) {
      leaks[name] = own;
    }
    return value;
  }

  globalThis.__indexedDbPrivateSlotVisibilityResult = "pending";
  const open = remember("openRequest", remember("factory", indexedDB).open("app", 1));
  open.onerror = () => {
    globalThis.__indexedDbPrivateSlotVisibilityResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    const db = remember("upgradeDatabase", open.result);
    const tx = remember("upgradeTransaction", open.transaction);
    const store = remember("upgradeObjectStore", db.createObjectStore("posts"));
    remember("upgradeIndex", store.createIndex("by-tag", "tag"));
    remember("upgradeTransactionAfterStore", tx);
  };
  open.onsuccess = () => {
    remember("openRequestDone", open);
    const db = remember("database", open.result);
    const writeTx = remember("writeTransaction", db.transaction("posts", "readwrite"));
    const writeStore = remember("writeObjectStore", writeTx.objectStore("posts"));
    const putReq = remember("putRequest", writeStore.put({ tag: "news", value: "one" }, "a"));
    putReq.onsuccess = () => remember("putRequestDone", putReq);
    writeTx.oncomplete = () => {
      remember("writeTransactionDone", writeTx);
      const readTx = remember("readTransaction", db.transaction("posts"));
      const readStore = remember("readObjectStore", readTx.objectStore("posts"));
      const index = remember("readIndex", readStore.index("by-tag"));
      const range = remember("keyRange", IDBKeyRange.only("news"));
      const cursorReq = remember("cursorRequest", index.openCursor(range));
      cursorReq.onsuccess = () => {
        remember("cursorRequestDone", cursorReq);
        const cursor = remember("cursor", cursorReq.result);
        if (!cursor) {
          globalThis.__indexedDbPrivateSlotVisibilityResult = "missing-cursor";
          return;
        }
        const leakKeys = Object.keys(leaks).sort();
        globalThis.__indexedDbPrivateSlotVisibilityResult = leakKeys.length
          ? `leaks:${JSON.stringify(leaks)}`
          : `ok:${cursor.key}:${cursor.primaryKey}:${cursor.value.value}`;
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb private slot visibility workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbPrivateSlotVisibilityResult)")
        .expect("indexeddb private slot visibility result should be readable");

    assert_eq!(result, "ok:news:a:one");
}

#[test]
fn indexed_db_request_state_and_event_handlers_are_inherited() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-request-enumerable.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbRequestEnumerableResult = "pending";
  const open = indexedDB.open(`app-${Math.random()}`, 1);
  const openKeys = Object.keys(open).sort();
  const openSourceIsNull = open.source === null;
  const openTransactionIsNull = open.transaction === null;
  const openHandlers = [
    Object.hasOwn(open, "onupgradeneeded"),
    Object.hasOwn(open, "onblocked")
  ];
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const databaseKeys = Object.keys(db).sort();
    const databaseHandlers = [
      Object.hasOwn(db, "onabort"),
      Object.hasOwn(db, "onclose"),
      Object.hasOwn(db, "onerror"),
      Object.hasOwn(db, "onversionchange")
    ];
    const tx = db.transaction("kv");
    const transactionKeys = Object.keys(tx).sort();
    const transactionHandlers = [
      Object.hasOwn(tx, "onabort"),
      Object.hasOwn(tx, "oncomplete"),
      Object.hasOwn(tx, "onerror")
    ];
    const request = tx.objectStore("kv").get("missing");
    globalThis.__indexedDbRequestEnumerableResult = JSON.stringify({
      openKeys,
      openHandlers,
      databaseKeys,
      databaseHandlers,
      databaseVersion: db.version,
      databaseStores: db.objectStoreNames.contains("kv"),
      transactionKeys,
      transactionHandlers,
      transactionMode: tx.mode,
      transactionStores: tx.objectStoreNames.contains("kv"),
      requestKeys: Object.keys(request).sort(),
      requestHandlers: [
        Object.hasOwn(request, "onupgradeneeded"),
        Object.hasOwn(request, "onblocked")
      ],
      openSourceIsNull,
      openTransactionIsNull,
      initialReadyState: request.readyState
    });
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb request enumerable workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbRequestEnumerableResult)")
        .expect("indexeddb request enumerable result should be readable");

    assert_eq!(
        result,
        r#"{"openKeys":[],"openHandlers":[false,false],"databaseKeys":[],"databaseHandlers":[false,false,false,false],"databaseVersion":1,"databaseStores":true,"transactionKeys":[],"transactionHandlers":[false,false,false],"transactionMode":"readonly","transactionStores":true,"requestKeys":[],"requestHandlers":[false,false],"openSourceIsNull":true,"openTransactionIsNull":true,"initialReadyState":"pending"}"#
    );
}

#[test]
fn indexed_db_dom_string_list_methods_are_declared() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-dom-string-list-declared.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbDomStringListResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    const list = open.result.objectStoreNames;
    const prototype = Reflect.getPrototypeOf(list);
    const contains = Object.getOwnPropertyDescriptor(prototype, "contains");
    const item = Object.getOwnPropertyDescriptor(prototype, "item");
    const length = Object.getOwnPropertyDescriptor(prototype, "length");
    const index = Object.getOwnPropertyDescriptor(list, "0");
    const ArrayConstructor = Array;
    const originalValues = ArrayConstructor.prototype.values;
    const originalGetPrototypeOf = Object.getPrototypeOf;
    const poisoned = () => {
      throw new Error("public Array prototype was observed");
    };
    ArrayConstructor.prototype.values = poisoned;
    Object.getPrototypeOf = poisoned;
    globalThis.Array = undefined;
    try {
      list[0] = "changed";
      const deleted = delete list[0];
      let constructorError = "none";
      try {
        new DOMStringList();
      } catch (error) {
        constructorError = error && error.name;
      }
      globalThis.__indexedDbDomStringListResult = JSON.stringify({
        isArray: ArrayConstructor.isArray(list),
        brand: list instanceof DOMStringList,
        prototypeParent: Reflect.getPrototypeOf(prototype) === Object.prototype,
        ownNames: Object.getOwnPropertyNames(list).sort(),
        keys: Object.keys(list).sort(),
        indexDescriptor: [
          index.enumerable,
          index.writable,
          index.configurable,
          index.value
        ],
        mutationBlocked: list[0] === "kv" && deleted === false,
        prototypeDescriptors: [
          contains.enumerable,
          contains.writable,
          contains.configurable,
          contains.value.name,
          contains.value.length,
          item.enumerable,
          item.writable,
          item.configurable,
          item.value.name,
          item.value.length,
          length.enumerable,
          typeof length.get
        ],
        iteratorIntrinsic:
          prototype[Symbol.iterator] === originalValues &&
          [...list].join(",") === "kv",
        constructorError,
        containsKv: list.contains("kv"),
        containsMissing: list.contains("missing"),
        item0: list.item(0),
        item1Null: list.item(1) === null
      });
    } finally {
      ArrayConstructor.prototype.values = originalValues;
      Object.getPrototypeOf = originalGetPrototypeOf;
      globalThis.Array = ArrayConstructor;
    }
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb DOMStringList declaration workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbDomStringListResult)")
        .expect("indexeddb DOMStringList declaration result should be readable");

    assert_eq!(
        result,
        r#"{"isArray":false,"brand":true,"prototypeParent":true,"ownNames":["0"],"keys":["0"],"indexDescriptor":[true,false,true,"kv"],"mutationBlocked":true,"prototypeDescriptors":[true,true,true,"contains",1,true,true,true,"item",1,true,"function"],"iteratorIntrinsic":true,"constructorError":"TypeError","containsKv":true,"containsMissing":false,"item0":"kv","item1Null":true}"#
    );
}

#[test]
fn indexed_db_ignores_legacy_object_slot_names() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-legacy-object-slot-poison.test/");

    vm.eval(
        r#"
(() => {
  const legacySlots = [
    "__moliIndexedDbEventListeners",
    "__moliIndexedDbPendingResult",
    "__moliIndexedDbPendingError",
    "__moliIndexedDbRequestBlockedDispatched",
    "__moliIndexedDbDatabaseHandle",
    "__moliIndexedDbDatabaseMetadata",
    "__moliIndexedDbDatabaseUpgradeTransaction",
    "__moliIndexedDbDatabaseKey",
    "__moliIndexedDbDatabaseClosed",
    "__moliIndexedDbTransactionHandle",
    "__moliIndexedDbTransactionActive",
    "__moliIndexedDbTransactionFinished",
    "__moliIndexedDbTransactionAborted",
    "__moliIndexedDbTransactionStarted",
    "__moliIndexedDbTransactionStartScheduled",
    "__moliIndexedDbTransactionDbKey",
    "__moliIndexedDbTransactionOperationQueue",
    "__moliIndexedDbTransactionPending",
    "__moliIndexedDbTransactionCommitScheduled",
    "__moliIndexedDbTransactionAbortDispatched",
    "__moliIndexedDbObjectStoreName",
    "__moliIndexedDbObjectStoreMetadata",
    "__moliIndexedDbIndexMarker",
    "__moliIndexedDbKeyRangeMarker",
    "__moliIndexedDbCursorRequest",
    "__moliIndexedDbCursorEntries",
    "__moliIndexedDbCursorPosition",
    "__moliIndexedDbCursorKeyOnly",
    "__moliIndexedDbTaskKind"
  ];
  function poison(value) {
    if (value === null || (typeof value !== "object" && typeof value !== "function")) {
      return value;
    }
    for (const slot of legacySlots) {
      value[slot] = { poisoned: slot };
    }
    return value;
  }

  globalThis.__indexedDbLegacyObjectSlotResult = "pending";
  const open = poison(poison(indexedDB).open("app", 1));
  open.onerror = () => {
    globalThis.__indexedDbLegacyObjectSlotResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    const db = poison(open.result);
    poison(open.transaction);
    const store = poison(db.createObjectStore("posts"));
    poison(store.createIndex("by-tag", "tag"));
  };
  open.onsuccess = () => {
    poison(open);
    const db = poison(open.result);
    const tx = poison(db.transaction("posts", "readwrite"));
    const store = poison(tx.objectStore("posts"));
    const putReq = poison(store.put({ tag: "news", value: "one" }, "a"));
    putReq.onerror = () => {
      globalThis.__indexedDbLegacyObjectSlotResult = `put-error:${putReq.error && putReq.error.name}`;
    };
    tx.onerror = () => {
      globalThis.__indexedDbLegacyObjectSlotResult = `write-error:${tx.error && tx.error.name}`;
    };
    tx.oncomplete = () => {
      const readTx = poison(db.transaction("posts"));
      const readStore = poison(readTx.objectStore("posts"));
      const index = poison(readStore.index("by-tag"));
      const range = poison(IDBKeyRange.only("news"));
      const cursorReq = poison(index.openCursor(range));
      cursorReq.onerror = () => {
        globalThis.__indexedDbLegacyObjectSlotResult = `cursor-error:${cursorReq.error && cursorReq.error.name}`;
      };
      cursorReq.onsuccess = () => {
        poison(cursorReq);
        const cursor = poison(cursorReq.result);
        globalThis.__indexedDbLegacyObjectSlotResult = cursor
          ? `ok:${cursor.key}:${cursor.primaryKey}:${cursor.value.value}`
          : "missing-cursor";
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb legacy object slot poison workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbLegacyObjectSlotResult)")
        .expect("indexeddb legacy object slot poison result should be readable");

    assert_eq!(result, "ok:news:a:one");
}

#[test]
fn indexed_db_runtime_owner_ignores_object_prototype_pollution() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://indexeddb-runtime-prototype-pollution.test/",
    );

    vm.eval(
        r#"
(() => {
  const poisonFactory = {
    open() {
      throw new Error("poisoned inherited factory");
    }
  };
  const pollutedKeys = [
    "factory",
    "factoryInitialized",
    "taskQueue",
    "openDatabases",
    "blockedOpenQueue",
    "readwriteTransactionQueue",
    "moli.IndexedDb.runtime.factory",
    "moli.IndexedDb.runtime.factoryInitialized",
    "moli.IndexedDb.runtime.taskQueue",
    "moli.IndexedDb.runtime.openDatabases",
    "moli.IndexedDb.runtime.blockedOpenQueue",
    "moli.IndexedDb.runtime.readwriteTransactionQueue"
  ];
  function cleanup() {
    for (const key of pollutedKeys) {
      delete Object.prototype[key];
    }
  }

  Object.prototype.factory = poisonFactory;
  Object.prototype.factoryInitialized = true;
  Object.prototype.taskQueue = [{ poisoned: "task" }];
  Object.prototype.openDatabases = [{ poisoned: "open" }];
  Object.prototype.blockedOpenQueue = [{ poisoned: "blocked" }];
  Object.prototype.readwriteTransactionQueue = [{ poisoned: "readwrite" }];
  Object.prototype["moli.IndexedDb.runtime.factory"] = poisonFactory;
  Object.prototype["moli.IndexedDb.runtime.factoryInitialized"] = true;
  Object.prototype["moli.IndexedDb.runtime.taskQueue"] = [{ poisoned: "private-task" }];
  Object.prototype["moli.IndexedDb.runtime.openDatabases"] = [{ poisoned: "private-open" }];
  Object.prototype["moli.IndexedDb.runtime.blockedOpenQueue"] = [{ poisoned: "private-blocked" }];
  Object.prototype["moli.IndexedDb.runtime.readwriteTransactionQueue"] = [{ poisoned: "private-readwrite" }];

  globalThis.__indexedDbRuntimePrototypePollutionResult = "pending";
  try {
    const factory = indexedDB;
    const openType = typeof factory.open;
    if (openType !== "function") {
      cleanup();
      globalThis.__indexedDbRuntimePrototypePollutionResult = `bad-factory:${openType}`;
      return "scheduled";
    }
    const open = factory.open("app", 1);
    open.onerror = () => {
      const name = open.error && open.error.name;
      cleanup();
      globalThis.__indexedDbRuntimePrototypePollutionResult = `open-error:${name}`;
    };
    open.onupgradeneeded = () => {
      open.result.createObjectStore("kv");
    };
    open.onsuccess = () => {
      const result = {
        ignoredFactory: factory !== poisonFactory,
        sameFactory: indexedDB === factory,
        brandedFactory: factory instanceof IDBFactory,
        brandedDatabase: open.result instanceof IDBDatabase,
        inheritedTaskQueueStillPoisoned: Object.prototype.taskQueue?.[0]?.poisoned === "task"
      };
      cleanup();
      globalThis.__indexedDbRuntimePrototypePollutionResult = JSON.stringify(result);
    };
  } catch (error) {
    cleanup();
    globalThis.__indexedDbRuntimePrototypePollutionResult = `throw:${error && error.message}`;
  }
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb runtime prototype pollution workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks(
            "String(globalThis.__indexedDbRuntimePrototypePollutionResult)",
        )
        .expect("indexeddb runtime prototype pollution result should be readable");

    assert_eq!(
        result,
        r#"{"ignoredFactory":true,"sameFactory":true,"brandedFactory":true,"brandedDatabase":true,"inheritedTaskQueueStillPoisoned":true}"#
    );
}

#[test]
fn indexed_db_dispatch_event_preserves_utf16_event_names() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-event-type.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const request = indexedDB.open("app");
            const calls = [];
            for (const name of ["\ud800", "\ud801", "\ufffd"]) {
                request.addEventListener(name, () => calls.push(name.charCodeAt(0)));
            }
            request.dispatchEvent(new Event("\ud800"));
            request.dispatchEvent(new Event("\ud801"));
            return calls.join();
        })()
    "#,
        )
        .expect("dispatch IDB events with unpaired surrogates");
    assert_eq!(result, "55296,55297");
}

#[test]
fn indexed_db_dispatch_event_rejects_fake_receiver_without_host_panic() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-dispatch-fake-receiver.test/");

    let result = vm
        .eval(
            r#"
(() => {
  try {
    IDBRequest.prototype.dispatchEvent.call({}, new Event("success"));
    return "no-throw";
  } catch (error) {
    return `${error && error.name}:${error instanceof TypeError}`;
  }
})()
"#,
        )
        .expect("fake IDB dispatchEvent receiver probe should evaluate");

    assert_eq!(result, "TypeError:true");
}

#[test]
fn indexed_db_internal_dictionaries_ignore_object_prototype_pollution() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-internal-dict-pollution.test/");

    vm.eval(
        r#"
(() => {
  let inheritedSuccessCalled = false;
  const pollutedKeys = ["success", "posts", "by-tag", "indexes", "indexNames"];
  function cleanup() {
    for (const key of pollutedKeys) {
      delete Object.prototype[key];
    }
  }

  Object.prototype.success = [() => {
    inheritedSuccessCalled = true;
  }];
  Object.prototype.posts = { name: "poisoned-store", indexNames: [] };
  Object.prototype["by-tag"] = {
    name: "poisoned-index",
    keyPath: "wrong",
    unique: true,
    multiEntry: false
  };
  Object.prototype.indexes = { "by-tag": Object.prototype["by-tag"] };
  Object.prototype.indexNames = ["by-tag"];

  globalThis.__indexedDbInternalDictionaryPollutionResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onerror = () => {
    const name = open.error && open.error.name;
    cleanup();
    globalThis.__indexedDbInternalDictionaryPollutionResult = `open-error:${name}`;
  };
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts");
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("posts", "readwrite");
    const writeStore = writeTx.objectStore("posts");
    const putReq = writeStore.put({ tag: "news", value: "one" }, "a");
    putReq.onerror = () => {
      const name = putReq.error && putReq.error.name;
      cleanup();
      globalThis.__indexedDbInternalDictionaryPollutionResult = `put-error:${name}`;
    };
    writeTx.onerror = () => {
      const name = writeTx.error && writeTx.error.name;
      cleanup();
      globalThis.__indexedDbInternalDictionaryPollutionResult = `write-error:${name}`;
    };
    writeTx.oncomplete = () => {
      const readTx = db.transaction("posts");
      const readStore = readTx.objectStore("posts");
      const index = readStore.index("by-tag");
      const cursorReq = index.openCursor(IDBKeyRange.only("news"));
      cursorReq.onerror = () => {
        const name = cursorReq.error && cursorReq.error.name;
        cleanup();
        globalThis.__indexedDbInternalDictionaryPollutionResult = `cursor-error:${name}`;
      };
      cursorReq.onsuccess = () => {
        const cursor = cursorReq.result;
        const result = cursor
          ? {
              inheritedSuccessCalled,
              key: cursor.key,
              primaryKey: cursor.primaryKey,
              value: cursor.value.value
            }
          : { inheritedSuccessCalled, missingCursor: true };
        cleanup();
        globalThis.__indexedDbInternalDictionaryPollutionResult = JSON.stringify(result);
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb internal dictionary pollution workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks(
            "String(globalThis.__indexedDbInternalDictionaryPollutionResult)",
        )
        .expect("indexeddb internal dictionary pollution result should be readable");

    assert_eq!(
        result,
        r#"{"inheritedSuccessCalled":false,"key":"news","primaryKey":"a","value":"one"}"#
    );
}

#[test]
fn storage_runtime_containers_are_created_on_first_use() {
    let mut vm = new_storage_page_task_executor_test_vm("https://storage-lazy-runtime.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const slots = [
    "__moliWindowLocalStorage",
    "__moliWindowSessionStorage"
  ];
  const before = slots.map((name) => Object.prototype.hasOwnProperty.call(window, name));
  const localDescriptor = Object.getOwnPropertyDescriptor(window, "localStorage");
  const sessionDescriptor = Object.getOwnPropertyDescriptor(window, "sessionStorage");
  const local = localStorage;
  const afterLocal = slots.map((name) => Object.prototype.hasOwnProperty.call(window, name));
  const session = sessionStorage;
  const afterSession = slots.map((name) => Object.prototype.hasOwnProperty.call(window, name));
  local.setItem("k", "v");
  session.setItem("s", "w");
  return JSON.stringify({
    before,
    afterLocal,
    afterSession,
    descriptors: [
      !!localDescriptor,
      typeof localDescriptor?.get,
      !!sessionDescriptor,
      typeof sessionDescriptor?.get
    ],
    constructorType: typeof Storage,
    instances: [local instanceof Storage, session instanceof Storage],
    methods: [typeof local.getItem, typeof session.getItem],
    values: [local.getItem("k"), session.getItem("s")]
  });
})()
"#,
        )
        .expect("storage runtime state probe should evaluate");

    assert_eq!(
        result,
        r#"{"before":[false,false],"afterLocal":[false,false],"afterSession":[false,false],"descriptors":[true,"function",true,"function"],"constructorType":"function","instances":[true,true],"methods":["function","function"],"values":["v","w"]}"#
    );
}

#[test]
fn indexed_db_can_roundtrip_a_record() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-roundtrip.test/");

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onerror = () => {
    globalThis.__indexedDbResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const writeStore = writeTx.objectStore("kv");
    const putReq = writeStore.put({ value: 42 }, "answer");
    putReq.onerror = () => {
      globalThis.__indexedDbResult = `put-error:${putReq.error && putReq.error.name}`;
    };
    writeTx.onerror = () => {
      globalThis.__indexedDbResult = `write-error:${writeTx.error && writeTx.error.name}`;
    };
    writeTx.oncomplete = () => {
      const readTx = db.transaction("kv");
      const store = readTx.objectStore("kv");
      const getReq = store.get("answer");
      getReq.onerror = () => {
        globalThis.__indexedDbResult = `get-error:${getReq.error && getReq.error.name}`;
      };
      getReq.onsuccess = () => {
        const keyReq = store.getKey("answer");
        keyReq.onerror = () => {
          globalThis.__indexedDbResult = `getkey-error:${keyReq.error && keyReq.error.name}`;
        };
        keyReq.onsuccess = () => {
          const keysReq = store.getAllKeys();
          keysReq.onerror = () => {
            globalThis.__indexedDbResult = `getallkeys-error:${keysReq.error && keysReq.error.name}`;
          };
          keysReq.onsuccess = () => {
            globalThis.__indexedDbResult = `${getReq.result.value}|${keyReq.result}|${keysReq.result.join(",")}|${db.objectStoreNames.contains("kv")}`;
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbResult)")
        .expect("indexeddb result should be readable");

    assert_eq!(result, "42|answer|answer|true");
}

#[tokio::test]
async fn indexed_db_can_roundtrip_crypto_key_internal_slots() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-cryptokey.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCryptoKeyResult = "pending";
  const dbName = `cryptokey-${Math.random()}`;
  const rejectName = promise => promise.then(
    () => "resolved",
    error => error.name
  );
  const open = indexedDB.open(dbName, 1);
  open.onerror = () => {
    globalThis.__indexedDbCryptoKeyResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    const db = open.result;
    Promise.resolve().then(async () => {
      const hmacKey = await crypto.subtle.importKey(
        "raw",
        new Uint8Array([0x30, 0x11, 0x22, 0x33]),
        { name: "HMAC", hash: "SHA-256" },
        false,
        ["sign", "verify"]
      );
      hmacKey.extraProperty = "hi";
      const x25519PrivatePkcs8 = new Uint8Array([
        48, 46, 2, 1, 0, 48, 5, 6, 3, 43, 101, 110, 4, 34, 4, 32,
        200, 131, 142, 118, 208, 87, 223, 183, 216, 201, 90, 105,
        225, 56, 22, 10, 221, 99, 115, 253, 113, 164, 210, 118,
        187, 86, 227, 168, 27, 100, 255, 97
      ]);
      const x25519PublicSpki = new Uint8Array([
        48, 42, 48, 5, 6, 3, 43, 101, 110, 3, 33, 0, 28, 242,
        177, 230, 2, 46, 197, 55, 55, 30, 215, 245, 62, 84, 250,
        17, 84, 216, 62, 152, 235, 100, 234, 81, 250, 229, 179,
        48, 124, 254, 151, 6
      ]);
      const expectedX25519Bits = new Uint8Array([
        39, 104, 64, 157, 250, 185, 158, 194, 59, 140, 137, 185,
        63, 245, 136, 2, 149, 247, 97, 118, 8, 143, 137, 228,
        61, 254, 190, 126, 161, 149, 0, 8
      ]);
      const sameBytes = (left, right) => {
        const a = new Uint8Array(left);
        return a.length === right.length && a.every((value, index) => value === right[index]);
      };
      const x25519Private = await crypto.subtle.importKey(
        "pkcs8",
        x25519PrivatePkcs8,
        "X25519",
        false,
        ["deriveBits"]
      );
      const x25519Public = await crypto.subtle.importKey(
        "spki",
        x25519PublicSpki,
        "X25519",
        true,
        []
      );
      x25519Private.extraProperty = "hi";
      const writeTx = db.transaction("kv", "readwrite");
      writeTx.onerror = event => {
        globalThis.__indexedDbCryptoKeyResult = `write-error:${event.target.error && event.target.error.name}:${event.target.error && event.target.error.message}`;
      };
      const writeStore = writeTx.objectStore("kv");
      writeStore.put(hmacKey, "hmac");
      writeStore.put(x25519Private, "x25519-private");
      writeTx.oncomplete = () => {
        const readStore = db.transaction("kv").objectStore("kv");
        const hmacReq = readStore.get("hmac");
        hmacReq.onerror = () => {
          globalThis.__indexedDbCryptoKeyResult = `get-error:${hmacReq.error && hmacReq.error.name}`;
        };
        hmacReq.onsuccess = () => {
          const x25519Req = readStore.get("x25519-private");
          x25519Req.onerror = () => {
            globalThis.__indexedDbCryptoKeyResult = `get-error:${x25519Req.error && x25519Req.error.name}`;
          };
          x25519Req.onsuccess = () => {
            Promise.resolve().then(async () => {
              const hmacClone = hmacReq.result;
              const x25519Clone = x25519Req.result;
              const data = new TextEncoder().encode("indexeddb key clone");
              const signature = await crypto.subtle.sign("HMAC", hmacKey, data);
              const verified = await crypto.subtle.verify("HMAC", hmacClone, signature, data);
              const hmacExportName = await rejectName(crypto.subtle.exportKey("raw", hmacClone));
              const derived = await crypto.subtle.deriveBits(
                { name: "X25519", public: x25519Public },
                x25519Clone,
                256
              );
              const x25519ExportName = await rejectName(
                crypto.subtle.exportKey("pkcs8", x25519Clone)
              );
              globalThis.__indexedDbCryptoKeyResult = [
                String(hmacClone instanceof CryptoKey),
                String(hmacClone !== hmacKey),
                String(hmacClone.extraProperty),
                [hmacClone.type, hmacClone.extractable, hmacClone.algorithm.name, hmacClone.algorithm.hash.name, hmacClone.algorithm.length].join(":"),
                hmacClone.usages.join(","),
                String(verified),
                hmacExportName,
                String(x25519Clone instanceof CryptoKey),
                String(x25519Clone !== x25519Private),
                String(x25519Clone.extraProperty),
                [x25519Clone.type, x25519Clone.extractable, x25519Clone.algorithm.name].join(":"),
                x25519Clone.usages.join(","),
                String(sameBytes(derived, expectedX25519Bits)),
                x25519ExportName
              ].join("|");
            }).catch(error => {
              globalThis.__indexedDbCryptoKeyResult = `verify-error:${error.name}`;
            });
          };
        };
      };
    }).catch(error => {
      globalThis.__indexedDbCryptoKeyResult = `import-error:${error.name}`;
    });
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb CryptoKey workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbCryptoKeyResult !== 'pending')",
        "true",
        "IndexedDB CryptoKey roundtrip",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__indexedDbCryptoKeyResult)")
        .expect("indexeddb CryptoKey result should be readable");

    assert_eq!(
        result,
        "true|true|undefined|secret:false:HMAC:SHA-256:32|sign,verify|true|InvalidAccessError|true|true|undefined|private:false:X25519|deriveBits|true|InvalidAccessError"
    );
}

#[test]
fn indexed_db_roundtrips_blob_file_and_array_buffer_values() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-blob-value.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbBlobResult = "pending";
  const dbName = `blob-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onerror = () => {
    globalThis.__indexedDbBlobResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("values", { keyPath: "id" });
  };
  open.onsuccess = () => {
    const db = open.result;
    const blob = new Blob(["HELLO_IDB"], { type: "text/plain" });
    const file = new File(["FILE_IDB"], "note.txt", {
      type: "text/custom",
      lastModified: 123
    });
    const writeTx = db.transaction("values", "readwrite");
    writeTx.onerror = () => {
      globalThis.__indexedDbBlobResult = `write-error:${writeTx.error && writeTx.error.name}`;
    };
    writeTx.objectStore("values").put({
      id: 1,
      blob,
      file,
      buffer: new Uint8Array([1, 2, 3, 4, 5]).buffer
    });
    writeTx.oncomplete = () => {
      const get = db.transaction("values").objectStore("values").get(1);
      get.onerror = () => {
        globalThis.__indexedDbBlobResult = `get-error:${get.error && get.error.name}`;
      };
      get.onsuccess = () => {
        const row = get.result;
        Promise.all([row.blob.text(), row.file.text()]).then(([blobText, fileText]) => {
          const view = new Uint8Array(row.buffer);
          globalThis.__indexedDbBlobResult = [
            row.blob instanceof Blob,
            row.blob !== blob,
            row.blob.type,
            row.blob.size,
            blobText,
            row.file instanceof File,
            row.file instanceof Blob,
            row.file !== file,
            row.file.name,
            row.file.type,
            row.file.lastModified,
            fileText,
            view.byteLength,
            view[0]
          ].join("|");
        }, error => {
          globalThis.__indexedDbBlobResult = `blob-error:${error && error.name}`;
        });
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb Blob/File workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbBlobResult)")
        .expect("indexeddb Blob/File result should be readable");

    assert_eq!(
        result,
        "true|true|text/plain|9|HELLO_IDB|true|true|true|note.txt|text/custom|123|FILE_IDB|5|1"
    );
}

#[test]
fn indexed_db_roundtrips_file_list_with_file_graph_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-file-list-value.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbFileListResult = "pending";
  const dbName = `file-list-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onerror = () => {
    globalThis.__indexedDbFileListResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("values", { keyPath: "id" });
  };
  open.onsuccess = () => {
    const db = open.result;
    const transfer = new DataTransfer();
    const file = new File(["FILE_LIST_IDB"], "list.txt", {
      type: "text/list",
      lastModified: 77
    });
    file.expando = "not serialized";
    transfer.items.add(file);
    const list = transfer.files;
    list.expando = "not serialized";

    const writeTx = db.transaction("values", "readwrite");
    writeTx.onerror = () => {
      globalThis.__indexedDbFileListResult =
        `write-error:${writeTx.error && writeTx.error.name}`;
    };
    writeTx.objectStore("values").put({
      id: 1,
      list,
      listAlias: list,
      file
    });
    writeTx.oncomplete = () => {
      const get = db.transaction("values").objectStore("values").get(1);
      get.onerror = () => {
        globalThis.__indexedDbFileListResult = `get-error:${get.error && get.error.name}`;
      };
      get.onsuccess = () => {
        const row = get.result;
        row.file.text().then(text => {
          globalThis.__indexedDbFileListResult = JSON.stringify({
            listBrand: row.list instanceof FileList,
            listPrototype: Object.getPrototypeOf(row.list) === FileList.prototype,
            listDistinct: row.list !== list,
            listAlias: row.list === row.listAlias,
            listLength: row.list.length,
            itemMatchesFile: row.list.item(0) === row.file,
            indexedMatchesFile: row.list[0] === row.file,
            fileBrand: row.file instanceof File && row.file instanceof Blob,
            fileDistinct: row.file !== file,
            fileMetadata: [row.file.name, row.file.type, row.file.lastModified, row.file.size],
            text,
            expandosExcluded:
              row.list.expando === undefined && row.file.expando === undefined
          });
        }, error => {
          globalThis.__indexedDbFileListResult = `file-error:${error && error.name}`;
        });
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb FileList workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbFileListResult)")
        .expect("indexeddb FileList result should be readable");

    assert_eq!(
        result,
        r#"{"listBrand":true,"listPrototype":true,"listDistinct":true,"listAlias":true,"listLength":1,"itemMatchesFile":true,"indexedMatchesFile":true,"fileBrand":true,"fileDistinct":true,"fileMetadata":["list.txt","text/list",77,13],"text":"FILE_LIST_IDB","expandosExcluded":true}"#,
    );
}

#[test]
fn indexed_db_roundtrips_image_data_and_geometry_objects() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-image-data-geometry.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbGeometryResult = "pending";
  const dbName = `image-data-geometry-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onerror = () => {
    globalThis.__indexedDbGeometryResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => open.result.createObjectStore("values");
  open.onsuccess = () => {
    const image = new ImageData(
      new Uint8ClampedArray([1, 2, 3, 4, 5, 6, 7, 8]),
      2,
      1,
      { colorSpace: "display-p3" }
    );
    const pointReadOnly = new DOMPointReadOnly(1, -0, Infinity, NaN);
    const point = new DOMPoint(2, 3, 4, 5);
    const rectReadOnly = new DOMRectReadOnly(6, 7, 8, 9);
    const rect = new DOMRect(10, 11, 12, 13);
    const quad = new DOMQuad(
      { x: 1, y: 2, z: 3, w: 4 },
      { x: 5, y: 6, z: 7, w: 8 },
      { x: 9, y: 10, z: 11, w: 12 },
      { x: 13, y: 14, z: 15, w: 16 }
    );
    const matrixReadOnly = new DOMMatrixReadOnly([1, 2, 3, 4, 5, 6]);
    const matrix = new DOMMatrix([
      11, 12, 13, 14,
      21, 22, 23, 24,
      31, 32, 33, 34,
      41, 42, 43, 44
    ]);
    for (const value of [
      image,
      pointReadOnly,
      point,
      rectReadOnly,
      rect,
      quad,
      matrixReadOnly,
      matrix
    ]) {
      value.expando = "not serialized";
    }

    const write = open.result.transaction("values", "readwrite");
    write.objectStore("values").put({
      image,
      imageAlias: image,
      pointReadOnly,
      point,
      rectReadOnly,
      rect,
      quad,
      matrixReadOnly,
      matrix
    }, "value");
    write.oncomplete = () => {
      const read = open.result.transaction("values").objectStore("values").get("value");
      read.onerror = () => {
        globalThis.__indexedDbGeometryResult =
          `read-error:${read.error && read.error.name}`;
      };
      read.onsuccess = () => {
        const row = read.result;
        const exactBrand = (value, name) =>
          Object.getPrototypeOf(value) === self[name].prototype;
        const sameValues = (value, names, expected) =>
          names.every((name, index) => Object.is(value[name], expected[index]));
        globalThis.__indexedDbGeometryResult = JSON.stringify({
          image: [
            exactBrand(row.image, "ImageData"),
            row.image !== image,
            row.image === row.imageAlias,
            row.image.width,
            row.image.height,
            row.image.colorSpace,
            Array.from(row.image.data).join(","),
            row.image.data !== image.data
          ],
          pointReadOnly:
            exactBrand(row.pointReadOnly, "DOMPointReadOnly") &&
            sameValues(row.pointReadOnly, ["x", "y", "z", "w"], [1, -0, Infinity, NaN]),
          point:
            exactBrand(row.point, "DOMPoint") &&
            sameValues(row.point, ["x", "y", "z", "w"], [2, 3, 4, 5]),
          rectReadOnly:
            exactBrand(row.rectReadOnly, "DOMRectReadOnly") &&
            sameValues(row.rectReadOnly, ["x", "y", "width", "height"], [6, 7, 8, 9]),
          rect:
            exactBrand(row.rect, "DOMRect") &&
            sameValues(row.rect, ["x", "y", "width", "height"], [10, 11, 12, 13]),
          quad:
            exactBrand(row.quad, "DOMQuad") &&
            [row.quad.p1, row.quad.p2, row.quad.p3, row.quad.p4]
              .every((pointValue, index) =>
                sameValues(
                  pointValue,
                  ["x", "y", "z", "w"],
                  [1 + index * 4, 2 + index * 4, 3 + index * 4, 4 + index * 4]
                )),
          matrixReadOnly:
            exactBrand(row.matrixReadOnly, "DOMMatrixReadOnly") &&
            sameValues(row.matrixReadOnly, ["a", "b", "c", "d", "e", "f", "is2D"],
              [1, 2, 3, 4, 5, 6, true]),
          matrix:
            exactBrand(row.matrix, "DOMMatrix") &&
            sameValues(row.matrix, ["m11", "m12", "m13", "m14", "m41", "m42", "m43", "m44", "is2D"],
              [11, 12, 13, 14, 41, 42, 43, 44, false]),
          expandosExcluded: [
            row.image,
            row.pointReadOnly,
            row.point,
            row.rectReadOnly,
            row.rect,
            row.quad,
            row.matrixReadOnly,
            row.matrix
          ].every(value => value.expando === undefined)
        });
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb ImageData/Geometry workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbGeometryResult)")
        .expect("indexeddb ImageData/Geometry result should be readable");

    assert_eq!(
        result,
        r#"{"image":[true,true,true,2,1,"display-p3","1,2,3,4,5,6,7,8",true],"pointReadOnly":true,"point":true,"rectReadOnly":true,"rect":true,"quad":true,"matrixReadOnly":true,"matrix":true,"expandosExcluded":true}"#
    );
}

#[tokio::test]
async fn indexed_db_roundtrips_opfs_handles_with_durable_external_objects() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-opfs-handle.test/",
        &loader,
    );

    vm.eval(
        r#"
globalThis.__indexedDbOpfsHandleResult = "pending";
(async () => {
  const root = await navigator.storage.getDirectory();
  const directory = await root.getDirectoryHandle("durable-dir", { create: true });
  const file = await directory.getFileHandle("durable.txt", { create: true });
  const writer = await file.createWritable();
  await writer.write("durable bytes");
  await writer.close();

  const open = indexedDB.open(`opfs-${Math.random()}`, 1);
  open.onerror = () => {
    globalThis.__indexedDbOpfsHandleResult =
      `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => open.result.createObjectStore("values");
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("values", "readwrite");
    const source = { root, directory, handles: [file, file], blob: new Blob(["blob bytes"]) };
    const put = writeTx.objectStore("values").put(source, "key");
    put.onerror = () => {
      globalThis.__indexedDbOpfsHandleResult =
        `put-error:${put.error && put.error.name}`;
    };
    writeTx.oncomplete = () => {
      const get = db.transaction("values").objectStore("values").get("key");
      get.onerror = () => {
        globalThis.__indexedDbOpfsHandleResult =
          `get-error:${get.error && get.error.name}`;
      };
      get.onsuccess = () => {
        Promise.resolve().then(async () => {
          const clone = get.result;
          const clonedFile = clone.handles[0];
          globalThis.__indexedDbOpfsHandleResult = JSON.stringify({
            rootBrand: clone.root instanceof FileSystemDirectoryHandle,
            directoryBrand: clone.directory instanceof FileSystemDirectoryHandle,
            fileBrand: clonedFile instanceof FileSystemFileHandle,
            distinctFromSource: clonedFile !== file,
            sharedReference: clone.handles[0] === clone.handles[1],
            sameEntry: await clonedFile.isSameEntry(file),
            resolved: await clone.root.resolve(clonedFile),
            text: await (await clonedFile.getFile()).text(),
            blobText: await clone.blob.text()
          });
        }).catch(error => {
          globalThis.__indexedDbOpfsHandleResult =
            `read-error:${error && error.name}:${error && error.message}`;
        });
      };
    };
  };
})().catch(error => {
  globalThis.__indexedDbOpfsHandleResult =
    `setup-error:${error && error.name}:${error && error.message}`;
});
"#,
    )
    .expect("IndexedDB OPFS handle workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbOpfsHandleResult !== 'pending')",
        "true",
        "IndexedDB OPFS handles and Blob body should finish reading",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__indexedDbOpfsHandleResult)")
        .expect("IndexedDB OPFS handle result should be readable");
    assert_eq!(
        result,
        r#"{"rootBrand":true,"directoryBrand":true,"fileBrand":true,"distinctFromSource":true,"sharedReference":true,"sameEntry":true,"resolved":["durable-dir","durable.txt"],"text":"durable bytes","blobText":"blob bytes"}"#
    );
}

#[test]
fn indexed_db_durable_handle_does_not_rebind_after_named_bucket_recreate() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-opfs-bucket-recreate.test/");

    vm.eval(
        r#"
globalThis.__indexedDbOpfsBucketRecreateResult = "pending";
(async () => {
  const request = request => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const transaction = transaction => new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve();
    transaction.onabort = transaction.onerror = () => reject(transaction.error);
  });
  const open = indexedDB.open(`opfs-bucket-${Math.random()}`, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("values");
  const db = await request(open);

  const oldBucket = await navigator.storageBuckets.open("durable-bucket");
  const oldRoot = await oldBucket.getDirectory();
  const oldFile = await oldRoot.getFileHandle("same-name.txt", { create: true });
  const oldWriter = await oldFile.createWritable();
  await oldWriter.write("old bytes");
  await oldWriter.close();

  const writeTx = db.transaction("values", "readwrite");
  const writeDone = transaction(writeTx);
  await request(writeTx.objectStore("values").put(oldFile, "old-handle"));
  await writeDone;

  await navigator.storageBuckets.delete("durable-bucket");
  const newBucket = await navigator.storageBuckets.open("durable-bucket");
  const newRoot = await newBucket.getDirectory();
  const newFile = await newRoot.getFileHandle("same-name.txt", { create: true });
  const newWriter = await newFile.createWritable();
  await newWriter.write("new bytes");
  await newWriter.close();

  const oldClone = await request(
    db.transaction("values").objectStore("values").get("old-handle")
  );
  const oldRead = await oldClone.getFile().then(
    file => `resolved:${file.size}`,
    error => `rejected:${error && error.name}`
  );
  globalThis.__indexedDbOpfsBucketRecreateResult = JSON.stringify({
    brand: oldClone instanceof FileSystemFileHandle,
    name: oldClone.name,
    distinctFromSource: oldClone !== oldFile,
    sameAsReplacement: await oldClone.isSameEntry(newFile),
    oldRead,
    newText: await (await newFile.getFile()).text()
  });
})().catch(error => {
  globalThis.__indexedDbOpfsBucketRecreateResult =
    `error:${error && error.name}:${error && error.message}`;
});
"#,
    )
    .expect("IndexedDB named-bucket durable handle workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbOpfsBucketRecreateResult)")
        .expect("IndexedDB named-bucket durable handle result should be readable");
    assert_eq!(
        result,
        r#"{"brand":true,"name":"same-name.txt","distinctFromSource":true,"sameAsReplacement":false,"oldRead":"rejected:NotFoundError","newText":"new bytes"}"#
    );
}

#[test]
fn indexed_db_opfs_handle_survives_profile_restart() {
    let page_url = "https://indexeddb-opfs-profile-restart.test/";
    let profile_root = indexed_db_test_root("opfs-handle-profile-restart");
    let bucket_metadata_path = profile_root.join("storage-buckets.json");
    let indexed_db_root = profile_root.join("indexed-db");
    let opfs_root = profile_root.join("opfs");
    std::fs::create_dir_all(&profile_root).expect("profile test root should be created");

    {
        let manager = crate::new_indexed_db_manager(indexed_db_root.clone())
            .expect("profile IndexedDB manager should initialize");
        let storage_service = moli_storage_service::StorageService::on_disk(&opfs_root)
            .expect("profile OPFS service should initialize");
        let bucket_store = moli_storage_service::new_test_sqlite_storage_bucket_store(
            &bucket_metadata_path,
            Some(&manager),
            storage_service,
        )
        .expect("profile bucket store should initialize");
        let mut vm = new_storage_page_task_executor_test_vm(page_url);
        vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
        vm.set_storage_bucket_store(bucket_store);

        vm.eval(
            r#"
globalThis.__indexedDbOpfsProfileWrite = "pending";
(async () => {
  const request = request => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const transaction = transaction => new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve();
    transaction.onabort = transaction.onerror = () => reject(transaction.error);
  });
  const bucket = await navigator.storageBuckets.open("profile-bucket");
  const root = await bucket.getDirectory();
  const file = await root.getFileHandle("profile.txt", { create: true });
  const writer = await file.createWritable();
  await writer.write("before restart");
  await writer.close();

  const open = indexedDB.open("durable-profile-db", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("values");
  const db = await request(open);
  const writeTx = db.transaction("values", "readwrite");
  const writeDone = transaction(writeTx);
  await request(writeTx.objectStore("values").put(file, "handle"));
  await writeDone;
  db.close();
  globalThis.__indexedDbOpfsProfileWrite = "stored";
})().catch(error => {
  globalThis.__indexedDbOpfsProfileWrite =
    `error:${error && error.name}:${error && error.message}`;
});
"#,
        )
        .expect("profile OPFS handle write should schedule");
        assert_eq!(
            vm.eval_after_selected_page_tasks("String(globalThis.__indexedDbOpfsProfileWrite)")
                .expect("profile OPFS handle write should settle"),
            "stored"
        );
    }

    {
        let manager = crate::new_indexed_db_manager(indexed_db_root.clone())
            .expect("profile IndexedDB manager should reopen");
        let storage_service = moli_storage_service::StorageService::on_disk(&opfs_root)
            .expect("profile OPFS service should reopen");
        let bucket_store = moli_storage_service::new_test_sqlite_storage_bucket_store(
            &bucket_metadata_path,
            Some(&manager),
            storage_service,
        )
        .expect("profile bucket store should reopen");
        let mut vm = new_storage_page_task_executor_test_vm(page_url);
        vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
        vm.set_storage_bucket_store(bucket_store.clone());

        vm.eval(
            r#"
globalThis.__indexedDbOpfsProfileRead = "pending";
(async () => {
  const request = request => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const db = await request(indexedDB.open("durable-profile-db"));
  const file = await request(
    db.transaction("values").objectStore("values").get("handle")
  );
  globalThis.__indexedDbOpfsProfileFile = file;
  db.close();
})().catch(error => {
  globalThis.__indexedDbOpfsProfileRead = String(error);
});
"#,
        )
        .expect("profile OPFS handle should restore");
        assert_eq!(
            vm.eval_after_selected_page_tasks(
                "globalThis.__indexedDbOpfsProfileFile ? 'ready' : globalThis.__indexedDbOpfsProfileRead"
            ).expect("profile OPFS handle restoration should settle"),
            "ready",
        );

        let (locked, metadata_locked) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let metadata = std::thread::spawn(move || {
            let _registry = bucket_store.lock();
            locked.send(()).unwrap();
            released.recv_timeout(std::time::Duration::from_secs(10))
        });
        metadata_locked.recv().unwrap();
        let submission =
            vm.eval("globalThis.__indexedDbOpfsFirstRead = __indexedDbOpfsProfileFile.getFile();");
        let returned_while_locked = release.send(()).is_ok();
        assert!(
            metadata.join().unwrap().is_ok() && returned_while_locked,
            "getFile should return its promise while the bucket metadata is busy"
        );
        submission.expect("profile OPFS read should be submitted");

        vm.eval(
            r#"
(async () => {
  const file = globalThis.__indexedDbOpfsProfileFile;
  const before = await (await globalThis.__indexedDbOpfsFirstRead).text();
  const writer = await file.createWritable();
  await writer.write("after restart");
  await writer.close();
  const bucket = await navigator.storageBuckets.open("profile-bucket");
  const root = await bucket.getDirectory();
  const samePath = await root.getFileHandle("profile.txt");
  globalThis.__indexedDbOpfsProfileRead = JSON.stringify({
    brand: file instanceof FileSystemFileHandle,
    name: file.name,
    before,
    sameEntry: await file.isSameEntry(samePath),
    resolved: await root.resolve(file),
    after: await (await samePath.getFile()).text()
  });
})().catch(error => {
  globalThis.__indexedDbOpfsProfileRead =
    `error:${error && error.name}:${error && error.message}`;
});
"#,
        )
        .expect("profile OPFS handle write and read should schedule");
        assert_eq!(
            vm.eval_after_selected_page_tasks("String(globalThis.__indexedDbOpfsProfileRead)")
                .expect("profile OPFS handle read should settle"),
            r#"{"brand":true,"name":"profile.txt","before":"before restart","sameEntry":true,"resolved":["profile.txt"],"after":"after restart"}"#
        );
    }

    std::fs::remove_dir_all(&profile_root).expect("profile test root should be removed");
}

#[test]
fn indexed_db_uses_injected_storage_manager() {
    let page_url = "https://indexeddb-explicit-root.test/";
    let origin = "https://indexeddb-explicit-root.test";
    let root_a = indexed_db_test_root("explicit-a");
    let mut vm = new_storage_page_task_executor_test_vm(page_url);
    let manager_a = crate::new_indexed_db_manager(root_a.clone())
        .expect("page-local indexedDB manager should initialize");
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager_a)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager_a,
    )));

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbRootResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onerror = () => {
    globalThis.__indexedDbRootResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    open.result.close();
    globalThis.__indexedDbRootResult = "ok";
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb explicit-root workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbRootResult)")
        .expect("indexeddb explicit-root result should be readable");

    assert_eq!(result, "ok");
    let storage_key = moli_storage_key::MoliStorageKey::first_party_from_url(
        &url::Url::parse(origin).expect("origin should parse"),
        None,
    )
    .serialized_storage_key();
    assert_eq!(
        manager_a
            .lock()
            .sqlite_service()
            .database_version(storage_key.as_bytes(), "app")
            .unwrap(),
        Some(1)
    );
    drop(vm);
    drop(manager_a);
    let reopened = crate::new_indexed_db_manager(root_a.clone()).unwrap();
    assert_eq!(
        reopened
            .lock()
            .sqlite_service()
            .database_version(storage_key.as_bytes(), "app")
            .unwrap(),
        Some(1)
    );
    drop(reopened);
    std::fs::remove_dir_all(root_a).unwrap();
}

#[tokio::test]
async fn indexed_db_databases_in_cross_origin_child_excludes_top_origin_names() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (child_url, child_server) = spawn_indexed_db_databases_child_server().await;
    let child_origin = Url::parse(&child_url)
        .expect("child url should parse")
        .origin()
        .ascii_serialization();
    let child_port = Url::parse(&child_url)
        .expect("child url should parse")
        .port()
        .expect("child url should include port");
    let top_port = if child_port == u16::MAX {
        child_port - 1
    } else {
        child_port + 1
    };
    let top_url = format!("http://[::1]:{top_port}/parent.html");
    let root = indexed_db_test_root("databases-cross-origin-child");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&top_url, &loader);
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    let db_name = "top-origin-db";
    let db_name_literal = serde_json::to_string(db_name).expect("db name should serialize");
    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__topDatabaseReady = "pending";
  const request = indexedDB.open({db_name_literal}, 1);
  request.onupgradeneeded = () => {{
    request.result.createObjectStore("store");
  }};
  request.onerror = () => {{
    globalThis.__topDatabaseReady = `error:${{request.error && request.error.name}}`;
  }};
  request.onsuccess = () => {{
    request.result.close();
    globalThis.__topDatabaseReady = "ok";
  }};
  return "scheduled";
}})()
"#
        ))
        .expect("top origin database setup should evaluate");
    assert_eq!(setup, "scheduled");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__topDatabaseReady)",
        "ok",
        "top database open should advance",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__topDatabaseReady)")
            .expect("top database final state should evaluate"),
        "ok"
    );

    let child_url_literal = serde_json::to_string(&child_url).expect("child url should serialize");
    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__childDatabaseNames = "pending";
  globalThis.__indexedDbDatabasesChildLoaded = false;
  addEventListener("message", event => {{
    globalThis.__childDatabaseNames = JSON.stringify({{
      origin: event.origin,
      data: JSON.parse(String(event.data))
    }});
  }});
  const frame = document.createElement("iframe");
  frame.src = {child_url_literal};
  frame.onload = () => {{
    globalThis.__indexedDbDatabasesChildLoaded = true;
  }};
  (document.body || document.documentElement || document).appendChild(frame);
  globalThis.__indexedDbDatabasesChildFrame = frame;
  return "queued";
}})()
"#
        ))
        .expect("cross-origin child setup should evaluate");
    assert_eq!(setup, "queued");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbDatabasesChildLoaded)",
        "true",
        "cross-origin IndexedDB child should reach its load event",
    )
    .await;
    let request = child_server
        .await
        .expect("child server task should finish serving helper");
    assert!(
        request.starts_with("GET /indexeddb-databases-child.html "),
        "unexpected child request: {request:?}"
    );

    let child_origin_literal =
        serde_json::to_string(&child_origin).expect("child origin should serialize");
    vm.eval(&format!(
        "__indexedDbDatabasesChildFrame.contentWindow.postMessage({{action: 'delete', name: {db_name_literal}}}, {child_origin_literal})"
    ))
    .expect("delete message to cross-origin child should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__childDatabaseNames !== 'pending')",
        "true",
        "child delete response should advance",
    )
    .await;
    let result = vm
        .eval("String(globalThis.__childDatabaseNames)")
        .expect("child delete response should evaluate");
    assert_eq!(
        result,
        format!(r#"{{"origin":{child_origin_literal},"data":{{"ok":true,"deleted":true}}}}"#),
        "cross-origin child deleteDatabase continuation must report the child sender origin"
    );

    vm.eval(&format!(
        "globalThis.__childDatabaseNames = 'pending'; __indexedDbDatabasesChildFrame.contentWindow.postMessage({{action: 'get'}}, {child_origin_literal})"
    ))
    .expect("message to cross-origin child should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__childDatabaseNames !== 'pending')",
        "true",
        "child database response should advance",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__childDatabaseNames)")
        .expect("child database names should evaluate");
    assert_ne!(result, "pending", "child did not post database names");
    assert_eq!(
        result,
        format!(r#"{{"origin":{child_origin_literal},"data":{{"ok":true,"names":[]}}}}"#),
        "cross-origin child databases() must not include top-origin databases and must report the child sender origin"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn indexed_db_top_factory_ignores_stale_active_child_scope() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (child_url, child_server) = spawn_indexed_db_origin_isolation_child_server().await;
    let child_port = Url::parse(&child_url)
        .expect("child url should parse")
        .port()
        .expect("child url should include port");
    let top_port = if child_port == u16::MAX {
        child_port - 1
    } else {
        child_port + 1
    };
    let top_url = format!("http://[::1]:{top_port}/parent.html");
    let root = indexed_db_test_root("top-factory-stale-active-child");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&top_url, &loader);
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    let child_url_literal = serde_json::to_string(&child_url).expect("child url should serialize");
    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__indexedDbOriginIsolationResult = "pending";
  globalThis.__indexedDbOriginIsolationChildLoaded = false;
  const openTopDatabase = name => new Promise((resolve, reject) => {{
    const deleteRequest = indexedDB.deleteDatabase(name);
    deleteRequest.onblocked = () => reject(new Error("blocked-delete"));
    deleteRequest.onerror = () => reject(deleteRequest.error || new Error("delete-error"));
    deleteRequest.onsuccess = () => {{
      const openRequest = indexedDB.open(name, 1);
      openRequest.onblocked = () => reject(new Error("blocked-open"));
      openRequest.onerror = () => reject(openRequest.error || new Error("open-error"));
      openRequest.onupgradeneeded = () => {{
        openRequest.result.createObjectStore("s");
      }};
      openRequest.onsuccess = () => {{
        openRequest.result.close();
        resolve("ok");
      }};
    }};
  }});
  addEventListener("message", async event => {{
    if (!event.data || event.data.kind !== "child-ready") {{
      return;
    }}
    try {{
      globalThis.__indexedDbOriginIsolationResult = await openTopDatabase("shared-origin-lock-db");
    }} catch (error) {{
      globalThis.__indexedDbOriginIsolationResult = `error:${{error && error.message}}`;
    }}
  }});
  const frame = document.createElement("iframe");
  frame.src = {child_url_literal};
  frame.onload = () => {{
    globalThis.__indexedDbOriginIsolationChildLoaded = true;
  }};
  (document.body || document.documentElement || document).appendChild(frame);
  return "queued";
}})()
"#
        ))
        .expect("origin isolation regression setup should evaluate");
    assert_eq!(setup, "queued");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbOriginIsolationChildLoaded)",
        "true",
        "origin-isolation child should reach load through selected Page tasks",
    )
    .await;
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbOriginIsolationResult !== 'pending')",
        "true",
        "origin isolation workflow should complete through selected Page tasks",
    )
    .await;
    let request = child_server
        .await
        .expect("child server task should finish serving helper");
    assert!(
        request.starts_with("GET /indexeddb-origin-isolation-child.html "),
        "unexpected child request: {request:?}"
    );

    assert_eq!(
        vm.eval("String(globalThis.__indexedDbOriginIsolationResult)")
            .expect("origin isolation final result should evaluate"),
        "ok",
        "top window IndexedDB operations must stay on the top origin even when child IDB tasks leave an active child scope pending"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn indexed_db_blocked_upgrade_result_database_keeps_opener_owner() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let root = indexed_db_test_root("blocked-upgrade-result-owner");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_broadcast_channel_page_test_vm_with_loader(
        "https://indexeddb-blocked-upgrade-owner.test/",
        &loader,
    );
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    vm.eval(
        r#"
(() => {
  globalThis.__blockedUpgradeOwnerTopReady = "pending";
  globalThis.__blockedUpgradeOwnerTopVersionChange = "pending";
  globalThis.__blockedUpgradeOwnerTopVersionChangeBc = [];
  const topVersionChangeChannel = new BroadcastChannel("blocked-upgrade-top-versionchange-owner");
  topVersionChangeChannel.onmessage = event => {
    globalThis.__blockedUpgradeOwnerTopVersionChangeBc.push(`${event.data}:${event.origin}`);
  };
  const request = indexedDB.open("blocked-upgrade-owner-db", 1);
  request.onerror = () => {
    globalThis.__blockedUpgradeOwnerTopReady = `error:${request.error && request.error.name}`;
  };
  request.onupgradeneeded = () => {
    request.result.createObjectStore("s");
  };
  request.onsuccess = () => {
    globalThis.__blockedUpgradeOwnerTopDb = request.result;
    globalThis.__blockedUpgradeOwnerTopDb.onversionchange = () => {
      Promise.resolve().then(() => {
        const sender = new BroadcastChannel("blocked-upgrade-top-versionchange-owner");
        sender.postMessage("top-versionchange");
        globalThis.__blockedUpgradeOwnerTopVersionChange = "closed";
        globalThis.__blockedUpgradeOwnerTopDb.close();
      });
    };
    globalThis.__blockedUpgradeOwnerTopReady = "ok";
  };
  return "scheduled";
})()
"#,
    )
    .expect("blocked-upgrade owner top setup should schedule");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__blockedUpgradeOwnerTopReady)",
        "ok",
        "top blocked-upgrade owner setup should advance",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__blockedUpgradeOwnerTopReady)")
            .expect("top blocked-upgrade owner final state should evaluate"),
        "ok"
    );

    vm.eval(
        r#"
(() => {
  globalThis.__blockedUpgradeOwnerMessages = [];
  addEventListener("message", event => {
    globalThis.__blockedUpgradeOwnerMessages.push({
      kind: event.data && event.data.kind,
      sourceIsChild: event.source === globalThis.__blockedUpgradeOwnerFrame.contentWindow
    });
  });
  const frame = document.createElement("iframe");
  globalThis.__blockedUpgradeOwnerFrame = frame;
  frame.srcdoc = `<!doctype html><meta charset="utf-8"><script>
let childDb = null;
addEventListener("message", event => {
  if (!event.data || event.data.action !== "open-v2")
    return;
  const request = indexedDB.open("blocked-upgrade-owner-db", 2);
  request.onblocked = () => {
    parent.postMessage({ kind: "child-open-v2-blocked" }, "*");
  };
  request.onerror = () => {
    parent.postMessage({ kind: "child-open-v2-error", error: request.error && request.error.name }, "*");
  };
  request.onupgradeneeded = () => {
    if (!request.result.objectStoreNames.contains("s"))
      request.result.createObjectStore("s");
  };
  request.onsuccess = () => {
    childDb = request.result;
    childDb.onversionchange = () => {
      parent.postMessage({ kind: "child-db-versionchange" }, "*");
      childDb.close();
    };
    parent.postMessage({ kind: "child-open-v2-success" }, "*");
  };
});
parent.postMessage({ kind: "child-ready" }, "*");
</` + `script>`;
  (document.body || document.documentElement || document).appendChild(frame);
  return "queued";
})()
"#,
    )
    .expect("blocked-upgrade owner child setup should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm, &loader, "String(globalThis.__blockedUpgradeOwnerMessages.some(message => message.kind === 'child-ready'))", "true", "blocked-upgrade owner child setup should advance",
    ).await;

    vm.eval(
        r#"
globalThis.__blockedUpgradeOwnerFrame.contentWindow.postMessage({ action: "open-v2" }, "*");
"#,
    )
    .expect("child blocked-upgrade open should post");
    advance_page_task_executor_until_eval_equals(
        &mut vm, &loader, "String(globalThis.__blockedUpgradeOwnerMessages.some(message => message.kind === 'child-open-v2-success'))", "true", "child open-v2 should advance",
    ).await;
    assert_eq!(
        vm.eval("String(globalThis.__blockedUpgradeOwnerTopVersionChange)")
            .expect("top versionchange state should evaluate"),
        "closed",
        "child upgrade should have unblocked by closing the top connection"
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__blockedUpgradeOwnerTopVersionChangeBc.length > 0)",
        "true",
        "top versionchange BroadcastChannel delivery should advance",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedUpgradeOwnerTopVersionChangeBc)",)
            .expect("top versionchange BroadcastChannel messages should evaluate"),
        r#"["top-versionchange:https://indexeddb-blocked-upgrade-owner.test"]"#,
        "top-owned versionchange handler must not inherit the child opener owner"
    );

    vm.eval(
        r#"
(() => {
  globalThis.__blockedUpgradeOwnerTopV3 = "pending";
  const request = indexedDB.open("blocked-upgrade-owner-db", 3);
  request.onblocked = () => {
    globalThis.__blockedUpgradeOwnerTopV3 = "blocked";
  };
  request.onerror = () => {
    globalThis.__blockedUpgradeOwnerTopV3 = `error:${request.error && request.error.name}`;
  };
  request.onupgradeneeded = () => {};
  request.onsuccess = () => {
    request.result.close();
    globalThis.__blockedUpgradeOwnerTopV3 = "ok";
  };
  return "scheduled";
})()
"#,
    )
    .expect("top v3 open should schedule");
    advance_page_task_executor_until_eval_equals(
        &mut vm, &loader, "String(globalThis.__blockedUpgradeOwnerTopV3 !== 'pending' && globalThis.__blockedUpgradeOwnerMessages.some(message => message.kind === 'child-db-versionchange'))", "true", "top v3 open should advance",
    ).await;

    assert_eq!(
        vm.eval("String(globalThis.__blockedUpgradeOwnerTopV3)")
            .expect("top v3 final state should evaluate"),
        "ok"
    );
    let result = vm
        .eval(
            r#"
JSON.stringify({
  childReady: globalThis.__blockedUpgradeOwnerMessages.some(
    message => message.kind === "child-ready" && message.sourceIsChild
  ),
  childOpen: globalThis.__blockedUpgradeOwnerMessages.some(
    message => message.kind === "child-open-v2-success" && message.sourceIsChild
  ),
  childVersionChange: globalThis.__blockedUpgradeOwnerMessages.some(
    message => message.kind === "child-db-versionchange" && message.sourceIsChild
  ),
  messages: globalThis.__blockedUpgradeOwnerMessages
})
"#,
        )
        .expect("blocked-upgrade owner messages should evaluate");
    assert_eq!(
        result,
        r#"{"childReady":true,"childOpen":true,"childVersionChange":true,"messages":[{"kind":"child-ready","sourceIsChild":true},{"kind":"child-open-v2-success","sourceIsChild":true},{"kind":"child-db-versionchange","sourceIsChild":true}]}"#,
        "database produced by a blocked child opener must keep the child owner for later database events"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn indexed_db_continuations_preserve_lightweight_popup_sender() {
    // Compile the listener inside the popup; an opener-created function keeps
    // its opener realm even when assigned to popup.onmessage.
    let popup_source = r#"
onmessage = async event => {
  let response;
  try {
    if (event.data && event.data.action === "delete") {
      await new Promise((resolve, reject) => {
        const request = indexedDB.deleteDatabase(event.data.name);
        request.onsuccess = resolve;
        request.onerror = reject;
      });
      response = { ok: true, deleted: true };
    } else {
      const infos = await indexedDB.databases();
      response = { ok: true, names: infos.map(info => info.name) };
    }
  } catch (error) {
    response = { ok: false, error: error && error.name };
  }
  event.source.postMessage(JSON.stringify(response), event.origin);
};
opener.postMessage("fixture-ready", "*");
"#;
    let server = StaticHttpServer::spawn_with_bodies(vec![format!(
        "<!doctype html><script>{popup_source}</script>"
    )])
    .await;
    let popup_url = server.base_url().join("/popup.html").expect("popup URL");
    let popup_origin = popup_url.origin().ascii_serialization();
    let loader = static_http_loader([]);
    let root = indexed_db_test_root("databases-lightweight-popup");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-popup-databases-message.test/",
        &loader,
    );
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    let setup = vm
        .eval(
            &r#"
(() => {
  let resolvePopupReady;
  const popupReady = new Promise(resolve => { resolvePopupReady = resolve; });
  globalThis.__popupIndexedDbMessages = [];
  onmessage = event => {
    if (event.data === "fixture-ready") { resolvePopupReady(); return; }
    globalThis.__popupIndexedDbMessages.push(JSON.stringify({
      origin: event.origin,
      sourceIsPopup: event.source === globalThis.__indexedDbPopup,
      data: JSON.parse(String(event.data))
    }));
  };
  const popup = open("__POPUP_CALLBACK_URL__");
  globalThis.__indexedDbPopup = popup;

  popupReady.then(() => popup.postMessage({ action: "delete", name: "popup-owner-db" }, "*"));
  return "scheduled";
})()
"#
            .replace("__POPUP_CALLBACK_URL__", popup_url.as_str()),
        )
        .expect("popup IndexedDB owner workflow should schedule");
    assert_eq!(setup, "scheduled");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__popupIndexedDbMessages.length)",
        "1",
        "wait driver should drain popup delete response",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__popupIndexedDbMessages[0])")
            .expect("popup delete response should evaluate"),
        format!(
            r#"{{"origin":"{popup_origin}","sourceIsPopup":true,"data":{{"ok":true,"deleted":true}}}}"#
        )
    );

    vm.eval(
        r#"
globalThis.__popupIndexedDbMessages = [];
globalThis.__indexedDbPopup.postMessage({ action: "get" }, "*");
"#,
    )
    .expect("popup databases message should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__popupIndexedDbMessages.length)",
        "1",
        "wait driver should drain popup databases response",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__popupIndexedDbMessages[0])")
            .expect("popup databases response should evaluate"),
        format!(
            r#"{{"origin":"{popup_origin}","sourceIsPopup":true,"data":{{"ok":true,"names":[]}}}}"#
        )
    );

    let _ = std::fs::remove_dir_all(root);
    assert_eq!(server.finish_targets().await, ["/popup.html"]);
}

#[tokio::test]
async fn indexed_db_continuation_broadcast_channel_stays_in_lightweight_popup_owner() {
    // Compile the listener inside the popup; an opener-created function keeps
    // its opener realm even when assigned to popup.onmessage.
    let popup_source = r#"
onmessage = async event => {
  if (event.data !== "probe") {
    return;
  }
  try {
    await indexedDB.databases();
    const popupChannel = new BroadcastChannel("indexeddb-popup-continuation-owner");
    popupChannel.postMessage("from-popup-idb-continuation");
    event.source.postMessage("done", event.origin);
  } catch (error) {
    event.source.postMessage("error:" + (error && error.name), event.origin);
  }
};
opener.postMessage("fixture-ready", "*");
"#;
    let server = StaticHttpServer::spawn_with_bodies(vec![format!(
        "<!doctype html><script>{popup_source}</script>"
    )])
    .await;
    let popup_url = server.base_url().join("/popup.html").expect("popup URL");
    let popup_origin = popup_url.origin().ascii_serialization();
    let loader = static_http_loader([]);
    let root = indexed_db_test_root("databases-popup-broadcast-channel-owner");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_broadcast_channel_page_test_vm_with_loader(
        "https://indexeddb-popup-broadcast-channel-owner.test/",
        &loader,
    );
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    let setup = vm
        .eval(
            &r#"
(() => {
  let resolvePopupReady;
  const popupReady = new Promise(resolve => { resolvePopupReady = resolve; });
  globalThis.__popupIndexedDbBroadcastChannelMessages = [];
  const topChannel = new BroadcastChannel("indexeddb-popup-continuation-owner");
  topChannel.onmessage = event => {
    __popupIndexedDbBroadcastChannelMessages.push("top-bc:" + event.data + ":" + event.origin);
  };
  onmessage = event => {
    if (event.data === "fixture-ready") { resolvePopupReady(); return; }
    __popupIndexedDbBroadcastChannelMessages.push("window:" + event.data + ":" + event.origin);
  };

  const popup = open("__POPUP_CALLBACK_URL__");

  popupReady.then(() => popup.postMessage("probe", "*"));
  return "scheduled";
})()
"#
            .replace("__POPUP_CALLBACK_URL__", popup_url.as_str()),
        )
        .expect("popup IndexedDB BroadcastChannel owner workflow should schedule");
    assert_eq!(setup, "scheduled");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        r#"String(__popupIndexedDbBroadcastChannelMessages.some(message => message.startsWith("window:")))"#,
        "true",
        "popup callback workflow",
    ).await;

    vm.apply_pending_broadcast_channel_delivery_tasks(&loader, 4)
        .await
        .expect("any admitted BroadcastChannel executor tasks should apply");

    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__popupIndexedDbBroadcastChannelMessages)")
            .expect("popup IndexedDB BroadcastChannel messages should evaluate"),
        format!(r#"["window:done:{popup_origin}"]"#)
    );

    let _ = std::fs::remove_dir_all(root);
    assert_eq!(server.finish_targets().await, ["/popup.html"]);
}

#[tokio::test]
async fn message_port_handler_indexed_db_uses_lightweight_popup_owner() {
    // Compile the listener inside the popup; an opener-created function keeps
    // its opener realm even when assigned to popup.onmessage.
    let popup_source = r#"
onmessage = event => {
  if (event.data !== "setup") {
    return;
  }
  const channel = new MessageChannel();
  channel.port2.onmessage = async () => {
    const popupIndexedDB = indexedDB;
    let response;
    try {
      const databases = await popupIndexedDB.databases();
      response = {
        ok: true,
        names: databases.map(database => database.name).sort()
      };
    } catch (error) {
      response = {
        ok: false,
        error: error && error.name
      };
    }
    event.source.postMessage(response, event.origin);
  };
  channel.port1.postMessage("probe");
};
opener.postMessage("fixture-ready", "*");
"#;
    let server = StaticHttpServer::spawn_with_bodies(vec![format!(
        "<!doctype html><script>{popup_source}</script>"
    )])
    .await;
    let popup_url = server.base_url().join("/popup.html").expect("popup URL");
    let popup_origin = popup_url.origin().ascii_serialization();
    let loader = static_http_loader([]);
    let root = indexed_db_test_root("message-port-popup-owner");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://message-port-popup-idb-owner.test/",
        &loader,
    );
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    let setup = vm
        .eval(
            &r#"
(() => {
  let resolvePopupReady;
  const popupReady = new Promise(resolve => { resolvePopupReady = resolve; });
  globalThis.__messagePortPopupIndexedDbMessages = [];
  const openDb = name => new Promise((resolve, reject) => {
    const deleteRequest = indexedDB.deleteDatabase(name);
    deleteRequest.onblocked = () => reject(new Error("blocked-delete"));
    deleteRequest.onerror = () => reject(deleteRequest.error || new Error("delete-error"));
    deleteRequest.onsuccess = () => {
      const openRequest = indexedDB.open(name, 1);
      openRequest.onblocked = () => reject(new Error("blocked-open"));
      openRequest.onerror = () => reject(openRequest.error || new Error("open-error"));
      openRequest.onupgradeneeded = () => {
        openRequest.result.createObjectStore("s");
      };
      openRequest.onsuccess = () => {
        openRequest.result.close();
        resolve();
      };
    };
  });

  const popup = open("__POPUP_CALLBACK_URL__");
  globalThis.__messagePortPopupIndexedDb = popup;
  onmessage = event => {
    if (event.data === "fixture-ready") { resolvePopupReady(); return; }
    globalThis.__messagePortPopupIndexedDbMessages.push(JSON.stringify({
      origin: event.origin,
      sourceIsPopup: event.source === popup,
      data: event.data
    }));
  };

  Promise.all([openDb("top-owner-db"), popupReady])
    .then(() => popup.postMessage("setup", "*"))
    .catch(error => {
      __messagePortPopupIndexedDbMessages.push("setup-error:" + (error && error.name));
    });
  return "scheduled";
})()
"#
            .replace("__POPUP_CALLBACK_URL__", popup_url.as_str()),
        )
        .expect("popup MessagePort IndexedDB owner workflow should schedule");
    assert_eq!(setup, "scheduled");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__messagePortPopupIndexedDbMessages.length)",
        "1",
        "popup MessagePort IndexedDB workflow should advance",
    )
    .await;

    assert_eq!(
        vm.eval("String(globalThis.__messagePortPopupIndexedDbMessages[0])")
            .expect("popup MessagePort IndexedDB response should evaluate"),
        format!(
            r#"{{"origin":"{popup_origin}","sourceIsPopup":true,"data":{{"ok":true,"names":[]}}}}"#
        )
    );

    let _ = std::fs::remove_dir_all(root);
    assert_eq!(server.finish_targets().await, ["/popup.html"]);
}

#[tokio::test]
async fn indexed_db_same_origin_popup_databases_share_top_level_owner() {
    let (popup_url, server) = spawn_indexed_db_databases_child_server().await;
    let popup_url = Url::parse(&popup_url).expect("popup URL should parse");
    let top_url = popup_url
        .join("/indexeddb-popup-parent.html")
        .expect("top URL should parse");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let root = indexed_db_test_root("same-origin-popup-databases");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbSameOriginDatabaseReady = "pending";
  const deleteRequest = indexedDB.deleteDatabase("shared-popup-owner-db");
  deleteRequest.onerror = () => {
    globalThis.__indexedDbSameOriginDatabaseReady = `delete-error:${deleteRequest.error && deleteRequest.error.name}`;
  };
  deleteRequest.onsuccess = () => {
    const openRequest = indexedDB.open("shared-popup-owner-db", 1);
    openRequest.onerror = () => {
      globalThis.__indexedDbSameOriginDatabaseReady = `open-error:${openRequest.error && openRequest.error.name}`;
    };
    openRequest.onupgradeneeded = () => {
      openRequest.result.createObjectStore("s");
    };
    openRequest.onsuccess = () => {
      openRequest.result.close();
      globalThis.__indexedDbSameOriginDatabaseReady = "ready";
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("same-origin popup IndexedDB setup should schedule");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbSameOriginDatabaseReady)",
        "ready",
        "same-origin popup database setup should advance",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__indexedDbSameOriginDatabaseReady)")
            .expect("same-origin popup database setup result should evaluate"),
        "ready"
    );

    let popup_url_literal =
        serde_json::to_string(popup_url.as_str()).expect("popup URL should serialize");
    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__indexedDbSameOriginPopupResult = "pending";
  let resolvePopupReady;
  const popupReady = new Promise(resolve => {{ resolvePopupReady = resolve; }});
  onmessage = event => {{
    if (event.data === "ready") {{
      resolvePopupReady();
      return;
    }}
    globalThis.__indexedDbSameOriginPopupResult = JSON.stringify({{
      origin: event.origin,
      sourceIsPopup: event.source === globalThis.__indexedDbSameOriginPopup,
      popupClosed: globalThis.__indexedDbSameOriginPopup.closed,
      data: JSON.parse(String(event.data))
    }});
  }};
  const popup = open({popup_url_literal}, "_blank");
  globalThis.__indexedDbSameOriginPopup = popup;
  popupReady.then(() => {{
    popup.postMessage({{ action: "get" }}, "*");
  }});
  return "scheduled";
}})()
"#
        ))
        .expect("same-origin popup IndexedDB workflow should schedule");
    assert_eq!(setup, "scheduled");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbSameOriginPopupResult !== 'pending')",
        "true",
        "same-origin popup IndexedDB workflow should complete through selected Page tasks",
    )
    .await;
    let request = server
        .await
        .expect("popup server should finish serving helper");
    assert!(
        request.starts_with("GET /indexeddb-databases-child.html "),
        "unexpected popup request: {request:?}"
    );

    let expected_origin =
        serde_json::to_string(&origin_ascii_serialization(&top_url)).expect("origin should encode");
    assert_eq!(
        vm.eval("String(globalThis.__indexedDbSameOriginPopupResult)")
            .expect("same-origin popup databases result should evaluate"),
        format!(
            r#"{{"origin":{expected_origin},"sourceIsPopup":true,"popupClosed":true,"data":{{"ok":true,"names":["shared-popup-owner-db"]}}}}"#
        )
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn indexed_db_child_reply_does_not_leak_child_scope_to_top_continuation() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let root = indexed_db_test_root("child-reply-top-continuation");
    let manager = crate::new_indexed_db_manager(root.clone())
        .expect("page-local indexedDB manager should initialize");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-child-reply-continuation.test/",
        &loader,
    );
    vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__childReplyScopeResult = "pending";
  function helperHtml(kind) {
    return `
      <!doctype html>
      <script>
        parent.postMessage({ kind: "ready", helper: ${JSON.stringify(kind)} }, "*");
        addEventListener("message", async event => {
          if (${JSON.stringify(kind)} === "first") {
            await indexedDB.databases();
            event.source.postMessage({ kind: "first-done" }, "*");
            return;
          }
          parent.postMessage({
            kind: "second-done",
            sourceIsNull: event.source === null,
            sourceIsTop: event.source === top
          }, "*");
        });
      <\/script>`;
  }
  async function appendHelper(kind) {
    const ready = new Promise(resolve => {
      const listener = event => {
        if (event.data && event.data.kind === "ready" && event.data.helper === kind) {
          removeEventListener("message", listener);
          resolve();
        }
      };
      addEventListener("message", listener);
    });
    const frame = document.createElement("iframe");
    frame.srcdoc = helperHtml(kind);
    (document.body || document.documentElement || document).appendChild(frame);
    await ready;
    return frame;
  }
  async function roundTrip(frame, payload) {
    const message = new Promise(resolve => {
      addEventListener("message", event => resolve(event.data), { once: true });
    });
    frame.contentWindow.postMessage(payload, "*");
    return await message;
  }
  (async () => {
    const first = await appendHelper("first");
    const firstReply = await roundTrip(first, { step: 1 });
    first.remove();

    const second = await appendHelper("second");
    const secondReply = await roundTrip(second, { step: 2 });
    __childReplyScopeResult = JSON.stringify({ firstReply, secondReply });
  })().catch(error => {
    __childReplyScopeResult = `error:${error && error.name}:${error && error.message}`;
  });
  return "scheduled";
})()
"#,
        )
        .expect("child reply continuation setup should evaluate");
    assert_eq!(setup, "scheduled");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__childReplyScopeResult !== 'pending')",
        "true",
        "child IndexedDB reply continuation",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__childReplyScopeResult)")
        .expect("child reply continuation result should evaluate");
    assert_eq!(
        result,
        r#"{"firstReply":{"kind":"first-done"},"secondReply":{"kind":"second-done","sourceIsNull":false,"sourceIsTop":true}}"#
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn global_cache_storage_preserves_error_responses_and_immutable_headers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://cache-response.test/");
    vm.eval(r#"
globalThis.cacheResponseResult = 'pending';
(async () => {
  const check = (value, label) => { if (!value) throw new Error(label); };
  const name = 'response-admission';
  await caches.delete(name);
  const cache = await caches.open(name);
  const NativeResponse = Response;
  const errorFactory = Response.error;
  for (const [key, response] of [
    ['error', Response.error()],
    ['error-clone', Response.error().clone()],
    ['server-error', new Response('failure', {status: 500})],
    ['redirect', Response.redirect('/target')]
  ]) {
    await cache.put('/' + key, response);
    const matched = await cache.match('/' + key);
    const all = await cache.matchAll('/' + key);
    const storageMatch = await caches.match('/' + key, {cacheName: name});
    for (const entry of [matched, matched.clone(), all[0], storageMatch]) {
      check(entry.type === response.type && entry.status === response.status, key + ': metadata');
      for (const mutation of [
        () => entry.headers.set('x-added', 'value'),
        () => entry.headers.append('x-added', 'value'),
        () => entry.headers.delete('x-absent')
      ]) {
        let error;
        try { mutation(); } catch (value) { error = value; }
        check(error instanceof TypeError, key + ': immutable headers');
      }
      if (entry.type === 'error') {
        check(entry.status === 0 && !entry.ok && entry.statusText === '' && entry.url === '' &&
          !entry.redirected && entry.body === null && !entry.bodyUsed && [...entry.headers].length === 0,
          key + ': error response');
        check(await entry.text() === '' && !entry.bodyUsed, key + ': null body');
        await cache.put('/again', entry);
      }
    }
  }
  try {
    globalThis.Response = function() { throw new Error('author constructor invoked'); };
    const error = errorFactory.call(null);
    check(error instanceof NativeResponse && error.type === 'error', 'intrinsic Response.error');
    await cache.put('/tampered', error);
    const matched = await cache.match('/tampered');
    check(matched instanceof NativeResponse && matched.type === 'error' && matched.body === null,
      'intrinsic cached error response');
  } finally {
    globalThis.Response = NativeResponse;
  }
  await caches.delete(name);
  cacheResponseResult = 'ok';
})().catch(error => cacheResponseResult = String(error.stack || error));
"#).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("cacheResponseResult")
            .unwrap(),
        "ok"
    );
}

#[test]
fn global_cache_storage_rejects_uncacheable_responses_before_consuming_body() {
    let mut vm = new_storage_page_task_executor_test_vm("https://cache-admission.test/");
    vm.eval(
        r#"
globalThis.cacheAdmissionResult = 'pending';
(async () => {
  const check = (value, label) => { if (!value) throw new Error(label); };
  const name = 'response-admission';
  await caches.delete(name);
  const cache = await caches.open(name);
  await cache.put('/key', new Response('original'));
  for (const streaming of [false, true]) {
    for (const init of [
      {status: 206},
      {headers: {VARY: '*'}},
      {headers: [['vary', 'Accept-Language'], ['Vary', ' \t* ']]}
    ]) {
      const body = streaming ? new ReadableStream({start(controller) {
        controller.enqueue(new TextEncoder().encode('replacement'));
        controller.close();
      }}) : 'replacement';
      const response = new Response(body, init);
      // Admission reads the associated response, even if author properties mask it.
      Object.defineProperty(response, 'status', {get() { throw new Error('status getter'); }});
      Object.defineProperty(response, 'headers', {get() { throw new Error('headers getter'); }});
      let error;
      try { await cache.put('/key', response); } catch (value) { error = value; }
      check(error instanceof TypeError, 'uncacheable response must reject');
      check(!response.bodyUsed && !response.body.locked, 'rejection consumed or locked body');
      check(await response.text() === 'replacement', 'rejected body is readable');
      check(await (await cache.match('/key')).text() === 'original', 'rejection replaced entry');
    }
  }
  const accepted = new Response('allowed', {headers: {Vary: 'Accept-Language, star*'}});
  await cache.put('/key', accepted);
  check(accepted.bodyUsed && await (await cache.match('/key')).text() === 'allowed', 'valid Vary');
  await caches.delete(name);
  cacheAdmissionResult = 'ok';
})().catch(error => cacheAdmissionResult = String(error.stack || error));
"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("cacheAdmissionResult")
            .unwrap(),
        "ok"
    );
}

#[test]
fn global_cache_storage_normalizes_request_info_urls() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://cache-request-info.test/app/index.html");

    vm.eval(
        r#"
globalThis.__cacheRequestInfoResult = "pending";
(async () => {
  await caches.delete("request-info");
  const cache = await caches.open("request-info");

  await cache.put(new Request("/root.txt"), new Response("request-key"));
  const requestPutStringMatch = await (await cache.match("/root.txt")).text();

  await cache.put("relative.txt", new Response("string-key"));
  const stringPutRequestMatch =
    await (await cache.match(new Request("relative.txt"))).text();

  await caches.delete("fragment-info");
  const fragmentCache = await caches.open("fragment-info");
  await fragmentCache.put(
    "/app/fragment.txt#put-fragment",
    new Response("fragment-key")
  );
  const fragmentKeys = await fragmentCache.keys();
  const fragmentMatch = await (
    await fragmentCache.match("/app/fragment.txt#match-fragment")
  ).text();
  const fragmentDeleted = await fragmentCache.delete(
    new Request("/app/fragment.txt#delete-fragment")
  );
  const fragmentDeleteMissing = await fragmentCache.delete(
    "/app/fragment.txt#missing-fragment"
  );

  return {
    requestPutStringMatch,
    stringPutRequestMatch,
    missing: typeof await cache.match("/missing.txt"),
    keysLength: fragmentCache.keys.length,
    deleteLength: fragmentCache.delete.length,
    fragmentKeyIsRequest: fragmentKeys[0] instanceof Request,
    fragmentKeys: fragmentKeys.map(request => request.url),
    fragmentMatch,
    fragmentDeleted,
    fragmentDeleteMissing,
    fragmentKeysAfterDelete: (await fragmentCache.keys()).length
  };
})().then(
  value => { globalThis.__cacheRequestInfoResult = JSON.stringify(value); },
  error => {
    globalThis.__cacheRequestInfoResult =
      `error:${error && error.name}:${error && error.message}`;
  }
);
"scheduled"
        "#,
    )
    .expect("global CacheStorage RequestInfo workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__cacheRequestInfoResult)")
        .expect("global CacheStorage RequestInfo result should be readable");

    assert_eq!(
        result,
        r#"{"requestPutStringMatch":"request-key","stringPutRequestMatch":"string-key","missing":"undefined","keysLength":0,"deleteLength":1,"fragmentKeyIsRequest":true,"fragmentKeys":["https://cache-request-info.test/app/fragment.txt#put-fragment"],"fragmentMatch":"fragment-key","fragmentDeleted":true,"fragmentDeleteMissing":false,"fragmentKeysAfterDelete":0}"#
    );
}

#[test]
fn global_cache_storage_applies_query_options_and_preserves_deleted_live_handles() {
    let mut vm = new_storage_page_task_executor_test_vm("https://cache-query.test/app/");

    vm.eval(
        r#"
globalThis.__cacheQueryResult = "pending";
(async () => {
  await caches.delete("query-options");
  const cache = await caches.open("query-options");
  const base = "/resource";
  await cache.put(`${base}?page=1`, new Response("page-one"));
  await cache.put(`${base}?page=2`, new Response("page-two"));
  await cache.put(
    new Request(`${base}?mode=vary`, { headers: { "X-Mode": "alpha" } }),
    new Response("vary-alpha", { headers: { Vary: "X-Mode" } })
  );
  const ignoredSearch = await (await cache.match(`${base}?page=99`, {
    ignoreSearch: true
  })).text();
  const varyMiss = typeof await cache.match(
    new Request(`${base}?mode=vary`, { headers: { "X-Mode": "beta" } })
  );
  const varyIgnored = await (await cache.match(
    new Request(`${base}?mode=vary`, { headers: { "X-Mode": "beta" } }),
    { ignoreVary: true }
  )).text();
  const methodMiss = typeof await cache.match(
    new Request(`${base}?page=2`, { method: "POST" })
  );
  const methodIgnored = await (await cache.match(
    new Request(`${base}?page=2`, { method: "POST" }),
    { ignoreMethod: true }
  )).text();
  const deletedExact = await cache.delete(`${base}?page=1`);
  const keys = (await cache.keys()).map(request => new URL(request.url).search.slice(1));
  const allBodies = await Promise.all((await cache.matchAll()).map(response => response.text()));
  const storageMatch = await (await caches.match(`${base}?page=2`)).text();

  await caches.delete("live-handle");
  const live = await caches.open("live-handle");
  await live.put("/old", new Response("old-value"));
  const deletedName = await caches.delete("live-handle");
  const hasAfterDelete = await caches.has("live-handle");
  const oldValue = await (await live.match("/old")).text();
  await live.put("/detached", new Response("detached-value"));
  const detachedValue = await (await live.match("/detached")).text();
  const reopened = await caches.open("live-handle");

  return {
    ignoredSearch,
    varyMiss,
    varyIgnored,
    methodMiss,
    methodIgnored,
    deletedExact,
    keys,
    allBodies,
    storageMatch,
    deletedName,
    hasAfterDelete,
    oldValue,
    detachedValue,
    reopenedKeys: (await reopened.keys()).length
  };
})().then(
  value => { globalThis.__cacheQueryResult = JSON.stringify(value); },
  error => {
    globalThis.__cacheQueryResult =
      `error:${error && error.name}:${error && error.message}`;
  }
);
"scheduled"
        "#,
    )
    .expect("global CacheStorage query workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__cacheQueryResult)")
        .expect("global CacheStorage query result should be readable");

    assert_eq!(
        result,
        r#"{"ignoredSearch":"page-one","varyMiss":"undefined","varyIgnored":"vary-alpha","methodMiss":"undefined","methodIgnored":"page-two","deletedExact":true,"keys":["page=2","mode=vary"],"allBodies":["page-two","vary-alpha"],"storageMatch":"page-two","deletedName":true,"hasAfterDelete":false,"oldValue":"old-value","detachedValue":"detached-value","reopenedKeys":0}"#
    );
}

#[test]
fn navigator_storage_estimate_usage_tracks_current_origin_storage() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock should be after epoch")
        .as_nanos();
    let page_url = format!("https://storage-estimate-{nonce}.test/");
    let mut vm = new_storage_page_task_executor_test_vm(&page_url);

    vm.eval(
        r#"
(() => {
  globalThis.__storageEstimateUsageResult = "pending";

  const openDb = () => new Promise((resolve, reject) => {
    const open = indexedDB.open("usage-db", 1);
    open.onerror = () => reject(open.error || new Error("open failed"));
    open.onupgradeneeded = () => {
      open.result.createObjectStore("kv");
    };
    open.onsuccess = () => resolve(open.result);
  });

  const waitForTransaction = (tx) => new Promise((resolve, reject) => {
    tx.oncomplete = resolve;
    tx.onabort = () => reject(tx.error || new Error("transaction aborted"));
    tx.onerror = () => reject(tx.error || new Error("transaction failed"));
  });

  navigator.storage.estimate()
    .then(async (before) => {
      localStorage.clear();
      sessionStorage.clear();
      localStorage.setItem("local", "abcd");
      sessionStorage.setItem("session", "xyz");
      const afterWebStorage = await navigator.storage.estimate();

      const db = await openDb();
      const afterEmptyIndexedDb = await navigator.storage.estimate();
      const tx = db.transaction("kv", "readwrite");
      tx.objectStore("kv").put("hello indexeddb".repeat(4096), "record");
      await waitForTransaction(tx);
      const afterIndexedDb = await navigator.storage.estimate();
      db.close();

      const cache = await caches.open("estimate-cache");
      await cache.put("/resource", new Response("cache estimate bytes"));
      const afterCache = await navigator.storage.estimate();

      const root = await navigator.storage.getDirectory();
      const file = await root.getFileHandle("estimate.bin", { create: true });
      const writable = await file.createWritable();
      await writable.write("opfs estimate bytes");
      await writable.close();
      const afterOpfs = await navigator.storage.estimate();

      globalThis.__storageEstimateUsageResult = [
        before.usage,
        before.usageDetails && Object.keys(before.usageDetails).join(","),
        afterWebStorage.usage,
        afterWebStorage.usageDetails && Object.keys(afterWebStorage.usageDetails).join(","),
        afterEmptyIndexedDb.usage > afterWebStorage.usage,
        typeof afterEmptyIndexedDb.usageDetails.indexedDB,
        afterIndexedDb.usage > afterEmptyIndexedDb.usage,
        afterIndexedDb.usageDetails.indexedDB > (afterEmptyIndexedDb.usageDetails.indexedDB || 0),
        afterCache.usage > afterIndexedDb.usage,
        afterCache.usageDetails.caches > 0,
        afterOpfs.usage > afterCache.usage,
        afterOpfs.usageDetails.fileSystem > 0,
        Object.keys(afterOpfs.usageDetails).join(","),
        afterOpfs.quota
      ].join("|");
    })
    .catch((error) => {
      globalThis.__storageEstimateUsageResult = `error:${error && error.name}`;
    });

  return "scheduled";
})()
"#,
    )
    .expect("storage estimate usage workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__storageEstimateUsageResult)")
        .expect("storage estimate usage result should be readable");

    assert_eq!(
        result,
        "0||0||true|number|true|true|true|true|true|true|indexedDB,caches,fileSystem|1073741824"
    );

    let other_page_url = format!("https://storage-estimate-other-{nonce}.test/");
    let mut other_vm = new_storage_page_task_executor_test_vm(&other_page_url);
    other_vm
        .eval(
            r#"
globalThis.__storageEstimateOtherOriginResult = "pending";
navigator.storage.estimate().then((estimate) => {
  globalThis.__storageEstimateOtherOriginResult = String(estimate.usage);
});
"#,
        )
        .expect("other origin storage estimate should schedule");
    let other_result = other_vm
        .eval_after_selected_page_tasks("String(globalThis.__storageEstimateOtherOriginResult)")
        .expect("other origin storage estimate should be readable");
    assert_eq!(other_result, "0");
}

#[test]
fn indexed_db_storage_clear_aborts_started_and_pending_requests_before_close() {
    let page_url = "https://indexeddb-clear-lifecycle.test/";
    let manager = crate::new_test_indexed_db_manager();
    let mut page = new_storage_page_task_executor_test_vm(page_url);
    page.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
    page.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
        &manager,
    )));
    page.eval(
        r#"
globalThis.dbReady = false;
const opening = indexedDB.open("clear-lifecycle", 1);
opening.onupgradeneeded = () => {
  opening.result.createObjectStore("a");
  opening.result.createObjectStore("b");
};
opening.onsuccess = () => { globalThis.db = opening.result; dbReady = true; };
"#,
    )
    .unwrap();
    assert_eq!(
        page.eval_after_selected_page_tasks("String(dbReady)")
            .unwrap(),
        "true"
    );
    page.eval(r#"
globalThis.trace = [];
globalThis.requests = [];
globalThis.result = "pending";
for (const store of ["a", "b", "a"]) {
  const tx = db.transaction(store, "readwrite");
  const request = tx.objectStore(store).put("uncommitted", 1);
  requests.push(request);
  request.onsuccess = () => trace.push("unexpected-success");
  request.onerror = event => { event.preventDefault(); trace.push("request:" + request.error.name); };
  tx.oncomplete = () => trace.push("unexpected-complete");
  tx.onabort = () => trace.push("abort:" + tx.error.name);
}
db.onclose = () => {
  trace.push("close");
  let rejected;
  try { db.transaction("a"); } catch (error) { rejected = error.name; }
  result = JSON.stringify({
    errors: trace.filter(x => x === "request:AbortError").length,
    aborts: trace.filter(x => x === "abort:AbortError").length,
    unexpected: trace.filter(x => x.startsWith("unexpected")).length,
    closeLast: trace.at(-1) === "close" && trace.length === 7,
    done: requests.every(request => request.readyState === "done"), rejected
  });
};
"#).unwrap();
    assert_eq!(
        page.eval("String(requests.every(request => request.readyState === 'pending'))")
            .unwrap(),
        "true"
    );
    let storage_key = moli_storage_key::MoliStorageKey::first_party_from_url(
        &Url::parse(page_url).unwrap(),
        None,
    )
    .serialized_storage_key();
    crate::clear_indexed_db_origin(&manager, &storage_key).unwrap();
    assert_eq!(
        page.eval_after_selected_page_tasks("String(result)")
            .unwrap(),
        r#"{"errors":3,"aborts":3,"unexpected":0,"closeLast":true,"done":true,"rejected":"InvalidStateError"}"#
    );
}

#[test]
fn indexed_db_serialized_writer_rechecks_quota_after_preceding_commit() {
    let page_url = "https://indexeddb-commit-quota-race.test/";
    let manager = crate::new_test_indexed_db_manager();
    let buckets = moli_storage_service::new_test_storage_bucket_store(Some(&manager));
    let mut first = new_storage_page_task_executor_test_vm(page_url);
    let mut second = new_storage_page_task_executor_test_vm(page_url);
    for page in [&mut first, &mut second] {
        page.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
        page.set_storage_bucket_store(buckets.clone());
        page.eval(
            r#"
globalThis.dbReady = false;
const opening = indexedDB.open("quota-race", 1);
opening.onupgradeneeded = () => {
  opening.result.createObjectStore("a");
  opening.result.createObjectStore("b");
};
opening.onsuccess = () => { globalThis.db = opening.result; dbReady = true; };
"#,
        )
        .unwrap();
        assert_eq!(
            page.eval_after_selected_page_tasks("String(dbReady)")
                .unwrap(),
            "true"
        );
    }
    let storage_key = moli_storage_key::MoliStorageKey::first_party_from_url(
        &Url::parse(page_url).unwrap(),
        None,
    )
    .serialized_storage_key();
    let initial_usage = manager.lock().origin_usage_bytes(&storage_key).unwrap();
    let cache_usage =
        moli_storage_service::DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES - initial_usage - 98304;
    {
        let mut store = buckets.lock();
        let identity = store
            .open_bucket(
                &storage_key,
                moli_storage_service::IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME,
            )
            .unwrap();
        assert_eq!(
            store
                .seed_cache_entry_for_test(
                    &identity,
                    "reservation",
                    "/reserved",
                    moli_storage_service::StorageBucketCachedResponse {
                        head: moli_fetch_types::FetchResponseHead {
                            metadata: moli_fetch_types::FetchResponseMetadata {
                                response_type: moli_fetch_types::FetchResponseType::Default,
                                timing_allow_passed: true,
                                url_list: vec![
                                    (format!("{page_url}reserved"))
                                        .parse()
                                        .expect("valid response URL")
                                ],
                                redirected: false,
                            },
                            status: 200,
                            status_text: "OK".into(),
                            headers: Vec::new()
                        },
                        body: vec![0]
                    },
                    cache_usage,
                    0,
                )
                .unwrap(),
            moli_storage_service::StorageBucketCachePutOutcome::Stored
        );
    }
    // A single SQL connection starts one transaction at a time, including
    // disjoint scopes. The second commit must see the first committed usage;
    // cross-database COMMIT races have separate SQL factory coverage.
    for (page, store) in [(&mut first, "a"), (&mut second, "b")] {
        page.eval(&format!(
            r#"
globalThis.trace = [];
globalThis.writer = db.transaction({store:?}, "readwrite");
globalThis.write = writer.objectStore({store:?}).put(new Uint8Array(65536), 1);
write.onsuccess = () => trace.push("request-success");
write.onerror = () => trace.push("request-error");
writer.onerror = () => trace.push("transaction-error");
writer.onabort = () => trace.push("abort:" + writer.error.name);
writer.oncomplete = () => trace.push("complete");
"#
        ))
        .unwrap();
        assert_eq!(page.eval("write.readyState").unwrap(), "pending");
    }
    second
        .eval(
            r#"
globalThis.successorTrace = [];
const successor = db.transaction("b", "readwrite");
successor.objectStore("b").put("ok", 2).onsuccess = () => successorTrace.push("success");
successor.oncomplete = () => successorTrace.push("complete");
successor.onabort = () => successorTrace.push("abort");
"#,
        )
        .unwrap();
    assert_eq!(
        first
            .eval_after_selected_page_tasks("JSON.stringify(trace)")
            .unwrap(),
        r#"["request-success","complete"]"#
    );
    assert_eq!(
        second
            .eval_after_selected_page_tasks(
                "JSON.stringify({trace, successorTrace, error: writer.error.name})"
            )
            .unwrap(),
        r#"{"trace":["request-success","abort:QuotaExceededError"],"successorTrace":["success","complete"],"error":"QuotaExceededError"}"#
    );
    first
        .eval(
            r#"
globalThis.rows = [];
const read = db.transaction(["a", "b"]);
read.objectStore("a").get(1).onsuccess = e => rows.push(e.target.result.length);
read.objectStore("b").get(1).onsuccess = e => rows.push(e.target.result === undefined);
read.objectStore("b").get(2).onsuccess = e => rows.push(e.target.result);
"#,
        )
        .unwrap();
    assert_eq!(
        first
            .eval_after_selected_page_tasks("JSON.stringify(rows)")
            .unwrap(),
        r#"[65536,true,"ok"]"#
    );
}

#[test]
fn default_bucket_quota_is_shared_by_cache_indexed_db_and_opfs() {
    let page_url = "https://default-aggregate-quota.test/";
    let mut vm = new_storage_page_task_executor_test_vm(page_url);
    let storage_key = moli_storage_key::MoliStorageKey::first_party_from_url(
        &Url::parse(page_url).unwrap(),
        None,
    )
    .serialized_storage_key();
    let reserved_for_other_backends = 1024 * 1024;
    let cache_usage =
        moli_storage_service::DEFAULT_ORIGIN_STORAGE_QUOTA_BYTES - reserved_for_other_backends;
    {
        let buckets = vm.storage_bucket_store_for_test();
        let mut store = buckets.lock();
        let identity = store
            .open_bucket(
                &storage_key,
                moli_storage_service::IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME,
            )
            .expect("implicit default CacheStorage metadata should open");
        assert_eq!(
            store
                .seed_cache_entry_for_test(
                    &identity,
                    "fixture",
                    "/reserved",
                    moli_storage_service::StorageBucketCachedResponse {
                        head: moli_fetch_types::FetchResponseHead {
                            metadata: moli_fetch_types::FetchResponseMetadata {
                                response_type: moli_fetch_types::FetchResponseType::Default,
                                timing_allow_passed: true,
                                url_list: vec![
                                    (format!("{page_url}reserved"))
                                        .parse()
                                        .expect("valid response URL")
                                ],
                                redirected: false,
                            },
                            status: 200,
                            status_text: "OK".to_owned(),
                            headers: Vec::new()
                        },
                        body: b"small materialized fixture".to_vec()
                    },
                    cache_usage,
                    0,
                )
                .expect("default cache usage fixture should store"),
            moli_storage_service::StorageBucketCachePutOutcome::Stored
        );
    }

    vm.eval(
        r#"
globalThis.__defaultAggregateQuotaResult = "pending";
(async () => {
  const outcome = async promise => {
    try {
      await promise;
      return "resolved";
    } catch (error) {
      return error && error.name;
    }
  };
  const request = request => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const root = await navigator.storage.getDirectory();
  const file = await root.getFileHandle("too-large.bin", { create: true });
  const writable = await file.createWritable();

  const open = indexedDB.open("aggregate-quota", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("values");
  const db = await request(open);
  const cache = await caches.open("web");
  const before = await navigator.storage.estimate();

  const opfs = await outcome(writable.write(new Uint8Array(2 * 1024 * 1024)));
  const transaction = db.transaction("values", "readwrite");
  const committed = new Promise((resolve, reject) => {
    transaction.onabort = () => reject(transaction.error);
    transaction.oncomplete = () => resolve();
  });
  await request(transaction.objectStore("values").put(new Uint8Array(2 * 1024 * 1024), "large"));
  const indexedDbResult = await outcome(committed);
  db.close();

  const cachesResult = await outcome(
    cache.put("/too-large", new Response(new Uint8Array(2 * 1024 * 1024)))
  );
  const after = await navigator.storage.estimate();
  return {
    quota: before.quota,
    cacheUsageReserved: before.usageDetails.caches > 1_000_000_000,
    opfs,
    indexedDB: indexedDbResult,
    caches: cachesResult,
    rejectedWritesDidNotGrowUsage: after.usage === before.usage,
    opfsUsageDidNotGrow:
      after.usageDetails.fileSystem === before.usageDetails.fileSystem
  };
})().then(
  value => { globalThis.__defaultAggregateQuotaResult = JSON.stringify(value); },
  error => {
    globalThis.__defaultAggregateQuotaResult =
      `error:${error && error.name}:${error && error.message}`;
  }
);
"scheduled"
        "#,
    )
    .expect("default aggregate quota probe should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__defaultAggregateQuotaResult)")
        .expect("default aggregate quota probe should settle");
    assert_eq!(
        result,
        r#"{"quota":1073741824,"cacheUsageReserved":true,"opfs":"QuotaExceededError","indexedDB":"QuotaExceededError","caches":"QuotaExceededError","rejectedWritesDidNotGrowUsage":true,"opfsUsageDidNotGrow":true}"#
    );
}

#[test]
fn indexed_db_transaction_mode_webidl_enum_surface() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-transaction-mode.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbTransactionModeResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onerror = () => {
    globalThis.__indexedDbTransactionModeResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    const db = open.result;
    const values = [
      `default:${db.transaction("kv").mode}`,
      `readonly:${db.transaction("kv", "readonly").mode}`,
      `readwrite:${db.transaction("kv", "readwrite").mode}`,
    ];
    for (const mode of ["versionchange", "bogus"]) {
      try {
        db.transaction("kv", mode);
        values.push(`${mode}:accepted`);
      } catch (error) {
        values.push(`${mode}:${error.name}`);
      }
    }
    globalThis.__indexedDbTransactionModeResult = values.join("|");
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb transaction mode workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbTransactionModeResult)")
        .expect("indexeddb transaction mode result should be readable");

    assert_eq!(
        result,
        "default:readonly|readonly:readonly|readwrite:readwrite|versionchange:TypeError|bogus:TypeError"
    );
}

#[test]
fn indexed_db_onsuccess_throw_does_not_stop_success_listeners() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-success-handler-throw.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbDispatchOrder = [];
  globalThis.__indexedDbDispatchResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    globalThis.__indexedDbDispatchOrder.push("onsuccess-before-throw");
    throw new Error("open onsuccess boom");
  };
  open.addEventListener("success", () => {
    globalThis.__indexedDbDispatchOrder.push("success-listener-after-on");
    globalThis.__indexedDbDispatchResult = String(
      open.result.objectStoreNames.contains("kv")
    );
  });
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb success handler throw workflow should schedule");

    let order = vm
        .eval_after_selected_page_tasks("JSON.stringify(globalThis.__indexedDbDispatchOrder)")
        .expect("indexeddb dispatch order should be readable");
    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbDispatchResult)")
        .expect("indexeddb dispatch result should be readable");

    assert_eq!(
        order,
        r#"["onsuccess-before-throw","success-listener-after-on"]"#
    );
    assert_eq!(result, "true");
}

#[test]
fn indexed_db_listener_added_during_handler_does_not_receive_current_event() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-event-snapshot.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbEventSnapshot = [];
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    globalThis.__indexedDbEventSnapshot.push("handler");
    open.addEventListener("upgradeneeded", () => {
      globalThis.__indexedDbEventSnapshot.push("late-upgrade-listener");
    });
    open.addEventListener("success", () => {
      globalThis.__indexedDbEventSnapshot.push("success-listener");
    });
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    globalThis.__indexedDbEventSnapshot.push("success-handler");
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb event snapshot workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(globalThis.__indexedDbEventSnapshot)")
        .expect("indexeddb event snapshot result should be readable");

    assert_eq!(
        result,
        r#"["handler","success-handler","success-listener"]"#
    );
}

#[test]
fn indexed_db_throwing_success_listener_does_not_stop_later_success_listeners() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-success-listener-throw.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbListenerOrder = [];
  globalThis.__indexedDbListenerResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.addEventListener("success", () => {
    globalThis.__indexedDbListenerOrder.push("listener-before-throw");
    throw new Error("open success listener boom");
  });
  open.addEventListener("success", () => {
    globalThis.__indexedDbListenerOrder.push("listener-after-throw");
    globalThis.__indexedDbListenerResult = String(
      open.result.objectStoreNames.contains("kv")
    );
  });
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb success listener throw workflow should schedule");

    let order = vm
        .eval_after_selected_page_tasks("JSON.stringify(globalThis.__indexedDbListenerOrder)")
        .expect("indexeddb listener order should be readable");
    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbListenerResult)")
        .expect("indexeddb listener result should be readable");

    assert_eq!(order, r#"["listener-before-throw","listener-after-throw"]"#);
    assert_eq!(result, "true");
}

#[test]
fn indexed_db_inline_auto_increment_injects_generated_key() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-inline-autoincrement.test/");

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbInlineAutoIncrementResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("posts", { keyPath: "id", autoIncrement: true });
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("posts", "readwrite");
    const store = tx.objectStore("posts");
    const addReq = store.add({ title: "hello" });
    addReq.onerror = () => {
      globalThis.__indexedDbInlineAutoIncrementResult = `add-error:${addReq.error && addReq.error.name}`;
    };
    tx.oncomplete = () => {
      const readReq = db.transaction("posts").objectStore("posts").get(addReq.result);
      readReq.onerror = () => {
        globalThis.__indexedDbInlineAutoIncrementResult = `get-error:${readReq.error && readReq.error.name}`;
      };
      readReq.onsuccess = () => {
        globalThis.__indexedDbInlineAutoIncrementResult = [
          addReq.result,
          readReq.result.id,
          readReq.result.title
        ].join("|");
      };
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb inline autoincrement workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbInlineAutoIncrementResult)")
        .expect("indexeddb inline autoincrement result should be readable");

    assert_eq!(result, "1|1|hello");
}

#[test]
fn indexed_db_nested_inline_auto_increment_injects_generated_key_path_suffix() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://indexeddb-nested-inline-autoincrement.test/",
    );

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbNestedInlineAutoIncrementResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("posts", { keyPath: "meta.id", autoIncrement: true });
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("posts", "readwrite");
    const store = tx.objectStore("posts");
    const addReq = store.add({ title: "hello" });
    addReq.onerror = () => {
      globalThis.__indexedDbNestedInlineAutoIncrementResult = `add-error:${addReq.error && addReq.error.name}`;
    };
    tx.oncomplete = () => {
      const readReq = db.transaction("posts").objectStore("posts").get(addReq.result);
      readReq.onerror = () => {
        globalThis.__indexedDbNestedInlineAutoIncrementResult = `get-error:${readReq.error && readReq.error.name}`;
      };
      readReq.onsuccess = () => {
        globalThis.__indexedDbNestedInlineAutoIncrementResult = [
          addReq.result,
          readReq.result.meta && readReq.result.meta.id,
          Object.prototype.hasOwnProperty.call(readReq.result, "meta"),
          Object.prototype.hasOwnProperty.call(readReq.result.meta || {}, "id"),
          readReq.result.title
        ].join("|");
      };
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb nested inline autoincrement workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks(
            "String(globalThis.__indexedDbNestedInlineAutoIncrementResult)",
        )
        .expect("indexeddb nested inline autoincrement result should be readable");

    assert_eq!(result, "1|1|true|true|hello");
}

#[test]
fn indexed_db_put_function_throws_data_clone_error() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-dataclone.test/");

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__indexedDbCloneError = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    try {
      open.result.transaction("kv", "readwrite").objectStore("kv").put(() => {}, "bad");
      globalThis.__indexedDbCloneError = "no-error";
    } catch (error) {
      globalThis.__indexedDbCloneError = error.name;
    }
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb dataclone workflow should schedule");

    assert_eq!(result, "scheduled");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCloneError)")
        .expect("indexeddb dataclone result should be readable");

    assert_eq!(result, "DataCloneError");
}

#[test]
fn indexed_db_put_rejects_performance_entries_without_rejecting_plain_objects() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-performance-clone.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbPerformanceClone = "pending";
  const open = indexedDB.open(`app-${Math.random()}`, 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("entries");
    let key = 0;
    const probe = value => {
      try {
        store.put(value, ++key);
        return "ok";
      } catch (error) {
        return error && error.name;
      }
    };
    const navigation = performance.getEntriesByType("navigation")[0];
    const mark = performance.mark("stored-mark");
    const measure = performance.measure("stored-measure");
    const constructed = new PerformanceMark("stored-constructor");
    const inherited = Object.create(mark);
    inherited.value = 7;
    const fake = Object.create(PerformanceEntry.prototype);
    fake.value = 8;

    globalThis.__indexedDbPerformanceClone = JSON.stringify({
      navigation: probe(navigation),
      mark: probe(mark),
      measure: probe(measure),
      constructed: probe(constructed),
      nested: probe({ entry: mark }),
      plain: probe(mark.toJSON()),
      inherited: probe(inherited),
      fake: probe(fake),
      forged: probe({ __moliWebApiType: true })
    });
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb PerformanceEntry clone workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbPerformanceClone)")
        .expect("indexeddb PerformanceEntry clone result should be readable");

    assert_eq!(
        result,
        r#"{"navigation":"DataCloneError","mark":"DataCloneError","measure":"DataCloneError","constructed":"DataCloneError","nested":"DataCloneError","plain":"ok","inherited":"ok","fake":"ok","forged":"ok"}"#
    );
}

#[test]
fn indexed_db_rejects_shared_buffers_at_any_depth() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-shared-buffer.test/");
    vm.eval(
        r#"
      globalThis.sharedStored = 'pending';
      const open = indexedDB.open('shared-buffers', 1);
      open.onupgradeneeded = () => {
        const store = open.result.createObjectStore('values');
        const shared = new SharedArrayBuffer(8);
        sharedStored = [shared, {nested: shared}].map((value, key) => {
          try { store.put(value, key); return 'accepted'; }
          catch (error) { return error.name; }
        }).join('|');
      };
    "#,
    )
    .expect("schedule SharedArrayBuffer storage checks");
    assert_eq!(
        vm.eval_after_selected_page_tasks("sharedStored").unwrap(),
        "DataCloneError|DataCloneError"
    );
}

#[test]
fn indexed_db_put_webassembly_module_throws_data_clone_error_for_storage() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-wasm-dataclone.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbWasmCloneError = "pending";
  const dbName = `app-${Math.random()}`;
  const createModule = () => new WebAssembly.Module(
    new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])
  );
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("store", { keyPath: "key" });

    let before = false;
    let after = false;
    const probe = (value) => {
      try {
        store.put(value);
        return "ok";
      } catch (error) {
        return error && error.name;
      }
    };

    globalThis.__indexedDbWasmCloneError = [
      probe({ key: 1, property: createModule() }),
      probe({
        key: 2,
        property: [
          { get x() { before = true; return 1; } },
          createModule(),
          { get x() { after = true; return 2; } }
        ]
      }),
      before,
      after
    ].join("|");
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb wasm dataclone workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbWasmCloneError)")
        .expect("indexeddb wasm dataclone result should be readable");

    assert_eq!(result, "DataCloneError|DataCloneError|true|false");
}

#[test]
fn indexed_db_inline_key_store_rejects_explicit_key_argument() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-inline-key-arg-error.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbInlineKeyArgError = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("posts", { keyPath: "id" });
  open.onsuccess = () => {
    try {
      open.result.transaction("posts", "readwrite").objectStore("posts").put({ id: "a" }, "a");
      globalThis.__indexedDbInlineKeyArgError = "no-error";
    } catch (error) {
      globalThis.__indexedDbInlineKeyArgError = error.name;
    }
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb inline key argument workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbInlineKeyArgError)")
        .expect("indexeddb inline key argument result should be readable");

    assert_eq!(result, "DataError");
}

#[test]
fn indexed_db_inline_key_path_missing_key_throws_data_error() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-inline-missing-key-error.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbInlineMissingKeyError = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("inline", { keyPath: "id" });
  open.onsuccess = () => {
    try {
      open.result.transaction("inline", "readwrite").objectStore("inline").add({ value: 1 });
    } catch (error) {
      globalThis.__indexedDbInlineMissingKeyError = error.name;
    }
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb inline missing key workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbInlineMissingKeyError)")
        .expect("indexeddb inline missing key result should be readable");

    assert_eq!(result, "DataError");
}

#[test]
fn indexed_db_out_of_line_store_missing_key_throws_data_error() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-outline-missing-key-error.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbOutOfLineMissingKeyError = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("outline");
  open.onsuccess = () => {
    try {
      open.result.transaction("outline", "readwrite").objectStore("outline").add({ value: 1 });
    } catch (error) {
      globalThis.__indexedDbOutOfLineMissingKeyError = error.name;
    }
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb out-of-line missing key workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbOutOfLineMissingKeyError)")
        .expect("indexeddb out-of-line missing key result should be readable");

    assert_eq!(result, "DataError");
}

#[test]
fn indexed_db_roundtrips_explicit_number_keys_beyond_safe_integer_range() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-large-number-key.test/");

    vm.eval(
        r#"
const key = Number.MAX_SAFE_INTEGER + 1;
globalThis.largeNumberKeyResult = "pending";
const open = indexedDB.open(`large-number-${Math.random()}`, 1);
open.onupgradeneeded = () => open.result.createObjectStore("outline");
open.onsuccess = () => {
  const db = open.result;
  const tx = db.transaction("outline", "readwrite");
  const store = tx.objectStore("outline");
  let savedKey, savedValue;
  tx.onabort = () => { largeNumberKeyResult = `abort:${tx.error.name}`; };
  tx.oncomplete = () => {
    largeNumberKeyResult = JSON.stringify([savedKey, savedValue]);
    db.close();
  };
  const put = store.put({value: 1}, key);
  put.onsuccess = () => {
    savedKey = put.result;
    const get = store.get(savedKey);
    get.onsuccess = () => { savedValue = get.result.value; };
  };
};
"#,
    )
    .expect("large number key workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.largeNumberKeyResult)")
        .expect("large number key requests and commit should finish");
    assert_eq!(result, "[9007199254740992,1]");
}

#[test]
fn indexed_db_explicit_integer_key_advances_auto_increment_generator() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-autoincrement-generator.test/");

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbAutoIncrementGeneratorResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv", { autoIncrement: true });
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("kv", "readwrite");
    const store = tx.objectStore("kv");
    const putReq = store.put("five", 5);
    putReq.onerror = () => {
      globalThis.__indexedDbAutoIncrementGeneratorResult = `put-error:${putReq.error && putReq.error.name}`;
    };
    putReq.onsuccess = () => {
      const addReq = store.add("six");
      addReq.onerror = () => {
        globalThis.__indexedDbAutoIncrementGeneratorResult = `add-error:${addReq.error && addReq.error.name}`;
      };
      addReq.onsuccess = () => {
        tx.oncomplete = () => {
          globalThis.__indexedDbAutoIncrementGeneratorResult = `${putReq.result}|${addReq.result}`;
        };
      };
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb auto increment generator workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks(
            "String(globalThis.__indexedDbAutoIncrementGeneratorResult)",
        )
        .expect("indexeddb auto increment generator result should be readable");

    assert_eq!(result, "5|6");
}

#[test]
fn indexed_db_object_store_index_metadata_is_available() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-index-metadata.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbIndexResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onerror = () => {
    globalThis.__indexedDbIndexResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("kv", { keyPath: "id" });
    const created = store.createIndex("by-id", "id", { unique: true });
    const viaLookup = store.index("by-id");
    store.deleteIndex("by-id");
    store.createIndex("by-id", "id", { unique: true });
    globalThis.__indexedDbIndexResult = [
      Object.keys(store).sort().join(","),
      Object.hasOwn(store, "db"),
      Object.hasOwn(store, "transaction"),
      store.autoIncrement,
      Object.keys(created).sort().join(","),
      Object.hasOwn(created, "objectStore"),
      store.indexNames.contains("by-id"),
      created.name,
      created.keyPath,
      created.unique,
      created.multiEntry,
      viaLookup.name,
      viaLookup.objectStore.name
    ].join("|");
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb index workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbIndexResult)")
        .expect("indexeddb index metadata result should be readable");

    assert_eq!(
        result,
        "|false|false|false||false|true|by-id|id|true|false|by-id|kv"
    );
}

#[test]
fn indexed_db_unique_index_rejects_duplicate_values() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-unique-index.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbUniqueConstraintResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-slug", "slug", { unique: true });
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("posts", "readwrite");
    const store = tx.objectStore("posts");
    store.put({ id: "a", slug: "dup" });
    const second = store.put({ id: "b", slug: "dup" });
    second.onerror = () => {
      globalThis.__indexedDbUniqueConstraintResult = second.error && second.error.name;
    };
    tx.oncomplete = () => {
      if (globalThis.__indexedDbUniqueConstraintResult === "pending") {
        globalThis.__indexedDbUniqueConstraintResult = "complete-without-error";
      }
    };
    tx.onerror = () => {
      if (globalThis.__indexedDbUniqueConstraintResult === "pending") {
        globalThis.__indexedDbUniqueConstraintResult = `tx-error:${tx.error && tx.error.name}`;
      }
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("unique index workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbUniqueConstraintResult)")
        .expect("unique index result should be readable");

    assert_eq!(result, "ConstraintError");
}

#[test]
fn indexed_db_index_queries_and_key_ranges_work() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-index-query.test/");

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbIndexQueryResult = "pending";
    const open = indexedDB.open("app", 1);
    open.onerror = () => {
      globalThis.__indexedDbIndexQueryResult = `open-error:${open.error && open.error.name}`;
    };
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("posts", "readwrite");
    const store = tx.objectStore("posts");
    store.put({ id: "a", tag: "news", score: 1 });
    store.put({ id: "b", tag: "tech", score: 2 });
    store.put({ id: "c", tag: "news", score: 3 });
    tx.oncomplete = () => {
      try {
        const readTx = db.transaction("posts");
        readTx.onerror = () => {
          globalThis.__indexedDbIndexQueryResult = `readtx-error:${readTx.error && readTx.error.name}`;
        };
        const index = readTx.objectStore("posts").index("by-tag");
        const range = IDBKeyRange.only("news");
        const allReq = index.getAll(range);
        allReq.onerror = () => {
          globalThis.__indexedDbIndexQueryResult = `getall-error:${allReq.error && allReq.error.name}`;
        };
        allReq.onsuccess = () => {
          const getReq = index.get("news");
          getReq.onerror = () => {
            globalThis.__indexedDbIndexQueryResult = `get-error:${getReq.error && getReq.error.name}`;
          };
          getReq.onsuccess = () => {
            const keyReq = index.getKey(range);
            keyReq.onerror = () => {
              globalThis.__indexedDbIndexQueryResult = `getkey-error:${keyReq.error && keyReq.error.name}`;
            };
            keyReq.onsuccess = () => {
              const keysReq = index.getAllKeys(range);
              keysReq.onerror = () => {
                globalThis.__indexedDbIndexQueryResult = `getallkeys-error:${keysReq.error && keysReq.error.name}`;
              };
              keysReq.onsuccess = () => {
                const countReq = index.count(range);
                countReq.onerror = () => {
                  globalThis.__indexedDbIndexQueryResult = `count-error:${countReq.error && countReq.error.name}`;
                };
                countReq.onsuccess = () => {
                  globalThis.__indexedDbIndexQueryResult = [
                    Object.keys(range).sort().join(","),
                    range.includes("news"),
                    range.lower,
                    range.upper,
                    range.lowerOpen,
                    range.upperOpen,
                    getReq.result.id,
                    keyReq.result,
                    allReq.result.map((item) => item.id).join(","),
                    keysReq.result.join(","),
                    countReq.result
                  ].join("|");
                };
              };
            };
          };
        };
      } catch (error) {
        globalThis.__indexedDbIndexQueryResult = `sync-error:${error && error.name}`;
      }
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb index query workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbIndexQueryResult)")
        .expect("indexeddb index query result should be readable");

    // Range attributes are inherited readonly accessors, not own properties.
    assert_eq!(result, "|true|news|news|false|false|a|a|a,c|a,c|2");
}

#[test]
fn indexed_db_object_store_key_ranges_work() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-store-range.test/");

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbStoreRangeResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onerror = () => {
    globalThis.__indexedDbStoreRangeResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put("one", "a");
    store.put("two", "b");
    store.put("three", "c");
    writeTx.oncomplete = () => {
      const range = IDBKeyRange.bound("a", "b");
      const readTx = db.transaction("kv");
      const readStore = readTx.objectStore("kv");
      const getReq = readStore.get(range);
      getReq.onerror = () => {
        globalThis.__indexedDbStoreRangeResult = `get-error:${getReq.error && getReq.error.name}`;
      };
      getReq.onsuccess = () => {
        const keyReq = readStore.getKey(range);
        keyReq.onerror = () => {
          globalThis.__indexedDbStoreRangeResult = `getkey-error:${keyReq.error && keyReq.error.name}`;
        };
        keyReq.onsuccess = () => {
          const allReq = readStore.getAll(IDBKeyRange.lowerBound("b"), 2);
          allReq.onerror = () => {
            globalThis.__indexedDbStoreRangeResult = `getall-error:${allReq.error && allReq.error.name}`;
          };
          allReq.onsuccess = () => {
            const keysReq = readStore.getAllKeys(range, 2);
            keysReq.onerror = () => {
              globalThis.__indexedDbStoreRangeResult = `getallkeys-error:${keysReq.error && keysReq.error.name}`;
            };
            keysReq.onsuccess = () => {
              const countReq = readStore.count(IDBKeyRange.upperBound("b"));
              countReq.onerror = () => {
                globalThis.__indexedDbStoreRangeResult = `count-error:${countReq.error && countReq.error.name}`;
              };
              countReq.onsuccess = () => {
                globalThis.__indexedDbStoreRangeResult = [
                  getReq.result,
                  keyReq.result,
                  allReq.result.join(","),
                  keysReq.result.join(","),
                  countReq.result
                ].join("|");
              };
            };
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb object store range workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbStoreRangeResult)")
        .expect("indexeddb object store range result should be readable");

    assert_eq!(result, "one|a|two,three|a,b|2");
}

#[test]
fn indexed_db_object_store_range_count_zero_and_open_bounds_work() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-store-range-open.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbStoreRangeOpenResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put("one", "a");
    store.put("two", "b");
    store.put("three", "c");
    writeTx.oncomplete = () => {
      const tx = db.transaction("kv");
      const store = tx.objectStore("kv");
      const range = IDBKeyRange.bound("a", "c", true, true);
      const getAll = store.getAll(range, 0);
      getAll.onsuccess = () => {
        const keys = store.getAllKeys(range);
        keys.onsuccess = () => {
          const count = store.count(range);
          count.onsuccess = () => {
            globalThis.__indexedDbStoreRangeOpenResult = [
              range.includes("a"),
              range.includes("b"),
              range.includes("c"),
              getAll.result.length,
              keys.result.join(","),
              count.result
            ].join("|");
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb object store open range workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbStoreRangeOpenResult)")
        .expect("indexeddb object store open range result should be readable");

    assert_eq!(result, "false|true|false|1|b|1");
}

#[test]
fn indexed_db_get_all_boxed_primitives_are_options_and_dates_are_keys() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-getall-wrapper-query.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbGetAllWrapperQueryResult = "pending";
  const open = indexedDB.open(`app-${Math.random()}`, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put("five", 5);
    store.put("string", "x");
    store.put("date", new Date(1000));
    writeTx.oncomplete = () => {
      const readStore = db.transaction("kv").objectStore("kv");
      const numberOptions = Object.assign(new Number(5), {query: "x"});
      const numberReq = readStore.getAll(numberOptions);
      numberReq.onsuccess = () => {
        const stringOptions = Object.assign(new String("x"), {query: 5});
        const stringReq = readStore.getAllKeys(stringOptions);
        stringReq.onsuccess = () => {
          const dateReq = readStore.getAll(new Date(1000));
          dateReq.onsuccess = () => {
            globalThis.__indexedDbGetAllWrapperQueryResult = [
              numberReq.result.join(","),
              stringReq.result.join(","),
              dateReq.result.join(",")
            ].join("|");
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb wrapper query workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbGetAllWrapperQueryResult)")
        .expect("indexeddb wrapper query result should be readable");

    assert_eq!(result, "string|5|date");
}

#[tokio::test]
async fn indexed_db_get_all_options_rejects_detached_typed_array_query() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-getall-detached-query.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbDetachedQueryResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const store = open.result.transaction("kv").objectStore("kv");
    const array = new Uint8Array([1, 2, 3, 4]);
    const channel = new MessageChannel();
    channel.port1.postMessage("", [array.buffer]);
    let dictionaryError = "none";
    let directError = "none";
    try {
      store.getAll({ query: array });
    } catch (error) {
      dictionaryError = error && error.name;
    }
    try {
      store.getAll(array);
    } catch (error) {
      directError = error && error.name;
    }
    globalThis.__indexedDbDetachedQueryResult = `${dictionaryError}:${directError}:${array.byteLength}`;
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb detached query workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbDetachedQueryResult !== 'pending')",
        "true",
        "indexeddb detached query should advance",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__indexedDbDetachedQueryResult)")
        .expect("indexeddb detached query result should be readable");

    assert_eq!(result, "DataError:DataError:0");
}

#[tokio::test]
async fn indexed_db_detached_realm_methods_keep_receiver_realm_state() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-cross-realm-method.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCrossRealmMethodResult = "pending";

  const frame = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(frame);
  const detachedStoreGet = frame.contentWindow.IDBObjectStore.prototype.get;
  const detachedIndexOpenCursor = frame.contentWindow.IDBIndex.prototype.openCursor;
  frame.remove();

  const open = indexedDB.open("app", 1);
  open.onerror = () => {
    globalThis.__indexedDbCrossRealmMethodResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("records");
    store.createIndex("by-kind", "kind");
    store.put({ kind: "entry", value: 7 }, 1);
  };
  open.onsuccess = () => {
    const transaction = open.result.transaction("records");
    const store = transaction.objectStore("records");
    const index = store.index("by-kind");
    const getRequest = detachedStoreGet.call(store, 1);
    const cursorRequest = detachedIndexOpenCursor.call(index);
    const observed = {};

    const finish = () => {
      if (!("get" in observed) || !("cursor" in observed))
        return;
      globalThis.__indexedDbCrossRealmMethodResult = JSON.stringify({
        getRequestIsMain: getRequest instanceof IDBRequest,
        getSourceIsStore: getRequest.source === store,
        getTransactionIsTransaction: getRequest.transaction === transaction,
        getResultUsesMainObjectPrototype:
          Object.getPrototypeOf(observed.get) === Object.prototype,
        getResultPrototypeIsNull: Object.getPrototypeOf(observed.get) === null,
        getResultConstructorIsMain: observed.get.constructor === Object,
        getResultConstructorName: observed.get.constructor && observed.get.constructor.name,
        cursorRequestIsMain: cursorRequest instanceof IDBRequest,
        cursorSourceIsIndex: cursorRequest.source === index,
        cursorIsMain: observed.cursor instanceof IDBCursor,
        cursorRequestMatches: observed.cursor.request === cursorRequest,
        cursorSourceMatches: observed.cursor.source === index
      });
    };

    getRequest.onerror = () => {
      globalThis.__indexedDbCrossRealmMethodResult =
        `get-error:${getRequest.error && getRequest.error.name}`;
    };
    getRequest.onsuccess = () => {
      observed.get = getRequest.result;
      finish();
    };
    cursorRequest.onerror = () => {
      globalThis.__indexedDbCrossRealmMethodResult =
        `cursor-error:${cursorRequest.error && cursorRequest.error.name}`;
    };
    cursorRequest.onsuccess = () => {
      observed.cursor = cursorRequest.result;
      finish();
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("cross-realm IndexedDB method workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbCrossRealmMethodResult !== 'pending')",
        "true",
        "cross-realm IndexedDB method workflow should advance",
    )
    .await;

    assert_eq!(
        vm.eval("String(globalThis.__indexedDbCrossRealmMethodResult)")
            .expect("cross-realm IndexedDB method result should evaluate"),
        r#"{"getRequestIsMain":true,"getSourceIsStore":true,"getTransactionIsTransaction":true,"getResultUsesMainObjectPrototype":true,"getResultPrototypeIsNull":false,"getResultConstructorIsMain":true,"getResultConstructorName":"Object","cursorRequestIsMain":true,"cursorSourceIsIndex":true,"cursorIsMain":true,"cursorRequestMatches":true,"cursorSourceMatches":true}"#
    );
}

#[test]
fn indexed_db_open_cursor_captures_query_during_webidl_call() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-cursor-query-conversion.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCursorQueryConversionResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("records");
    store.createIndex("byTag", "tag");
    store.put({name: "first", tag: ["alpha"]}, ["first"]);
    store.put({name: "second", tag: ["beta"]}, ["second"]);
  };
  open.onsuccess = () => {
    const blocker = open.result.transaction("records", "readwrite");
    blocker.objectStore("records");
    const tx = open.result.transaction("records", "readwrite");
    const store = tx.objectStore("records");
    const results = {};
    const finish = () => {
      if ("store" in results && "index" in results) {
        globalThis.__indexedDbCursorQueryConversionResult = JSON.stringify(results);
      }
    };

    const storeQuery = ["first"];
    const storeRequest = store.openCursor(storeQuery);
    storeQuery[0] = "second";
    storeRequest.onsuccess = () => {
      results.store = storeRequest.result && storeRequest.result.value.name;
      finish();
    };

    const indexQuery = ["alpha"];
    const indexRequest = store.index("byTag").openCursor(indexQuery);
    indexQuery[0] = "beta";
    indexRequest.onsuccess = () => {
      results.index = indexRequest.result && indexRequest.result.value.name;
      finish();
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb cursor query conversion workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorQueryConversionResult)")
        .expect("indexeddb cursor query conversion result should be readable");

    assert_eq!(result, r#"{"store":"first","index":"first"}"#);
}

#[test]
fn indexed_db_object_store_cursors_can_iterate() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-store-cursor.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbStoreCursorResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put("one", "a");
    store.put("two", "b");
    store.put("three", "c");
    writeTx.oncomplete = () => {
      const tx = db.transaction("kv");
      const store = tx.objectStore("kv");
      const seen = [];
      let cursorKeys = "";
      const req = store.openCursor();
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) {
          const keyReq = store.openKeyCursor(IDBKeyRange.lowerBound("b"));
          keyReq.onsuccess = () => {
            const keyCursor = keyReq.result;
            const keyCursorKeys = Object.keys(keyCursor).sort().join(",");
            globalThis.__indexedDbStoreCursorResult = [
              seen.join(","),
              cursorKeys,
              keyCursor.key,
              keyCursor.primaryKey,
              keyCursorKeys
            ].join("|");
          };
          return;
        }
        if (cursorKeys === "") {
          cursorKeys = Object.keys(cursor).sort().join(",");
        }
        seen.push(`${cursor.key}:${cursor.value}`);
        if (cursor.key === "a") {
          cursor.advance(2);
        } else {
          cursor.continue();
        }
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb object store cursor workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbStoreCursorResult)")
        .expect("indexeddb object store cursor result should be readable");

    assert_eq!(result, "a:one,c:three||b|b|");
}

#[tokio::test]
async fn indexed_db_open_key_cursor_transaction_completes_after_iteration() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-open-key-cursor-complete.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbOpenKeyCursorComplete = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("store");
    for (let i = 0; i < 10; ++i) {
      store.put(`value: ${i}`, i);
    }
  };
  open.onerror = () => {
    globalThis.__indexedDbOpenKeyCursorComplete = `open-error:${open.error && open.error.name}`;
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("store", "readonly");
    const store = tx.objectStore("store");
    const expected = "0,1,2,3,4,5,6,7,8,9";
    const actual = [];
    const request = store.openKeyCursor();
    request.onerror = () => {
      globalThis.__indexedDbOpenKeyCursorComplete = `request-error:${request.error && request.error.name}`;
    };
    request.onsuccess = () => {
      const cursor = request.result;
      if (!cursor)
        return;
      actual.push(cursor.key);
      cursor.continue();
    };
    tx.onabort = () => {
      globalThis.__indexedDbOpenKeyCursorComplete = `abort:${tx.error && tx.error.name}`;
    };
    tx.oncomplete = () => {
      globalThis.__indexedDbOpenKeyCursorComplete = `${actual.join(",")}|${expected}`;
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb openKeyCursor completion workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbOpenKeyCursorComplete !== 'pending')",
        "true",
        "indexeddb openKeyCursor completion should advance",
    )
    .await;

    assert_eq!(
        vm.eval("String(globalThis.__indexedDbOpenKeyCursorComplete)")
            .expect("indexeddb openKeyCursor completion result should be readable"),
        "0,1,2,3,4,5,6,7,8,9|0,1,2,3,4,5,6,7,8,9"
    );
}

#[tokio::test]
async fn indexed_db_child_open_key_cursor_transaction_complete_keeps_child_sender() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-child-open-key-cursor-complete.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbChildOpenKeyCursorComplete = "pending";
  addEventListener("message", event => {
    globalThis.__indexedDbChildOpenKeyCursorComplete = JSON.stringify({
      data: event.data,
      sourceIsChild: event.source === frame.contentWindow
    });
  });
  const frame = document.createElement("iframe");
  frame.srcdoc = `
    <script>
    const open = indexedDB.open("app", 1);
    open.onupgradeneeded = () => {
      const store = open.result.createObjectStore("store");
      for (let i = 0; i < 10; ++i) {
        store.put("value: " + i, i);
      }
    };
    open.onsuccess = () => {
      const db = open.result;
      const tx = db.transaction("store", "readonly");
      const actual = [];
      const request = tx.objectStore("store").openKeyCursor();
      request.onsuccess = () => {
        const cursor = request.result;
        if (!cursor)
          return;
        actual.push(cursor.key);
        cursor.continue();
      };
      tx.oncomplete = () => {
        parent.postMessage({ kind: "complete", actual }, "*");
      };
    };
    </` + `script>`;
  (document.body || document.documentElement || document).appendChild(frame);
  globalThis.frame = frame;
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb child openKeyCursor completion workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbChildOpenKeyCursorComplete !== 'pending')",
        "true",
        "child IndexedDB cursor completion should arrive through selected Page tasks",
    )
    .await;

    assert_eq!(
        vm.eval("String(globalThis.__indexedDbChildOpenKeyCursorComplete)")
            .expect("indexeddb child openKeyCursor completion result should be readable"),
        r#"{"data":{"kind":"complete","actual":[0,1,2,3,4,5,6,7,8,9]},"sourceIsChild":true}"#
    );
}

#[test]
fn indexed_db_cursor_advance_and_continue_update_surface_on_next_success() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-cursor-async-surface.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCursorAsyncSurfaceResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put("data", 1);
    store.put("data2", 2);
    writeTx.oncomplete = () => {
      const req = db.transaction("kv").objectStore("kv").openCursor();
      const seen = [];
      let count = 0;
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) {
          seen.push(`done:${count}`);
          globalThis.__indexedDbCursorAsyncSurfaceResult = seen.join("|");
          return;
        }
        if (count === 0) {
          cursor.continue();
          seen.push(`continue:${cursor.key}:${cursor.value}`);
        } else if (count === 1) {
          cursor.advance(1);
          seen.push(`advance:${cursor.key}:${cursor.value}`);
        }
        count++;
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb cursor async surface workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorAsyncSurfaceResult)")
        .expect("indexeddb cursor async surface result should be readable");

    assert_eq!(result, "continue:1:data|advance:2:data2|done:2");
}

#[tokio::test]
async fn indexed_db_transaction_stays_active_through_creation_task_microtasks() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-creation-microtasks-active.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCreationMicrotasksResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv").put("value", 1);
  };
  open.onsuccess = () => {
    const tx = open.result.transaction("kv");
    const store = tx.objectStore("kv");
    queueMicrotask(() => {
      queueMicrotask(() => {
        try {
          const request = store.get(1);
          request.onsuccess = () => {
            globalThis.__indexedDbCreationMicrotasksResult = `success:${request.result}`;
          };
          request.onerror = () => {
            globalThis.__indexedDbCreationMicrotasksResult = `request-error:${request.error && request.error.name}`;
          };
        } catch (error) {
          globalThis.__indexedDbCreationMicrotasksResult = `throw:${error && error.name}`;
        }
      });
    });
  };
  return "scheduled";
})()
"#,
    )
    .expect("IndexedDB creation-task microtask workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbCreationMicrotasksResult !== 'pending')",
        "true",
        "IndexedDB creation-task microtask workflow should advance",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__indexedDbCreationMicrotasksResult)")
        .expect("IndexedDB creation-task microtask result should be readable");

    assert_eq!(result, "success:value");
}

#[tokio::test]
async fn indexed_db_object_store_open_key_cursor_rejects_after_transaction_inactive_task() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-open-key-cursor-inactive.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbInactiveOpenKeyCursorResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("kv");
    store.put("data", 1);
  };
  open.onsuccess = () => {
    const tx = open.result.transaction("kv");
    const store = tx.objectStore("kv");
    setTimeout(() => {
      try {
        store.openKeyCursor();
        globalThis.__indexedDbInactiveOpenKeyCursorResult = "no throw";
      } catch (error) {
        globalThis.__indexedDbInactiveOpenKeyCursorResult = error && error.name;
      }
    }, 0);
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb inactive openKeyCursor workflow should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__indexedDbInactiveOpenKeyCursorResult !== 'pending')",
        "true",
        "indexeddb inactive openKeyCursor should advance",
    )
    .await;

    let result = vm
        .eval("String(globalThis.__indexedDbInactiveOpenKeyCursorResult)")
        .expect("indexeddb inactive openKeyCursor result should be readable");

    assert_eq!(result, "TransactionInactiveError");
}

#[test]
fn indexed_db_cursor_advance_conversion_matches_wpt() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-advance-conversion.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbAdvanceConversionResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put("one", "a");
    store.put("two", "b");
    store.put("three", "c");
    writeTx.oncomplete = () => {
      const outputs = [];
      const cases = [
        ["missing", (cursor) => cursor.advance()],
        ["undefined", (cursor) => cursor.advance(undefined)],
        ["null", (cursor) => cursor.advance(null)],
        ["NaN", (cursor) => cursor.advance(NaN)],
        ["fraction", (cursor) => cursor.advance(1.9)],
        ["string", (cursor) => cursor.advance("2")],
        ["negative", (cursor) => cursor.advance(-1)],
        ["zero", (cursor) => cursor.advance(0)],
        ["symbol", (cursor) => cursor.advance(Symbol())],
      ];

      function runCase(index) {
        if (index >= cases.length) {
          runExhaustedCase();
          return;
        }
        const [label, run] = cases[index];
        const req = db.transaction("kv", "readonly").objectStore("kv").openCursor();
        req.onsuccess = () => {
          const cursor = req.result;
          req.onsuccess = null;
          try {
            run(cursor);
            outputs.push(`${label}:ok`);
          } catch (error) {
            outputs.push(`${label}:${error.name}`);
          }
          runCase(index + 1);
        };
      }

      function runExhaustedCase() {
        const req = db.transaction("kv", "readonly").objectStore("kv").openCursor();
        let heldCursor = null;
        req.onsuccess = () => {
          if (req.result) {
            heldCursor = req.result;
            heldCursor.continue();
            return;
          }
          try {
            heldCursor.advance(1);
            outputs.push("exhausted:ok");
          } catch (error) {
            outputs.push(`exhausted:${error.name}`);
          }
          globalThis.__indexedDbAdvanceConversionResult = outputs.join("|");
        };
      }

      runCase(0);
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb advance conversion workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbAdvanceConversionResult)")
        .expect("indexeddb advance conversion result should be readable");

    assert_eq!(
        result,
        "missing:TypeError|undefined:TypeError|null:TypeError|NaN:TypeError|fraction:ok|string:ok|negative:TypeError|zero:TypeError|symbol:TypeError|exhausted:InvalidStateError"
    );
}

#[test]
fn indexed_db_index_cursors_can_iterate() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-index-cursor.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbIndexCursorResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("posts", "readwrite");
    const store = writeTx.objectStore("posts");
    store.put({ id: "a", tag: "news", value: 1 });
    store.put({ id: "b", tag: "news", value: 2 });
    store.put({ id: "c", tag: "tech", value: 3 });
    writeTx.oncomplete = () => {
      const index = db.transaction("posts").objectStore("posts").index("by-tag");
      const seen = [];
      const req = index.openCursor(IDBKeyRange.only("news"));
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) {
          const keyReq = index.openKeyCursor(IDBKeyRange.only("news"));
          keyReq.onsuccess = () => {
            const keyCursor = keyReq.result;
            globalThis.__indexedDbIndexCursorResult = [
              seen.join(","),
              keyCursor.key,
              keyCursor.primaryKey
            ].join("|");
          };
          return;
        }
        seen.push(`${cursor.key}:${cursor.primaryKey}:${cursor.value.value}`);
        cursor.continue();
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb index cursor workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbIndexCursorResult)")
        .expect("indexeddb index cursor result should be readable");

    assert_eq!(result, "news:a:1,news:b:2|news|a");
}

#[test]
fn indexed_db_index_cursor_continue_primary_key_and_unique_direction_work() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-index-cursor-primary.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbIndexCursorPrimaryResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("posts", "readwrite");
    const store = writeTx.objectStore("posts");
    store.put({ id: "a", tag: "news", value: 1 });
    store.put({ id: "b", tag: "news", value: 2 });
    store.put({ id: "c", tag: "tech", value: 3 });
    writeTx.oncomplete = () => {
      const index = db.transaction("posts").objectStore("posts").index("by-tag");
      const req = index.openCursor();
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) return;
        cursor.continuePrimaryKey("news", "b");
        req.onsuccess = () => {
          const cursor2 = req.result;
          const uniqueReq = index.openKeyCursor(undefined, "nextunique");
          uniqueReq.onsuccess = () => {
            const uniqueCursor = uniqueReq.result;
            globalThis.__indexedDbIndexCursorPrimaryResult = [
              cursor2 && cursor2.key,
              cursor2 && cursor2.primaryKey,
              uniqueCursor && uniqueCursor.key,
              uniqueCursor && uniqueCursor.primaryKey
            ].join("|");
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb index cursor continuePrimaryKey workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbIndexCursorPrimaryResult)")
        .expect("indexeddb index cursor continuePrimaryKey result should be readable");

    assert_eq!(result, "news|b|news|a");
}

#[test]
fn indexed_db_object_store_cursor_update_and_delete_work() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-store-cursor-write.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbStoreCursorWriteResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("kv", "readwrite");
    const store = writeTx.objectStore("kv");
    store.put({ value: "one" }, "a");
    store.put({ value: "two" }, "b");
    writeTx.oncomplete = () => {
      const tx = db.transaction("kv", "readwrite");
      const store = tx.objectStore("kv");
      const req = store.openCursor();
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) return;
        const updateReq = cursor.update({ value: "ONE" });
        updateReq.onsuccess = () => {
          cursor.continue();
          req.onsuccess = () => {
            const cursor2 = req.result;
            const deleteReq = cursor2.delete();
            deleteReq.onsuccess = () => {
              tx.oncomplete = () => {
                const readTx = db.transaction("kv");
                const readStore = readTx.objectStore("kv");
                const getA = readStore.get("a");
                getA.onsuccess = () => {
                  const getB = readStore.get("b");
                  getB.onsuccess = () => {
                    globalThis.__indexedDbStoreCursorWriteResult = [
                      getA.result.value,
                      String(getB.result)
                    ].join("|");
                  };
                };
              };
            };
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb object store cursor write workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbStoreCursorWriteResult)")
        .expect("indexeddb object store cursor write result should be readable");

    assert_eq!(result, "ONE|undefined");
}

#[test]
fn indexed_db_index_cursor_update_and_delete_work() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-index-cursor-write.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbIndexCursorWriteResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("posts", "readwrite");
    const store = writeTx.objectStore("posts");
    store.put({ id: "a", tag: "news", value: 1 });
    store.put({ id: "b", tag: "news", value: 2 });
    writeTx.oncomplete = () => {
      const tx = db.transaction("posts", "readwrite");
      const index = tx.objectStore("posts").index("by-tag");
      const req = index.openCursor(IDBKeyRange.only("news"));
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) return;
        const updateReq = cursor.update({ id: "a", tag: "news", value: 10 });
        updateReq.onsuccess = () => {
          cursor.continue();
          req.onsuccess = () => {
            const cursor2 = req.result;
            const deleteReq = cursor2.delete();
            deleteReq.onsuccess = () => {
              tx.oncomplete = () => {
                const readStore = db.transaction("posts").objectStore("posts");
                const getA = readStore.get("a");
                getA.onsuccess = () => {
                  const getB = readStore.get("b");
                  getB.onsuccess = () => {
                    globalThis.__indexedDbIndexCursorWriteResult = [
                      getA.result.value,
                      String(getB.result)
                    ].join("|");
                  };
                };
              };
            };
          };
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb index cursor write workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbIndexCursorWriteResult)")
        .expect("indexeddb index cursor write result should be readable");

    assert_eq!(result, "10|undefined");
}

#[test]
fn indexed_db_cursors_support_prev_directions() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-cursor-prev.test/");

    vm.eval(
            r#"
(() => {
  globalThis.__indexedDbCursorPrevResult = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const writeTx = db.transaction("posts", "readwrite");
    const store = writeTx.objectStore("posts");
    store.put({ id: "a", tag: "news" });
    store.put({ id: "b", tag: "news" });
    store.put({ id: "c", tag: "tech" });
    writeTx.oncomplete = () => {
      const storeReq = db.transaction("posts").objectStore("posts").openKeyCursor(null, "prev");
      const seenStore = [];
      storeReq.onsuccess = () => {
        const cursor = storeReq.result;
        if (!cursor) {
          const indexReq = db.transaction("posts").objectStore("posts").index("by-tag").openKeyCursor(undefined, "prevunique");
          const seenIndex = [];
          indexReq.onsuccess = () => {
            const indexCursor = indexReq.result;
            if (!indexCursor) {
              globalThis.__indexedDbCursorPrevResult = [
                seenStore.join(","),
                seenIndex.join(",")
              ].join("|");
              return;
            }
            seenIndex.push(`${indexCursor.key}:${indexCursor.primaryKey}`);
            indexCursor.continue();
          };
          return;
        }
        seenStore.push(cursor.primaryKey);
        cursor.continue();
      };
    };
  };
  return "scheduled";
})()
"#,
        )
        .expect("indexeddb cursor prev workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorPrevResult)")
        .expect("indexeddb cursor prev result should be readable");

    assert_eq!(result, "c,b,a|tech:c,news:a");
}

#[test]
fn indexed_db_cursor_continue_validates_target_position() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-cursor-continue-error.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCursorContinueError = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("kv", "readwrite");
    tx.objectStore("kv").put("one", "a");
    tx.oncomplete = () => {
      const req = db.transaction("kv").objectStore("kv").openCursor();
      req.onsuccess = () => {
        try {
          req.result.continue("a");
          globalThis.__indexedDbCursorContinueError = "no-error";
        } catch (error) {
          globalThis.__indexedDbCursorContinueError = error.name;
        }
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb cursor continue error workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorContinueError)")
        .expect("indexeddb cursor continue error result should be readable");

    assert_eq!(result, "DataError");
}

#[test]
fn indexed_db_cursor_continue_primary_key_validates_target_position() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://indexeddb-cursor-continue-primary-error.test/",
    );

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCursorContinuePrimaryError = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("posts", "readwrite");
    const store = tx.objectStore("posts");
    store.put({ id: "a", tag: "news" });
    store.put({ id: "b", tag: "news" });
    tx.oncomplete = () => {
      const req = db.transaction("posts").objectStore("posts").index("by-tag").openCursor();
      req.onsuccess = () => {
        try {
          req.result.continuePrimaryKey("news", "a");
          globalThis.__indexedDbCursorContinuePrimaryError = "no-error";
        } catch (error) {
          globalThis.__indexedDbCursorContinuePrimaryError = error.name;
        }
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb cursor continuePrimaryKey error workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorContinuePrimaryError)")
        .expect("indexeddb cursor continuePrimaryKey error result should be readable");

    assert_eq!(result, "DataError");
}

#[test]
fn indexed_db_cursor_mutations_reject_readonly_synchronously_without_admitting_requests() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-cursor-readonly-error.test/");

    vm.eval(
        r#"
globalThis.cursorReadonlyResult = "pending";
const open = indexedDB.open("app", 1);
open.onupgradeneeded = () => open.result.createObjectStore("kv");
open.onsuccess = () => {
  const db = open.result;
  const seed = db.transaction("kv", "readwrite");
  seed.objectStore("kv").put({value: 1}, "a");
  seed.oncomplete = () => {
    const tx = db.transaction("kv");
    const store = tx.objectStore("kv");
    const errors = [];
    let conversions = 0, stored;
    tx.onabort = () => { cursorReadonlyResult = "unexpected-abort"; };
    tx.oncomplete = () => {
      cursorReadonlyResult = JSON.stringify([errors, conversions, stored, "complete"]);
      db.close();
    };
    const request = store.openCursor();
    request.onsuccess = () => {
      const cursor = request.result;
      try {
        cursor.update({get value() { conversions++; return 2; }});
        errors.push("update-accepted");
      } catch (error) { errors.push(error.name); }
      try { cursor.delete(); errors.push("delete-accepted"); }
      catch (error) { errors.push(error.name); }
      const read = store.get("a");
      read.onsuccess = () => { stored = read.result.value; };
    };
  };
};
"#,
    )
    .expect("readonly cursor workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.cursorReadonlyResult)")
        .expect("rejected cursor writes must leave the transaction able to complete");
    assert_eq!(
        result,
        r#"[["ReadOnlyError","ReadOnlyError"],0,1,"complete"]"#
    );
}

#[test]
fn indexed_db_abort_converts_pending_request_into_abort_error_and_rolls_back() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-transaction-abort.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbAbortResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("kv", "readwrite");
    const store = tx.objectStore("kv");
    const putReq = store.put("one", "a");
    let requestError = "pending";
    putReq.onerror = () => {
      requestError = putReq.error && putReq.error.name;
    };
    tx.onabort = () => {
      const readReq = db.transaction("kv").objectStore("kv").get("a");
      readReq.onsuccess = () => {
        globalThis.__indexedDbAbortResult = [
          requestError,
          tx.error === null,
          String(readReq.result)
        ].join("|");
      };
    };
    tx.abort();
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb abort workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbAbortResult)")
        .expect("indexeddb abort result should be readable");

    assert_eq!(result, "AbortError|true|undefined");
}

#[tokio::test(flavor = "current_thread")]
async fn indexed_db_write_aborted_by_a_clone_getter_delivers_request_error_first() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-clone-abort.test/",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__cloneAbortResult = 'pending';
        (async () => {
          const requested = request => new Promise((resolve, reject) => {
            request.onsuccess = () => resolve(request.result);
            request.onerror = () => reject(request.error);
          });
          const open = indexedDB.open('clone-abort-order', 1);
          open.onupgradeneeded = () => open.result.createObjectStore('records');
          const db = await requested(open);
          for (const method of ['add', 'put']) {
            for (const queued of [false, true]) {
              const label = method + '/' + queued;
              const blocker = queued ? db.transaction('records', 'readwrite') : null;
              if (blocker) blocker.objectStore('records').get(1);
              const transaction = db.transaction('records', 'readwrite');
              const events = [];
              const aborted = new Promise(resolve => transaction.onabort = () => {
                events.push('abort');
                resolve();
              });
              const store = transaction.objectStore('records');
              const request = store[method]({get value() { transaction.abort(); return 'discarded'; }}, 1);
              if (!(request instanceof IDBRequest) || request.readyState !== 'pending') {
                throw Error(label + ': admitted write must return a pending request');
              }
              request.onerror = event => {
                events.push('request:' + request.error.name);
                event.preventDefault();
              };
              await aborted;
              if (events.join('|') !== 'request:AbortError|abort' || request.readyState !== 'done') {
                throw Error(label + ': ' + events + '/' + request.readyState);
              }
              const reader = db.transaction('records');
              if (await requested(reader.objectStore('records').get(1)) !== undefined) {
                throw Error(label + ': aborted value reached storage');
              }
            }
          }
          db.close();
        })().then(() => __cloneAbortResult = 'ok', error => __cloneAbortResult = String(error));
        "#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__cloneAbortResult !== 'pending')",
        "true",
        "IndexedDB aborted write and its request error",
    )
    .await;
    assert_eq!(vm.eval("String(__cloneAbortResult)").unwrap(), "ok");
}

#[test]
fn indexed_db_aborted_upgrade_request_errors_with_abort_error() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-abort.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbUpgradeAbortResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("kv");
    open.transaction.abort();
  };
  open.onerror = () => {
    globalThis.__indexedDbUpgradeAbortResult = open.error && open.error.name;
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb upgrade abort workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbUpgradeAbortResult)")
        .expect("indexeddb upgrade abort result should be readable");

    assert_eq!(result, "AbortError");
}

#[test]
fn indexed_db_aborted_upgrade_closes_provisional_connection_before_reopen_and_delete() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-abort-close.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbUpgradeAbortCloseResult = "pending";
  const dbName = `app-${Math.random()}`;
  const initial = indexedDB.open(dbName, 1);
  initial.onupgradeneeded = () => initial.result.createObjectStore("records");
  initial.onsuccess = () => {
    initial.result.close();
    const upgrade = indexedDB.open(dbName, 2);
    upgrade.onupgradeneeded = () => {
      upgrade.result.createObjectStore("transient");
      upgrade.transaction.abort();
    };
    upgrade.onerror = () => {
      const errorName = upgrade.error && upgrade.error.name;
      const reopen = indexedDB.open(dbName);
      reopen.onsuccess = () => {
        const database = reopen.result;
        const snapshot = `${errorName}|${database.version}|${Array.from(database.objectStoreNames).join(",")}`;
        database.close();
        const deletion = indexedDB.deleteDatabase(dbName);
        deletion.onblocked = () => {
          globalThis.__indexedDbUpgradeAbortCloseResult = `${snapshot}|blocked`;
        };
        deletion.onsuccess = () => {
          globalThis.__indexedDbUpgradeAbortCloseResult = `${snapshot}|deleted`;
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb aborted upgrade cleanup workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbUpgradeAbortCloseResult)")
        .expect("indexeddb aborted upgrade cleanup result should be readable");

    assert_eq!(result, "AbortError|1|records|deleted");
}

#[test]
fn indexed_db_failed_upgrade_closes_connection_before_abort_listeners() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-abort-connection.test/");
    vm.eval(
        r#"
globalThis.abortedConnections = [];
function attempt(operation) {
  try { operation(); return 'accepted'; } catch (error) { return error.name; }
}
function upgrade(name, oldVersion, next) {
  const request = indexedDB.open(name, oldVersion + 1);
  let db, tx;
  request.onupgradeneeded = () => {
    db = request.result;
    tx = request.transaction;
    if (!oldVersion) db.createObjectStore('s');
    tx.onabort = () => abortedConnections.push([
      'abort', db.version, request.transaction === tx, request.result === db,
      attempt(() => db.transaction('s')),
      attempt(() => db.transaction('s', 'readwrite')),
      attempt(() => db.transaction('missing'))
    ]);
    tx.abort();
  };
  request.onerror = () => {
    abortedConnections.push(['error', request.error.name,
      request.transaction === null, request.result === undefined]);
    next();
  };
}
upgrade('initial', 0, () => {
  const seed = indexedDB.open('existing', 1);
  seed.onupgradeneeded = () => seed.result.createObjectStore('s');
  seed.onsuccess = () => {
    seed.result.close();
    upgrade('existing', 1, () => abortedConnections.push('done'));
  };
});
"#,
    )
    .expect("aborted upgrade connection probe should schedule");
    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(abortedConnections)")
        .expect("aborted upgrade connection probe should finish");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!([
            [
                "abort",
                0,
                true,
                true,
                "InvalidStateError",
                "InvalidStateError",
                "InvalidStateError"
            ],
            ["error", "AbortError", true, true],
            [
                "abort",
                1,
                true,
                true,
                "InvalidStateError",
                "InvalidStateError",
                "InvalidStateError"
            ],
            ["error", "AbortError", true, true],
            "done"
        ])
    );
}

#[test]
fn indexed_db_initial_upgrade_abort_restores_metadata_synchronously() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-initial-rollback.test/");
    vm.eval(r#"
globalThis.rollback = [];
const open = indexedDB.open('initial-rollback', 7);
let db, tx, store, index;
function snapshot() {
  return [db.version, Array.from(db.objectStoreNames),
          Array.from(tx.objectStoreNames), Array.from(store.indexNames)];
}
open.onupgradeneeded = () => {
  db = open.result;
  tx = open.transaction;
  store = db.createObjectStore('records');
  index = store.createIndex('by-value', 'value');
  for (const name of ['\uE000', '\u{10000}', 'z', 'a']) {
    db.createObjectStore(name);
    store.createIndex(name, 'value');
  }
  rollback.push(snapshot());
  tx.onabort = () => rollback.push(['abort', open.transaction === tx, snapshot()]);
  Object.defineProperty(tx, 'db', {get() { throw new Error('author db getter'); }});
  tx.abort();
  rollback.push(snapshot());
  for (const source of [store, index]) {
    for (const method of ['get', 'getKey', 'getAll', 'getAllKeys', 'count', 'openCursor', 'openKeyCursor']) {
      try { source[method](1); rollback.push(method + ':accepted'); }
      catch (error) { rollback.push(error.name); }
    }
  }
  for (const method of ['add', 'put', 'delete', 'clear']) {
    try { store[method](1, 1); rollback.push(method + ':accepted'); }
    catch (error) { rollback.push(error.name); }
  }
};
open.onerror = () => rollback.push(['error', open.error.name, open.result === undefined,
                                  open.transaction === null, snapshot()]);
"#).expect("initial upgrade rollback should schedule");
    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(rollback)")
        .expect("initial upgrade rollback should run");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    let entries = result.as_array().unwrap();
    assert_eq!(
        entries[0],
        serde_json::json!([
            7,
            ["a", "records", "z", "\u{10000}", "\u{e000}"],
            ["a", "records", "z", "\u{10000}", "\u{e000}"],
            ["a", "by-value", "z", "\u{10000}", "\u{e000}"]
        ])
    );
    assert_eq!(entries[1], serde_json::json!([0, [], [], []]));
    assert_eq!(
        &entries[2..20],
        vec![serde_json::json!("InvalidStateError"); 18]
    );
    assert!(entries.contains(&serde_json::json!([
        "error",
        "AbortError",
        true,
        true,
        [0, [], [], []]
    ])));
    assert_eq!(
        entries[20],
        serde_json::json!(["abort", true, [0, [], [], []]])
    );
    assert_eq!(entries[21][0], "error");
    assert_eq!(entries.len(), 22);
}

#[test]
fn indexed_db_upgrade_abort_restores_existing_handles_without_reviving_replacements() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-rollback.test/");
    vm.eval(r#"
globalThis.rollback = [];
const initial = indexedDB.open('upgrade-rollback', 9);
initial.onupgradeneeded = () => {
  const store = initial.result.createObjectStore('records');
  store.createIndex('by-value', 'value');
  store.put({value: 'original'}, 1);
};
function failure(operation) {
  try { operation(); return 'accepted'; } catch (error) { return error.name; }
}
initial.onsuccess = () => {
  initial.result.close();
  const open = indexedDB.open('upgrade-rollback', 10);
  let db, tx, store, alias, index, replacement, replacementIndex;
  function snapshot() {
    return [db.version, Array.from(db.objectStoreNames), Array.from(tx.objectStoreNames),
            Array.from(store.indexNames), Array.from(alias.indexNames), Array.from(replacement.indexNames),
            failure(() => store.get(1)), failure(() => index.get(1)),
            failure(() => replacement.get(1)), failure(() => replacementIndex.get(1))];
  }
  open.onupgradeneeded = () => {
    db = open.result;
    tx = open.transaction;
    store = tx.objectStore('records');
    alias = tx.objectStore('records');
    index = store.index('by-value');
    store.put({value: 'changed'}, 1);
    store.createIndex('aa-transient', 'value');
    rollback.push([db.version, Array.from(alias.indexNames)]);
    store.deleteIndex('by-value');
    const newIndex = alias.createIndex('by-value', 'other');
    rollback.push(failure(() => index.get(1)));
    db.deleteObjectStore('records');
    rollback.push([Array.from(store.indexNames), Array.from(alias.indexNames), failure(() => store.get(1))]);
    replacement = db.createObjectStore('records', {keyPath: 'id', autoIncrement: true});
    replacementIndex = replacement.createIndex('by-value', 'other');
    db.createObjectStore('temporary');
    tx.abort();
    rollback.push(snapshot());
    rollback.push(failure(() => newIndex.get(1)));
    tx.onabort = () => rollback.push(['abort', snapshot()]);
  };
  open.onerror = () => {
    rollback.push(['error', snapshot()]);
    const reopen = indexedDB.open('upgrade-rollback');
    reopen.onsuccess = () => {
      const reopened = reopen.result;
      const st = reopened.transaction('records').objectStore('records');
      rollback.push([reopened.version, Array.from(reopened.objectStoreNames), st.keyPath,
                     st.autoIncrement, Array.from(st.indexNames)]);
      const get = st.get(1);
      get.onsuccess = () => { rollback.push(get.result); reopened.close(); };
    };
  };
};
"#).expect("upgrade rollback should schedule");
    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(rollback)")
        .expect("upgrade rollback should run");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    let entries = result.as_array().unwrap();
    let restored = serde_json::json!([
        9,
        ["records"],
        ["records"],
        ["by-value"],
        ["by-value"],
        [],
        "TransactionInactiveError",
        "TransactionInactiveError",
        "InvalidStateError",
        "InvalidStateError"
    ]);
    assert_eq!(
        entries[0],
        serde_json::json!([10, ["aa-transient", "by-value"]])
    );
    assert_eq!(entries[1], "InvalidStateError");
    assert_eq!(entries[2], serde_json::json!([[], [], "InvalidStateError"]));
    assert_eq!(entries[3], restored);
    assert_eq!(entries[4], "InvalidStateError");
    assert!(entries.contains(&serde_json::json!(["error", restored])));
    assert!(entries.contains(&serde_json::json!(["abort", restored])));
    assert!(entries.contains(&serde_json::json!([
        9,
        ["records"],
        null,
        false,
        ["by-value"]
    ])));
    assert!(entries.contains(&serde_json::json!({"value": "original"})));
    assert_eq!(entries.len(), 9);
}

#[test]
fn indexed_db_upgrade_open_dispatches_versionchange_and_blocked_until_close() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-open-blocked.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbBlockedOpenResult = "pending";
  const dbName = `app-${Math.random()}`;
  const first = indexedDB.open(dbName, 1);
  first.onupgradeneeded = () => first.result.createObjectStore("v1");
  first.onsuccess = () => {
    const db1 = first.result;
    let versionChange = "none";
    let blocked = false;
    db1.onversionchange = (event) => {
      versionChange = `${event.oldVersion}|${event.newVersion}`;
    };
    const second = indexedDB.open(dbName, 2);
    second.onblocked = () => {
      blocked = true;
      db1.close();
    };
    second.onupgradeneeded = () => {
      second.result.createObjectStore("v2");
    };
    second.onerror = () => {
      globalThis.__indexedDbBlockedOpenResult = `error:${second.error && second.error.name}`;
    };
    second.onsuccess = () => {
      globalThis.__indexedDbBlockedOpenResult = [
        versionChange,
        String(blocked),
        second.result.version,
        second.result.objectStoreNames.contains("v2")
      ].join("|");
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb blocked open workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbBlockedOpenResult)")
        .expect("indexeddb blocked open result should be readable");

    assert_eq!(result, "1|2|true|2|true");
}

#[test]
fn indexed_db_delete_database_dispatches_versionchange_and_blocked_until_close() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-delete-blocked.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbDeleteBlockedResult = "pending";
  const dbName = `app-${Math.random()}`;
  const first = indexedDB.open(dbName, 1);
  first.onupgradeneeded = () => first.result.createObjectStore("v1");
  first.onsuccess = () => {
    const db1 = first.result;
    let versionChange = "none";
    let blocked = false;
    db1.onversionchange = (event) => {
      versionChange = `${event.oldVersion}|${String(event.newVersion)}`;
    };
    const del = indexedDB.deleteDatabase(dbName);
    del.onblocked = () => {
      blocked = true;
      db1.close();
    };
    del.onerror = () => {
      globalThis.__indexedDbDeleteBlockedResult = `delete-error:${del.error && del.error.name}`;
    };
    del.onsuccess = () => {
      let recreated = "none";
      const reopen = indexedDB.open(dbName, 1);
      reopen.onupgradeneeded = (event) => {
        recreated = `${event.oldVersion}|${event.newVersion}`;
        reopen.result.createObjectStore("fresh");
      };
      reopen.onsuccess = () => {
        globalThis.__indexedDbDeleteBlockedResult = [
          versionChange,
          String(blocked),
          recreated,
          reopen.result.objectStoreNames.contains("fresh")
        ].join("|");
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb delete blocked workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbDeleteBlockedResult)")
        .expect("indexeddb delete blocked result should be readable");

    assert_eq!(result, "1|null|true|0|1|true");
}

#[test]
fn indexed_db_delete_database_queues_while_initial_upgrade_connection_is_open() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-delete-upgrade-queue.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbDeleteUpgradeQueueResult = "pending";
  const dbName = `app-${Math.random()}`;
  const saw = [];
  const maybeFinish = () => {
    if (saw.length === 2) {
      globalThis.__indexedDbDeleteUpgradeQueueResult = saw.join("|");
    }
  };
  const open = indexedDB.open(dbName, 1);
  open.onerror = () => {
    globalThis.__indexedDbDeleteUpgradeQueueResult = `open-error:${open.error && open.error.name}`;
  };
  open.onupgradeneeded = () => {
    const firstDelete = indexedDB.deleteDatabase(open.result.name);
    firstDelete.onerror = () => {
      globalThis.__indexedDbDeleteUpgradeQueueResult = `delete1-error:${firstDelete.error && firstDelete.error.name}`;
    };
    firstDelete.onsuccess = () => {
      saw.push("delete1");
      maybeFinish();
    };
  };
  open.onsuccess = () => {
    const secondDelete = indexedDB.deleteDatabase(open.result.name);
    secondDelete.onerror = () => {
      globalThis.__indexedDbDeleteUpgradeQueueResult = `delete2-error:${secondDelete.error && secondDelete.error.name}`;
    };
    secondDelete.onsuccess = () => {
      saw.push("delete2");
      maybeFinish();
    };
    open.result.close();
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb delete upgrade queue workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbDeleteUpgradeQueueResult)")
        .expect("indexeddb delete upgrade queue result should be readable");

    assert_eq!(result, "delete1|delete2");
}

#[test]
fn indexed_db_concurrent_readwrite_transactions_are_serialized() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-readwrite-queue.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbReadwriteQueueResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const completed = [];
    const tx1 = db.transaction("kv", "readwrite");
    tx1.objectStore("kv").put("one", "a");
    tx1.oncomplete = () => {
      completed.push("tx1");
    };
    const tx2 = db.transaction("kv", "readwrite");
    tx2.objectStore("kv").put("two", "b");
    tx2.oncomplete = () => {
      completed.push("tx2");
      const read = db.transaction("kv");
      const store = read.objectStore("kv");
      const getA = store.get("a");
      getA.onsuccess = () => {
        const getB = store.get("b");
        getB.onsuccess = () => {
          globalThis.__indexedDbReadwriteQueueResult = [
            completed.join(","),
            getA.result,
            getB.result
          ].join("|");
        };
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb readwrite queue workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbReadwriteQueueResult)")
        .expect("indexeddb readwrite queue result should be readable");

    assert_eq!(result, "tx1,tx2|one|two");
}

#[test]
fn indexed_db_queued_readwrite_requests_preserve_write_then_read_order() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-readwrite-queued-reads.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbQueuedReadResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const tx1 = db.transaction("kv", "readwrite");
    tx1.objectStore("kv").put("one", "a");

    const tx2 = db.transaction("kv", "readwrite");
    const store = tx2.objectStore("kv");
    store.put("two", "b");
    const getReq = store.get("b");
    const countReq = store.count();
    const cursorSeen = [];
    const cursorReq = store.openCursor();
    let getValue = "missing";
    let countValue = "missing";
    let cursorValue = "missing";

    getReq.onsuccess = () => {
      getValue = String(getReq.result);
    };
    countReq.onsuccess = () => {
      countValue = String(countReq.result);
    };
    cursorReq.onsuccess = () => {
      const cursor = cursorReq.result;
      if (!cursor) {
        cursorValue = cursorSeen.join(",");
        return;
      }
      cursorSeen.push(`${cursor.key}:${cursor.value}`);
      cursor.continue();
    };
    tx2.oncomplete = () => {
      globalThis.__indexedDbQueuedReadResult = [
        getValue,
        countValue,
        cursorValue
      ].join("|");
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb queued readwrite read workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbQueuedReadResult)")
        .expect("indexeddb queued readwrite read result should be readable");

    assert_eq!(result, "two|2|a:one,b:two");
}

#[test]
fn indexed_db_queued_readwrite_index_requests_run_after_transaction_starts() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-readwrite-queued-index.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbQueuedIndexResult = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => {
    const store = open.result.createObjectStore("posts", { keyPath: "id" });
    store.createIndex("by-tag", "tag");
  };
  open.onsuccess = () => {
    const db = open.result;
    const tx1 = db.transaction("posts", "readwrite");
    tx1.objectStore("posts").put({ id: "a", tag: "news", value: 1 });

    const tx2 = db.transaction("posts", "readwrite");
    const store = tx2.objectStore("posts");
    store.put({ id: "b", tag: "news", value: 2 });
    const index = store.index("by-tag");
    const getReq = index.get("news");
    const allReq = index.getAll(IDBKeyRange.only("news"));
    const countReq = index.count("news");
    const cursorSeen = [];
    const cursorReq = index.openCursor(IDBKeyRange.only("news"));
    let getValue = "missing";
    let allValue = "missing";
    let countValue = "missing";
    let cursorValue = "missing";

    getReq.onsuccess = () => {
      getValue = getReq.result && getReq.result.id;
    };
    allReq.onsuccess = () => {
      allValue = allReq.result.map((item) => item.id).join(",");
    };
    countReq.onsuccess = () => {
      countValue = String(countReq.result);
    };
    cursorReq.onsuccess = () => {
      const cursor = cursorReq.result;
      if (!cursor) {
        cursorValue = cursorSeen.join(",");
        return;
      }
      cursorSeen.push(`${cursor.key}:${cursor.primaryKey}`);
      cursor.continue();
    };
    tx2.oncomplete = () => {
      globalThis.__indexedDbQueuedIndexResult = [
        getValue,
        allValue,
        countValue,
        cursorValue
      ].join("|");
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb queued readwrite index workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbQueuedIndexResult)")
        .expect("indexeddb queued readwrite index result should be readable");

    assert_eq!(result, "a|a,b|2|news:a,news:b");
}

#[test]
fn indexed_db_cursor_update_rejects_keypath_key_change() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-cursor-keypath-error.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCursorKeyPathError = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("posts", { keyPath: "id" });
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("posts", "readwrite");
    tx.objectStore("posts").put({ id: "a", value: 1 });
    tx.oncomplete = () => {
      const cursorReq = db.transaction("posts", "readwrite").objectStore("posts").openCursor();
      cursorReq.onsuccess = () => {
        try {
          cursorReq.result.update({ id: "b", value: 2 });
          globalThis.__indexedDbCursorKeyPathError = "no-error";
        } catch (error) {
          globalThis.__indexedDbCursorKeyPathError = error.name;
        }
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb cursor keypath error workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorKeyPathError)")
        .expect("indexeddb cursor keypath error result should be readable");

    assert_eq!(result, "DataError");
}

#[test]
fn indexed_db_exhausted_cursor_throws_invalid_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-cursor-exhausted.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbCursorExhaustedError = "pending";
  const open = indexedDB.open("app", 1);
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const tx = db.transaction("kv", "readwrite");
    tx.objectStore("kv").put("one", "a");
    tx.oncomplete = () => {
      const req = db.transaction("kv").objectStore("kv").openCursor();
      let cursorRef;
      req.onsuccess = () => {
        if (req.result) {
          cursorRef = req.result;
          req.result.continue();
          req.onsuccess = () => {
            try {
              cursorRef.continue();
              globalThis.__indexedDbCursorExhaustedError = "no-error";
            } catch (error) {
              globalThis.__indexedDbCursorExhaustedError = error.name;
            }
          };
        }
      };
    };
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb exhausted cursor workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbCursorExhaustedError)")
        .expect("indexeddb exhausted cursor result should be readable");

    assert_eq!(result, "InvalidStateError");
}

async fn spawn_indexed_db_databases_child_server() -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("[::1]:0")
        .await
        .expect("bind IndexedDB databases child server");
    let addr = listener
        .local_addr()
        .expect("IndexedDB databases child server addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("accept IndexedDB databases child request");
        let request = read_indexed_db_databases_child_request_head(&mut stream)
            .await
            .expect("read IndexedDB databases child request");
        let status = if request.starts_with("GET /indexeddb-databases-child.html ") {
            "200 OK"
        } else {
            "404 Not Found"
        };
        let body = r#"<!doctype html>
<meta charset="utf-8">
<script>
addEventListener("message", async event => {
  let response;
  try {
    if (event.data && event.data.action === "delete") {
      await new Promise((resolve, reject) => {
        const request = indexedDB.deleteDatabase(event.data.name);
        request.onsuccess = resolve;
        request.onerror = reject;
      });
      response = { ok: true, deleted: true };
    } else {
      const infos = await indexedDB.databases();
      response = { ok: true, names: infos.map(info => info.name) };
    }
  } catch (error) {
    response = { ok: false, error: error && error.name };
  }
  event.source.postMessage(JSON.stringify(response), event.origin);
  window.close();
});
if (window.opener !== null) {
  window.opener.postMessage("ready", "*");
}
</script>
"#;
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        use tokio::io::AsyncWriteExt;
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write IndexedDB databases child response");
        request
    });
    (
        format!("http://{addr}/indexeddb-databases-child.html"),
        server,
    )
}

async fn spawn_indexed_db_origin_isolation_child_server()
-> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("[::1]:0")
        .await
        .expect("bind IndexedDB origin isolation child server");
    let addr = listener
        .local_addr()
        .expect("IndexedDB origin isolation child server addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("accept IndexedDB origin isolation child request");
        let request = read_indexed_db_databases_child_request_head(&mut stream)
            .await
            .expect("read IndexedDB origin isolation child request");
        let status = if request.starts_with("GET /indexeddb-origin-isolation-child.html ") {
            "200 OK"
        } else {
            "404 Not Found"
        };
        let body = r#"<!doctype html>
<meta charset="utf-8">
<script>
function keep_alive(tx, store_name) {
  let keepSpinning = true;
  function spin() {
    if (!keepSpinning)
      return;
    tx.objectStore(store_name).get(0).onsuccess = spin;
  }
  spin();
  return () => { keepSpinning = false; };
}
const request = indexedDB.open("shared-origin-lock-db", 1);
request.onupgradeneeded = () => {
  request.result.createObjectStore("s");
};
request.onerror = () => {
  parent.postMessage({ kind: "child-error", error: request.error && request.error.name }, "*");
};
request.onsuccess = () => {
  const tx = request.result.transaction("s", "readonly");
  keep_alive(tx, "s");
  parent.postMessage({ kind: "child-ready" }, "*");
};
</script>
"#;
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        use tokio::io::AsyncWriteExt;
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write IndexedDB origin isolation child response");
        request
    });
    (
        format!("http://{addr}/indexeddb-origin-isolation-child.html"),
        server,
    )
}

async fn read_indexed_db_databases_child_request_head(
    stream: &mut tokio::net::TcpStream,
) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;

    let mut buffer = Vec::new();
    let mut chunk = [0; 512];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

#[test]
fn indexed_db_put_rejects_non_serializable_platform_objects() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-platform-object-dataclone.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbPlatformCloneErrors = "pending";
  const dbName = `platform-object-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("values");
  open.onsuccess = () => {
    const store = open.result.transaction("values", "readwrite").objectStore("values");
    const probe = (value, key) => {
      try {
        store.put(value, key);
        return "ok";
      } catch (error) {
        return error && error.name;
      }
    };
    globalThis.__indexedDbPlatformCloneErrors = [
      probe(new Event("event"), "event"),
      probe(new MessageChannel(), "channel"),
      probe(new Response(), "response")
    ].join("|");
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb platform object dataclone workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbPlatformCloneErrors)")
        .expect("indexeddb platform object dataclone result should be readable");

    assert_eq!(result, "DataCloneError|DataCloneError|DataCloneError");
}

#[test]
fn indexed_db_key_path_reads_iterator_once() {
    let mut vm = new_storage_page_task_executor_test_vm("https://key-path-iterator.test/");
    vm.eval(
        r#"
      globalThis.keyPathResult = 'pending';
      const open = indexedDB.open('key-path-iterator', 1);
      open.onupgradeneeded = () => {
        try {
          let reads = 0;
          const keyPath = {
            get [Symbol.iterator]() {
              if (++reads > 1) throw new Error('iterator read twice');
              return function* () { yield 'id'; };
            }
          };
          const store = open.result.createObjectStore('values', {keyPath});
          if (reads !== 1 || String(store.keyPath) !== 'id') throw new Error('store key path');
          reads = 0;
          const index = store.createIndex('by-id', keyPath);
          if (reads !== 1 || String(index.keyPath) !== 'id') throw new Error('index key path');
          const sentinel = {};
          const throwing = {get [Symbol.iterator]() { throw sentinel; }};
          try { store.createIndex('throws', throwing); throw new Error('missing exception'); }
          catch (error) { if (error !== sentinel) throw error; }
          globalThis.keyPathResult = 'pass';
        } catch (error) { globalThis.keyPathResult = String(error); }
      };
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("keyPathResult").unwrap(),
        "pass"
    );
}

#[test]
fn indexed_db_snapshots_image_bitmap_pixels_without_transferring_the_source() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-image-bitmap.test/");
    vm.eval(
        r#"
(() => {
  globalThis.bitmapResult = 'pending';
  const open = indexedDB.open(`image-bitmap-${Math.random()}`, 1);
  open.onupgradeneeded = () => open.result.createObjectStore('values');
  open.onsuccess = () => {
    const db = open.result;
    const canvas = new OffscreenCanvas(2, 1);
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#123456';
    ctx.fillRect(0, 0, 1, 1);
    const bitmap = canvas.transferToImageBitmap();
    bitmap.expando = true;
    const write = db.transaction('values', 'readwrite');
    const store = write.objectStore('values');
    store.put({bitmap, alias: bitmap}, 1);
    const originalWidth = bitmap.width;
    bitmap.close();
    let closedError;
    try { store.put(bitmap, 1); } catch (error) { closedError = error.name; }
    write.oncomplete = () => {
      const read = db.transaction('values').objectStore('values').get(1);
      read.onsuccess = () => {
        const {bitmap: copy, alias} = read.result;
        ctx.drawImage(copy, 0, 0);
        bitmapResult = JSON.stringify([
          originalWidth, closedError, copy !== bitmap, copy === alias,
          Object.getPrototypeOf(copy) === ImageBitmap.prototype,
          copy.width, copy.height, copy.expando === undefined,
          Array.from(ctx.getImageData(0, 0, 2, 1).data)
        ]);
        db.close();
      };
    };
  };
})()
"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("bitmapResult").unwrap(),
        r#"[2,"DataCloneError",true,true,true,2,1,true,[18,52,86,255,0,0,0,0]]"#
    );
}

#[test]
fn indexed_db_roundtrips_image_data_with_graph_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-image-data.test/");
    vm.eval(
        r#"
(() => {
  globalThis.imageDataStorageResult = 'pending';
  const open = indexedDB.open(`image-data-${Math.random()}`, 1);
  const fail = event => { imageDataStorageResult = 'error:' + event.target.error?.name; };
  open.onerror = fail;
  open.onupgradeneeded = () => open.result.createObjectStore('values');
  open.onsuccess = () => {
    const image = new ImageData(new Uint8ClampedArray([1,2,3,4,5,6,7,8]), 2, 1,
                               {colorSpace: 'display-p3'});
    image.expando = 'do not serialize';
    const write = open.result.transaction('values', 'readwrite');
    write.onerror = fail;
    write.objectStore('values').put({image, alias: image}, 'value');
    image.data[0] = 99;
    write.oncomplete = () => {
      const read = open.result.transaction('values').objectStore('values').get('value');
      read.onerror = fail;
      read.onsuccess = () => {
        const row = read.result;
        imageDataStorageResult = JSON.stringify([
          Object.getPrototypeOf(row.image) === ImageData.prototype,
          row.image !== image, row.image === row.alias,
          row.image.width, row.image.height, row.image.colorSpace,
          Array.from(row.image.data), row.image.data !== image.data,
          row.image.expando === undefined
        ]);
        open.result.close();
      };
    };
  };
})()
"#,
    )
    .expect("ImageData storage should schedule");
    let result = vm
        .eval_after_selected_page_tasks("String(imageDataStorageResult)")
        .expect("ImageData storage result should be readable");
    assert_eq!(
        result,
        r#"[true,true,true,2,1,"display-p3",[1,2,3,4,5,6,7,8],true,true]"#
    );
}

#[test]
fn indexed_db_versionchange_waits_for_connection_microtasks_before_blocked() {
    for operation in ["upgrade", "delete"] {
        let mut vm =
            new_storage_page_task_executor_test_vm("https://indexeddb-notification-tasks.test/");
        vm.eval(&format!("globalThis.operation = {operation:?};"))
            .expect("connection operation should be set");
        vm.eval(r#"
globalThis.notificationEvents = [];
const first = indexedDB.open(`notifications-${operation}`, 1);
first.onupgradeneeded = () => first.result.createObjectStore('records');
first.onsuccess = () => {
  const db1 = first.result;
  const second = indexedDB.open(db1.name);
  second.onsuccess = () => {
    const db2 = second.result;
    const request = operation === 'upgrade' ? indexedDB.open(db1.name, 2) : indexedDB.deleteDatabase(db1.name);
    db1.onversionchange = event => {
      notificationEvents.push(`first:${event.oldVersion}:${event.newVersion}`);
      Promise.resolve().then(() => {
        notificationEvents.push('first-microtask');
        request.onblocked = () => {
          notificationEvents.push('blocked');
          db1.close();
          db2.close();
        };
      });
    };
    db2.onversionchange = () => {
      notificationEvents.push('second');
      queueMicrotask(() => notificationEvents.push('second-microtask'));
    };
    request.onupgradeneeded = () => notificationEvents.push('upgrade');
    request.onerror = () => notificationEvents.push(`error:${request.error.name}`);
    request.onsuccess = () => {
      notificationEvents.push('success');
      if (operation === 'upgrade') request.result.close();
    };
  };
};
"#).expect("connection notifications should be scheduled");
        let result = vm
            .eval_after_selected_page_tasks("JSON.stringify(notificationEvents)")
            .expect("connection notification tasks should finish");
        let expected = if operation == "upgrade" {
            r#"["first:1:2","first-microtask","second","second-microtask","blocked","upgrade","success"]"#
        } else {
            r#"["first:1:null","first-microtask","second","second-microtask","blocked","success"]"#
        };
        assert_eq!(result, expected, "{operation} notification order");
    }
}

#[test]
fn indexed_db_versionchange_skips_connections_closed_by_an_earlier_microtask() {
    for operation in ["upgrade", "delete"] {
        let mut vm =
            new_storage_page_task_executor_test_vm("https://indexeddb-notification-close.test/");
        vm.eval(&format!("globalThis.operation = {operation:?};"))
            .expect("connection operation should be set");
        vm.eval(r#"
globalThis.notificationEvents = [];
const first = indexedDB.open(`notifications-close-${operation}`, 1);
first.onupgradeneeded = () => first.result.createObjectStore('records');
first.onsuccess = () => {
  const db1 = first.result;
  const second = indexedDB.open(db1.name);
  second.onsuccess = () => {
    const db2 = second.result;
    db1.onversionchange = () => {
      notificationEvents.push('first');
      Promise.resolve().then(() => {
        notificationEvents.push('close-microtask');
        db1.close();
        db2.close();
      });
    };
    db2.onversionchange = () => notificationEvents.push('unexpected-second');
    const request = operation === 'upgrade' ? indexedDB.open(db1.name, 2) : indexedDB.deleteDatabase(db1.name);
    request.onblocked = () => notificationEvents.push('unexpected-blocked');
    request.onupgradeneeded = () => notificationEvents.push('upgrade');
    request.onerror = () => notificationEvents.push(`error:${request.error.name}`);
    request.onsuccess = () => {
      notificationEvents.push('success');
      if (operation === 'upgrade') request.result.close();
    };
  };
};
"#).expect("closing notification should be scheduled");
        let result = vm
            .eval_after_selected_page_tasks("JSON.stringify(notificationEvents)")
            .expect("closing notification tasks should finish");
        let expected = if operation == "upgrade" {
            r#"["first","close-microtask","upgrade","success"]"#
        } else {
            r#"["first","close-microtask","success"]"#
        };
        assert_eq!(result, expected, "{operation} must skip closed connections");
    }
}

#[test]
fn indexed_db_upgrade_waits_for_requests_and_callback_microtasks() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-lifetime.test/");
    vm.eval(
        r#"
globalThis.upgradeEvents = [];
globalThis.authorGetterReads = 0;
const open = indexedDB.open('upgrade-lifetime', 1);
open.onerror = () => upgradeEvents.push(`open-error:${open.error.name}`);
open.onupgradeneeded = () => {
  const db = open.result;
  const tx = open.transaction;
  const store = db.createObjectStore('records');
  Object.defineProperty(tx, 'db', {get() { authorGetterReads++; throw new Error('author db getter'); }});
  upgradeEvents.push('upgrade');
  store.add('one', 1).onsuccess = () => {
    upgradeEvents.push('one');
    Promise.resolve().then(() => {
      upgradeEvents.push('one-microtask');
      store.add('three', 3).onsuccess = () => upgradeEvents.push('three');
    });
  };
  Promise.resolve().then(() => {
    upgradeEvents.push('upgrade-microtask');
    store.add('two', 2).onsuccess = () => upgradeEvents.push('two');
  });
  tx.oncomplete = () => {
    upgradeEvents.push(`complete:${open.transaction === tx}`);
    Promise.resolve().then(() => upgradeEvents.push('complete-microtask'));
  };
};
open.onsuccess = () => {
  upgradeEvents.push(`open-success:${open.transaction === null}`);
  const db = open.result;
  const count = db.transaction('records').objectStore('records').count();
  count.onsuccess = () => {
    upgradeEvents.push(`count:${count.result}`);
    db.close();
  };
};
"#,
    )
    .expect("upgrade requests should be scheduled");
    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(upgradeEvents)")
        .expect("upgrade tasks should finish");
    assert_eq!(vm.eval("String(authorGetterReads)").unwrap(), "0");
    assert_eq!(
        result,
        r#"["upgrade","upgrade-microtask","one","one-microtask","two","three","complete:true","complete-microtask","open-success:true","count:3"]"#
    );
}

#[test]
fn indexed_db_upgrade_can_abort_from_a_request_callback() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-callback-abort.test/");
    vm.eval(r#"
globalThis.upgradeEvents = [];
globalThis.authorGetterReads = 0;
const open = indexedDB.open('upgrade-callback-abort', 1);
open.onupgradeneeded = () => {
  const db = open.result;
  const tx = open.transaction;
  const store = db.createObjectStore('records');
  store.add('one', 1).onsuccess = () => {
    upgradeEvents.push('one');
    tx.abort();
    upgradeEvents.push(`restored:${db.version}:${db.objectStoreNames.length}`);
  };
  const second = store.add('two', 2);
  second.onsuccess = () => upgradeEvents.push('unexpected-second-success');
  second.onerror = event => {
    event.preventDefault();
    upgradeEvents.push(`two:${second.error.name}`);
  };
  tx.onabort = () => upgradeEvents.push(`abort:${open.transaction === tx}`);
  tx.oncomplete = () => upgradeEvents.push('unexpected-complete');
  Object.defineProperty(open, 'result', {get() { authorGetterReads++; throw new Error('author result getter'); }});
};
open.onsuccess = () => upgradeEvents.push('unexpected-open-success');
open.onerror = event => {
  event.preventDefault();
  upgradeEvents.push(`open-error:${open.error.name}:${open.transaction === null}`);
  const retry = indexedDB.open('upgrade-callback-abort', 1);
  retry.onupgradeneeded = event => upgradeEvents.push(`retry:${event.oldVersion}:${retry.result.objectStoreNames.length}`);
  retry.onsuccess = () => retry.result.close();
};
"#).expect("upgrade abort should be scheduled");
    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(upgradeEvents)")
        .expect("upgrade abort tasks should finish");
    assert_eq!(vm.eval("String(authorGetterReads)").unwrap(), "0");
    assert_eq!(
        result,
        r#"["one","restored:0:0","two:AbortError","abort:true","open-error:AbortError:true","retry:0:0"]"#
    );
}

#[test]
fn indexed_db_closed_upgrade_commits_before_open_error() {
    for close_at in ["upgrade", "request", "complete-microtask"] {
        let mut vm =
            new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-close.test/");
        vm.eval(&format!("globalThis.closeAt = {close_at:?};"))
            .expect("close phase should be set");
        vm.eval(
            r#"
globalThis.upgradeEvents = [];
const open = indexedDB.open(`upgrade-close-${closeAt}`, 1);
open.onupgradeneeded = () => {
  const db = open.result;
  const tx = open.transaction;
  const store = db.createObjectStore('records');
  store.add('saved', 1).onsuccess = () => {
    upgradeEvents.push('request');
    if (closeAt === 'request') db.close();
  };
  if (closeAt === 'upgrade') db.close();
  tx.oncomplete = () => {
    upgradeEvents.push('complete');
    if (closeAt === 'complete-microtask') Promise.resolve().then(() => db.close());
  };
  tx.onabort = () => upgradeEvents.push('unexpected-abort');
};
open.onsuccess = () => upgradeEvents.push('unexpected-open-success');
open.onerror = event => {
  event.preventDefault();
  upgradeEvents.push(`open-error:${open.error.name}:${open.transaction === null}`);
  const retry = indexedDB.open(`upgrade-close-${closeAt}`);
  retry.onupgradeneeded = () => upgradeEvents.push('unexpected-upgrade');
  retry.onsuccess = () => {
    const db = retry.result;
    const request = db.transaction('records').objectStore('records').get(1);
    request.onsuccess = () => {
      upgradeEvents.push(`reopen:${db.version}:${request.result}`);
      db.close();
    };
  };
};
"#,
        )
        .expect("closing upgrade should be scheduled");
        let result = vm
            .eval_after_selected_page_tasks("JSON.stringify(upgradeEvents)")
            .expect("closing upgrade tasks should finish");
        assert_eq!(
            result, r#"["request","complete","open-error:AbortError:true","reopen:1:saved"]"#,
            "close during {close_at}"
        );
    }
}

#[test]
fn indexed_db_upgrade_commit_failure_aborts_and_restores_metadata() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-upgrade-quota.test/");
    vm.eval(r#"
globalThis.upgradeEvents = [];
navigator.storageBuckets.open('limited', {quota: 16}).then(bucket => {
  const open = bucket.indexedDB.open('commit-failure', 1);
  open.onupgradeneeded = () => {
    const db = open.result;
    const tx = open.transaction;
    db.createObjectStore('large-schema-name'.repeat(64));
    tx.oncomplete = () => upgradeEvents.push('unexpected-complete');
    tx.onerror = () => upgradeEvents.push('unexpected-transaction-error');
    tx.onabort = () => upgradeEvents.push(
      `abort:${tx.error.name}:${db.version}:${db.objectStoreNames.length}:${open.transaction === tx}`);
  };
  open.onsuccess = () => upgradeEvents.push('unexpected-success');
  open.onerror = event => {
    event.preventDefault();
    upgradeEvents.push(`open-error:${open.error.name}:${open.transaction === null}`);
    const deletion = bucket.indexedDB.deleteDatabase('commit-failure');
    deletion.onblocked = () => upgradeEvents.push('unexpected-blocked');
    deletion.onsuccess = () => upgradeEvents.push('deleted');
  };
});
"#).expect("upgrade commit failure should be scheduled");
    let result = vm
        .eval_after_selected_page_tasks("JSON.stringify(upgradeEvents)")
        .expect("failed upgrade should finish aborting");
    assert_eq!(
        result,
        r#"["abort:QuotaExceededError:0:0:true","open-error:AbortError:true","deleted"]"#
    );
}

#[test]
fn indexed_db_utf16_database_names_survive_sqlite_profile_restart() {
    let root = indexed_db_test_root("database-names-profile-restart");
    let units: Vec<Vec<u16>> = vec![
        vec![],
        vec![0],
        vec![0xd800],
        vec![0xd801],
        vec![0xdfff],
        vec![0xfffd],
        vec![0xd800, 0xdc00],
        vec![0xdc00, 0xd800],
        vec![0xd800, 0],
        vec![0x64, 0x38, 0x30, 0x30],
    ];
    for write in [true, false] {
        let manager = crate::new_indexed_db_manager(root.clone()).unwrap();
        let mut vm = new_storage_page_task_executor_test_vm(
            "https://indexeddb-database-names-profile.test/",
        );
        vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
        vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
            &manager,
        )));
        vm.eval(&format!(
            "globalThis.writeNames={write}; globalThis.nameUnits={};",
            serde_json::to_string(&units).unwrap()
        ))
        .unwrap();
        vm.eval(r#"
globalThis.databaseNameProfile = 'pending';
(async () => {
  const result = request => new Promise((resolve,reject) => {
    request.onsuccess=()=>resolve(request.result); request.onerror=()=>reject(request.error);
  });
  const complete = transaction => new Promise((resolve,reject) => {
    transaction.oncomplete=resolve; transaction.onabort=()=>reject(transaction.error);
  });
  const records=[];
  for (let i=0;i<nameUnits.length;i++) {
    const name=String.fromCharCode(...nameUnits[i]);
    const open=indexedDB.open(name,1);
    open.onupgradeneeded=()=>open.result.createObjectStore('s');
    const db=await result(open);
    if(db.name!==name) throw Error('database name identity');
    if(writeNames) {
      const transaction=db.transaction('s','readwrite');const done=complete(transaction);
      transaction.objectStore('s').put(i,'key');await done;
    }
    const transaction=db.transaction('s');const done=complete(transaction);
    records.push(await result(transaction.objectStore('s').get('key')));await done;db.close();
  }
  const listed=(await indexedDB.databases()).map(info=>Array.from({length:info.name.length},(_,i)=>info.name.charCodeAt(i)));
  return {records,listed};
})().then(result=>databaseNameProfile=JSON.stringify(result),error=>databaseNameProfile=String(error));
"#).unwrap();
        let actual = vm
            .eval_after_selected_page_tasks("databaseNameProfile")
            .unwrap();
        let mut ordered = units.clone();
        ordered.sort();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&actual)
                .unwrap_or_else(|e| panic!("profile write={write}, result={actual:?}, {e}")),
            serde_json::json!({"records":(0..units.len()).collect::<Vec<_>>(),"listed":ordered}),
            "profile write: {write}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn indexed_db_request_getters_preserve_identity_without_a_prototype_and_reject_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-request-realms.test/");
    vm.eval(
        r#"document.body.innerHTML='<iframe></iframe>';
      globalThis.childWindow=document.querySelector('iframe').contentWindow;
      globalThis.nativeRequest=indexedDB.open('native-request',1);
      nativeRequest.onupgradeneeded=()=>nativeRequest.result.createObjectStore('s');"#,
    )
    .unwrap();
    vm.eval(r#"globalThis.checkRequest=()=>{
      for(const realm of [window,childWindow]) for(const name of ['result','error','source','transaction','readyState']) {
        const getter=Object.getOwnPropertyDescriptor(realm.IDBRequest.prototype,name).get;
        let expected,expectedError;
        try { expected=getter.call(nativeRequest); } catch(error) { expectedError=error; }
        const prototype = Object.getPrototypeOf(nativeRequest);
        Object.setPrototypeOf(nativeRequest, null);
        let actual,actualError;
        try { actual=getter.call(nativeRequest); } catch(error) { actualError=error; }
        Object.setPrototypeOf(nativeRequest, prototype);
        if(expectedError) {
          if(Object.getPrototypeOf(expectedError)!==realm.DOMException.prototype ||
             Object.getPrototypeOf(actualError)!==realm.DOMException.prototype ||
             expectedError.name!==actualError.name) throw Error('native pending exception realm');
        } else if(actualError || actual!==expected) throw Error('native request value identity');
        let traps=0;
        const author=new Proxy(nativeRequest,{get(){traps++;throw 42;},getPrototypeOf(){traps++;throw 43;}});
        const revoked=Proxy.revocable(nativeRequest,{});revoked.revoke();
        for(const receiver of [author,revoked.proxy,Object.create(nativeRequest)]) {
          let error;try {getter.call(receiver);} catch(caught) {error=caught;}
          if(Object.getPrototypeOf(error)!==realm.TypeError.prototype || traps) throw Error('author receiver rejection');
        }
      }
      return true;
    };checkRequest()"#).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("checkRequest() && nativeRequest.readyState==='done'")
            .unwrap(),
        "true"
    );
    vm.eval("nativeRequest.result.close()").unwrap();
}

#[test]
fn indexed_db_roundtrips_web_transport_error_native_payloads_without_author_access() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-transport-error.test/");
    vm.eval(r#"(() => {
      globalThis.transportErrorStorageResult='pending';
      const WT=WebTransportError,message='m\u0000\ud800\udfff';
      const originals=[];
      for(const source of ['stream','session'])for(const streamErrorCode of [null,0,42,4294967295]) {
        const error=new WT(message,{source,streamErrorCode});
        Object.setPrototypeOf(error,null);
        for(const name of ['message','source','streamErrorCode','stack'])Object.defineProperty(error,name,{enumerable:true,get(){throw 42;}});
        originals.push({error,alias:error,source,streamErrorCode});
      }
      const value={rows:originals};value.self=value;
      const open=indexedDB.open('transport-errors-'+Math.random(),1);
      const fail=event=>{transportErrorStorageResult='error:'+event.target.error?.name;};
      open.onerror=fail;open.onupgradeneeded=()=>open.result.createObjectStore('values');
      open.onsuccess=()=>{
        const db=open.result,write=db.transaction('values','readwrite');
        write.onerror=fail;write.objectStore('values').put(value,'value');
        write.oncomplete=()=>{
          const descriptor=Object.getOwnPropertyDescriptor(window,'WebTransportError');
          Object.defineProperty(window,'WebTransportError',{configurable:true,get(){throw 43;}});
          const read=db.transaction('values').objectStore('values').get('value');read.onerror=fail;
          read.onsuccess=()=>{
            try {
              const clone=read.result;
              const valid=clone.self===clone&&clone.rows.length===8&&clone.rows.every((row,index)=>
                Object.getPrototypeOf(row.error)===WT.prototype&&row.error!==originals[index].error&&row.error===row.alias&&
                row.error.name==='WebTransportError'&&row.error.message===message&&row.error.source===row.source&&
                row.error.streamErrorCode===row.streamErrorCode&&row.error.code===0&&!Object.hasOwn(row.error,'message'));
              transportErrorStorageResult=String(valid);
            } finally {Object.defineProperty(window,'WebTransportError',descriptor);db.close();}
          };
        };
      };
    })()"#).expect("WebTransportError IndexedDB round trip should schedule");
    assert_eq!(
        vm.eval_after_selected_page_tasks("String(transportErrorStorageResult)")
            .unwrap(),
        "true"
    );
}

#[test]
fn indexed_db_web_transport_error_preserves_native_data_across_profile_restart() {
    let root = indexed_db_test_root("transport-error-profile-restart");
    for phase in ["write", "read"] {
        let manager = crate::new_indexed_db_manager(root.clone()).unwrap();
        let mut vm =
            new_storage_page_task_executor_test_vm("https://transport-error-profile.test/");
        vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
        vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
            &manager,
        )));
        vm.eval(&format!("globalThis.transportPhase = {phase:?};"))
            .unwrap();
        vm.eval(r#"
globalThis.transportProfileResult = 'pending';
(async () => {
  const result = request => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const done = tx => new Promise((resolve, reject) => {
    tx.oncomplete = resolve; tx.onabort = () => reject(tx.error);
  });
  const opening = indexedDB.open('native-transport-error', 1);
  opening.onupgradeneeded = () => opening.result.createObjectStore('s');
  const db = await result(opening);
  const NativeError = WebTransportError;
  try {
    if (transportPhase === 'write') {
      const error = new NativeError('m\ud800\u0000\udfff', {source:'session', streamErrorCode:4294967295});
      const value = {error, alias:error}; value.self = value;
      const tx = db.transaction('s','readwrite'), complete = done(tx);
      tx.objectStore('s').put(value, 1); await complete;
      transportProfileResult = 'stored';
    } else {
      Object.defineProperty(globalThis,'WebTransportError',{configurable:true,get(){throw new Error('author constructor getter');}});
      const tx = db.transaction('s'), complete = done(tx);
      const value = await result(tx.objectStore('s').get(1)); await complete;
      const message = value.error.message;
      transportProfileResult = JSON.stringify([
        value.self === value, value.error === value.alias,
        Object.getPrototypeOf(value.error) === NativeError.prototype,
        value.error.name, Array.from({length:message.length},(_,i)=>message.charCodeAt(i)),
        value.error.code, value.error.source, value.error.streamErrorCode,
      ]);
    }
  } finally { db.close(); }
})().catch(error => { transportProfileResult = error.name+':'+error.message; });
"#).unwrap();
        let result = vm
            .eval_after_selected_page_tasks("String(transportProfileResult)")
            .unwrap();
        if phase == "write" {
            assert_eq!(result, "stored");
        } else {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&result).unwrap(),
                serde_json::json!([
                    true,
                    true,
                    true,
                    "WebTransportError",
                    [109, 55296, 0, 57343],
                    0,
                    "session",
                    4294967295_u64
                ])
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn indexed_db_versionchange_coordinates_window_worker_and_two_worker_connections() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for (holder, requester) in [
        ("worker", "window"),
        ("window", "worker"),
        ("worker", "worker"),
    ] {
        for operation in ["upgrade", "delete"] {
            for close_mode in ["microtask", "timer", "blocked"] {
                let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                    "https://indexeddb-cross-agent-connections.test/",
                    &loader,
                );
                let config = serde_json::json!({"holder":holder,"requester":requester,"operation":operation,"closeMode":close_mode});
                vm.eval(&format!("globalThis.connectionConfig = {config};"))
                    .unwrap();
                vm.eval(include_str!(
                    "../../../tests/fixtures/indexeddb-cross-agent-connections.js"
                ))
                .unwrap();
                advance_page_task_executor_until_eval_equals(
                    &mut vm,
                    &loader,
                    "String(connectionProbe.state !== 'pending')",
                    "true",
                    "cross-agent connection notification should finish",
                )
                .await;
                assert_eq!(
                    vm.eval("connectionProbe.state").unwrap(),
                    "pass",
                    "{config}: {}",
                    vm.eval("JSON.stringify(connectionProbe)").unwrap()
                );
            }
        }
    }
}

#[test]
fn indexed_db_connection_queue_waits_for_upgrade_requests_and_resolves_versions_at_head() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-connection-fifo.test/");
    vm.eval(r#"
globalThis.connectionEvents = [];
const name = 'connection-fifo';
const first = indexedDB.open(name, 3);
first.onupgradeneeded = () => {
  const store = first.result.createObjectStore('records');
  const put = store.put('committed', 1);
  put.onsuccess = () => queueMicrotask(() => {
    connectionEvents.push('put-microtask');
    store.put('also committed', 2).onsuccess = () => connectionEvents.push('second-put');
  });
  first.transaction.oncomplete = () => connectionEvents.push('complete');
};
first.onsuccess = () => {
  connectionEvents.push('first');
  first.result.close();
};
for (const version of [undefined, 3]) {
  const request = indexedDB.open(name, version);
  request.onupgradeneeded = () => connectionEvents.push('unexpected-upgrade');
  request.onerror = () => connectionEvents.push(`error:${request.error.name}`);
  request.onsuccess = () => {
    connectionEvents.push(`open:${request.result.version}:${request.result.objectStoreNames[0]}`);
    request.result.close();
  };
}
const deletion = indexedDB.deleteDatabase(name);
deletion.onerror = () => connectionEvents.push(`delete-error:${deletion.error.name}`);
deletion.onsuccess = () => connectionEvents.push('delete');
const fresh = indexedDB.open(name);
fresh.onupgradeneeded = event => connectionEvents.push(`fresh:${event.oldVersion}:${fresh.result.version}:${fresh.result.objectStoreNames.length}`);
fresh.onsuccess = () => { connectionEvents.push('fresh-success'); fresh.result.close(); };
"#).expect("connection sequence should schedule");
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(connectionEvents)")
            .unwrap(),
        r#"["put-microtask","second-put","complete","first","open:3:records","open:3:records","delete","fresh:0:1:0","fresh-success"]"#
    );
}

#[test]
fn indexed_db_connection_queue_advances_after_abort_and_version_error() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-connection-failure.test/");
    vm.eval(r#"
globalThis.connectionEvents = [];
const name = 'connection-failure';
const aborted = indexedDB.open(name, 4);
aborted.onupgradeneeded = () => {
  aborted.result.createObjectStore('rolled-back');
  queueMicrotask(() => aborted.transaction.abort());
};
aborted.onerror = () => connectionEvents.push(`aborted:${aborted.error.name}`);
const retry = indexedDB.open(name, 2);
retry.onupgradeneeded = event => connectionEvents.push(`retry:${event.oldVersion}:${retry.result.objectStoreNames.length}`);
retry.onsuccess = () => { connectionEvents.push('retry-success'); retry.result.close(); };
const outdated = indexedDB.open(name, 1);
outdated.onsuccess = () => { connectionEvents.push('unexpected-outdated-success'); outdated.result.close(); };
outdated.onerror = () => connectionEvents.push(`outdated:${outdated.error.name}`);
const final = indexedDB.open(name);
final.onupgradeneeded = () => connectionEvents.push('unexpected-final-upgrade');
final.onsuccess = () => { connectionEvents.push(`final:${final.result.version}`); final.result.close(); };
"#).expect("failing connection sequence should schedule");
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(connectionEvents)")
            .unwrap(),
        r#"["aborted:AbortError","retry:0:0","retry-success","outdated:VersionError","final:2"]"#
    );
}

#[test]
fn indexed_db_connection_queue_notifies_each_successive_connection_without_blocking_other_names() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-connection-notifications.test/");
    vm.eval(r#"
globalThis.connectionEvents = [];
const connections = [];
const name = 'connection-notifications';
function open(version) {
  const request = indexedDB.open(name, version);
  request.onsuccess = () => {
    const db = request.result;
    connections.push(db);
    connectionEvents.push(`open:${db.version}`);
    db.onversionchange = event => connectionEvents.push(`versionchange:${event.oldVersion}:${event.newVersion}`);
  };
}
function remove() {
  const request = indexedDB.deleteDatabase(name);
  request.onblocked = () => {
    connectionEvents.push('blocked');
    connections.shift().close();
  };
  request.onsuccess = () => connectionEvents.push('delete');
  request.onerror = () => connectionEvents.push(`error:${request.error.name}`);
}
open(1);
remove();
open(2);
remove();
const other = indexedDB.open('independent');
other.onsuccess = () => { globalThis.independentFinished = true; other.result.close(); };
"#).expect("repeated connection notifications should schedule");
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(connectionEvents)")
            .unwrap(),
        r#"["open:1","versionchange:1:null","blocked","delete","open:2","versionchange:2:null","blocked","delete"]"#
    );
    assert_eq!(vm.eval("independentFinished").unwrap(), "true");
}

#[tokio::test]
async fn indexed_db_close_waits_for_accepted_transactions_before_a_remote_upgrade() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for borrowed in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            &format!("https://indexeddb-close-pending-transactions-{borrowed}.test/"),
            &loader,
        );
        vm.eval(&format!("globalThis.borrowedMethods = {borrowed};"))
            .unwrap();
        vm.eval(
            r#"
globalThis.closeResult = 'pending';
globalThis.closeEvents = [];
let releaseFirst = false;
const first = indexedDB.open('pending-transactions', 1);
first.onerror = () => { closeResult = first.error.name; };
first.onupgradeneeded = () => first.result.createObjectStore('records');
first.onsuccess = () => {
  const database = first.result;
  let transaction = database.transaction;
  let closeDatabase = database.close;
  let exceptionConstructor = DOMException;
  let typeErrorConstructor = TypeError;
  if (globalThis.borrowedMethods) {
    const frame = document.createElement('iframe');
    document.body.appendChild(frame);
    transaction = frame.contentWindow.IDBDatabase.prototype.transaction;
    closeDatabase = frame.contentWindow.IDBDatabase.prototype.close;
    exceptionConstructor = frame.contentWindow.DOMException;
    typeErrorConstructor = frame.contentWindow.TypeError;
    frame.remove();
  }
  try { transaction.call(database); closeResult = 'missing-argument-accepted'; return; }
  catch (error) {
    if (!(error instanceof typeErrorConstructor)) { closeResult = 'wrong-typeerror-realm'; return; }
  }
  database.onversionchange = () => closeEvents.push('unexpected-versionchange');
  const active = transaction.call(database, 'records', 'readwrite');
  const store = active.objectStore('records');
  store.put(1, 1);
  function keepAlive() {
    store.get(0).onsuccess = () => { if (!releaseFirst) keepAlive(); };
  }
  keepAlive();
  const waiting = transaction.call(database, 'records', 'readwrite');
  if (!(waiting instanceof IDBTransaction)) { closeResult = 'wrong-transaction-realm'; return; }
  waiting.objectStore('records').put(2, 2);
  active.oncomplete = () => closeEvents.push('first-complete');
  waiting.oncomplete = () => closeEvents.push('second-complete');
  waiting.onabort = () => { closeResult = `aborted:${waiting.error.name}`; };
  closeDatabase.call(database);
  for (const mode of ['readonly', 'readwrite']) {
    try {
      transaction.call(database, 'records', mode);
      closeResult = `accepted-after-close:${mode}`;
      return;
    } catch (error) {
      if (error.name !== 'InvalidStateError' || !(error instanceof exceptionConstructor)) {
        closeResult = 'wrong-close-error:' + error.name;
        return;
      }
    }
  }
  const source = `
    const request = indexedDB.open('pending-transactions', 2);
    request.onblocked = () => postMessage('blocked');
    request.onerror = () => postMessage({error:request.error.name});
    request.onsuccess = () => {
      const database = request.result;
      const read = database.transaction('records').objectStore('records').getAll();
      read.onsuccess = () => postMessage({values:read.result});
      database.close();
    };
  `;
  const url = URL.createObjectURL(new Blob([source]));
  const worker = new Worker(url);
  worker.onmessage = event => {
    if (event.data === 'blocked') { releaseFirst = true; closeEvents.push('blocked'); return; }
    closeResult = JSON.stringify(event.data);
    worker.terminate();
    URL.revokeObjectURL(url);
  };
};
"#,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(closeResult !== 'pending')",
            "true",
            "closing connections must finish accepted transactions before a remote upgrade",
        )
        .await;
        assert_eq!(vm.eval("closeResult").unwrap(), r#"{"values":[1,2]}"#);
        assert_eq!(
            vm.eval("JSON.stringify(closeEvents)").unwrap(),
            r#"["blocked","first-complete","second-complete"]"#
        );
    }
}

#[tokio::test]
async fn indexed_db_retiring_worker_connections_unblocks_remote_requests_and_aborts_writes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for shutdown in ["close", "terminate", "before-notification"] {
        for operation in ["upgrade", "delete"] {
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                "https://indexeddb-retired-worker-connections.test/",
                &loader,
            );
            let config = serde_json::json!({"shutdown":shutdown,"operation":operation});
            vm.eval(&format!("globalThis.retirementConfig = {config};"))
                .unwrap();
            vm.eval(r#"
globalThis.retirementResult = 'pending';
globalThis.retirementEvents = [];
const config = retirementConfig;
const name = `retired-${config.shutdown}-${config.operation}`;
const source = `
  const name = ${JSON.stringify(name)};
  const shutdown = ${JSON.stringify(config.shutdown)};
  const request = indexedDB.open(name, 1);
  request.onupgradeneeded = () => request.result.createObjectStore('records');
  request.onsuccess = () => {
    const database = request.result;
    const transaction = database.transaction('records', 'readwrite');
    const store = transaction.objectStore('records');
    const write = store.put('uncommitted', 1);
    function keepAlive() { store.get(0).onsuccess = keepAlive; }
    keepAlive();
    database.onversionchange = () => {
      postMessage('notified');
      if (shutdown === 'close') self.close();
    };
    write.onsuccess = () => {
      postMessage('ready');
      if (shutdown === 'before-notification') while (true) {}
    };
  };
`;
const url = URL.createObjectURL(new Blob([source]));
const worker = new Worker(url);
let notified = false;
let workerStopped = false;
let operationResult;
function finish(result) {
  if (result === 'pass' && config.shutdown !== 'before-notification' && !notified) {
    operationResult = result;
    return;
  }
  retirementResult = result;
  worker.terminate();
  URL.revokeObjectURL(url);
}
worker.onmessage = event => {
  retirementEvents.push(event.data);
  if (event.data === 'notified') {
    notified = true;
    if (config.shutdown === 'terminate') worker.terminate();
    if (operationResult) finish(operationResult);
    return;
  }
  if (event.data !== 'ready') return;
  const request = config.operation === 'upgrade' ? indexedDB.open(name, 2) : indexedDB.deleteDatabase(name);
  request.onblocked = () => retirementEvents.push('blocked');
  request.onerror = () => finish(`error:${request.error.name}`);
  request.onsuccess = () => {
    if (config.shutdown === 'before-notification' && !workerStopped) { finish('early-success'); return; }
    if (config.operation === 'delete') { finish('pass'); return; }
    const database = request.result;
    const read = database.transaction('records').objectStore('records').get(1);
    read.onsuccess = () => { database.close(); finish(read.result === undefined ? 'pass' : 'leaked-write'); };
  };
  if (config.shutdown === 'before-notification') setTimeout(() => {
    workerStopped = true;
    worker.terminate();
  }, 20);
};
"#).unwrap();
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(retirementResult !== 'pending')",
                "true",
                "retiring the worker connection must wake the remote request",
            )
            .await;
            assert_eq!(vm.eval("retirementResult").unwrap(), "pass", "{config}");
            assert_eq!(
                vm.eval(
                    "String(retirementEvents.filter(event => event === 'blocked').length <= 1)"
                )
                .unwrap(),
                "true",
                "{config}"
            );
            if shutdown == "before-notification" {
                assert_eq!(
                    vm.eval("String(retirementEvents.includes('notified'))")
                        .unwrap(),
                    "false"
                );
            } else {
                assert_eq!(
                    vm.eval(
                        "String(retirementEvents.filter(event => event === 'notified').length)"
                    )
                    .unwrap(),
                    "1"
                );
            }
        }
    }
}

#[tokio::test]
async fn indexed_db_connection_queue_preserves_blocked_when_a_timer_closes_the_connection() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for close_in_timer in [true, false] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://indexeddb-connection-timer.test/",
            &loader,
        );
        vm.eval(&format!("globalThis.closeInTimer = {close_in_timer};"))
            .unwrap();
        vm.eval(
            r#"
globalThis.connectionEvents = [];
globalThis.connectionDone = false;
const name = 'connection-timer';
const initial = indexedDB.open(name, 1);
initial.onsuccess = () => {
  function open(version) {
    const request = indexedDB.open(name, version);
    request.onerror = () => connectionEvents.push(`error:${request.error.name}`);
    request.onsuccess = () => {
      const db = request.result;
      connectionEvents.push(`open:${version}`);
      db.onversionchange = () => {
        connectionEvents.push(`versionchange:${version}`);
        if (closeInTimer) setTimeout(() => db.close(), 0);
        else Promise.resolve().then(() => queueMicrotask(() => db.close()));
      };
    };
  }
  function remove(last) {
    const request = indexedDB.deleteDatabase(name);
    request.onblocked = () => connectionEvents.push('blocked');
    request.onerror = () => connectionEvents.push(`error:${request.error.name}`);
    request.onsuccess = () => {
      connectionEvents.push('delete');
      if (last) connectionDone = true;
    };
  }
  open(2);
  remove(false);
  open(3);
  remove(true);
  initial.result.close();
};
"#,
        )
        .expect("connection timer sequence should schedule");
        // Use normal source arbitration so timers can run between IndexedDB
        // tasks. Selecting only IndexedDB tasks would hide the lost event.
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(connectionDone)",
            "true",
            "connection queue should complete with timer and microtask closes",
        )
        .await;
        let expected = if close_in_timer {
            r#"["open:2","versionchange:2","blocked","delete","open:3","versionchange:3","blocked","delete"]"#
        } else {
            r#"["open:2","versionchange:2","delete","open:3","versionchange:3","delete"]"#
        };
        assert_eq!(
            vm.eval("JSON.stringify(connectionEvents)").unwrap(),
            expected,
            "close in timer: {close_in_timer}"
        );
    }
}

#[tokio::test]
async fn indexed_db_connection_queue_wakes_window_and_worker_after_the_other_finishes_upgrade() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://indexeddb-connection-worker.test/",
        &loader,
    );
    vm.eval(r#"
globalThis.connectionResult = 'pending';
let releaseWindowUpgrade = false;
const source = `
  let releaseUpgrade = false;
  onmessage = event => {
    if (event.data === 'release') { releaseUpgrade = true; return; }
    if (event.data === 'open-window') {
      const open = indexedDB.open('window-upgrade');
      open.onupgradeneeded = () => postMessage('error:worker-overtook-window');
      open.onerror = () => postMessage('error:' + open.error.name);
      open.onsuccess = () => {
        postMessage('worker:' + open.result.version + ':' + open.result.objectStoreNames[0]);
        open.result.close();
      };
      postMessage('queued-window');
    }
  };
  const first = indexedDB.open('worker-upgrade', 3);
  first.onerror = () => postMessage('error:' + first.error.name);
  first.onupgradeneeded = () => {
    const store = first.result.createObjectStore('from-worker');
    function keepAlive() {
      store.get(1).onsuccess = () => { if (!releaseUpgrade) keepAlive(); };
    }
    keepAlive();
    postMessage('upgrading-worker');
  };
  first.onsuccess = () => first.result.close();
`;
const url = URL.createObjectURL(new Blob([source], {type:'text/javascript'}));
const worker = new Worker(url);
worker.onerror = event => { connectionResult = 'worker-error:' + event.message; };
worker.onmessage = event => {
  if (String(event.data).startsWith('error:')) { connectionResult = event.data; return; }
  if (event.data === 'upgrading-worker') {
    const open = indexedDB.open('worker-upgrade');
    open.onupgradeneeded = () => { connectionResult = 'error:window-overtook-worker'; };
    open.onerror = () => { connectionResult = 'error:' + open.error.name; };
    open.onsuccess = () => {
      globalThis.windowConnection = 'window:' + open.result.version + ':' + open.result.objectStoreNames[0];
      open.result.close();
      const next = indexedDB.open('window-upgrade', 5);
      next.onupgradeneeded = () => {
        const store = next.result.createObjectStore('from-window');
        function keepAlive() {
          store.get(1).onsuccess = () => { if (!releaseWindowUpgrade) keepAlive(); };
        }
        keepAlive();
        worker.postMessage('open-window');
      };
      next.onsuccess = () => next.result.close();
    };
    worker.postMessage('release');
  } else if (event.data === 'queued-window') {
    releaseWindowUpgrade = true;
  } else if (String(event.data).startsWith('worker:')) {
    connectionResult = windowConnection + '|' + event.data;
    worker.terminate();
    URL.revokeObjectURL(url);
  }
};
"#).expect("window and worker queue workflow should schedule");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(connectionResult !== 'pending')",
        "true",
        "window and worker connection queues should wake their accepting event loops",
    )
    .await;
    assert_eq!(
        vm.eval("connectionResult").unwrap(),
        "window:3:from-worker|worker:5:from-window"
    );
}

#[tokio::test]
async fn indexed_db_retiring_a_blocked_worker_request_releases_the_next_request() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for shutdown in ["close", "terminate"] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            &format!("https://indexeddb-retired-requester-{shutdown}.test/"),
            &loader,
        );
        vm.eval(&format!("globalThis.requesterShutdown = {shutdown:?};"))
            .unwrap();
        vm.eval(r#"
globalThis.requesterResult = 'pending';
globalThis.requesterEvents = [];
const initial = indexedDB.open('retiring-requester', 1);
initial.onerror = () => { requesterResult = initial.error.name; };
initial.onsuccess = () => {
  const database = initial.result;
  database.onversionchange = event => {
    requesterEvents.push(event.newVersion);
  };
  const source = [
    'const shutdown = ' + JSON.stringify(requesterShutdown) + ';',
    "const request = indexedDB.open('retiring-requester', 2);",
    "request.onblocked = () => { postMessage('blocked'); if (shutdown === 'close') self.close(); };",
    "request.onsuccess = () => postMessage('unexpected-success');",
    "request.onerror = () => postMessage('error:' + request.error.name);"
  ].join('\n');
  const url = URL.createObjectURL(new Blob([source]));
  const worker = new Worker(url);
  worker.onmessage = event => {
    if (event.data !== 'blocked') { requesterResult = event.data; worker.terminate(); return; }
    requesterEvents.push('blocked');
    if (requesterShutdown === 'terminate') worker.terminate();
    database.close();
    const next = indexedDB.open('retiring-requester', 3);
    next.onupgradeneeded = event => requesterEvents.push('upgrade:' + event.oldVersion);
    next.onerror = () => { requesterResult = next.error.name; };
    next.onsuccess = () => {
      requesterEvents.push('success');
      requesterResult = next.result.version === 3 ? 'pass' : 'wrong-version';
      next.result.close();
      worker.terminate();
      URL.revokeObjectURL(url);
    };
  };
};
"#).unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(requesterResult !== 'pending')",
            "true",
            "retiring a blocked requester must release its queue position",
        )
        .await;
        assert_eq!(vm.eval("requesterResult").unwrap(), "pass", "{shutdown}");
        assert_eq!(
            vm.eval("JSON.stringify(requesterEvents)").unwrap(),
            r#"[2,"blocked","upgrade:1","success"]"#
        );
    }
}

#[test]
fn indexed_db_connection_queue_waits_for_close_during_upgrade_completion_microtasks() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-connection-close.test/");
    vm.eval(
        r#"
globalThis.connectionEvents = [];
const first = indexedDB.open('connection-close', 4);
first.onupgradeneeded = () => {
  first.result.createObjectStore('records');
  first.transaction.oncomplete = () => {
    connectionEvents.push('complete');
    queueMicrotask(() => { connectionEvents.push('close-microtask'); first.result.close(); });
  };
};
first.onsuccess = () => connectionEvents.push('unexpected-success');
first.onerror = () => connectionEvents.push(`error:${first.error.name}`);
const second = indexedDB.open('connection-close');
second.onsuccess = () => {
  connectionEvents.push(`success:${second.result.version}:${second.result.objectStoreNames[0]}`);
  second.result.close();
};
"#,
    )
    .expect("close during upgrade completion should schedule");
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(connectionEvents)")
            .unwrap(),
        r#"["complete","close-microtask","error:AbortError","success:4:records"]"#
    );
}

#[test]
fn indexed_db_rejects_invalid_explicit_keys() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-invalid-explicit-key.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbInvalidExplicitKeyError = "pending";
  const dbName = `app-${Math.random()}`;
  const open = indexedDB.open(dbName, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("outline");
  open.onsuccess = () => {
    const store = open.result.transaction("outline", "readwrite").objectStore("outline");
    const errors = [];
    for (const key of [NaN, null, {}, 1n]) {
      try { store.put({ value: 1 }, key); errors.push("no-error"); }
      catch (error) { errors.push(error.name); }
    }
    globalThis.__indexedDbInvalidExplicitKeyError = errors.join("|");
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb invalid-explicit key workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbInvalidExplicitKeyError)")
        .expect("indexeddb invalid-explicit key result should be readable");

    assert_eq!(result, "DataError|DataError|DataError|DataError");
}

#[test]
fn indexed_db_native_cursors_and_records_allow_borrowed_getters_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://idb-templates.test/");
    vm.eval(
        r#"(() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const open = indexedDB.open('template-cursors', 1);
        globalThis.checks = [];
        function check(type, key, target) {
            const get = Object.getOwnPropertyDescriptor(child[type].prototype, key).get;
            const expected = target[key];
            const prototype = Object.getPrototypeOf(target);
            try {
                Object.setPrototypeOf(target, null);
                if (get.call(target) !== expected) throw Error(type);
                let error;
                try { get.call(new Proxy(target, {})); } catch (caught) { error = caught; }
                if (!(error instanceof child.TypeError)) throw Error('accepted ' + type);
                checks.push(type);
            } finally {
                Object.setPrototypeOf(target, prototype);
            }
        }
        check('IDBOpenDBRequest', 'onblocked', open);
        check('IDBRequest', 'readyState', open);
        open.onupgradeneeded = () => {
            const db = open.result;
            const store = db.createObjectStore('items', {keyPath: 'id'});
            const index = store.createIndex('by-id', 'id');
            check('IDBDatabase', 'name', db);
            check('DOMStringList', 'length', db.objectStoreNames);
            check('IDBTransaction', 'mode', open.transaction);
            check('IDBObjectStore', 'name', store);
            check('IDBIndex', 'name', index);
            store.put({id: 1});
            const cursor = index.openCursor();
            cursor.onsuccess = () => {
                check('IDBCursor', 'direction', cursor.result);
                check('IDBCursorWithValue', 'value', cursor.result);
            };
            const records = store.getAllRecords();
            records.onsuccess = () => check('IDBRecord', 'key', records.result[0]);
        };
        open.onsuccess = () => { open.result.close(); checks.push('closed'); };
    })()"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("checks.length + ':' + checks.at(-1)")
            .unwrap(),
        "11:closed"
    );
}

#[test]
fn indexed_db_native_exception_data_survives_profile_restart() {
    let root = indexed_db_test_root("exception-data-profile-restart");
    let page_url = "https://indexeddb-exception-profile.test/";
    for phase in ["write", "read"] {
        let manager = crate::new_indexed_db_manager(root.clone())
            .expect("durable IndexedDB manager should initialize");
        let mut vm = new_storage_page_task_executor_test_vm(page_url);
        vm.set_indexed_db_manager(Some(crate::downgrade_indexed_db_manager(&manager)));
        vm.set_storage_bucket_store(moli_storage_service::new_test_storage_bucket_store(Some(
            &manager,
        )));
        vm.eval(&format!("globalThis.exceptionPayloadPhase = {phase:?};"))
            .unwrap();
        vm.eval(
            r#"
globalThis.exceptionPayloadRestart = 'pending';
(async () => {
  const request = value => new Promise((resolve, reject) => {
    value.onsuccess = () => resolve(value.result);
    value.onerror = () => reject(value.error);
  });
  const done = tx => new Promise((resolve, reject) => {
    tx.oncomplete = resolve; tx.onabort = () => reject(tx.error);
  });
  const open = indexedDB.open('durable-exceptions', 1);
  open.onupgradeneeded = () => open.result.createObjectStore('values');
  const db = await request(open);
  try {
    if (exceptionPayloadPhase === 'write') {
      const error = new DOMException('stored\u0000\ud83d\ude00', 'AbortError');
      const quota = new QuotaExceededError('full', {quota:0, requested:12.5});
      const value = {error, alias:error, quota}; value.self = value;
      const tx = db.transaction('values','readwrite'), complete = done(tx);
      tx.objectStore('values').put(value, 'record'); await complete;
      exceptionPayloadRestart = 'stored';
    } else {
      const tx = db.transaction('values'), complete = done(tx);
      const value = await request(tx.objectStore('values').get('record'));
      await complete;
      exceptionPayloadRestart = JSON.stringify([
        value.self === value, value.error === value.alias,
        Object.getPrototypeOf(value.error) === DOMException.prototype,
        value.error.name, value.error.message, value.error.code,
        Object.getPrototypeOf(value.quota) === QuotaExceededError.prototype,
        value.quota.name, value.quota.message, value.quota.code,
        value.quota.quota, value.quota.requested,
        !Object.hasOwn(value.error,'stack'), !Object.hasOwn(value.quota,'stack')
      ]);
    }
  } finally { db.close(); }
})().catch(error => { exceptionPayloadRestart = error.name+':'+error.message; });
"#,
        )
        .expect("durable exception data workflow should schedule");
        let result = vm
            .eval_after_selected_page_tasks("String(exceptionPayloadRestart)")
            .expect("durable exception data workflow should complete");
        if phase == "write" {
            assert_eq!(result, "stored");
        } else {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&result).unwrap(),
                serde_json::json!([
                    true,
                    true,
                    true,
                    "AbortError",
                    "stored\0😀",
                    20,
                    true,
                    "QuotaExceededError",
                    "full",
                    22,
                    0,
                    12.5,
                    true,
                    true
                ])
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn indexed_db_request_declared_properties_preserve_own_enumerable_surface() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://indexeddb-request-enumerable.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__indexedDbRequestEnumerableResult = "pending";
  const open = indexedDB.open(`app-${Math.random()}`, 1);
  const openKeys = Object.keys(open).sort();
  const openSourceIsNull = open.source === null;
  const openTransactionIsNull = open.transaction === null;
  const openHandlers = [
    Object.hasOwn(open, "onupgradeneeded"),
    Object.hasOwn(open, "onblocked")
  ];
  open.onupgradeneeded = () => open.result.createObjectStore("kv");
  open.onsuccess = () => {
    const db = open.result;
    const databaseKeys = Object.keys(db).sort();
    const databaseHandlers = [
      Object.hasOwn(db, "onabort"),
      Object.hasOwn(db, "onclose"),
      Object.hasOwn(db, "onerror"),
      Object.hasOwn(db, "onversionchange")
    ];
    const tx = db.transaction("kv");
    const transactionKeys = Object.keys(tx).sort();
    const transactionHandlers = [
      Object.hasOwn(tx, "onabort"),
      Object.hasOwn(tx, "oncomplete"),
      Object.hasOwn(tx, "onerror")
    ];
    const request = tx.objectStore("kv").get("missing");
    globalThis.__indexedDbRequestEnumerableResult = JSON.stringify({
      openKeys,
      openHandlers,
      databaseKeys,
      databaseHandlers,
      databaseVersion: db.version,
      databaseStores: db.objectStoreNames.contains("kv"),
      transactionKeys,
      transactionHandlers,
      transactionMode: tx.mode,
      transactionStores: tx.objectStoreNames.contains("kv"),
      requestKeys: Object.keys(request).sort(),
      requestHandlers: [
        Object.hasOwn(request, "onupgradeneeded"),
        Object.hasOwn(request, "onblocked")
      ],
      openSourceIsNull,
      openTransactionIsNull,
      initialReadyState: request.readyState
    });
  };
  return "scheduled";
})()
"#,
    )
    .expect("indexeddb request enumerable workflow should schedule");

    let result = vm
        .eval_after_selected_page_tasks("String(globalThis.__indexedDbRequestEnumerableResult)")
        .expect("indexeddb request enumerable result should be readable");

    assert_eq!(
        result,
        r#"{"openKeys":["onblocked","onerror","onsuccess","onupgradeneeded"],"openHandlers":[true,true],"databaseKeys":["onabort","onclose","onerror","onversionchange"],"databaseHandlers":[true,true,true,true],"databaseVersion":1,"databaseStores":true,"transactionKeys":["objectStoreNames","onabort","oncomplete","onerror"],"transactionHandlers":[true,true,true],"transactionMode":"readonly","transactionStores":true,"requestKeys":["onerror","onsuccess"],"requestHandlers":[false,false],"openSourceIsNull":true,"openTransactionIsNull":true,"initialReadyState":"pending"}"#
    );
}

#[test]
fn indexed_db_roundtrips_native_exception_data_without_author_access() {
    let mut vm = new_storage_page_task_executor_test_vm("https://indexeddb-exception-data.test/");
    vm.eval(&format!(
        "{}\nglobalThis.exceptionPayloadResult = 'pending'; indexedDBExceptionPayloadProbe(globalThis).then(result => {{ exceptionPayloadResult = JSON.stringify(result); }}, error => {{ exceptionPayloadResult = JSON.stringify({{error: error.name + ':' + error.message}}); }});",
        include_str!("../../../tests/fixtures/indexeddb-exception-payloads.js"),
    ))
    .expect("IndexedDB exception data probe should schedule");
    let result = vm
        .eval_after_selected_page_tasks("String(exceptionPayloadResult)")
        .expect("IndexedDB exception data probe should complete");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["rows"].as_array().unwrap().len(), 225, "{result}");
}
