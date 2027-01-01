use super::*;

/// WebIDL [Global]: only the global interface's own members are properties of
/// a worker global. WorkerGlobalScope and its WindowOrWorkerGlobalScope mixin
/// put theirs on WorkerGlobalScope.prototype, behind a receiver check.
#[tokio::test]
async fn worker_global_scope_members_live_on_the_inherited_prototype() {
    ensure_v8();
    let storage_key = moli_storage_key::MoliStorageKey::new(
        "https://shape.test".to_owned(),
        "https://shape.test".to_owned(),
        None,
        moli_storage_key::StoragePartitionRelation::FirstParty,
    );
    let cases = [
        (
            super::super::WorkerGlobalKind::Dedicated {
                name: "dedicated-name".to_owned(),
            },
            "dedicated",
            "dedicated-name",
            "https://shape.test/worker.js",
        ),
        (
            super::super::WorkerGlobalKind::Shared {
                name: "shared-name".to_owned(),
                storage_key,
            },
            "shared",
            "shared-name",
            "https://shape.test/shared.js",
        ),
        (
            super::super::WorkerGlobalKind::Service {
                registration_id: ServiceWorkerRegistrationId::from_u64_for_test(1),
                version_id: ServiceWorkerVersionId::from_u64_for_test(1),
                scope_url: url::Url::parse("https://shape.test/").unwrap(),
            },
            "service",
            "",
            "https://shape.test/sw.js",
        ),
    ];
    let probe = r#"
        function check(value, message) {
            if (!value) throw new Error(kind + ': ' + message);
        }
        function throwsTypeError(callback) {
            try { callback(); } catch (error) { return error instanceof TypeError; }
            return false;
        }
        const proto = WorkerGlobalScope.prototype;
        const attributes = ['self', 'location', 'navigator', 'onerror', 'onlanguagechange',
            'onoffline', 'ononline', 'onrejectionhandled', 'onunhandledrejection',
            'isSecureContext', 'crossOriginIsolated', 'trustedTypes'];
        // Use valid arguments so a conversion error cannot mask a missing receiver check.
        const syncOperations = {
            importScripts: [], reportError: [undefined], btoa: ['a'], atob: ['YQ=='],
            setTimeout: [() => {}, 0], clearTimeout: [0],
            setInterval: [() => {}, 0], clearInterval: [0],
            queueMicrotask: [() => {}], structuredClone: [{}],
        };
        const operations = {
            ...syncOperations,
            fetch: ['data:,'],
            createImageBitmap: [new ImageData(1, 1)],
        };
        for (const name of [...attributes, ...Object.keys(operations)]) {
            check(!Object.hasOwn(self, name), 'own ' + name);
            const descriptor = Object.getOwnPropertyDescriptor(proto, name);
            check(descriptor && descriptor.enumerable && descriptor.configurable, 'prototype ' + name);
        }
        for (const name of attributes) {
            const descriptor = Object.getOwnPropertyDescriptor(proto, name);
            check(typeof descriptor.get === 'function', 'getter ' + name);
            check(throwsTypeError(() => descriptor.get.call({})), 'getter receiver ' + name);
            check(throwsTypeError(() => descriptor.get.call(proto)), 'prototype receiver ' + name);
        }
        const rejections = [];
        for (const [name, args] of Object.entries(operations)) {
            const descriptor = Object.getOwnPropertyDescriptor(proto, name);
            check(typeof descriptor.value === 'function' && descriptor.writable, 'operation ' + name);
            for (const receiver of [{}, proto]) {
                const invoke = () => descriptor.value.apply(receiver, args);
                const label = name + (receiver === proto ? ' on prototype' : ' on plain object');
                if (Object.hasOwn(syncOperations, name)) {
                    check(throwsTypeError(invoke), label);
                    continue;
                }
                const result = invoke();
                check(result instanceof Promise, label + ' should return a Promise');
                rejections.push(result.then(
                    () => check(false, label + ' unexpectedly fulfilled'),
                    error => check(error instanceof TypeError, label + ' rejected with ' + error),
                ));
            }
        }
        check(atob('YQ==') === 'a' && self.btoa('a') === 'YQ==', 'base64 through the global');
        check(typeof setTimeout(() => {}, 0) === 'number', 'timers');
        check(self.self === self && navigator === navigator && location === location, 'same objects');
        check(trustedTypes === trustedTypes && typeof trustedTypes.createPolicy === 'function', 'trustedTypes');
        check(typeof isSecureContext === 'boolean' && typeof crossOriginIsolated === 'boolean', 'booleans');
        onlanguagechange = () => {};
        check(typeof onlanguagechange === 'function', 'onlanguagechange');
        onlanguagechange = null;

        const reported = [];
        const error = new Error('reported');
        function recordError(event) {
            reported.push(event.error);
            event.preventDefault();
        }
        self.addEventListener('error', recordError);
        check(throwsTypeError(() => reportError()), 'reportError() should throw TypeError');
        check(reported.length === 0, 'reportError() should not dispatch an error');
        check(reportError(undefined) === undefined && reported.length === 1 && reported[0] === undefined,
            'reportError(undefined)');
        check(reportError(error) === undefined && reported.length === 2 && reported[1] === error,
            'reportError(error)');
        self.removeEventListener('error', recordError);
        check(proto.reportError.length === 1, 'reportError length');

        // var declarations shadow the inherited accessor with an own data property.
        (0, eval)('var onunhandledrejection = 1;');
        check(Object.hasOwn(self, 'onunhandledrejection') && onunhandledrejection === 1, 'var shadowing');

        const nameDescriptor = Object.getOwnPropertyDescriptor(self, 'name');
        if (kind === 'service') {
            check(!('name' in self), 'service workers have no name');
        } else {
            check(typeof nameDescriptor.get === 'function' && typeof nameDescriptor.set === 'function', 'name accessor');
            check(nameDescriptor.enumerable && nameDescriptor.configurable, 'name flags');
            check(self.name === expectedName, 'name value');
            self.name = 5;
            const replaced = Object.getOwnPropertyDescriptor(self, 'name');
            check(replaced.value === 5 && replaced.writable && replaced.enumerable, '[Replaceable] name');
            check(nameDescriptor.get.call(self) === expectedName, 'name getter survives replacement');
            check(throwsTypeError(() => nameDescriptor.get.call({})), 'name receiver');
            check(typeof Object.getOwnPropertyDescriptor(self, 'close').value === 'function', 'own close');
        }
        if (kind === 'dedicated') {
            check(!Object.hasOwn(DedicatedWorkerGlobalScope.prototype, 'close'), 'close not on prototype');
            check(Object.hasOwn(self, 'requestAnimationFrame') && Object.hasOwn(self, 'cancelAnimationFrame'), 'own rAF');
        } else {
            check(!('requestAnimationFrame' in self) && !('cancelAnimationFrame' in self), 'no rAF');
        }
        Promise.all(rejections).then(
            () => console.log('receiver checks passed'),
            error => console.log(String(error)),
        );
    "#;
    for (kind, label, name, script_url) in cases {
        let (bootstrap_tx, mut bootstrap_rx) = tokio::sync::mpsc::unbounded_channel();
        let source = format!(
            "const kind = {};\nconst expectedName = {};\n{probe}",
            serde_json::to_string(label).unwrap(),
            serde_json::to_string(name).unwrap(),
        );
        let mut handle = spawn_test_worker_with_options(
            WorkerSpawnOptions::new(source, script_url.to_owned())
                .with_global_kind(kind)
                .with_bootstrap_completion_sender(bootstrap_tx),
        );
        let bootstrap = timeout(TIMEOUT, bootstrap_rx.recv())
            .await
            .expect("shape probe should finish")
            .expect("shape probe should report completion");
        bootstrap
            .result
            .unwrap_or_else(|error| panic!("{label} worker shape probe failed: {error:?}"));
        let message = timeout(TIMEOUT, handle.recv())
            .await
            .unwrap_or_else(|_| panic!("{label} worker receiver checks timed out"))
            .expect("worker should report the Promise results");
        handle.terminate_and_join();
        let WorkerToParentMessage::Console(console) = message else {
            panic!("{label} worker expected receiver checks, got {message:?}");
        };
        assert_eq!(console.message, "log: receiver checks passed", "{label}");
    }
}

