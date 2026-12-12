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
        const operations = ['importScripts', 'reportError', 'btoa', 'atob', 'setTimeout',
            'clearTimeout', 'setInterval', 'clearInterval', 'queueMicrotask',
            'createImageBitmap', 'structuredClone', 'fetch'];
        for (const name of [...attributes, ...operations]) {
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
        for (const name of operations) {
            const descriptor = Object.getOwnPropertyDescriptor(proto, name);
            check(typeof descriptor.value === 'function' && descriptor.writable, 'operation ' + name);
        }
        check(throwsTypeError(() => proto.atob.call({}, 'YQ==')), 'operation receiver');
        const rejected = proto.fetch.call({}, 'data:,');
        rejected.catch(() => {});
        check(rejected instanceof Promise, 'fetch rejects instead of throwing');
        check(atob('YQ==') === 'a' && self.btoa('a') === 'YQ==', 'base64 through the global');
        check(typeof setTimeout(() => {}, 0) === 'number', 'timers');
        check(self.self === self && navigator === navigator && location === location, 'same objects');
        check(trustedTypes === trustedTypes && trustedTypes instanceof TrustedTypePolicyFactory, 'trustedTypes');
        check(typeof isSecureContext === 'boolean' && typeof crossOriginIsolated === 'boolean', 'booleans');
        onlanguagechange = () => {};
        check(typeof onlanguagechange === 'function', 'onlanguagechange');
        onlanguagechange = null;

        let reported;
        const error = new Error('reported');
        self.addEventListener('error', event => {
            reported = event.error;
            if (event.error === error) event.preventDefault();
        }, { once: true });
        check(reportError(error) === undefined && reported === error, 'reportError');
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
    "#;
    for (kind, label, name, script_url) in cases {
        let (bootstrap_tx, mut bootstrap_rx) = tokio::sync::mpsc::unbounded_channel();
        let source = format!(
            "const kind = {};\nconst expectedName = {};\n{probe}",
            serde_json::to_string(label).unwrap(),
            serde_json::to_string(name).unwrap(),
        );
        let handle = spawn_test_worker_with_options(
            WorkerSpawnOptions::new(source, script_url.to_owned())
                .with_global_kind(kind)
                .with_bootstrap_completion_sender(bootstrap_tx),
        );
        let bootstrap = timeout(TIMEOUT, bootstrap_rx.recv())
            .await
            .expect("shape probe should finish")
            .expect("shape probe should report completion");
        handle.terminate_and_join();
        bootstrap
            .result
            .unwrap_or_else(|error| panic!("{label} worker shape probe failed: {error:?}"));
    }
}