#[tokio::test]
async fn worker_console_labels_preserve_conversion_and_exceptions_across_global_kinds() {
    let source = format!(
        "const probe={};const rows=probe(globalThis);if(rows.length!==70)throw new Error('incomplete label matrix');console.log(JSON.stringify(rows.filter(row=>!row.passed)));",
        include_str!("../../../script_vm/tests/browser_api/console_labels.js")
    );

    ensure_v8();
    let storage_key = moli_storage_key::MoliStorageKey::new(
        "https://console-namespace.test".to_owned(),
        "https://console-namespace.test".to_owned(),
        None,
        moli_storage_key::StoragePartitionRelation::FirstParty,
    );
    for kind in [
        super::super::WorkerGlobalKind::Dedicated {
            name: String::new(),
        },
        super::super::WorkerGlobalKind::Shared {
            name: "console".to_owned(),
            storage_key,
        },
        super::super::WorkerGlobalKind::Service {
            registration_id: ServiceWorkerRegistrationId::from_u64_for_test(1),
            version_id: ServiceWorkerVersionId::from_u64_for_test(1),
            scope_url: url::Url::parse("https://console-namespace.test/").unwrap(),
        },
    ] {
        let mut handle = spawn_test_worker_with_options(
            WorkerSpawnOptions::new(
                source.clone(),
                "https://console-namespace.test/worker.js".to_owned(),
            )
            .with_global_kind(kind),
        );
        let message = timeout(TIMEOUT, handle.recv()).await.unwrap().unwrap();
        let WorkerToParentMessage::Console(console) = message else {
            panic!("expected console result, got {message:?}");
        };
        assert_eq!(console.message, "log: []");
        handle.terminate_and_join();
    }
}
