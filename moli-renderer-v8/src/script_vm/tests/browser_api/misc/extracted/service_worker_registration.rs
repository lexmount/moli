use super::*;

#[tokio::test]
async fn service_worker_getter_uses_native_window_origin_before_exposing_container() {
    const PROBE: &str = r#"<!doctype html><script>
        onmessage = event => {
            try {
            const inspect = () => {
                try {
                    const sw = navigator.serviceWorker;
                    return sw instanceof ServiceWorkerContainer && sw === navigator.serviceWorker;
                } catch (error) {
                    return error.name + ':' + (error instanceof DOMException);
                }
            };
            const checks = [inspect()];
            self.origin = 'https://spoofed.test';
            for (const key of ['URL', 'baseURI']) {
                Object.defineProperty(document, key, {configurable: true, get() { throw new Error('author ' + key); }});
            }
            checks.push(inspect());
            parent.postMessage({id: event.data, result: checks.join('|')}, '*');
            } catch (error) {
                parent.postMessage({id: event.data, result: 'probe-error:' + error.name + ':' + error.message}, '*');
            }
        };
    </script>"#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/opaque.html", "text/html", PROBE),
        ("/allowed.html", "text/html", PROBE),
        ("/normal.html", "text/html", PROBE),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(&format!(
        "globalThis.__getterProbeSource = {};",
        serde_json::to_string(PROBE).unwrap()
    ))
    .unwrap();
    vm.eval(r#"
        globalThis.__getterOriginDone = false;
        globalThis.__getterOriginPhase = 'start';
        (async () => {
            const checks = [];
            let probeId = 0;
            const makeFrame = async (sandbox, src, srcdoc) => {
                __getterOriginPhase = 'load:' + src + ':' + sandbox;
                const frame = document.createElement('iframe');
                if (sandbox !== null) frame.sandbox = sandbox;
                if (src !== null) frame.src = src;
                if (srcdoc !== null) frame.srcdoc = srcdoc;
                const loaded = new Promise(resolve => { frame.onload = resolve; });
                document.body.appendChild(frame);
                await loaded;
                __getterOriginPhase = 'loaded:' + src + ':' + sandbox;
                return frame;
            };
            const probe = frame => new Promise(resolve => {
                const id = ++probeId;
                const handler = event => {
                    if (!event.data || event.data.id !== id) return;
                    removeEventListener('message', handler);
                    resolve(event.data.result);
                };
                addEventListener('message', handler);
                frame.contentWindow.postMessage(id, '*');
            });
            const opaque = await makeFrame('allow-scripts', '/opaque.html', null);
            checks.push(await probe(opaque));
            opaque.removeAttribute('sandbox');
            checks.push(await probe(opaque));
            checks.push(await probe(await makeFrame('allow-scripts allow-same-origin', '/allowed.html', null)));
            checks.push(await probe(await makeFrame(null, '/normal.html', null)));
            checks.push(await probe(await makeFrame('allow-scripts', null, __getterProbeSource)));
            checks.push(await probe(await makeFrame('allow-scripts allow-same-origin', null, __getterProbeSource)));
            const blank = await makeFrame(null, 'about:blank', null);
            const getter = Object.getOwnPropertyDescriptor(Navigator.prototype, 'serviceWorker').get;
            const childGetter = Object.getOwnPropertyDescriptor(blank.contentWindow.Navigator.prototype, 'serviceWorker').get;
            const childNavigator = blank.contentWindow.navigator;
            checks.push(getter.call(childNavigator) === childNavigator.serviceWorker);
            checks.push(childGetter.call(navigator) === navigator.serviceWorker);
            try { getter.call({}); checks.push('accepted'); }
            catch (error) { checks.push(error.name); }
            const popup = open('about:blank', 'service-worker-getter-origin');
            checks.push(popup.navigator.serviceWorker === popup.navigator.serviceWorker);
            popup.close();
            globalThis.__getterOrigin = checks.join(';');
        })().catch(error => { __getterOrigin = 'error:' + error.name + ':' + error.message; })
          .finally(() => { __getterOriginPhase = 'done'; __getterOriginDone = true; });
    "#).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(__getterOriginDone) + ':' + __getterOriginPhase",
        "true:done",
    )
    .await;
    assert_eq!(
        vm.eval("String(__getterOrigin)").unwrap(),
        concat!(
            "SecurityError:true|SecurityError:true;SecurityError:true|SecurityError:true;",
            "true|true;true|true;SecurityError:true|SecurityError:true;true|true;",
            "true;true;TypeError;true"
        )
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_get_registration_separates_api_base_url_from_native_origin() {
    let (base_url, server) =
        spawn_service_worker_script_server(vec!["/app/worker.js", "/other/worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
        globalThis.__registrationBaseDone = false;
        (async () => {
            const sw = navigator.serviceWorker;
            const app = await sw.register('worker.js');
            const other = await sw.register('/other/worker.js');
            const checks = [await sw.getRegistration() === app];
            const base = document.createElement('base');
            base.href = other.scope;
            document.head.appendChild(base);
            checks.push(await sw.getRegistration() === other);
            checks.push(await sw.getRegistration('page.html#fragment') === other);
            base.href = 'https://different-origin.test/';
            checks.push(await sw.getRegistration(app.scope + 'page.html#fragment') === app);
            const errorName = promise => promise.then(() => 'resolved', error => error.name);
            checks.push(await errorName(sw.getRegistration('page.html')));
            checks.push(await errorName(sw.getRegistration('http://[')));
            checks.push(await errorName(sw.getRegistration('data:text/html,opaque')));
            checks.push(await sw.getRegistration({toString() {
                base.href = other.scope;
                return 'page.html#converted';
            }}) === other);
            Object.defineProperty(document, 'baseURI', {get() { throw new Error('author baseURI'); }});
            Object.defineProperty(document, 'URL', {get() { throw new Error('author URL'); }});
            checks.push(await sw.getRegistration() === other);
            globalThis.__registrationBase = checks.join('|');
        })().catch(error => { __registrationBase = 'error:' + error.name + ':' + error.message; })
          .finally(() => { __registrationBaseDone = true; });
    "#).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(__registrationBaseDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(__registrationBase)").unwrap(),
        "true|true|true|true|SecurityError|TypeError|SecurityError|true|true"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_get_registration_uses_inherited_blank_popup_and_srcdoc_settings() {
    let (base_url, server) =
        spawn_service_worker_script_server(vec!["/app/worker.js", "/other/worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
        globalThis.__registrationInheritedDone = false;
        globalThis.__registrationInheritedPhase = 'register';
        (async () => {
            const sw = navigator.serviceWorker;
            const app = await sw.register('worker.js');
            const other = await sw.register('/other/worker.js');
            const checks = [];
            const setBase = (realm, href) => {
                const doc = realm.document;
                const html = doc.documentElement || doc.appendChild(doc.createElement('html'));
                const head = doc.head || html.insertBefore(doc.createElement('head'), html.firstChild);
                const base = doc.createElement('base');
                base.href = href;
                head.appendChild(base);
                return base;
            };
            __registrationInheritedPhase = 'blank';
            const blank = document.createElement('iframe');
            document.body.appendChild(blank);
            const child = blank.contentWindow;
            const childSw = child.navigator.serviceWorker;
            const borrowedLookup = sw.getRegistration.call(childSw, app.scope + 'page.html#fragment');
            checks.push(borrowedLookup instanceof Promise && (await borrowedLookup) === app);
            const childRegistration = await childSw.getRegistration();
            checks.push(childRegistration instanceof child.ServiceWorkerRegistration &&
                        childRegistration === await childSw.getRegistration());
            checks.push((await childSw.getRegistration('deep/page.html')).scope === app.scope);
            const childBase = setBase(child, other.scope);
            checks.push((await childSw.getRegistration()).scope === other.scope);
            checks.push((await sw.getRegistration.call(childSw, 'page.html')) === other);
            const reverseLookup = childSw.getRegistration.call(sw, 'page.html');
            checks.push(reverseLookup instanceof child.Promise && (await reverseLookup) === childRegistration);
            const borrowedLookups = childSw.getRegistrations.call(sw);
            const borrowedResults = await borrowedLookups;
            checks.push(borrowedLookups instanceof child.Promise &&
                        borrowedResults instanceof child.Array &&
                        borrowedResults.includes(childRegistration) &&
                        borrowedResults.every(r => r instanceof child.ServiceWorkerRegistration) &&
                        borrowedResults.some(r => r.scope === other.scope));
            childBase.href = 'https://different-origin.test/';
            checks.push((await childSw.getRegistration(app.scope + 'page.html')).scope === app.scope);
            checks.push(await childSw.getRegistration('page.html').then(() => 'resolved', error => error.name));
            __registrationInheritedPhase = 'popup';
            const popup = open('about:blank', 'get-registration-settings');
            const popupSw = popup.navigator.serviceWorker;
            checks.push((await popupSw.getRegistration()).scope === app.scope);
            const popupBase = setBase(popup, other.scope);
            checks.push((await popupSw.getRegistration('page.html#fragment')).scope === other.scope);
            popupBase.href = 'https://different-origin.test/';
            checks.push((await popupSw.getRegistration(app.scope + 'page.html')).scope === app.scope);
            checks.push(await popupSw.getRegistration('page.html').then(() => 'resolved', error => error.name));
            __registrationInheritedPhase = 'srcdoc';
            const srcdoc = document.createElement('iframe');
            const loaded = new Promise(resolve => { srcdoc.onload = resolve; });
            srcdoc.srcdoc = '<!doctype html><base href="' + other.scope + '"><title>lookup</title>';
            document.body.appendChild(srcdoc);
            await loaded;
            const srcdocSw = srcdoc.contentWindow.navigator.serviceWorker;
            checks.push((await srcdocSw.getRegistration('page.html#fragment')).scope === other.scope);
            checks.push((await srcdocSw.getRegistration()).scope === other.scope);
            checks.push((await srcdocSw.getRegistration(app.scope + 'page.html')).scope === app.scope);
            globalThis.__registrationInherited = checks.join('|');
        })().catch(error => { __registrationInherited = __registrationInheritedPhase + ':error:' + error.name + ':' + error.message; })
          .finally(() => { __registrationInheritedDone = true; });
    "#).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(__registrationInheritedDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(__registrationInherited)").unwrap(),
        "true|true|true|true|true|true|true|true|SecurityError|true|true|true|SecurityError|true|true|true"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn navigator_service_worker_update_preserves_identity_and_rejects_stale_receivers() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/workers/sw.js", "text/javascript", "// first"),
        ("/app/workers/sw.js", "text/javascript", "// second"),
        ("/app/workers/sw.js", "text/javascript", "// second"),
        (
            "/app/workers/sw.js",
            "text/javascript",
            "// new registration",
        ),
        ("/app/workers/sw.js", "text/javascript", "// new update"),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__updateIdentity = 'pending';
      (async () => {
        const activated = async r => {
          const w = r.installing || r.waiting || r.active;
          if (w.state !== 'activated') await new Promise(resolve => w.addEventListener('statechange', () => {
            if (w.state === 'activated') resolve();
          }));
        };
        const errorName = async p => { try { await p; return 'success'; } catch(e) { return e.name; } };
        const register = () => navigator.serviceWorker.register('workers/sw.js', {scope:'workers/'});
        const r = await register();
        let found = 0;
        r.addEventListener('updatefound', () => found++);
        await activated(r);
        const initial = found;
        const receivers = [];
        for (const fake of [{}, Object.create(r), new Proxy(r, {}), null]) {
          const p = Reflect.apply(r.update, fake, []);
          receivers.push(p instanceof Promise && await errorName(p) === 'TypeError');
        }
        const before = r.active;
        const order = [];
        r.addEventListener('updatefound', () => order.push('event'), {once:true});
        const updated = await r.update(); order.push('promise');
        await activated(r);
        const changed = before !== r.active;
        const current = r.active;
        const unchanged = await r.update({get unused(){throw new Error('argument read');}});
        const stable = unchanged === r && current === r.active && found === 2;
        await r.unregister();
        const removed = await errorName(r.update());
        const replacement = await register();
        await activated(replacement);
        const stale = await errorName(r.update());
        const again = await replacement.update();
        await activated(replacement);
        const lookup = await navigator.serviceWorker.getRegistration('workers/client');
        globalThis.__updateIdentity = [r.update.name, r.update.length, initial,
          receivers.every(Boolean), updated === r, changed, order.join(','), stable,
          removed, stale, replacement !== r, again === replacement, lookup === replacement].join('|');
        await replacement.unregister();
      })().catch(e => globalThis.__updateIdentity = 'error:' + e);
    "#).expect("update identity probe");
    drain_service_worker_test_until_eval_equals(&mut vm, &runtime, &loader,
        "String(globalThis.__updateIdentity)",
        "update|0|1|true|true|true|promise,event|true|InvalidStateError|InvalidStateError|true|true|true",
    ).await;
    server.await.expect("update identity server");
}

#[tokio::test]
async fn navigator_service_worker_update_check_failure_rejects_register_with_security_error() {
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            Vec::new(),
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(Promise.resolve());
            });
            "#,
        ),
        (
            "/app/worker.js",
            "text/plain",
            vec![("X-Content-Type-Options", "nosniff")],
            "not javascript",
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerUpdateFailureProbe = "pending";
              (async () => {
                await navigator.serviceWorker.register("worker.js", { scope: "./" });
                await navigator.serviceWorker.ready;
                try {
                  await navigator.serviceWorker.register("worker.js", { scope: "./" });
                  globalThis.__serviceWorkerUpdateFailureProbe = "resolved";
                } catch (error) {
                  globalThis.__serviceWorkerUpdateFailureProbe = JSON.stringify({
                    name: error && error.name,
                    isTypeError: error instanceof TypeError,
                    isDomException: error instanceof DOMException,
                    messageIncludesNosniff: String(error && error.message).includes("nosniff")
                  });
                }
              })().catch((error) => {
                globalThis.__serviceWorkerUpdateFailureProbe =
                  "setup-error:" + String(error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker update failure probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerUpdateFailureProbe)",
        r#"{"name":"SecurityError","isTypeError":false,"isDomException":true,"messageIncludesNosniff":true}"#,
    )
    .await;

    server
        .await
        .expect("service worker update failure server should finish");
}
#[tokio::test]
async fn navigator_service_worker_register_applies_script_path_restriction() {
    let worker_body = r#"
        self.addEventListener("install", event => {
          event.waitUntil(Promise.resolve());
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            Vec::new(),
            worker_body,
        ),
        (
            "/app/allowed-worker.js",
            "text/javascript; charset=utf-8",
            vec![("Service-Worker-Allowed", "/")],
            worker_body,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerPathRestrictionProbe = "pending";
              (async () => {
                const sw = navigator.serviceWorker;
                let rejected;
                try {
                  await sw.register("worker.js", { scope: "/" });
                  rejected = "resolved";
                } catch (error) {
                  const lookup = await sw.getRegistration("/");
                  const all = await sw.getRegistrations();
                  rejected = [
                    "rejected",
                    String(error && error.message).includes("max scope allowed"),
                    lookup === undefined,
                    all.length
                  ].join("|");
                }

                try {
                  const registration = await sw.register("allowed-worker.js", { scope: "/" });
                  const all = await sw.getRegistrations();
                  globalThis.__serviceWorkerPathRestrictionProbe =
                    rejected + "||allowed:" + [registration.scope, all.length].join("|");
                } catch (error) {
                  globalThis.__serviceWorkerPathRestrictionProbe =
                    rejected + "||allowed-rejected:" + (error && error.message);
                }
              })().catch((error) => {
                globalThis.__serviceWorkerPathRestrictionProbe =
                  "error:" + (error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker path restriction probe should evaluate");

    let expected = format!("rejected|true|true|0||allowed:{base_url}/|1");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerPathRestrictionProbe)",
        &expected,
    )
    .await;

    server
        .await
        .expect("service worker path restriction server should finish");
}
#[tokio::test]
async fn navigator_service_worker_register_identical_main_script_keeps_existing_version() {
    let worker_body = r#"
        self.addEventListener("install", event => {
          event.waitUntil(Promise.resolve());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_body,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_body,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerIdenticalUpdateProbe = "pending";
              (async () => {
                const sw = navigator.serviceWorker;
                const first = await sw.register("worker.js", { scope: "./" });
                await __moliTestActivatedServiceWorker(sw);
                let updatefoundCount = 0;
                first.addEventListener("updatefound", () => {
                  updatefoundCount += 1;
                });
                const second = await sw.register("worker.js", { scope: "./" });
                const all = await sw.getRegistrations();
                globalThis.__serviceWorkerIdenticalUpdateProbe = [
                  updatefoundCount,
                  second.installing === null,
                  second.waiting === null,
                  second.active && second.active.scriptURL,
                  all.length
                ].join("|");
              })().catch((error) => {
                globalThis.__serviceWorkerIdenticalUpdateProbe =
                  "error:" + (error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker identical update probe should evaluate");

    let expected_worker_url = format!("{base_url}/app/worker.js");
    let expected = format!("0|true|true|{expected_worker_url}|1");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerIdenticalUpdateProbe)",
        &expected,
    )
    .await;

    let diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.installing_version_count, 0);
    assert_eq!(diagnostics.activated_version_count, 1);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);

    server
        .await
        .expect("service worker identical update server should finish");
}
#[tokio::test]
async fn navigator_service_worker_register_changed_main_script_fires_updatefound() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(clients.claim());
            });
            "#,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            "#,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerChangedUpdateProbe = "pending";
              (async () => {
                const sw = navigator.serviceWorker;
                const registration = await sw.register("worker.js", { scope: "./" });
                await __moliTestActivatedServiceWorker(sw);
                const events = [];
                const installed = new Promise((resolve, reject) => {
                  registration.addEventListener("updatefound", () => {
                    const installing = registration.installing;
                    events.push([
                      "updatefound",
                      installing && installing.scriptURL,
                      installing && installing.state
                    ].join(":"));
                    if (!installing) {
                      reject(new Error("updatefound had no installing worker"));
                      return;
                    }
                    installing.addEventListener("statechange", () => {
                      events.push("statechange:" + installing.state);
                      if (installing.state === "installed") {
                        resolve();
                      } else if (installing.state === "redundant") {
                        reject(new Error("replacement worker became redundant"));
                      }
                    });
                  }, { once: true });
                });
                const second = await sw.register("worker.js", { scope: "./" });
                await installed;
                const lookup = await sw.getRegistration();
                globalThis.__serviceWorkerChangedUpdateProbe = [
                  events.join(","),
                  second.installing === null,
                  second.waiting && second.waiting.scriptURL,
                  second.active && second.active.scriptURL,
                  lookup.waiting && lookup.waiting.scriptURL
                ].join("|");
              })().catch((error) => {
                globalThis.__serviceWorkerChangedUpdateProbe =
                  "error:" + (error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker changed update probe should evaluate");

    let expected_worker_url = format!("{base_url}/app/worker.js");
    let expected = format!(
        "updatefound:{expected_worker_url}:installing,statechange:installed|true|{expected_worker_url}|{expected_worker_url}|{expected_worker_url}"
    );
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerChangedUpdateProbe)",
        &expected,
    )
    .await;

    let diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.installing_version_count, 0);
    assert_eq!(diagnostics.activated_version_count, 1);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);

    server
        .await
        .expect("service worker changed update server should finish");
}
async fn activate_service_worker_with_window_tasks_paused(
    browser_context_runtime: &crate::runtime::RendererBrowserContextRuntime,
) {
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    browser_context_runtime.add_service_worker_owner_wake_sender(wake_tx);
    let runtime = browser_context_runtime.service_worker_runtime();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            browser_context_runtime.drain_service_worker_service_lane();
            if runtime.diagnostics_snapshot().activated_version_count == 1 {
                break;
            }
            wake_rx.recv().await.expect("service lane wake source");
        }
    })
    .await
    .expect("worker should activate while the Window task source is paused");
}

async fn drain_service_worker_lookups_before_child_navigation(
    vm: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    runtime: &crate::runtime::RendererBrowserContextRuntime,
    loader: &ResourceRequestClient,
    complete: &str,
) {
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    runtime.add_service_worker_owner_wake_sender(wake_tx);
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while vm.eval(complete).unwrap() != "true" {
            runtime.drain_service_worker_service_lane();
            if !vm
                .run_one_service_worker_internal_task_executor_turn(loader)
                .await
                .unwrap()
            {
                tokio::select! {
                    wake = wake_rx.recv() => {
                        wake.expect("ServiceWorker dispatch wake source");
                    }
                    work = vm.wait_for_task_executor_work_arrival() => {
                        assert!(work);
                    }
                }
            }
        }
    })
    .await
    .expect("registration lookups should settle before committing the child navigation");
}

#[tokio::test]
async fn service_worker_retained_window_controller_starts_at_its_navigation_state() {
    assert_service_worker_retained_window_controller(false).await;
}

#[tokio::test]
async fn service_worker_retained_window_preserves_installing_worker_and_queued_transitions() {
    assert_service_worker_retained_window_controller(true).await;
}

async fn assert_service_worker_retained_window_controller(observe_installing: bool) {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript",
            r#"
            let finishInstall;
            const installed = new Promise(resolve => { finishInstall = resolve; });
            self.addEventListener('install', event => event.waitUntil(installed));
            self.addEventListener('message', () => finishInstall());
            "#,
        ),
        (
            "/app/frame.html",
            "text/html",
            r#"<!doctype html><script>
            globalThis.firstController = navigator.serviceWorker.controller;
            globalThis.controllerStates = [firstController?.state];
            firstController?.addEventListener('statechange', () => {
              controllerStates.push(firstController.state);
            });
            </script>"#,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/observer.html"),
        &loader,
    );
    vm.eval(
        r#"
        let installing;
        navigator.serviceWorker.register('/app/worker.js').then(r => { installing = r.installing; });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "installing?.state === 'installing'",
        "true",
    )
    .await;
    vm.eval(
        r#"
        const frame = document.createElement('iframe');
        frame.src = '/app/frame.html';
        document.body.appendChild(frame);
        const child = frame.contentWindow;
        const originalDocument = frame.contentDocument;
        const container = child.navigator.serviceWorker;
        let retainedRegistration, retainedWorker;
        const retainedStates = [];
        container.getRegistration('/app/frame.html').then(registration => {
          retainedRegistration = registration;
          retainedWorker = registration.installing;
          retainedWorker.addEventListener('statechange', () => retainedStates.push(retainedWorker.state));
        });
        "#,
    )
    .unwrap();
    if observe_installing {
        drain_service_worker_lookups_before_child_navigation(
            &mut vm,
            &runtime,
            &loader,
            "retainedWorker?.state === 'installing'",
        )
        .await;
    }
    vm.eval("installing.postMessage('finish')").unwrap();
    activate_service_worker_with_window_tasks_paused(&runtime).await;

    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            vm.run_one_page_resource_completion_selected_task_executor_turn(&loader)
                .await
                .unwrap();
            vm.drain_ready_child_frame_task_executor_turns_for_setup(&loader, 16)
                .await
                .unwrap();
            if vm.eval("Array.isArray(child.controllerStates)").unwrap() == "true" {
                break;
            }
            assert!(vm.wait_for_task_executor_work_arrival().await);
        }
    })
    .await
    .expect("first script should execute while service worker tasks are paused");
    let first_state = if observe_installing {
        "installing"
    } else {
        "activated"
    };
    assert_eq!(
        vm.eval(
            r#"[
            frame.contentWindow === child,
            frame.contentDocument !== originalDocument,
            child.firstController === container.controller,
            retainedWorker === undefined || child.firstController === retainedWorker,
            child.controllerStates.join(','),
        ].join('|')"#
        )
        .unwrap(),
        format!("true|true|true|true|{first_state}"),
    );
    vm.eval(
        r#"
        let finalRegistration;
        container.getRegistration('/app/frame.html').then(r => { finalRegistration = r; });
        "#,
    )
    .unwrap();
    // A reply for the previous Document may still be queued ahead of this lookup.
    finish_service_worker_registration_lookup(&mut vm, &loader).await;
    while vm
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    let expected = if observe_installing {
        "true|true|true|installing,installed,activating,activated|installed,activating,activated"
    } else {
        "false|true|true|activated|"
    };
    assert_eq!(
        vm.eval(
            r#"[
        retainedRegistration !== undefined,
        finalRegistration.active === child.firstController,
        retainedRegistration === undefined || retainedRegistration === finalRegistration,
        child.controllerStates.join(','),
        retainedStates.join(','),
    ].join('|')"#
        )
        .unwrap(),
        expected
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_pending_controller_keeps_its_observation_when_exposed() {
    use std::sync::Arc;

    use crate::{
        native_bridge::OwnerDispatchScope,
        service_worker_runtime::{
            ServiceWorkerObjectInfo, ServiceWorkerObjectObservation, ServiceWorkerRegistrationId,
            ServiceWorkerVersionId, ServiceWorkerVersionLifecycleState,
            ServiceWorkerVersionSnapshot,
        },
        types::{
            ServiceWorkerControllerChangeCompletion, ServiceWorkerLifecycleClientEvent,
            ServiceWorkerLifecycleNotification, ServiceWorkerObjectStateChange,
            ServiceWorkerRegistrationChange,
        },
    };

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        "https://service-worker-controller.test/app/page.html",
        &loader,
    );
    let target = vm
        .service_worker_internal_window_client_target_for_test(OwnerDispatchScope::Top)
        .unwrap();
    let window = runtime
        .service_worker_runtime()
        .window_subscription(target.client_id, target.document_owner)
        .unwrap()
        .receiver
        .clone();
    let version = ServiceWorkerVersionId::from_u64_for_test(1);
    let snapshot = ServiceWorkerVersionSnapshot::new(
        version,
        url::Url::parse("https://service-worker-controller.test/app/worker.js").unwrap(),
        ServiceWorkerVersionLifecycleState::Activating,
    );
    let initial = ServiceWorkerObjectInfo::new(snapshot.clone());
    let duplicate = ServiceWorkerObjectInfo::new(snapshot);
    let observation = initial.observation.clone();
    let sender = vm.current_service_worker_task_sender_for_test();
    sender
        .send_service_worker_controller_change(ServiceWorkerControllerChangeCompletion {
            target,
            controller: Some(initial),
        })
        .unwrap();
    let change = |observer: &Arc<ServiceWorkerObjectObservation>, state| {
        Arc::new(ServiceWorkerObjectStateChange {
            version_id: version,
            state,
            observers: vec![Arc::downgrade(observer)],
        })
    };
    let publish = |worker_states, events| {
        sender
            .send_service_worker_lifecycle(ServiceWorkerLifecycleNotification {
                window: Arc::downgrade(&window),
                storage_key: window.storage_key.clone(),
                change: ServiceWorkerRegistrationChange {
                    registration_id: ServiceWorkerRegistrationId::from_u64_for_binding(1),
                    attributes: None,
                    cleared: false,
                    worker_states,
                    events,
                },
            })
            .unwrap();
    };
    let activated = change(&observation, ServiceWorkerVersionLifecycleState::Activated);
    let stale = change(
        &duplicate.observation,
        ServiceWorkerVersionLifecycleState::Redundant,
    );
    publish(vec![activated.clone()], Vec::new());
    publish(vec![stale.clone()], Vec::new());
    for _ in 0..3 {
        assert!(
            vm.run_one_service_worker_internal_task_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert!(
        vm.service_worker_container_observer_for_test(OwnerDispatchScope::Top)
            .is_none()
    );
    assert_eq!(vm.eval(r#"
        const keptController = navigator.serviceWorker.controller;
        const controllerStates = [keptController.state];
        keptController.addEventListener('statechange', () => controllerStates.push(keptController.state));
        keptController.state;
    "#).unwrap(), "activated");

    publish(
        Vec::new(),
        vec![ServiceWorkerLifecycleClientEvent::WorkerStateChanged(
            activated,
        )],
    );
    publish(
        vec![stale.clone()],
        vec![ServiceWorkerLifecycleClientEvent::WorkerStateChanged(stale)],
    );
    let redundant = change(&observation, ServiceWorkerVersionLifecycleState::Redundant);
    publish(
        vec![redundant.clone()],
        vec![ServiceWorkerLifecycleClientEvent::WorkerStateChanged(
            redundant,
        )],
    );
    while vm
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(
        vm.eval(
            "[navigator.serviceWorker.controller === keptController, ...controllerStates].join('|')"
        )
        .unwrap(),
        "true|activated|redundant"
    );
}

#[tokio::test]
async fn service_worker_pending_controller_consumes_a_real_activation_before_exposure() {
    use crate::{
        native_bridge::OwnerDispatchScope,
        service_worker_runtime::ServiceWorkerVersionLifecycleState,
    };

    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/first.js", "text/javascript", "self.version = 1;"),
        (
            "/app/replacement.js",
            "text/javascript",
            "self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));",
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut registrar, runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/observer.html"),
            &loader,
        );
    registrar
        .eval(
            r#"
        let registration;
        navigator.serviceWorker.register('/app/first.js').then(r => { registration = r; });
    "#,
        )
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut registrar,
        &runtime,
        &loader,
        "registration?.active?.state",
        "activated",
    )
    .await;

    let mut reader =
        crate::runtime::PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
            url::Url::parse(&format!("{base_url}/app/reader.html")).unwrap(),
            &loader,
            runtime.handle(),
        );
    let target = reader
        .service_worker_internal_window_client_target_for_test(OwnerDispatchScope::Top)
        .unwrap();
    let subscription = runtime
        .service_worker_runtime()
        .window_subscription(target.client_id, target.document_owner)
        .unwrap();
    let receiver = &subscription.receiver;
    assert_eq!(
        receiver.pending_controller_state_for_test(),
        Some(ServiceWorkerVersionLifecycleState::Activated)
    );

    registrar
        .eval("navigator.serviceWorker.register('/app/replacement.js'); undefined")
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut registrar, &runtime, &loader,
        "registration.active?.scriptURL.endsWith('/app/replacement.js') && registration.active.state === 'activated'",
        "true",
    ).await;

    // The replacement applies both Worker states before its controllerchange
    // task. Stop at that boundary, while the old controller is still pending.
    while receiver.pending_controller_state_for_test()
        != Some(ServiceWorkerVersionLifecycleState::Redundant)
    {
        assert!(
            reader
                .run_one_service_worker_internal_task_executor_turn(&loader)
                .await
                .unwrap(),
            "the old pending controller should receive its redundant state before controllerchange"
        );
    }
    assert!(
        reader
            .service_worker_container_observer_for_test(OwnerDispatchScope::Top)
            .is_none()
    );
    assert_eq!(reader.eval(r#"
        const container = navigator.serviceWorker;
        const original = container.controller;
        const events = [];
        original.addEventListener('statechange', () => events.push(`state:${original.state}`));
        container.addEventListener('controllerchange', () => {
          const current = container.controller;
          events.push(`controller:${current.state}:${current.scriptURL.endsWith('/app/replacement.js')}`);
        });
        [original.scriptURL.endsWith('/app/first.js'), original.state].join('|');
    "#).unwrap(), "true|redundant");
    assert!(receiver.pending_controller_state_for_test().is_none());
    while reader
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(
        reader
            .eval("[container.controller !== original, original.state, container.controller.state, ...events].join('|')")
            .unwrap(),
        "true|redundant|activated|controller:activating:true"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_borrowed_lookup_observes_lifecycle_in_the_promise_window() {
    let (base_url, server) = spawn_service_worker_script_server(vec!["/app/worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/observer.html"),
        &loader,
    );
    vm.eval(
        r#"
        let registration;
        navigator.serviceWorker.register('/app/worker.js').then(r => { registration = r; });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "registration?.active?.state === 'activated'",
        "true",
    )
    .await;
    vm.eval(
        r#"
        let result = 'pending';
        let readResult;
        (async () => {
          const sw = navigator.serviceWorker;
          const frame = document.createElement('iframe');
          frame.credentialless = true;
          document.body.appendChild(frame);
          const child = frame.contentWindow;
          const childSw = child.navigator.serviceWorker;
          // This Window has a separate storage key despite the shared origin.
          const ownRegistrations = await childSw.getRegistrations();
          const matching = childSw.getRegistration.call(sw, '/app/page.html');
          const all = childSw.getRegistrations.call(sw);
          const observed = await matching;
          const registrations = await all;
          const worker = observed.active;
          const states = [];
          worker.addEventListener('statechange', () => states.push(worker.state));
          const checks = [
            ownRegistrations.length === 0,
            matching instanceof child.Promise,
            all instanceof child.Promise,
            registrations instanceof child.Array,
            observed instanceof child.ServiceWorkerRegistration,
            worker instanceof child.ServiceWorker,
            observed !== registration,
            observed === registrations[0],
            worker.state === 'activated',
          ];
          checks.push(await observed.unregister());
          readResult = () => {
            if (registration.active === null && observed.active === null) {
              result = [...checks, true, true, worker.state, ...states].join('|');
            }
          };
        })().catch(error => { result = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "(readResult?.(), result === 'pending')",
        "false",
    )
    .await;
    assert_eq!(
        vm.eval("result").unwrap(),
        "true|true|true|true|true|true|true|true|true|true|true|true|redundant|redundant",
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_register_publishes_installing_before_queued_activation() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript",
        "self.addEventListener('activate', event => event.waitUntil(clients.claim()));",
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );
    vm.eval(
        r#"
        globalThis.registrationEvents = [];
        const sw = navigator.serviceWorker;
        sw.addEventListener('controllerchange', () => {
          const controller = sw.controller;
          registrationEvents.push(`controller:${controller?.state}:${controller === publishedRegistration.active}`);
        });
        sw.register('worker.js').then(registration => {
          globalThis.publishedRegistration = registration;
          const worker = registration.installing;
          registrationEvents.push(`register:${worker?.state}:${registration.active === null}`);
          registration.addEventListener('updatefound', () => {
            registrationEvents.push(`updatefound:${registration.installing === worker}`);
          });
          if (worker) {
            worker.addEventListener('statechange', () => {
              registrationEvents.push(worker.state);
              if (worker.state === 'activated') {
                registrationEvents.push(`active:${registration.active === worker}:${registration.installing === null}`);
              }
            });
          }
        });
        "#,
    )
    .expect("start register job");

    activate_service_worker_with_window_tasks_paused(&browser_context_runtime).await;
    vm.eval(r#"
        globalThis.earlyController = sw.controller;
        sw.getRegistration().then(r => {
          registrationEvents.push(`match:${r.active?.state}:${r === globalThis.publishedRegistration}`);
        });
        sw.getRegistrations().then(([r]) => {
          registrationEvents.push(`all:${r.active?.state}:${r === globalThis.publishedRegistration}`);
        });
        "#).unwrap();
    // The lookup results were captured after activation, but must be delivered
    // after the existing registration and lifecycle tasks.
    vm.wait_for_service_worker_registration_tasks(3).await;
    assert_eq!(vm.eval("registrationEvents.join('|')").unwrap(), "");
    assert_eq!(vm.eval("earlyController === null").unwrap(), "true");

    let mut published = Vec::new();
    for transition in [
        "register:installing:true",
        "updatefound:true",
        "installed",
        "activating",
        "controller:activating:true",
        "activated|active:true:true",
    ] {
        let previous = published.join("|");
        while vm.eval("registrationEvents.join('|')").unwrap() == previous {
            assert!(
                vm.run_one_service_worker_internal_task_executor_turn(&loader)
                    .await
                    .expect("drain Window lifecycle task")
            );
        }
        published.push(transition);
        assert_eq!(
            vm.eval("registrationEvents.join('|')").unwrap(),
            published.join("|")
        );
    }
    while vm
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    let events = vm.eval("registrationEvents.join('|')").unwrap();
    let lifecycle = format!("{}|", published.join("|"));
    // The two independent lookups must follow the lifecycle notifications.
    let mut lookups: Vec<_> = events
        .strip_prefix(&lifecycle)
        .unwrap_or_else(|| panic!("unexpected registration transitions: {events}"))
        .split('|')
        .collect();
    lookups.sort_unstable();
    assert_eq!(lookups, ["all:activated:true", "match:activated:true"]);
    server.await.expect("worker script served");
}

#[tokio::test]
async fn service_worker_document_open_restores_registration_phase_after_owner_replacement() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript",
        "self.addEventListener('activate', event => event.waitUntil(clients.claim()));",
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    let old_owner = vm.current_main_document_task_owner();
    vm.eval(
        r#"
        const sw = navigator.serviceWorker;
        sw.ready.then(r => { globalThis.readyAfterOpen = r === keptRegistration; });
        sw.register('worker.js').then(r => {
          globalThis.keptRegistration = r;
          globalThis.keptWorker = r.installing;
          document.open();
          sw.addEventListener('controllerchange', () => {
            globalThis.controllerAfterOpen = [sw.controller === keptWorker, keptRegistration.active === keptWorker, keptWorker.state].join('|');
          });
        });
        "#,
    )
    .unwrap();
    activate_service_worker_with_window_tasks_paused(&runtime).await;
    assert!(
        vm.run_one_service_worker_internal_task_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_ne!(vm.current_main_document_task_owner(), old_owner);
    assert_eq!(vm.eval("keptWorker.state").unwrap(), "installing");

    while vm
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(vm.eval("[keptRegistration.installing === null, keptRegistration.active === keptWorker, keptWorker.state].join('|')").unwrap(), "true|true|activated");
    assert_eq!(
        vm.eval("controllerAfterOpen").unwrap(),
        "true|true|activating"
    );
    assert_eq!(vm.eval("readyAfterOpen").unwrap(), "true");
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_pending_lookups_survive_document_open_and_observe_clear() {
    let (base_url, server) = spawn_service_worker_script_server(vec!["/app/worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = format!("{base_url}/app/page.html");
    let (mut registrar, runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &document_url,
            &loader,
        );
    registrar.eval("navigator.serviceWorker.register('worker.js').then(r => { globalThis.registrationToClear = r; }); 'queued'").unwrap();
    activate_service_worker_with_window_tasks_paused(&runtime).await;
    while registrar
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}

    let mut reader =
        crate::runtime::PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
            url::Url::parse(&format!("{base_url}/observer.html")).unwrap(),
            &loader,
            runtime.handle(),
        );
    let old_owner = reader.current_main_document_task_owner();
    reader
        .eval(
            r#"
        const sw = navigator.serviceWorker;
        globalThis.lookupResults = [];
        Promise.all([
          sw.getRegistration('/app/page.html'),
          sw.getRegistrations(),
          sw.getRegistration('/unmatched'),
        ]).then(([registration, [allRegistration], missing]) => {
          globalThis.lookupRegistration = registration;
          globalThis.lookupWorker = registration.active;
          lookupResults.push(
            `match:${lookupWorker.state}`,
            `all:${allRegistration === registration}`,
            `missing:${missing === undefined}`,
          );
        });
        document.open();
        document.close();
        document.open();
        document.close();
    "#,
        )
        .unwrap();
    assert_ne!(reader.current_main_document_task_owner(), old_owner);
    reader.wait_for_service_worker_registration_tasks(3).await;
    assert_eq!(reader.eval("lookupResults.join('|')").unwrap(), "");

    // Clear the registration before the reader constructs any wrapper from
    // its queued lookups. The replacement Document must still learn the clear.
    registrar
        .eval("registrationToClear.unregister(); 'queued'")
        .unwrap();
    while registrar
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(
        registrar
            .eval("registrationToClear.active === null")
            .unwrap(),
        "true"
    );
    while reader
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(
        reader.eval("lookupResults.join('|')").unwrap(),
        "match:activated|all:true|missing:true"
    );
    assert_eq!(
        reader
            .eval("[lookupRegistration.active === null, lookupWorker.state].join('|')")
            .unwrap(),
        "true|redundant"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_late_register_cannot_subscribe_a_retired_document() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let (requested_tx, requested_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut initial_frame, _) = listener.accept().await.unwrap();
        let request = read_storage_bucket_partition_request_head(&mut initial_frame)
            .await
            .unwrap();
        assert!(request.starts_with("GET /before.html "));
        initial_frame
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        drop(initial_frame);

        let (mut worker, _) = listener.accept().await.unwrap();
        let request = read_storage_bucket_partition_request_head(&mut worker)
            .await
            .unwrap();
        assert!(request.starts_with("GET /app/worker.js "));
        requested_tx.send(()).unwrap();

        let (mut frame, _) = listener.accept().await.unwrap();
        let request = read_storage_bucket_partition_request_head(&mut frame)
            .await
            .unwrap();
        assert!(request.starts_with("GET /next.html "));
        let body = "<!doctype html><title>replacement</title>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        frame.write_all(response.as_bytes()).await.unwrap();
        drop(frame);

        release_rx.await.unwrap();
        let source = "self.addEventListener('install', () => {});";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{source}",
            source.len(),
        );
        worker.write_all(response.as_bytes()).await.unwrap();
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/observer.html"),
        &loader,
    );
    vm.eval(
        r#"
        const frame = document.createElement('iframe');
        const oldURL = new URL('/before.html', location.href).href;
        let oldLoaded = false;
        frame.onload = () => { oldLoaded = frame.contentDocument.URL === oldURL; };
        frame.src = oldURL;
        (document.body || document.documentElement || document).appendChild(frame);
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(&mut vm, &runtime, &loader, "oldLoaded", "true")
        .await;
    vm.eval(
        r#"
        const oldWindow = frame.contentWindow;
        const oldObject = oldWindow.Object;
        const oldDocument = frame.contentDocument;
        let oldRegisterSettled = false;
        oldWindow.navigator.serviceWorker.register(location.origin + '/app/worker.js').then(
          () => { oldRegisterSettled = true; },
          () => { oldRegisterSettled = true; }
        );
        "#,
    )
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), requested_rx)
        .await
        .expect("worker script should be requested before navigation")
        .unwrap();
    vm.eval(
        r#"
        const nextURL = new URL('/next.html', location.href).href;
        let loaded = false;
        frame.onload = () => { loaded = frame.contentDocument.URL === nextURL; };
        frame.src = nextURL;
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(&mut vm, &runtime, &loader, "loaded", "true").await;
    assert_eq!(
        vm.eval(
            "[frame.contentWindow === oldWindow, frame.contentWindow.Object !== oldObject, frame.contentDocument !== oldDocument].join('|')"
        )
        .unwrap(),
        "true|true|true"
    );
    release_tx.send(()).unwrap();
    activate_service_worker_with_window_tasks_paused(&runtime).await;

    vm.eval(
        r#"
        let result = 'pending';
        (async () => {
          const child = frame.contentWindow.navigator.serviceWorker;
          const registration = await child.getRegistration('/app/page.html');
          const worker = registration.active;
          const states = [];
          worker.addEventListener('statechange', () => states.push(worker.state));
          const other = await navigator.serviceWorker.getRegistration('/app/page.html');
          const removed = await other.unregister();
          // A lookup is delivered after earlier lifecycle tasks on this Page.
          const matching = await child.getRegistration('/app/page.html');
          result = [oldRegisterSettled, removed, matching === undefined,
                    registration.active === null, worker.state, ...states].join('|');
        })().catch(error => { result = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "result === 'pending'",
        "false",
    )
    .await;
    assert_eq!(
        vm.eval("result").unwrap(),
        "false|true|true|true|redundant|redundant"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_retained_window_keeps_objects_and_subscriptions_after_navigation() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/worker.js", "text/javascript", "self.worker = 'app';"),
        (
            "/other/worker.js",
            "text/javascript",
            "self.worker = 'other';",
        ),
        (
            "/next.html",
            "text/html",
            "<!doctype html><title>replacement</title>",
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/observer.html"),
        &loader,
    );
    vm.eval(
        r#"
        const topContainer = navigator.serviceWorker;
        const registrations = [];
        (async () => {
          for (const scope of ['/app/', '/other/']) {
            registrations.push(await topContainer.register(scope + 'worker.js'));
          }
        })();
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "registrations.length === 2 && registrations.every(r => r.active?.state === 'activated')",
        "true",
    )
    .await;
    vm.eval(
        r#"
        let result = 'pending';
        const frame = document.createElement('iframe');
        const url = new URL('/next.html', location.href).href;
        const loaded = new Promise(resolve => {
          frame.onload = () => { if (frame.contentDocument.URL === url) resolve(); };
        });
        frame.src = url;
        (document.body || document.documentElement || document).appendChild(frame);
        const child = frame.contentWindow;
        const originalObject = child.Object;
        const originalDocument = frame.contentDocument;
        const container = child.navigator.serviceWorker;
        const retained = [];
        (async () => {
          for (const path of ['/app/page.html', '/other/page.html']) {
            const registration = await container.getRegistration(path);
            const worker = registration.active;
            const states = [];
            worker.addEventListener('statechange', () => states.push(worker.state));
            retained.push({registration, worker, states});
          }

        })().catch(error => { result = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_lookups_before_child_navigation(
        &mut vm,
        &runtime,
        &loader,
        "retained.length === 2 || result !== 'pending'",
    )
    .await;
    assert_eq!(vm.eval("result").unwrap(), "pending");
    vm.eval(
        r#"
        (async () => {
          await loaded;
          const after = await container.getRegistration('/app/page.html');
          const identity = [
            child.Object === originalObject,
            frame.contentDocument !== originalDocument,
            child.navigator.serviceWorker === container,
            after === retained[0].registration,
            after.active === retained[0].worker,
          ];

          // The second registration has no new lookup to restore its subscription.
          const removed = await Promise.all(registrations.map(r => r.unregister()));
          await container.getRegistrations();
          result = [
            ...identity,
            removed.every(Boolean),
            ...retained.map(({registration, worker, states}) =>
              [registration.active === null, worker.state, ...states].join(':')),
          ].join('|');
        })().catch(error => { result = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "result === 'pending'",
        "false",
    )
    .await;
    assert_eq!(
        vm.eval("result").unwrap(),
        "true|true|true|true|true|true|true:redundant:redundant|true:redundant:redundant"
    );
    server.await.unwrap();
}

async fn finish_service_worker_registration_lookup(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !page
            ._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .is_empty()
        {
            if !page
                .run_one_service_worker_internal_task_executor_turn(loader)
                .await
                .unwrap()
            {
                page.wait_for_service_worker_registration_tasks(1).await;
            }
        }
    })
    .await
    .expect("registration lookup should deliver a terminal task");
}

#[tokio::test]
async fn service_worker_registration_lifecycle_reaches_each_world() {
    let (base_url, server) =
        spawn_service_worker_script_server(vec!["/app/one.js", "/app/two.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval("navigator.serviceWorker.register('one.js'); 'queued'")
        .unwrap();
    activate_service_worker_with_window_tasks_paused(&runtime).await;
    while vm
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}

    let observe = r#"
        globalThis.updates = [];
        navigator.serviceWorker.getRegistration().then(registration => {
          globalThis.observedRegistration = registration;
          registration.addEventListener('updatefound', event => {
            const worker = registration.installing;
            updates.push(`updatefound:${event.target === registration}:${worker.state}`);
            worker.addEventListener('statechange', () => updates.push(worker.state));
          });
        });
    "#;
    vm.eval(observe).unwrap();
    finish_service_worker_registration_lookup(&mut vm, &loader).await;
    let isolated = vm
        .create_isolated_world("service-worker-registration", false)
        .unwrap();
    vm.eval_in_isolated_context(isolated, observe).unwrap();
    finish_service_worker_registration_lookup(&mut vm, &loader).await;

    vm.eval("observedRegistration.testMarker = 'main'").unwrap();
    vm.eval_in_isolated_context(isolated, "observedRegistration.testMarker = 'isolated'")
        .unwrap();
    assert_eq!(vm.eval("observedRegistration.testMarker").unwrap(), "main");

    let isolated_context = vm
        .page_isolated_world_contexts
        .context(isolated)
        .unwrap()
        .context
        .clone();
    vm.with_default_context_scope_for_test(|scope, _| {
        let context = v8::Local::new(scope, &isolated_context);
        let view = {
            let scope = &mut v8::ContextScope::new(scope, context);
            let name = v8::String::new(scope, "observedRegistration").unwrap();
            context.global(scope).get(scope, name.into()).unwrap()
        };
        let name = v8::String::new(scope, "isolatedRegistration").unwrap();
        let global = scope.get_current_context().global(scope);
        assert_eq!(global.set(scope, name.into(), view), Some(true));
        Ok(())
    })
    .unwrap();
    vm.eval(
        r#"
        let observedBothRealms = false;
        observedRegistration.addEventListener('updatefound', () => {
          observedBothRealms = observedRegistration !== isolatedRegistration
            && isolatedRegistration.installing !== observedRegistration.installing
            && isolatedRegistration.installing?.state === 'installing';
        });
        "#,
    )
    .unwrap();

    vm.eval("navigator.serviceWorker.register('two.js'); 'queued'")
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "updates.join('|')",
        "updatefound:true:installing|installed|activating|activated",
    )
    .await;
    let final_state =
        "[updates.join('|'), observedRegistration.active.scriptURL.endsWith('/two.js')].join('|')";
    let expected = "updatefound:true:installing|installed|activating|activated|true";
    assert_eq!(vm.eval(final_state).unwrap(), expected);
    assert_eq!(
        vm.eval_in_isolated_context(isolated, final_state).unwrap(),
        expected
    );
    assert_eq!(vm.eval("observedBothRealms").unwrap(), "true");
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_message_source_is_published_before_message_and_observes_state() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript",
        r#"
        self.addEventListener('message', event => event.waitUntil((async () => {
          for (const client of await clients.matchAll({includeUncontrolled: true})) {
            if (client.url.endsWith('/observer.html')) client.postMessage('from-worker');
          }
        })()));
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut registrar, runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );
    let mut observer =
        crate::runtime::PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
            url::Url::parse(&format!("{base_url}/observer.html")).unwrap(),
            &loader,
            runtime.handle(),
        );
    observer.eval(r#"
        globalThis.messageStates = [];
        navigator.serviceWorker.onmessage = event => {
          globalThis.sourceWorker = event.source;
          messageStates.push(event.data + ':' + sourceWorker.state);
          sourceWorker.addEventListener('statechange', () => messageStates.push(sourceWorker.state));
        };
    "#).unwrap();
    registrar
        .eval(
            r#"
            navigator.serviceWorker.register('worker.js');
            navigator.serviceWorker.ready.then(r => { globalThis.registration = r; });
            'queued'
            "#,
        )
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut registrar,
        &runtime,
        &loader,
        "String(globalThis.registration?.active?.state)",
        "activated",
    )
    .await;

    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    runtime.add_service_worker_owner_wake_sender(wake_tx);
    registrar
        .eval("registration.active.postMessage('send')")
        .unwrap();
    assert!(
        !observer
            .run_one_service_worker_client_message_executor_turn(&loader)
            .await
            .unwrap()
    );
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            runtime.drain_service_worker_service_lane();
            let handled_registrar_task = registrar
                .run_one_service_worker_internal_task_executor_turn(&loader)
                .await
                .unwrap();
            let handled_observer_task = observer
                .run_one_service_worker_internal_task_executor_turn(&loader)
                .await
                .unwrap();
            if handled_observer_task {
                assert_eq!(observer.eval("messageStates.join('|')").unwrap(), "");
                if observer
                    .run_one_service_worker_client_message_executor_turn(&loader)
                    .await
                    .unwrap()
                {
                    break;
                }
            }
            // clients.matchAll() samples each Window on its user
            // interaction task source after the internal request is queued.
            let sampled_registrar = registrar
                .run_one_user_interaction_executor_turn(&loader)
                .await
                .unwrap();
            let sampled_observer = observer
                .run_one_user_interaction_executor_turn(&loader)
                .await
                .unwrap();
            if !handled_registrar_task
                && !handled_observer_task
                && !sampled_registrar
                && !sampled_observer
            {
                tokio::select! {
                    wake = wake_rx.recv() => { wake.expect("service lane wake source"); }
                    work = registrar.wait_for_task_executor_work_arrival() => { assert!(work); }
                    work = observer.wait_for_task_executor_work_arrival() => { assert!(work); }
                }
            }
        }
    })
    .await
    .expect("message source should arrive on the internal task source");
    assert_eq!(
        observer.eval("messageStates.join('|')").unwrap(),
        "from-worker:activated"
    );

    // The observer has only seen the worker through MessageEvent.source.
    // Clearing the registration must still publish the worker's final state.
    registrar
        .eval("registration.unregister().then(result => { globalThis.unregistered = result; }); 'queued'")
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut registrar,
        &runtime,
        &loader,
        "String(globalThis.unregistered)",
        "true",
    )
    .await;
    drain_service_worker_test_until_eval_equals(
        &mut observer,
        &runtime,
        &loader,
        "messageStates.join('|')",
        "from-worker:activated|redundant",
    )
    .await;
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_lookup_retires_with_its_isolated_realm() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://service-worker-realm.test/page.html",
        &loader,
    );
    let isolated = vm.create_isolated_world("pending-lookup", false).unwrap();
    let observe = "navigator.serviceWorker.getRegistrations().then(() => { document.documentElement.setAttribute('data-retired-lookup', 'settled'); });";
    vm.eval_in_isolated_context(isolated, observe).unwrap();
    vm.eval("navigator.serviceWorker.getRegistrations().then(() => { globalThis.mainLookupSettled = true; });").unwrap();
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .len(),
        2
    );
    vm.destroy_isolated_world_context(isolated);
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .len(),
        1
    );
    finish_service_worker_registration_lookup(&mut vm, &loader).await;
    assert_eq!(vm.eval("[mainLookupSettled, document.documentElement.hasAttribute('data-retired-lookup')].join('|')").unwrap(), "true|false");
}

#[tokio::test]
async fn service_worker_pending_ready_observes_clear_queued_before_its_wrapper_exists() {
    let (base_url, server) = spawn_service_worker_script_server(vec!["/app/worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = format!("{base_url}/app/page.html");
    let (mut registrar, runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &document_url,
            &loader,
        );
    registrar
        .eval(
            r#"
        navigator.serviceWorker.register('worker.js').then(r => {
          globalThis.registrationToClear = r;
        });
        "#,
        )
        .unwrap();
    let mut reader =
        crate::runtime::PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
            url::Url::parse(&document_url).unwrap(),
            &loader,
            runtime.handle(),
        );
    reader
        .eval(
            r#"
        navigator.serviceWorker.ready.then(r => {
          globalThis.readyRegistration = r;
          globalThis.readyWorker = r.active;
        });
        "#,
        )
        .unwrap();

    activate_service_worker_with_window_tasks_paused(&runtime).await;
    while registrar
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    registrar
        .eval(
            r#"
        registrationToClear.unregister().then(result => { globalThis.didUnregister = result; });
        "#,
        )
        .unwrap();
    while registrar
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(
        registrar.eval("String(globalThis.didUnregister)").unwrap(),
        "true"
    );
    assert_eq!(
        registrar
            .eval("registrationToClear.active === null")
            .unwrap(),
        "true"
    );

    assert!(
        reader
            .run_one_service_worker_internal_task_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(reader.eval("readyWorker.state").unwrap(), "activating");
    assert!(
        reader
            .run_one_service_worker_internal_task_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(reader.eval("readyWorker.state").unwrap(), "activated");
    while reader
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(reader.eval("[readyRegistration.active === null, readyRegistration.installing === null, readyWorker.state].join('|')").unwrap(), "true|true|redundant");
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_cache_mode_publication_hides_identical_script_comparison() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let document_url = format!("http://{}/app/page.html", listener.local_addr().unwrap());
    let (second_request_tx, second_request_rx) = tokio::sync::oneshot::channel();
    let (release_response_tx, release_response_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let source = "self.addEventListener('install', () => {});";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{source}",
            source.len(),
        );
        let mut gate = Some((second_request_tx, release_response_rx));
        for attempt in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_storage_bucket_partition_request_head(&mut stream)
                .await
                .unwrap();
            assert!(request.starts_with("GET /app/worker.js "));
            if attempt == 1 {
                let (started, release) = gate.take().unwrap();
                started.send(()).unwrap();
                release.await.unwrap();
            }
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut registrar, runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &document_url,
            &loader,
        );
    registrar
        .eval("navigator.serviceWorker.register('worker.js'); 'started'")
        .unwrap();
    activate_service_worker_with_window_tasks_paused(&runtime).await;
    while registrar
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}

    let new_reader = || {
        crate::runtime::PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
            url::Url::parse(&document_url).unwrap(),
            &loader,
            runtime.handle(),
        )
    };
    let mut reader = new_reader();
    reader
        .eval(
            r#"
        navigator.serviceWorker.getRegistration().then(r => {
          globalThis.observedRegistration = r;
          globalThis.observedWorker = r.active;
          globalThis.updateEvents = 0;
          r.addEventListener('updatefound', () => { updateEvents++; });
        });
        "#,
        )
        .unwrap();
    finish_service_worker_registration_lookup(&mut reader, &loader).await;
    assert_eq!(
        reader.eval("observedRegistration.updateViaCache").unwrap(),
        "imports"
    );

    registrar
        .eval(
            r#"
        navigator.serviceWorker.register('worker.js', { updateViaCache: 'none' }).then(r => {
          globalThis.updatedMode = r.updateViaCache;
        });
        "#,
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), second_request_rx)
        .await
        .unwrap()
        .unwrap();
    let mut late_reader = new_reader();
    late_reader.eval(r#"
        navigator.serviceWorker.getRegistrations().then(([r]) => {
          globalThis.lookupDuringComparison = [r.installing === null, r.active?.state, r.updateViaCache].join('|');
        });
        "#).unwrap();
    finish_service_worker_registration_lookup(&mut late_reader, &loader).await;
    assert_eq!(
        late_reader.eval("lookupDuringComparison").unwrap(),
        "true|activated|none"
    );

    release_response_tx.send(()).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut registrar,
        &runtime,
        &loader,
        "String(globalThis.updatedMode)",
        "none",
    )
    .await;
    while reader
        .run_one_service_worker_internal_task_executor_turn(&loader)
        .await
        .unwrap()
    {}
    assert_eq!(reader.eval("[observedRegistration.updateViaCache, observedRegistration.installing === null, observedRegistration.active === observedWorker, updateEvents].join('|')").unwrap(), "none|true|true|0");
    server.await.unwrap();
}

#[tokio::test]
async fn navigator_service_worker_registration_lifecycle_attributes_reflect_active_runtime() {
    let (base_url, server) =
        spawn_service_worker_script_server(vec!["/app/lifecycle-worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerLifecycleProbe = "started";
              (async () => {
                const sw = navigator.serviceWorker;
                await sw.register("lifecycle-worker.js", {
                  scope: "./"
                });
                const registration = await sw.ready;
                {
                  // ready may resolve while activate (and its claim) is still pending.
                  const active = (await sw.ready).active;
                  if (active.state !== "activated") {
                    await new Promise(resolve => active.addEventListener("statechange", () => {
                      if (active.state === "activated") resolve();
                    }));
                  }
                }
                globalThis.__serviceWorkerLifecycleRegistration = registration;
                const newest = registration.active;
                const log = [
                  [
                    "active",
                    newest instanceof ServiceWorker,
                    newest && newest.state,
                    registration.installing === null,
                    registration.waiting === null,
                    registration.active === newest,
                    typeof registration.addEventListener,
                    typeof newest.addEventListener
                  ].join(":")
                ];
                const active = registration.active;
                const [, unregistered] = await Promise.all([
                  new Promise((resolve) => {
                    active.addEventListener("statechange", () => {
                      log.push([
                        "redundant",
                        active.state,
                        registration.installing === null,
                        registration.waiting === null,
                        registration.active === active
                      ].join(":"));
                      if (active.state === "redundant") {
                        resolve();
                      }
                    }, { once: true });
                  }),
                  registration.unregister()
                ]);
                log.push([
                  "after-unregister",
                  registration.installing === null,
                  registration.waiting === null,
                  registration.active === null,
                  unregistered
                ].join(":"));
                globalThis.__serviceWorkerLifecycleProbe = log.join("|");
              })().catch((error) => {
                globalThis.__serviceWorkerLifecycleProbe = "error:" + String(error);
              });
            })()
            "#,
    )
    .expect("service worker lifecycle probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerLifecycleProbe.includes('after-unregister'))",
        "true",
    )
    .await;
    let result = vm
        .eval("JSON.stringify(globalThis.__serviceWorkerLifecycleProbe)")
        .expect("service worker lifecycle promises should settle");

    assert_eq!(
        result,
        r#""active:true:activated:true:true:true:function:function|redundant:redundant:true:true:true|after-unregister:true:true:true:true""#
    );
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(__serviceWorkerLifecycleRegistration.installing === null && \
         __serviceWorkerLifecycleRegistration.waiting === null && \
         __serviceWorkerLifecycleRegistration.active === null)",
        "true",
    )
    .await;
    server
        .await
        .expect("service worker lifecycle script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_update_via_cache_option_reflects_registration() {
    let (base_url, server) =
        spawn_service_worker_script_server(vec!["/app/worker.js", "/app/worker-all.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerUpdateViaCacheProbe = "pending";
              (async () => {
                const first = await navigator.serviceWorker.register("worker.js", {
                  scope: "./",
                  updateViaCache: "none"
                });
                const second = await navigator.serviceWorker.register("worker-all.js", {
                  scope: "./",
                  updateViaCache: "all"
                });
                let invalid = "not-rejected";
                try {
                  await navigator.serviceWorker.register("worker.js", {
                    scope: "./",
                    updateViaCache: "invalid"
                  });
                } catch (error) {
                  invalid = error && error.name;
                }
                globalThis.__serviceWorkerUpdateViaCacheProbe = [
                  first.updateViaCache,
                  second.updateViaCache,
                  invalid
                ].join("|");
              })().catch((error) => {
                globalThis.__serviceWorkerUpdateViaCacheProbe =
                  "error:" + String(error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker updateViaCache probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerUpdateViaCacheProbe)",
        "all|all|TypeError",
    )
    .await;
    server
        .await
        .expect("service worker updateViaCache script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_update_via_cache_all_uses_fresh_main_script_cache() {
    let cache_dir = service_worker_http_cache_test_root("update-via-cache-all");
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![(
        "/app/worker.js",
        "text/javascript; charset=utf-8",
        vec![("Cache-Control", "max-age=60")],
        r#"
        self.addEventListener("install", event => {
          event.waitUntil(Promise.resolve());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        "#,
    )])
    .await;
    let mut fetch_config = moli_fetch::FetchConfig::default();
    fetch_config.set_http_cache_dir(Some(cache_dir.display().to_string()));
    let browser_context_runtime = crate::runtime::RendererBrowserContextRuntime::new();
    let resource_runtime = browser_context_runtime
        .replace_browser_resource_runtime(crate::network::BrowserResourceRuntimeOwner::new(
            &fetch_config,
            moli_cookie_jar::new_shared_browser_cookie_store(),
        ))
        .expect("cache-enabled browser resource runtime");
    let loader = ResourceRequestClient::from_browser_resource_runtime(resource_runtime);
    let mut vm = crate::runtime::PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
        url::Url::parse(&format!("{base_url}/app/page.html")).unwrap(),
        &loader,
        browser_context_runtime.handle(),
    );
    // Execute register and update with the same Document transport, including
    // its browser-site context used to partition the HTTP cache.
    let loader = vm
        ._context_host
        .borrow()
        .current_main_document_resource_loader()
        .expect("current Document loader")
        .request_client()
        .clone();
    assert!(
        loader
            .browser_resource_runtime()
            .matches_fetch_config(&fetch_config)
    );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerUpdateViaCacheAllProbe = "pending";
              (async () => {
                const sw = navigator.serviceWorker;
                const registration = await sw.register("worker.js", {
                  scope: "./",
                  updateViaCache: "all"
                });
                await sw.ready;
                {
                  const worker = registration.active;
                  if (worker.state !== "activated") {
                    await new Promise(resolve => worker.addEventListener("statechange", () => {
                      if (worker.state === "activated") resolve();
                    }));
                  }
                }
                let updatefoundCount = 0;
                registration.addEventListener("updatefound", () => {
                  updatefoundCount += 1;
                });
                const second = await sw.register("worker.js", {
                  scope: "./",
                  updateViaCache: "all"
                });
                const updated = await registration.update();
                if (updated !== registration) throw new Error('update identity changed');
                const all = await sw.getRegistrations();
                globalThis.__serviceWorkerUpdateViaCacheAllProbe = [
                  updatefoundCount,
                  second.installing === null,
                  second.waiting === null,
                  second.active && second.active.scriptURL,
                  all.length
                ].join("|");
              })().catch((error) => {
                globalThis.__serviceWorkerUpdateViaCacheAllProbe =
                  "error:" + (error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker updateViaCache all cache probe should evaluate");

    let expected_worker_url = format!("{base_url}/app/worker.js");
    let expected = format!("0|true|true|{expected_worker_url}|1");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerUpdateViaCacheAllProbe)",
        &expected,
    )
    .await;

    let diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);

    server
        .await
        .expect("service worker updateViaCache all cache server should finish");
    let _ = std::fs::remove_dir_all(cache_dir);
}
#[tokio::test]
async fn navigator_service_worker_default_update_via_cache_revalidates_fresh_main_script_cache() {
    let cache_dir = service_worker_http_cache_test_root("update-via-cache-imports");
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            vec![("Cache-Control", "max-age=60")],
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(clients.claim());
            });
            "#,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            vec![("Cache-Control", "max-age=60")],
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            "#,
        ),
    ])
    .await;
    let mut fetch_config = moli_fetch::FetchConfig::default();
    fetch_config.set_http_cache_dir(Some(cache_dir.display().to_string()));
    let loader = ResourceRequestClient::new(&fetch_config).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerUpdateViaCacheImportsProbe = "pending";
              (async () => {
                const sw = navigator.serviceWorker;
                const registration = await sw.register("worker.js", { scope: "./" });
                await __moliTestActivatedServiceWorker(sw);
                const events = [];
                const installed = new Promise((resolve, reject) => {
                  registration.addEventListener("updatefound", () => {
                    const installing = registration.installing;
                    events.push([
                      "updatefound",
                      installing && installing.scriptURL,
                      installing && installing.state
                    ].join(":"));
                    if (!installing) {
                      reject(new Error("updatefound had no installing worker"));
                      return;
                    }
                    installing.addEventListener("statechange", () => {
                      events.push("statechange:" + installing.state);
                      if (installing.state === "installed") {
                        resolve();
                      } else if (installing.state === "redundant") {
                        reject(new Error("replacement worker became redundant"));
                      }
                    });
                  }, { once: true });
                });
                const second = await sw.register("worker.js", { scope: "./" });
                await installed;
                const lookup = await sw.getRegistration();
                globalThis.__serviceWorkerUpdateViaCacheImportsProbe = [
                  events.join(","),
                  second.installing === null,
                  second.waiting && second.waiting.scriptURL,
                  second.active && second.active.scriptURL,
                  lookup.waiting && lookup.waiting.scriptURL
                ].join("|");
              })().catch((error) => {
                globalThis.__serviceWorkerUpdateViaCacheImportsProbe =
                  "error:" + (error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker updateViaCache imports cache probe should evaluate");

    let expected_worker_url = format!("{base_url}/app/worker.js");
    let expected = format!(
        "updatefound:{expected_worker_url}:installing,statechange:installed|true|{expected_worker_url}|{expected_worker_url}|{expected_worker_url}"
    );
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerUpdateViaCacheImportsProbe)",
        &expected,
    )
    .await;

    let diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);

    server
        .await
        .expect("service worker updateViaCache imports cache server should finish");
    let _ = std::fs::remove_dir_all(cache_dir);
}
#[tokio::test]
async fn navigator_service_worker_register_resolves_when_activate_wait_until_rejects() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/activate-reject-worker.js",
        "text/javascript; charset=utf-8",
        r#"
        self.addEventListener("install", event => {
          event.waitUntil(Promise.resolve());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(Promise.reject(new Error("activate failed")));
        });
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__serviceWorkerActivateRejectProbe = "pending";
          navigator.serviceWorker.register("activate-reject-worker.js", { scope: "./" })
            .then(
              async registration => {
                const registerState = [
                  Boolean(registration.installing),
                  Boolean(registration.waiting),
                  registration.waiting && registration.waiting.state,
                  Boolean(registration.active)
                ].join(":");
                const readyRegistration = await navigator.serviceWorker.ready;
                {
                  // ready may resolve while activate (and its claim) is still pending.
                  const active = (await navigator.serviceWorker.ready).active;
                  if (active.state !== "activated") {
                    await new Promise(resolve => active.addEventListener("statechange", () => {
                      if (active.state === "activated") resolve();
                    }));
                  }
                }
                globalThis.__serviceWorkerActivateRejectProbe =
                  "resolved:" + registerState + "|" +
                  Boolean(readyRegistration.active) + ":" +
                  (readyRegistration.active && readyRegistration.active.state);
              },
              error => {
                globalThis.__serviceWorkerActivateRejectProbe =
                  "rejected:" + (error && error.message);
              }
            );
        })()
        "#,
    )
    .expect("service worker activate rejection probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerActivateRejectProbe)",
        "resolved:true:false::false|true:activated",
    )
    .await;
    let diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(diagnostics.activated_version_count, 1);
    assert_eq!(diagnostics.redundant_version_count, 0);
    assert_eq!(diagnostics.in_flight_event_count, 0);
    assert_eq!(diagnostics.failed_start_count, 1);
    server
        .await
        .expect("service worker activate rejection script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_update_waits_without_skip_waiting() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker-v1.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(clients.claim());
            });
            "#,
        ),
        (
            "/app/worker-v2.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(Promise.resolve());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(Promise.resolve());
            });
            "#,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__serviceWorkerUpdateProbe = "pending";
          (async () => {
            const sw = navigator.serviceWorker;
            await sw.register("worker-v1.js", { scope: "./" });
            await __moliTestActivatedServiceWorker(sw);
            const update = await sw.register("worker-v2.js", { scope: "./" });
            let lookup = await sw.getRegistration();
            for (let i = 0; i < 20 && !lookup.waiting; i++) {
              await new Promise(resolve => setTimeout(resolve, 0));
              lookup = await sw.getRegistration();
            }
            globalThis.__serviceWorkerUpdateProbe = [
              "controller",
              sw.controller && sw.controller.scriptURL,
              "returned",
              update.installing && update.installing.scriptURL,
              update.waiting && update.waiting.scriptURL,
              update.active && update.active.scriptURL,
              "lookup",
              lookup.installing === null,
              lookup.waiting && lookup.waiting.scriptURL,
              lookup.active && lookup.active.scriptURL
            ].join("|");
          })().catch(error => {
            globalThis.__serviceWorkerUpdateProbe = "error:" + String(error);
          });
        })()
        "#,
    )
    .expect("service worker update waiting probe should evaluate");

    let expected_v1_url = format!("{base_url}/app/worker-v1.js");
    let expected_v2_url = format!("{base_url}/app/worker-v2.js");
    let expected = format!(
        "controller|{expected_v1_url}|returned||{expected_v2_url}|{expected_v1_url}|lookup|true|{expected_v2_url}|{expected_v1_url}"
    );
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerUpdateProbe)",
        &expected,
    )
    .await;
    let diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(diagnostics.activated_version_count, 1);
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.in_flight_event_count, 0);
    server
        .await
        .expect("service worker update waiting script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_updatefound_and_statechange_are_runtime_driven() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker-v1.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(self.skipWaiting());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(self.clients.claim());
            });
            "#,
        ),
        (
            "/app/worker-v2.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("install", event => {
              event.waitUntil(self.skipWaiting());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(self.clients.claim());
            });
            "#,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__serviceWorkerRuntimeEventsProbe = "pending";
          (async () => {
            const sw = navigator.serviceWorker;
            const registration = await sw.register("worker-v1.js", { scope: "./" });
            await sw.ready;
            {
              // ready may resolve while activate (and its claim) is still pending.
              const active = (await sw.ready).active;
              if (active.state !== "activated") {
                await new Promise(resolve => active.addEventListener("statechange", () => {
                  if (active.state === "activated") resolve();
                }));
              }
            }
            const events = [];
            const expectedV2Url = new URL("worker-v2.js", location.href).href;
            const publishProbe = () => {
              globalThis.__serviceWorkerRuntimeEventsProbe = [
                events.join(","),
                registration.installing === null,
                registration.waiting === null,
                registration.active && registration.active.scriptURL
              ].join("|");
            };
            const controllerChanged = new Promise((resolve, reject) => {
              sw.addEventListener("controllerchange", () => {
                events.push("controllerchange");
                publishProbe();
                const controller = sw.controller;
                if (!controller || controller.scriptURL !== expectedV2Url) {
                  reject(new Error("replacement controllerchange had the wrong controller"));
                  return;
                }
                resolve();
              }, { once: true });
            });
            const activated = new Promise((resolve, reject) => {
              registration.addEventListener("updatefound", () => {
                const installing = registration.installing;
                events.push([
                  "updatefound",
                  installing && installing.scriptURL,
                  installing && installing.state
                ].join(":"));
                publishProbe();
                if (!installing || installing.scriptURL !== expectedV2Url) {
                  reject(new Error("updatefound had the wrong installing worker"));
                  return;
                }
                installing.addEventListener("statechange", () => {
                  events.push("statechange:" + installing.state);
                  publishProbe();
                  if (installing.state === "activated") {
                    resolve();
                  } else if (installing.state === "redundant") {
                    reject(new Error("replacement worker became redundant"));
                  }
                });
              }, { once: true });
            });
            await sw.register("worker-v2.js", { scope: "./" });
            await Promise.all([activated, controllerChanged]);
            publishProbe();
          })().catch(error => {
            globalThis.__serviceWorkerRuntimeEventsProbe = "error:" + String(error);
          });
        })()
        "#,
    )
    .expect("service worker runtime event probe should evaluate");

    let expected_v2_url = format!("{base_url}/app/worker-v2.js");
    let expected = format!(
        "updatefound:{expected_v2_url}:installing,statechange:installed,statechange:activating,controllerchange,statechange:activated|true|true|{expected_v2_url}"
    );
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerRuntimeEventsProbe)",
        &expected,
    )
    .await;
    server
        .await
        .expect("service worker runtime event script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_sync_register_dispatches_sync_event() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript; charset=utf-8",
        r#"
            self.addEventListener("install", event => {
              event.waitUntil(self.skipWaiting());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(clients.claim());
            });
            self.addEventListener("message", event => {
              if (event.data === "register-worker-sync") {
                event.waitUntil(self.registration.sync.register("worker-sync"));
              }
            });
            self.addEventListener("sync", event => {
              event.waitUntil((async () => {
                const tags = await self.registration.sync.getTags();
                const windows = await clients.matchAll({ includeUncontrolled: true });
                if (windows[0]) {
                  windows[0].postMessage(JSON.stringify({
                    type: event.type,
                    tag: event.tag,
                    lastChance: event.lastChance,
                    tags: tags.slice().sort().join("|")
                  }));
                }
              })());
            });
            "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__serviceWorkerSyncProbe = "pending";
          globalThis.__serviceWorkerSyncRegisterProbe = "pending";
          globalThis.__serviceWorkerSyncMessages = [];
          (async () => {
            const sw = navigator.serviceWorker;
            sw.onmessage = event => {
              globalThis.__serviceWorkerSyncMessages.push(event.data);
              globalThis.__serviceWorkerSyncProbe =
                JSON.stringify(globalThis.__serviceWorkerSyncMessages);
              if (globalThis.__serviceWorkerSyncMessages.length === 1) {
                globalThis.__serviceWorkerSyncRegistration.active.postMessage(
                  "register-worker-sync"
                );
              }
            };
            const registration = await sw.register("worker.js", { scope: "./" });
            await sw.ready;
            globalThis.__serviceWorkerSyncRegistration = registration;
            const tagsBefore = await registration.sync.getTags();
            const registerValue = await registration.sync.register("sync-tag");
            globalThis.__serviceWorkerSyncRegisterProbe = JSON.stringify({
              syncType: typeof registration.sync,
              registerType: typeof registration.sync.register,
              getTagsType: typeof registration.sync.getTags,
              tagsBeforeLength: tagsBefore.length,
              registerValue: String(registerValue)
            });
          })().catch(error => {
            globalThis.__serviceWorkerSyncProbe = "error:" + error.name + ":" + error.message;
          });
        })()
        "#,
    )
    .expect("service worker sync setup should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerSyncRegisterProbe)",
        r#"{"syncType":"object","registerType":"function","getTagsType":"function","tagsBeforeLength":0,"registerValue":"undefined"}"#,
    )
    .await;
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerSyncProbe)",
        r#"["{\"type\":\"sync\",\"tag\":\"sync-tag\",\"lastChance\":false,\"tags\":\"sync-tag\"}","{\"type\":\"sync\",\"tag\":\"worker-sync\",\"lastChance\":false,\"tags\":\"worker-sync\"}"]"#,
    )
    .await;

    server
        .await
        .expect("service worker sync script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_sync_register_respects_background_sync_permission() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript; charset=utf-8",
        r#"
            self.addEventListener("install", event => {
              event.waitUntil(self.skipWaiting());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(clients.claim());
            });
            "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );
    vm.set_permission_overrides(&[crate::protocol_types::PermissionOverrideRegistration {
        permission: serde_json::Value::String("background-sync".to_owned()),
        setting: "denied".to_owned(),
        origin: None,
        embedded_origin: None,
    }]);

    vm.eval(
        r#"
        (() => {
          globalThis.__serviceWorkerSyncPermissionProbe = "pending";
          (async () => {
            const permission = await navigator.permissions.query({
              name: "background-sync"
            });
            const registration = await navigator.serviceWorker.register("worker.js", {
              scope: "./"
            });
            await navigator.serviceWorker.ready;
            let registerError = null;
            try {
              await registration.sync.register("denied-sync");
            } catch (error) {
              registerError = {
                name: error && error.name,
                message: error && error.message,
                isDomException: error instanceof DOMException
              };
            }
            const tags = await registration.sync.getTags();
            globalThis.__serviceWorkerSyncPermissionProbe = JSON.stringify({
              permission: permission.state,
              registerError,
              tagsLength: tags.length
            });
          })().catch(error => {
            globalThis.__serviceWorkerSyncPermissionProbe =
              "error:" + error.name + ":" + error.message;
          });
        })()
        "#,
    )
    .expect("service worker sync permission probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerSyncPermissionProbe)",
        r#"{"permission":"denied","registerError":{"name":"NotAllowedError","message":"Background Sync permission has not been granted.","isDomException":true},"tagsLength":0}"#,
    )
    .await;

    server
        .await
        .expect("service worker sync permission script server should finish");
}
#[tokio::test]
async fn navigator_service_worker_periodic_sync_register_respects_permission() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript; charset=utf-8",
        r#"
            self.addEventListener("install", event => {
              event.waitUntil(self.skipWaiting());
            });
            self.addEventListener("activate", event => {
              event.waitUntil(clients.claim());
            });
            "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );
    vm.set_permission_overrides(&[crate::protocol_types::PermissionOverrideRegistration {
        permission: serde_json::Value::String("periodic-background-sync".to_owned()),
        setting: "denied".to_owned(),
        origin: None,
        embedded_origin: None,
    }]);

    vm.eval(
        r#"
        (() => {
          globalThis.__serviceWorkerPeriodicSyncPermissionProbe = "pending";
          (async () => {
            const permission = await navigator.permissions.query({
              name: "periodic-background-sync"
            });
            const registration = await navigator.serviceWorker.register("worker.js", {
              scope: "./"
            });
            await navigator.serviceWorker.ready;
            let registerError = null;
            try {
              await registration.periodicSync.register("denied-periodic", {
                minInterval: 60000
              });
            } catch (error) {
              registerError = {
                name: error && error.name,
                message: error && error.message,
                isDomException: error instanceof DOMException
              };
            }
            const tags = await registration.periodicSync.getTags();
            globalThis.__serviceWorkerPeriodicSyncPermissionProbe = JSON.stringify({
              permission: permission.state,
              registerError,
              tagsLength: tags.length
            });
          })().catch(error => {
            globalThis.__serviceWorkerPeriodicSyncPermissionProbe =
              "error:" + error.name + ":" + error.message;
          });
        })()
        "#,
    )
    .expect("service worker periodic sync permission probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerPeriodicSyncPermissionProbe)",
        r#"{"permission":"denied","registerError":{"name":"NotAllowedError","message":"Periodic Background Sync permission has not been granted.","isDomException":true},"tagsLength":0}"#,
    )
    .await;

    server
        .await
        .expect("service worker periodic sync permission script server should finish");
}

#[tokio::test]
async fn service_worker_registration_update_resolves_for_identical_script_and_validates_receiver() {
    let worker_body = r#"
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_body,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_body,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__swUpdateIdenticalDone = false;
          globalThis.__swUpdateIdenticalProbe = "pending";
          (async () => {
            const reg = await navigator.serviceWorker.register("worker.js", { scope: "./" });
            await navigator.serviceWorker.ready;
            let updateFoundCount = 0;
            reg.addEventListener("updatefound", () => {
              updateFoundCount += 1;
            });
            const updateFn = reg.update;
            const updated = await reg.update();
            let invalidReceiver = "resolved";
            let syncThrew = false;
            try {
              const p = updateFn.call({});
              try {
                await p;
              } catch (error) {
                invalidReceiver = error instanceof TypeError ? "TypeError" : String(error);
              }
            } catch (_error) {
              syncThrew = true;
            }
            globalThis.__swUpdateIdenticalProbe = JSON.stringify({
              type: typeof updateFn,
              name: updateFn && updateFn.name,
              length: updateFn && updateFn.length,
              sameRegistration: updated === reg,
              updateFoundCount,
              invalidReceiver,
              syncThrew
            });
          })().catch(error => {
            globalThis.__swUpdateIdenticalProbe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swUpdateIdenticalDone = true;
          });
        })()
        "#,
    )
    .expect("service worker update identical probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swUpdateIdenticalDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swUpdateIdenticalProbe)")
            .unwrap(),
        r#"{"type":"function","name":"update","length":0,"sameRegistration":true,"updateFoundCount":0,"invalidReceiver":"TypeError","syncThrew":false}"#
    );

    server
        .await
        .expect("service worker update identical server should receive both requests");
}

#[tokio::test]
async fn service_worker_registration_update_installs_changed_script_and_fires_updatefound() {
    let worker_v1 = r#"
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        self.addEventListener("message", event => {
          event.ports[0].postMessage("v1");
        });
    "#;
    let worker_v2 = r#"
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        self.addEventListener("message", event => {
          event.ports[0].postMessage("v2");
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_v1,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_v2,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__swUpdateChangedDone = false;
          globalThis.__swUpdateChangedProbe = "pending";
          const askWorker = worker => new Promise(resolve => {
            const channel = new MessageChannel();
            channel.port1.onmessage = event => resolve(event.data);
            worker.postMessage("ping", [channel.port2]);
          });
          (async () => {
            const reg = await navigator.serviceWorker.register("worker.js", { scope: "./" });
            const active = (await navigator.serviceWorker.ready).active;
            // Wait for the first worker's activate event and initial claim.
            if (active.state !== "activated") {
              await new Promise(resolve => active.addEventListener("statechange", () => {
                if (active.state === "activated") resolve();
              }));
            }
            const beforeVersion = await askWorker(active);
            let updateFoundCount = 0;
            const controllerChanged = new Promise(resolve => {
              navigator.serviceWorker.addEventListener("controllerchange", () => resolve(true), { once: true });
            });
            reg.addEventListener("updatefound", () => {
              updateFoundCount += 1;
            });
            const updated = await reg.update();
            await controllerChanged;
            const afterVersion = await askWorker(reg.active);
            globalThis.__swUpdateChangedProbe = JSON.stringify({
              beforeVersion,
              sameRegistration: updated === reg,
              updateFoundCount,
              afterVersion
            });
          })().catch(error => {
            globalThis.__swUpdateChangedProbe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swUpdateChangedDone = true;
          });
        })()
        "#,
    )
    .expect("service worker update changed probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swUpdateChangedDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swUpdateChangedProbe)")
            .unwrap(),
        r#"{"beforeVersion":"v1","sameRegistration":true,"updateFoundCount":1,"afterVersion":"v2"}"#
    );

    server
        .await
        .expect("service worker update changed server should finish");
}

#[tokio::test]
async fn service_worker_explicit_update_waits_for_the_install_job_and_refetches() {
    assert_service_worker_job_waits_for_install("registrationUnderTest.update()").await;
}

#[tokio::test]
async fn service_worker_late_register_waits_after_the_first_promise_resolves() {
    assert_service_worker_job_waits_for_install(
        r#"navigator.serviceWorker.register("worker.js", {updateViaCache: "none"})"#,
    )
    .await;
}

async fn assert_service_worker_job_waits_for_install(start_job: &str) {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript",
            r#"
            let releaseInstall;
            const installGate = new Promise(resolve => { releaseInstall = resolve; });
            self.addEventListener("install", event => event.waitUntil(installGate));
            self.addEventListener("message", () => releaseInstall());
            "#,
        ),
        ("/app/worker.js", "text/javascript", "self.version = 2;"),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(
        r#"navigator.serviceWorker.register("worker.js", {updateViaCache: "none"})
            .then(registration => { globalThis.registrationUnderTest = registration; });
            undefined"#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.registrationUnderTest?.installing?.state)",
        "installing",
    )
    .await;

    vm.eval(&format!(
        "globalThis.installJobResult = 'pending';
         {start_job}.then(
             result => installJobResult = String(result === registrationUnderTest),
             error => installJobResult = String(error)
         );
         undefined"
    ))
    .unwrap();
    assert_eq!(
        runtime
            .service_worker_runtime()
            .diagnostics_snapshot()
            .queued_register_job_count,
        1
    );
    assert_eq!(vm.eval("installJobResult").unwrap(), "pending");
    vm.eval("registrationUnderTest.installing.postMessage('release')")
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "installJobResult",
        "true",
    )
    .await;
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("the queued job should request the script again")
        .unwrap();
}

#[tokio::test]
async fn service_worker_queued_update_continues_after_an_install_failure() {
    let active_script = "self.version = 1;";
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/worker.js", "text/javascript", active_script),
        (
            "/app/worker.js",
            "text/javascript",
            r#"
            let rejectInstall;
            const installGate = new Promise((resolve, reject) => { rejectInstall = reject; });
            self.addEventListener("install", event => event.waitUntil(installGate));
            self.addEventListener("message", () => rejectInstall(new Error("install rejected")));
            "#,
        ),
        ("/app/worker.js", "text/javascript", active_script),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(
        r#"navigator.serviceWorker.register("worker.js", {updateViaCache: "none"})
            .then(registration => { globalThis.registrationUnderTest = registration; });
            undefined"#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.registrationUnderTest?.active?.state)",
        "activated",
    )
    .await;

    vm.eval(
        r#"
        const activeWorker = registrationUnderTest.active;
        registrationUnderTest.update().then(registration => {
            globalThis.failingWorker = registration.installing;
        });
        undefined
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.failingWorker?.state)",
        "installing",
    )
    .await;

    vm.eval(
        r#"
        globalThis.queuedUpdateResult = "pending";
        registrationUnderTest.update().then(
            result => queuedUpdateResult = String(result === registrationUnderTest),
            error => queuedUpdateResult = String(error)
        );
        undefined
        "#,
    )
    .unwrap();
    assert_eq!(
        runtime
            .service_worker_runtime()
            .diagnostics_snapshot()
            .queued_register_job_count,
        1
    );
    assert_eq!(vm.eval("queuedUpdateResult").unwrap(), "pending");
    vm.eval("failingWorker.postMessage('reject install')")
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "queuedUpdateResult",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify([registrationUnderTest.active === activeWorker, failingWorker.state, registrationUnderTest.installing])")
            .unwrap(),
        r#"[true,"redundant",null]"#,
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("the queued update should request the script after the install rejection")
        .unwrap();
}

#[tokio::test]
async fn service_worker_registration_update_rejects_on_script_error_and_after_unregister() {
    let worker_body = r#"
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            Vec::new(),
            worker_body,
        ),
        (
            "/app/worker.js",
            "text/plain",
            vec![("X-Content-Type-Options", "nosniff")],
            "not javascript",
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__swUpdateErrorDone = false;
          globalThis.__swUpdateErrorProbe = "pending";
          (async () => {
            const reg = await navigator.serviceWorker.register("worker.js", { scope: "./" });
            await navigator.serviceWorker.ready;
            if (typeof reg.update !== "function") {
              throw new Error("missing reg.update");
            }
            let scriptError = "resolved";
            try {
              await reg.update();
            } catch (error) {
              scriptError = (
                error instanceof TypeError
                && !(error instanceof DOMException)
                && !String(error.message).includes("is not a function")
              )
                ? "TypeError"
                : String(error && error.name) + ":" + String(error && error.message);
            }
            const activePreserved = reg.active !== null;
            const unregistered = await reg.unregister();
            let afterUnregister = "resolved";
            try {
              await reg.update();
            } catch (error) {
              afterUnregister = (
                error instanceof TypeError
                && !(error instanceof DOMException)
                && !String(error.message).includes("is not a function")
              )
                ? "TypeError"
                : String(error && error.name) + ":" + String(error && error.message);
            }
            const lookupAfter = await navigator.serviceWorker.getRegistration();
            globalThis.__swUpdateErrorProbe = JSON.stringify({
              scriptError,
              activePreserved,
              unregistered,
              afterUnregister,
              stillUnregistered: lookupAfter === undefined
            });
          })().catch(error => {
            globalThis.__swUpdateErrorProbe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swUpdateErrorDone = true;
          });
        })()
        "#,
    )
    .expect("service worker update error probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swUpdateErrorDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swUpdateErrorProbe)").unwrap(),
        r#"{"scriptError":"TypeError","activePreserved":true,"unregistered":true,"afterUnregister":"TypeError","stillUnregistered":true}"#
    );

    server
        .await
        .expect("service worker update error server should finish");
}

#[tokio::test]
async fn service_worker_registration_update_uses_receiver_realm_when_borrowed() {
    let worker_body = r#"
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/worker.js",
        "text/javascript; charset=utf-8",
        worker_body,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__swUpdateRealmDone = false;
          globalThis.__swUpdateRealmProbe = "pending";
          (async () => {
            const parentReg = await navigator.serviceWorker.register("worker.js", { scope: "./" });
            await navigator.serviceWorker.ready;
            const frame = document.createElement("iframe");
            document.body.appendChild(frame);
            const child = frame.contentWindow;
            const childReg = await child.navigator.serviceWorker.getRegistration();
            await parentReg.unregister();
            const promise = parentReg.update.call(childReg);
            const promiseInChildRealm =
              promise instanceof child.Promise && !(promise instanceof window.Promise);
            const errorInChildRealm = await promise.then(
              () => false,
              error => error instanceof child.TypeError && !(error instanceof window.TypeError)
            );
            globalThis.__swUpdateRealmProbe = JSON.stringify({
              promiseInChildRealm,
              errorInChildRealm
            });
          })().catch(error => {
            globalThis.__swUpdateRealmProbe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swUpdateRealmDone = true;
          });
        })()
        "#,
    )
    .expect("service worker update realm probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swUpdateRealmDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swUpdateRealmProbe)").unwrap(),
        r#"{"promiseInChildRealm":true,"errorInChildRealm":true}"#
    );

    server
        .await
        .expect("service worker update realm server should finish");
}

#[tokio::test]
async fn service_worker_register_after_queued_unregister_keeps_the_controlled_page() {
    assert_queued_reregistration_keeps_the_controlled_page(None).await;
}

#[tokio::test]
async fn service_worker_register_after_queued_unregister_survives_a_failed_update_install() {
    assert_queued_reregistration_keeps_the_controlled_page(Some(
        r#"
        self.addEventListener("install", event => {
            event.waitUntil(Promise.reject(new Error("reject update install")));
        });
        "#,
    ))
    .await;
}

async fn assert_queued_reregistration_keeps_the_controlled_page(
    update_script: Option<&'static str>,
) {
    let worker = r#"
        self.addEventListener("activate", event => event.waitUntil(clients.claim()));
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/worker.js", "text/javascript", worker),
        (
            "/app/worker.js",
            "text/javascript",
            update_script.unwrap_or(worker),
        ),
        ("/app/worker.js", "text/javascript", worker),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );

    vm.eval(
        r#"
        globalThis.registrationOrder = "pending";
        (async () => {
            const sw = navigator.serviceWorker;
            const claimed = new Promise(resolve => {
                sw.addEventListener("controllerchange", resolve, { once: true });
            });
            const options = { scope: "./", updateViaCache: "none" };
            const registration = await sw.register("worker.js", options);
            if (!sw.controller) await claimed;
            const controller = sw.controller;
            const order = [];
            // Queue all three calls before the test server can answer the update.
            const updating = registration.update().then(updated => {
                order.push("update");
                return updated;
            });
            const unregistering = registration.unregister().then(removed => {
                order.push("unregister");
                return removed;
            });
            const registering = sw.register("worker.js", options).then(registered => {
                order.push("register");
                return registered;
            });
            const [updated, removed, registered] =
                await Promise.all([updating, unregistering, registering]);
            registrationOrder = JSON.stringify({
                order, removed, updatedInPlace: updated === registration,
                replacementCreated: registered !== registration,
                keptController: controller !== null && sw.controller === controller
            });
        })().catch(error => { registrationOrder = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(registrationOrder !== 'pending')",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("registrationOrder").unwrap(),
        r#"{"order":["update","unregister","register"],"removed":true,"updatedInPlace":true,"replacementCreated":true,"keptController":true}"#
    );
    server.await.unwrap();
}

#[tokio::test]
async fn payment_manager_preserves_registration_identity_and_converts_before_updating() {
    let script = "self.oninstall = event => event.waitUntil(self.skipWaiting());";
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/worker.js", "text/javascript", script),
        ("/other/worker.js", "text/javascript", script),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(
        r#"
        globalThis.paymentResult = "pending";
        (async () => {
            const check = (ok, message) => { if (!ok) throw Error(message); };
            const rejects = async (promise, expected) => {
                check(promise instanceof Promise, "expected a promise");
                try { await promise; } catch (error) {
                    check(expected ? error === expected : error instanceof TypeError, "wrong error");
                    return;
                }
                throw Error("expected rejection");
            };
            const service = navigator.serviceWorker;
            const reg = await service.register("/app/worker.js");
            const manager = reg.paymentManager;
            check(manager instanceof PaymentManager && manager === reg.paymentManager, "manager");
            check(manager.userHint === "", "initial hint");
            manager.userHint = { toString: () => "card\ud800" };
            const ready = await service.ready;
            check(ready.paymentManager === manager, "ready");
            check((await service.getRegistration()).paymentManager.userHint === "card\ud800", "hint");
            const marker = Error("conversion");
            try {
                manager.userHint = { toString() { throw marker; } };
                throw Error("setter accepted invalid hint");
            } catch (e) { check(e === marker && manager.userHint === "card\ud800", "setter"); }
            const delegate = PaymentManager.prototype.enableDelegations;
            let read = false;
            const items = { *[Symbol.iterator]() { read = true; yield "payerName"; } };
            await rejects(delegate.call({}, items));
            check(!read, "receiver before iteration");
            await rejects(delegate.call(manager));
            await rejects(manager.enableDelegations(["payerName", "payername"]));
            await rejects(manager.enableDelegations({ *[Symbol.iterator]() { throw marker; } }), marker);
            check((await manager.enableDelegations(items)) === undefined && read, "iterable");
            await manager.enableDelegations(["shippingAddress", "payerEmail", "payerPhone"]);
            await manager.enableDelegations([]);
            const other = await service.register("/other/worker.js");
            check(other.paymentManager !== manager && other.paymentManager.userHint === "", "isolation");
            return "ok";
        })().then(result => paymentResult = result, error => paymentResult = String(error));
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(paymentResult !== 'pending')",
        "true",
    )
    .await;
    assert_eq!(vm.eval("paymentResult").unwrap(), "ok");
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_registration_update_uses_the_original_registration_after_scope_reuse() {
    let worker = "self.oninstall = event => event.waitUntil(self.skipWaiting());";
    let updated_worker =
        "self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));";
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/old-worker.js", "text/javascript", worker),
        ("/app/new-worker.js", "text/javascript", worker),
        ("/app/new-worker.js", "text/javascript", updated_worker),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/page.html"),
        &loader,
    );

    vm.eval(
        r#"
        globalThis.scopeReuse = "pending";
        globalThis.updateReplacement = "pending";
        globalThis.oldUpdateFound = 0;
        globalThis.newUpdateFound = 0;
        (async () => {
            const sw = navigator.serviceWorker;
            const waitForActivation = registration => {
                const worker = registration.installing || registration.waiting || registration.active;
                if (worker.state === "activated") return;
                return new Promise(resolve => {
                    worker.addEventListener("statechange", () => {
                        if (worker.state === "activated") resolve();
                    });
                });
            };
            const outcome = registration => registration.update().then(
                () => "resolved",
                error => error instanceof DOMException ? error.name : error.constructor.name
            );
            const original = await sw.register("/app/old-worker.js");
            await waitForActivation(original);
            original.addEventListener("updatefound", () => { oldUpdateFound++; });
            const removed = await original.unregister();
            const afterClear = await outcome(original);
            globalThis.replacement = await sw.register("/app/new-worker.js");
            await waitForActivation(replacement);
            replacement.addEventListener("updatefound", () => { newUpdateFound++; });
            const fromLookup = await sw.getRegistration("/app/page.html");
            scopeReuse = JSON.stringify({
                removed, afterClear, afterReplacement: await outcome(original),
                sameObject: original === replacement, lookupReusesObject: fromLookup === replacement,
                oldActive: original.active !== null
            });
        })().catch(error => { scopeReuse = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(scopeReuse !== 'pending')",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("scopeReuse").unwrap(),
        r#"{"removed":true,"afterClear":"InvalidStateError","afterReplacement":"InvalidStateError","sameObject":false,"lookupReusesObject":true,"oldActive":false}"#
    );
    vm.eval(
        r#"
        const updateFound = new Promise(resolve => {
            replacement.addEventListener("updatefound", resolve, {once: true});
        });
        replacement.update().then(
            async updated => {
                await updateFound;
                updateReplacement = JSON.stringify({
                    sameRegistration: updated === replacement,
                    oldUpdateFound, newUpdateFound
                });
            },
            error => { updateReplacement = String(error); }
        );
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(updateReplacement !== 'pending')",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("updateReplacement").unwrap(),
        r#"{"sameRegistration":true,"oldUpdateFound":0,"newUpdateFound":1}"#
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_registration_update_rejects_a_receiver_from_a_navigated_iframe() {
    let worker = "self.oninstall = event => event.waitUntil(self.skipWaiting());";
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/before.html",
            "text/html",
            "<!doctype html><title>First document</title>",
        ),
        ("/app/worker.js", "text/javascript", worker),
        (
            "/after.html",
            "text/html",
            "<!doctype html><title>Replacement document</title>",
        ),
        ("/app/worker.js", "text/javascript", worker),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/page.html"),
        &loader,
    );

    vm.eval(
        r#"
        globalThis.staleUpdate = "pending";
        globalThis.currentUpdate = "pending";
        (async () => {
            const frame = document.createElement("iframe");
            const navigate = (path, title) => new Promise(resolve => {
                const onLoad = () => {
                    if (frame.contentDocument?.title === title) {
                        frame.removeEventListener("load", onLoad);
                        resolve();
                    }
                };
                frame.addEventListener("load", onLoad);
                frame.src = path;
            });
            const firstLoad = navigate("/before.html", "First document");
            document.body.appendChild(frame);
            await firstLoad;
            const firstDocument = frame.contentDocument;
            const OldDOMException = frame.contentWindow.DOMException;
            const oldRegistration = await frame.contentWindow.navigator.serviceWorker.register(
                "/app/worker.js", { updateViaCache: "none" }
            );
            await navigate("/after.html", "Replacement document");
            globalThis.currentRegistration =
                await frame.contentWindow.navigator.serviceWorker.getRegistration("/app/page.html");
            const stalePromise = oldRegistration.update();
            const outcome = await stalePromise.then(
                () => "resolved",
                error => error instanceof OldDOMException ? error.name : error.constructor.name
            );
            staleUpdate = JSON.stringify({
                outcome,
                callerPromise: stalePromise instanceof Promise,
                navigated: frame.contentDocument !== firstDocument,
                freshWrapper: currentRegistration !== oldRegistration
            });
        })().catch(error => { staleUpdate = String(error); });
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(staleUpdate !== 'pending')",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("staleUpdate").unwrap(),
        r#"{"outcome":"InvalidStateError","callerPromise":true,"navigated":true,"freshWrapper":true}"#
    );
    vm.eval(
        r#"
        currentRegistration.update().then(
            updated => { currentUpdate = String(updated === currentRegistration); },
            error => { currentUpdate = String(error); }
        );
        "#,
    )
    .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(currentUpdate !== 'pending')",
        "true",
    )
    .await;
    assert_eq!(vm.eval("currentUpdate").unwrap(), "true");
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_global_scope_registration_update_rejects_while_installing_and_updates_when_active()
 {
    let worker_v1 = r#"
        let installUpdateOutcome = "not-run";
        self.addEventListener("install", event => {
          event.waitUntil(
            Promise.resolve().then(() => {
              if (typeof self.registration.update !== "function") {
                throw new Error("missing self.registration.update");
              }
              return self.registration.update();
            }).then(
              () => { installUpdateOutcome = "resolved"; },
              error => {
                installUpdateOutcome = (
                  error instanceof DOMException
                  && error.name === "InvalidStateError"
                  && String(error.message).includes("installing")
                )
                  ? "InvalidStateError"
                  : String(error && error.name) + ":" + String(error && error.message);
              }
            ).then(() => self.skipWaiting())
          );
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        self.addEventListener("message", event => {
          if (event.data === "update") {
            Promise.resolve().then(() => self.registration.update()).then(
              updated => event.ports[0].postMessage(JSON.stringify({
                installUpdateOutcome,
                sameRegistration: updated === self.registration,
                outcome: "resolved"
              })),
              error => event.ports[0].postMessage(JSON.stringify({
                installUpdateOutcome,
                outcome: "rejected:" + (error && error.name) + ":" + (error && error.message)
              }))
            );
          }
        });
    "#;
    let worker_v2 = r#"
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        self.addEventListener("message", event => {
          event.ports[0].postMessage("v2");
        });
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_v1,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_v2,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__swWorkerSelfUpdateDone = false;
          globalThis.__swWorkerSelfUpdateProbe = "pending";
          const askWorker = (worker, payload) => new Promise(resolve => {
            const channel = new MessageChannel();
            channel.port1.onmessage = event => resolve(event.data);
            worker.postMessage(payload, [channel.port2]);
          });
          (async () => {
            const initiallyClaimed = new Promise(resolve => {
              navigator.serviceWorker.addEventListener("controllerchange", resolve, { once: true });
            });
            const reg = await navigator.serviceWorker.register("worker.js", { scope: "./" });
            await navigator.serviceWorker.ready;
            await initiallyClaimed;
            const controllerChanged = new Promise(resolve => {
              navigator.serviceWorker.addEventListener("controllerchange", () => resolve(true), { once: true });
            });
            const workerReply = JSON.parse(await askWorker(reg.active, "update"));
            if (workerReply.outcome !== "resolved") {
              globalThis.__swWorkerSelfUpdateProbe = JSON.stringify(workerReply);
              return;
            }
            await controllerChanged;
            const afterVersion = await askWorker(reg.active, "ping");
            globalThis.__swWorkerSelfUpdateProbe = JSON.stringify({
              installUpdateOutcome: workerReply.installUpdateOutcome,
              sameRegistration: workerReply.sameRegistration,
              outcome: workerReply.outcome,
              afterVersion
            });
          })().catch(error => {
            globalThis.__swWorkerSelfUpdateProbe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swWorkerSelfUpdateDone = true;
          });
        })()
        "#,
    )
    .expect("service worker self update probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swWorkerSelfUpdateDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swWorkerSelfUpdateProbe)")
            .unwrap(),
        r#"{"installUpdateOutcome":"InvalidStateError","sameRegistration":true,"outcome":"resolved","afterVersion":"v2"}"#
    );

    server
        .await
        .expect("service worker self update server should finish");
}

#[tokio::test]
async fn service_worker_global_scope_top_level_update_succeeds_after_worker_restart() {
    let worker_v1 = r#"
        const topLevelUpdatePromise = self.registration.update().then(
          updated => ({
            outcome: "resolved",
            sameRegistration: updated === self.registration
          }),
          error => ({
            outcome: "rejected",
            name: error && error.name,
            message: String(error && error.message)
          })
        );
        self.addEventListener("install", event => {
          event.waitUntil(self.skipWaiting());
        });
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        self.addEventListener("message", event => {
          event.waitUntil(
            topLevelUpdatePromise.then(result => {
              event.ports[0].postMessage(JSON.stringify({
                version: "v1",
                topLevelUpdate: result
              }));
            })
          );
        });
    "#;
    let worker_v2 = r#"
        self.addEventListener("activate", event => {
          event.waitUntil(clients.claim());
        });
        self.addEventListener("message", event => {
          if (event.data === "activate") {
            event.waitUntil(self.skipWaiting());
            return;
          }
          event.ports[0].postMessage(JSON.stringify({ version: "v2" }));
        });
    "#;
    // Restart runs the installed script from the resource map. The update
    // check fetches v2 and supplies it directly to the replacement worker.
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_v1,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            worker_v2,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
        (() => {
          globalThis.__swRestartStep1Done = false;
          globalThis.__swRestartStep1Probe = "pending";
          globalThis.__swRestartAskWorker = worker => new Promise(resolve => {
            const channel = new MessageChannel();
            channel.port1.onmessage = event => resolve(JSON.parse(event.data));
            worker.postMessage("status", [channel.port2]);
          });
          (async () => {
            const initiallyClaimed = new Promise(resolve => {
              navigator.serviceWorker.addEventListener("controllerchange", resolve, { once: true });
            });
            const reg = await navigator.serviceWorker.register("worker.js", { scope: "./" });
            await navigator.serviceWorker.ready;
            await initiallyClaimed;
            // A claim can precede the durable activation. Stop v1 only
            // once a restart will read its installed script.
            const active = reg.active;
            if (active.state !== "activated") {
              await new Promise(resolve => active.addEventListener("statechange", () => {
                if (active.state === "activated") resolve();
              }));
            }
            globalThis.__swRestartReg = reg;
            const initialReply = await globalThis.__swRestartAskWorker(reg.active);
            globalThis.__swRestartStep1Probe = JSON.stringify({
              version: initialReply.version,
              outcome: initialReply.topLevelUpdate.outcome,
              name: initialReply.topLevelUpdate.name,
              mentionsInstalling: String(initialReply.topLevelUpdate.message).includes("installing")
            });
          })().catch(error => {
            globalThis.__swRestartStep1Probe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swRestartStep1Done = true;
          });
        })()
        "#,
    )
    .expect("step 1 probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swRestartStep1Done)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swRestartStep1Probe)").unwrap(),
        r#"{"version":"v1","outcome":"rejected","name":"InvalidStateError","mentionsInstalling":true}"#
    );

    // Stop the active worker so the next message restarts it while already installed.
    browser_context_runtime
        .service_worker_runtime()
        .stop_all_running_hosts_for_test();

    vm.eval(
        r#"
        (() => {
          globalThis.__swRestartStep2Done = false;
          globalThis.__swRestartStep2Probe = "pending";
          (async () => {
            const reg = globalThis.__swRestartReg;
            const controllerChanged = new Promise(resolve => {
              navigator.serviceWorker.addEventListener("controllerchange", () => resolve(true), { once: true });
            });
            const updateFound = new Promise(resolve => {
              reg.addEventListener("updatefound", resolve, { once: true });
            });
            const restartedReply = await globalThis.__swRestartAskWorker(reg.active);
            if (restartedReply.topLevelUpdate.outcome !== "resolved") {
              throw new Error(JSON.stringify(restartedReply.topLevelUpdate));
            }
            // Activation can retire v1, so request it after v1 reports the update result.
            await updateFound;
            const replacement = reg.waiting || reg.installing;
            if (replacement.state !== "installed") {
              await new Promise(resolve => replacement.addEventListener("statechange", () => {
                if (replacement.state === "installed") resolve();
              }));
            }
            replacement.postMessage("activate");
            await controllerChanged;
            const updatedReply = await globalThis.__swRestartAskWorker(reg.active);
            globalThis.__swRestartStep2Probe = JSON.stringify({
              restartedVersion: restartedReply.version,
              topLevelOutcome: restartedReply.topLevelUpdate.outcome,
              topLevelSameRegistration: restartedReply.topLevelUpdate.sameRegistration,
              afterVersion: updatedReply.version
            });
          })().catch(error => {
            globalThis.__swRestartStep2Probe =
              "error:" + (error && error.name) + ":" + (error && error.message);
          }).finally(() => {
            globalThis.__swRestartStep2Done = true;
          });
        })()
        "#,
    )
    .expect("step 2 probe should evaluate");

    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__swRestartStep2Done)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__swRestartStep2Probe)").unwrap(),
        r#"{"restartedVersion":"v1","topLevelOutcome":"resolved","topLevelSameRegistration":true,"afterVersion":"v2"}"#
    );

    server
        .await
        .expect("service worker restart update server should finish");
}

#[tokio::test]
async fn navigator_service_worker_register_validates_urls_and_refreshes_cached_workers() {
    let worker_body = "self.addEventListener('install', () => {});";
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            vec![("Cache-Control", "no-store")],
            worker_body,
        ),
        (
            "/app/worker.js",
            "text/javascript; charset=utf-8",
            vec![("Cache-Control", "no-store")],
            worker_body,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            &format!("{base_url}/app/page.html"),
            &loader,
        );

    vm.eval(
        r#"
            (() => {
              globalThis.__serviceWorkerRegistrationUrlProbe = "pending";
              (async () => {
                const sw = navigator.serviceWorker;
                const rejection = async (script, options) => {
                  try {
                    await sw.register(script, options);
                    return "resolved";
                  } catch (error) {
                    return [
                      error && error.name,
                      error instanceof TypeError,
                      error instanceof DOMException
                    ].join("|");
                  }
                };
                for (const [script, scope] of [
                  ["worker%2f.js", "./scope/"],
                  ["worker%5C.js", "./scope/"],
                  ["data:text/javascript,", "./scope/"],
                  ["ftp://localhost/worker.js", "./scope/"],
                  ["worker.js", "data:text/html,"],
                  ["worker.js", "./scope%2F/"],
                  ["worker.js", "./scope%5c/"],
                ]) {
                  const result = await rejection(script, {scope});
                  if (result !== "TypeError|true|false") {
                    throw new Error(`${script} ${scope} rejected with ${result}`);
                  }
                }

                const newest = registration =>
                  registration.installing || registration.waiting || registration.active;
                const first = await sw.register("././worker.js", { scope: "./scope/" });
                const firstScriptURL = newest(first) && newest(first).scriptURL;
                const unregistered = await first.unregister();
                const second = await sw.register("../app/worker.js", { scope: "./scope/" });
                const secondScriptURL = newest(second) && newest(second).scriptURL;
                // Clear Registration updates worker slots in later tasks.
                const cleared =
                  first.installing === null && first.waiting === null && first.active === null;

                globalThis.__serviceWorkerRegistrationUrlProbe = JSON.stringify({
                  firstScriptURL,
                  unregistered,
                  cleared,
                  secondScriptURL
                });
              })().catch((error) => {
                globalThis.__serviceWorkerRegistrationUrlProbe =
                  "error:" + String(error && error.message);
              });
            })()
            "#,
    )
    .expect("service worker registration URL probe should evaluate");

    let expected = format!(
        r#"{{"firstScriptURL":"{base_url}/app/worker.js","unregistered":true,"cleared":true,"secondScriptURL":"{base_url}/app/worker.js"}}"#
    );
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &browser_context_runtime,
        &loader,
        "String(globalThis.__serviceWorkerRegistrationUrlProbe)",
        &expected,
    )
    .await;

    server
        .await
        .expect("service worker registration URL server should finish");
}

#[tokio::test]
async fn navigator_service_worker_update_reuses_failed_import_responses() {
    const MAIN: &str = "importScripts('a.js', 'z.js');";
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/workers/sw.js", "text/javascript", MAIN),
        ("/app/workers/a.js", "text/javascript", "// a"),
        ("/app/workers/z.js", "text/javascript", "// z1"),
        ("/app/workers/sw.js", "text/javascript", MAIN),
        ("/app/workers/a.js", "text/html", "missing import"),
        ("/app/workers/z.js", "text/javascript", "// z2"),
        (
            "/app/workers/sw.js",
            "text/javascript",
            "importScripts('z.js');",
        ),
        ("/app/workers/z.js", "text/javascript", "// z3"),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__updateImports = 'pending';
      (async () => {
        const activated = async r => {
          const w = r.installing || r.waiting || r.active;
          if (w.state !== 'activated') await new Promise(resolve => w.addEventListener('statechange', () => {
            if (w.state === 'activated') resolve();
          }));
        };
        const r = await navigator.serviceWorker.register('workers/sw.js', {scope:'workers/'});
        await activated(r);
        const before = r.active;
        let found = 0;
        r.addEventListener('updatefound', () => found++);
        let error = 'success';
        try { await r.update(); } catch(e) { error = e.name; }
        const failed = error === 'TypeError' && found === 0 && r.active === before && r.installing === null;
        const updated = await r.update();
        await activated(r);
        globalThis.__updateImports = [failed, updated === r, r.active !== before, found].join('|');
        await r.unregister();
      })().catch(e => globalThis.__updateImports = 'error:' + e);
    "#).expect("update import response probe");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__updateImports)",
        "true|true|true|1",
    )
    .await;
    server
        .await
        .expect("update import server should not refetch failed responses");
}

#[tokio::test]
async fn navigator_service_worker_update_discards_prefetched_but_unused_imports_after_install() {
    const MAIN: &str = r#"
      importScripts('flag.js');
      if (!self.skipOld) importScripts('unused.js');
      onmessage = e => {
        try { importScripts('unused.js'); e.ports[0].postMessage('success'); }
        catch(error) { e.ports[0].postMessage(error.name); }
      };
    "#;
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/workers/sw.js", "text/javascript", MAIN),
        (
            "/app/workers/flag.js",
            "text/javascript",
            "self.skipOld = false;",
        ),
        ("/app/workers/unused.js", "text/javascript", "// unused"),
        ("/app/workers/sw.js", "text/javascript", MAIN),
        (
            "/app/workers/flag.js",
            "text/javascript",
            "self.skipOld = true;",
        ),
        ("/app/workers/unused.js", "text/javascript", "// unused"),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__unusedUpdateImport = 'pending';
      (async () => {
        const activated = async r => {
          const w = r.installing || r.waiting || r.active;
          if (w.state !== 'activated') await new Promise(resolve => w.addEventListener('statechange', () => {
            if (w.state === 'activated') resolve();
          }));
        };
        const r = await navigator.serviceWorker.register('workers/sw.js', {scope:'workers/'});
        await activated(r);
        await r.update(); await activated(r);
        const value = await new Promise(resolve => {
          const c = new MessageChannel();
          c.port1.onmessage = e => { c.port1.close(); resolve(e.data); };
          r.active.postMessage('probe', [c.port2]);
        });
        globalThis.__unusedUpdateImport = value;
        await r.unregister();
      })().catch(e => globalThis.__unusedUpdateImport = 'error:' + e);
    "#).expect("unused update import probe");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__unusedUpdateImport)",
        "NetworkError",
    )
    .await;
    server
        .await
        .expect("prefetched imports should not be fetched again");
}

#[tokio::test]
async fn navigator_service_worker_update_in_worker_preserves_events_and_install_rejection() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/workers/sw.js", "text/javascript", r#"
          const original = registration;
          const seen = [];
          let installError;
          original.addEventListener('updatefound', () => seen.push('before'));
          original.onupdatefound = function(e) {
            seen.push([this === original, e.target === original, e.currentTarget === original,
              e instanceof Event, e.isTrusted, e.bubbles, e.cancelable].join(':'));
          };
          original.addEventListener('updatefound', () => seen.push('after'));
          oninstall = e => e.waitUntil(original.update().then(
            () => installError = 'success', e => installError = e.name));
          onactivate = () => seen.push('activate');
          onmessage = e => {
            if (e.data === 'sample') e.ports[0].postMessage(seen.join(',') + '|' + installError);
            else e.waitUntil(original.update().then(r => e.ports[0].postMessage([
              r === original, r.installing?.state, seen.filter(event => event === 'before').length
            ].join(':'))));
          };
          Object.defineProperty(self, 'registration', {get(){throw new Error('public registration read');}});
        "#),
        ("/app/workers/sw.js", "text/javascript", "// updated"),
    ]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(
        r#"
      globalThis.__workerUpdate = 'pending';
      (async () => {
        const r = await navigator.serviceWorker.register('workers/sw.js', {scope:'workers/'});
        const w = r.installing;
        await new Promise(resolve => w.addEventListener('statechange', () => {
          if (w.state === 'activated') resolve();
        }));
        const message = data => new Promise(resolve => {
          const c = new MessageChannel();
          c.port1.onmessage = e => { c.port1.close(); resolve(e.data); };
          w.postMessage(data, [c.port2]);
        });
        const first = await message('sample');
        const same = await message('update');
        globalThis.__workerUpdate = first + '|' + same;
        await r.unregister();
      })().catch(e => globalThis.__workerUpdate = 'error:' + e);
    "#,
    )
    .expect("worker update probe");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__workerUpdate)",
        "before,true:true:true:true:true:false:false,after,activate|InvalidStateError|true:installing:1",
    )
    .await;
    server.await.expect("worker update server");
}

#[tokio::test]
async fn service_worker_objects_respect_the_receiver_window_lifetime() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/empty.js",
            "text/javascript",
            "// empty service worker",
        ),
        ("/app/before.html", "text/html", "<!doctype html>Before"),
        ("/app/after.html", "text/html", "<!doctype html>After"),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/root.html"),
        &loader,
    );
    vm.eval(r#"
        globalThis.registrationLifetimeResult = '';
        (async () => {
            const container = navigator.serviceWorker;
            const registration = await container.register('empty.js', { scope: './controlled/' });
            const worker = registration.installing || registration.waiting || registration.active;
            if (worker.state !== 'activated') await new Promise(resolve => {
                worker.addEventListener('statechange', () => {
                    if (worker.state === 'activated') resolve();
                });
            });
            const clientURL = new URL('controlled/client.html', location.href).href;
            const frame = document.createElement('iframe');
            const load = url => new Promise(resolve => {
                frame.onload = resolve;
                frame.src = url;
                if (!frame.isConnected) document.body.appendChild(frame);
            });
            await load('before.html');
            const old = await frame.contentWindow.navigator.serviceWorker.getRegistration(clientURL);
            await load('after.html');
            const current = await frame.contentWindow.navigator.serviceWorker.getRegistration(clientURL);
            const updateErrors = [];
            const messageErrors = [];
            const settledUnregisters = [];
            const { update, unregister } = ServiceWorkerRegistration.prototype;
            async function useRetiredRegistration(receiver) {
                updateErrors.push(await update.call(receiver).then(() => 'resolved', error => error.name));
                unregister.call(receiver).then(
                    value => settledUnregisters.push(value),
                    error => settledUnregisters.push(error.name));
                try {
                    receiver.active.postMessage('retired');
                    messageErrors.push('returned');
                } catch (error) {
                    messageErrors.push(error.name);
                }
            }
            await useRetiredRegistration(old);
            frame.remove();
            await useRetiredRegistration(current);
            const found = await container.getRegistration(clientURL);
            const removed = await registration.unregister();
            registrationLifetimeResult = JSON.stringify({
                updateErrors, messageErrors, settledUnregisters, differentWindows: old !== current,
                found: found === registration, removed
            });
        })().catch(error => { registrationLifetimeResult = 'error:' + error; });
    "#).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(registrationLifetimeResult !== '')",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("registrationLifetimeResult").unwrap(),
        r#"{"updateErrors":["InvalidStateError","InvalidStateError"],"messageErrors":["InvalidStateError","InvalidStateError"],"settledUnregisters":[],"differentWindows":true,"found":true,"removed":true}"#
    );
    server.await.unwrap();
}

#[tokio::test]
async fn navigator_service_worker_unregister_keeps_old_clients_and_clears_old_objects_in_tasks() {
    let worker = r#"
        self.addEventListener('fetch', event => {
          const isClient = new URL(event.request.url).pathname.endsWith('/client.html');
          event.respondWith(new Response(isClient
            ? "<script>parent.postMessage('controlled-ready', '*')</script>"
            : 'controlled-fetch',
            {headers: {'Content-Type': isClient ? 'text/html' : 'text/plain'}}));
        });
    "#;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for (path, status, content_type, body) in [
            ("/controlled/sw.js", "200 OK", "text/javascript", worker),
            (
                "/controlled/invalid.js",
                "404 Not Found",
                "text/html",
                "not found",
            ),
            ("/controlled/sw.js", "200 OK", "text/javascript", worker),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_storage_bucket_partition_request_head(&mut stream)
                .await
                .unwrap();
            assert_eq!(
                request.lines().next().unwrap(),
                format!("GET {path} HTTP/1.1")
            );
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(include_str!("../../../service_worker_unregister.js"))
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(unregisteredReplacementProbe.phase === 'error' || \
         (unregisteredReplacementProbe.phase === 'registered' && \
          unregisteredReplacementProbe.oldRegistration.active === null && \
          unregisteredReplacementProbe.events.length === 2))",
        "true",
    )
    .await;
    let observed = vm.eval(r#"
        JSON.stringify({
          error: unregisteredReplacementProbe.error || null,
          flags: Object.values(unregisteredReplacementProbe.result),
          events: unregisteredReplacementProbe.events,
          oldSlotsCleared: unregisteredReplacementProbe.oldRegistration.installing === null &&
            unregisteredReplacementProbe.oldRegistration.waiting === null &&
            unregisteredReplacementProbe.oldRegistration.active === null,
          oldWorkerState: unregisteredReplacementProbe.oldWorker.state,
          replacementActivated: unregisteredReplacementProbe.replacement.active.state === 'activated'
        })
    "#).unwrap();
    assert_eq!(
        observed,
        r#"{"error":null,"flags":[true,true,true,true,true,true,true,true,true,true,true,true,true,true,true,true],"events":["event:true","microtask:true"],"oldSlotsCleared":true,"oldWorkerState":"redundant","replacementActivated":true}"#
    );
    server
        .await
        .expect("both registrations must fetch a worker script");
}

#[tokio::test]
async fn navigator_service_worker_module_bootstrap_claim_rejects_and_activation_claim_completes() {
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![(
        "/app/claim-bootstrap.js",
        "text/javascript; charset=utf-8",
        Vec::new(),
        r#"
        const startupClaim = clients.claim().then(
          () => "resolved", error => error.name
        );
        self.addEventListener("activate", event => {
          event.waitUntil(startupClaim.then(() => clients.claim()));
        });
        self.addEventListener("message", event => {
          event.waitUntil(startupClaim.then(result => event.ports[0].postMessage(result)));
        });
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__claimBootstrapProbe = "pending";
      (async () => {
        await navigator.serviceWorker.register("claim-bootstrap.js", { scope: "./", type: "module" });
        const registration = await navigator.serviceWorker.ready;
        const worker = registration.active;
        if (worker.state !== "activated") {
          await new Promise(resolve => worker.addEventListener("statechange", () => {
            if (worker.state === "activated") resolve();
          }));
        }
        const channel = new MessageChannel();
        const result = new Promise(resolve => channel.port1.onmessage = event => resolve(event.data));
        worker.postMessage("startup-claim", [channel.port2]);
        globalThis.__claimBootstrapProbe = (await result) + ":" + worker.state + ":" + String(navigator.serviceWorker.controller !== null);
        channel.port1.close();
      })().catch(error => {
        globalThis.__claimBootstrapProbe = "error:" + error.name + ":" + error.message;
      });
    "#).expect("module claim bootstrap probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__claimBootstrapProbe)",
        "InvalidStateError:activated:true",
    )
    .await;
    server
        .await
        .expect("module worker script should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_module_bootstrap_skip_waiting_completes_install() {
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![(
        "/app/skip-bootstrap.js",
        "text/javascript; charset=utf-8",
        Vec::new(),
        r#"
        const startupSkip = skipWaiting().then(value => String(value));
        self.addEventListener("install", event => event.waitUntil(startupSkip));
        self.addEventListener("activate", event => event.waitUntil(clients.claim()));
        self.addEventListener("message", event => {
          event.waitUntil(startupSkip.then(value => event.ports[0].postMessage(value)));
        });
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__skipBootstrap = "pending";
      (async () => {
        const sw = navigator.serviceWorker;
        await sw.register("skip-bootstrap.js", { scope: "./", type: "module" });
        const registration = await __moliTestActivatedServiceWorker(sw);
        const channel = new MessageChannel();
        const result = new Promise(resolve => channel.port1.onmessage = event => resolve(event.data));
        registration.active.postMessage("startup", [channel.port2]);
        globalThis.__skipBootstrap = (await result) + ":" + registration.active.state + ":" + String(sw.controller !== null);
        channel.port1.close();
      })().catch(error => {
        globalThis.__skipBootstrap = "error:" + error.name + ":" + error.message;
      });
    "#).expect("module startup skipWaiting probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__skipBootstrap)",
        "undefined:activated:true",
    )
    .await;
    server
        .await
        .expect("module worker script should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_skip_waiting_resolves_after_activate_dispatch() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/initial.js",
            "text/javascript; charset=utf-8",
            r#"
            self.addEventListener("activate", event => event.waitUntil(clients.claim()));
            "#,
        ),
        (
            "/app/waiting.js",
            "text/javascript; charset=utf-8",
            r#"
            let sawActivate = false;
            self.addEventListener("activate", () => { sawActivate = true; });
            self.addEventListener("message", event => {
                event.waitUntil(skipWaiting().then(result => {
                    event.ports[0].postMessage([
                        typeof result, sawActivate,
                        self.registration.active && self.registration.active.state
                    ].join(":"));
                }));
            });
            "#,
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__skipWaitingDone = false;
      (async () => {
        const sw = navigator.serviceWorker;
        await sw.register("initial.js", { scope: "./" });
        await __moliTestActivatedServiceWorker(sw);
        if (!sw.controller) {
          await new Promise(resolve => sw.addEventListener("controllerchange", resolve, { once: true }));
        }
        const registration = await sw.register("waiting.js", { scope: "./" });
        const worker = registration.installing || registration.waiting;
        if (worker.state !== "installed") {
          await new Promise(resolve => worker.addEventListener("statechange", () => {
            if (worker.state === "installed") resolve();
          }));
        }
        const channel = new MessageChannel();
        const result = new Promise(resolve => channel.port1.onmessage = event => resolve(event.data));
        worker.postMessage("skip", [channel.port2]);
        globalThis.__skipWaitingResult = await result;
        channel.port1.close();
      })().catch(error => {
        globalThis.__skipWaitingResult = "error:" + error.name + ":" + error.message;
      }).finally(() => { globalThis.__skipWaitingDone = true; });
    "#).expect("installed worker skipWaiting probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__skipWaitingDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__skipWaitingResult)").unwrap(),
        "undefined:true:activating"
    );
    server.await.expect("both worker scripts should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_global_registration_starts_with_empty_installing_slot() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/bootstrap.js",
        "text/javascript; charset=utf-8",
        r#"
        const initial = [registration.installing, registration.waiting, registration.active]
          .map(worker => worker === null).join(":");
        self.addEventListener("message", event => event.ports[0].postMessage(initial));
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__registrationBootstrapDone = false;
      (async () => {
        const sw = navigator.serviceWorker;
        await sw.register("bootstrap.js", { scope: "./" });
        const registration = await __moliTestActivatedServiceWorker(sw);
        const channel = new MessageChannel();
        const result = new Promise(resolve => channel.port1.onmessage = event => resolve(event.data));
        registration.active.postMessage("initial", [channel.port2]);
        globalThis.__registrationBootstrap = await result;
        channel.port1.close();
      })().catch(error => {
        globalThis.__registrationBootstrap = "error:" + error.name + ":" + error.message;
      }).finally(() => { globalThis.__registrationBootstrapDone = true; });
    "#).expect("worker registration bootstrap probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__registrationBootstrapDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__registrationBootstrap)")
            .unwrap(),
        "true:true:true"
    );
    server.await.expect("worker script should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_global_worker_objects_keep_identity_and_statechange_order() {
    let (base_url, server) = spawn_service_worker_response_server(vec![(
        "/app/lifecycle.js",
        "text/javascript; charset=utf-8",
        r#"
        const seen = [];
        let worker;
        registration.addEventListener("updatefound", () => {
          worker = registration.installing;
          seen.push("updatefound:" + (worker === registration.installing) + ":" + worker.state);
          worker.addEventListener("statechange", event => {
            seen.push("statechange:" + worker.state + ":" + event.isTrusted + ":" +
              (event.target === worker) + ":" +
              (worker === (registration.installing || registration.waiting || registration.active)));
          });
        });
        self.addEventListener("install", () => {
          seen.push("install:" + (worker === registration.installing) + ":" + registration.installing.state);
        });
        self.addEventListener("activate", () => {
          seen.push("activate:" + (worker === registration.active) + ":" + registration.active.state);
        });
        self.addEventListener("message", event => event.ports[0].postMessage(seen.join("|")));
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__registrationLifecycleDone = false;
      (async () => {
        const sw = navigator.serviceWorker;
        await sw.register("lifecycle.js", { scope: "./" });
        const registration = await __moliTestActivatedServiceWorker(sw);
        const channel = new MessageChannel();
        const result = new Promise(resolve => channel.port1.onmessage = event => resolve(event.data));
        registration.active.postMessage("events", [channel.port2]);
        globalThis.__registrationLifecycle = await result;
        channel.port1.close();
      })().catch(error => {
        globalThis.__registrationLifecycle = "error:" + error.name + ":" + error.message;
      }).finally(() => { globalThis.__registrationLifecycleDone = true; });
    "#).expect("worker registration lifecycle probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__registrationLifecycleDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__registrationLifecycle)")
            .unwrap(),
        "updatefound:true:installing|install:true:installing|statechange:installed:true:true:true|statechange:activating:true:true:true|activate:true:activating|statechange:activated:true:true:true"
    );
    server.await.expect("worker script should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_module_global_registration_applies_lifecycle_tasks() {
    let (base_url, server) = spawn_service_worker_response_server_with_headers(vec![(
        "/app/lifecycle-module.js",
        "text/javascript; charset=utf-8",
        Vec::new(),
        r#"
        const seen = ["evaluate:" + (registration.installing === null)];
        registration.onupdatefound = () => {
          const worker = registration.installing;
          seen.push("updatefound:" + worker.state);
          worker.onstatechange = () => seen.push("statechange:" + worker.state);
        };
        self.oninstall = () => seen.push("install:" + registration.installing.state);
        self.onactivate = () => seen.push("activate:" + registration.active.state);
        self.onmessage = event => event.ports[0].postMessage(seen.join("|"));
        "#,
    )])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__moduleRegistrationDone = false;
      (async () => {
        const sw = navigator.serviceWorker;
        await sw.register("lifecycle-module.js", { scope: "./", type: "module" });
        const registration = await __moliTestActivatedServiceWorker(sw);
        const channel = new MessageChannel();
        const result = new Promise(resolve => channel.port1.onmessage = event => resolve(event.data));
        registration.active.postMessage("events", [channel.port2]);
        globalThis.__moduleRegistration = await result;
        channel.port1.close();
      })().catch(error => {
        globalThis.__moduleRegistration = "error:" + error.name + ":" + error.message;
      }).finally(() => { globalThis.__moduleRegistrationDone = true; });
    "#).expect("module registration lifecycle probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__moduleRegistrationDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__moduleRegistration)").unwrap(),
        "evaluate:true|updatefound:installing|install:installing|statechange:installed|statechange:activating|activate:activating|statechange:activated"
    );
    server
        .await
        .expect("module worker script should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_get_registrations_preserves_registration_order() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/empty.js",
            "text/javascript; charset=utf-8",
            "// empty worker"
        );
        16
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__registrationOrderDone = false;
      (async () => {
        const expected = [];
        for (let i = 15; i >= 0; --i) {
          const registration = await navigator.serviceWorker.register("empty.js", { scope: "scope-" + i + "/" });
          const worker = registration.installing || registration.waiting || registration.active;
          if (worker.state !== "activated") {
            await new Promise(resolve => worker.addEventListener("statechange", () => {
              if (worker.state === "activated") resolve();
            }));
          }
          expected.push(registration);
        }
        const first = await navigator.serviceWorker.getRegistrations();
        const second = await navigator.serviceWorker.getRegistrations();
        globalThis.__registrationOrder = [
          first.length === expected.length && first.every((r, i) => r === expected[i]),
          second.length === expected.length && second.every((r, i) => r === expected[i])
        ].join(":");
      })().catch(error => {
        globalThis.__registrationOrder = "error:" + error.name + ":" + error.message;
      }).finally(() => { globalThis.__registrationOrderDone = true; });
    "#).expect("registration order probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__registrationOrderDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__registrationOrder)").unwrap(),
        "true:true"
    );
    server.await.expect("all worker scripts should be fetched");
}

#[tokio::test]
async fn navigator_service_worker_updates_keep_order_and_reregistration_moves_to_end() {
    let (base_url, server) = spawn_service_worker_response_server(vec![
        ("/app/first.js", "text/javascript", "// first"),
        ("/app/second.js", "text/javascript", "// second"),
        ("/app/third.js", "text/javascript", "// third"),
        ("/app/update.js", "text/javascript", "// update"),
        ("/app/replacement.js", "text/javascript", "// replacement"),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
      globalThis.__registrationReplacementDone = false;
      (async () => {
        const sw = navigator.serviceWorker;
        const expected = [];
        async function register(script, scope) {
          const r = await sw.register(script, {scope});
          const w = r.installing || r.waiting || r.active;
          if (w.state !== 'activated') await new Promise(resolve => w.addEventListener('statechange', () => {
            if (w.state === 'activated') resolve();
          }));
          return r;
        }
        for (const [script, scope] of [['first.js', 'z/'], ['second.js', 'b/'], ['third.js', 'a/']]) {
          expected.push(await register(script, scope));
        }
        const updated = await register('update.js', 'b/');
        const all = await sw.getRegistrations();
        const same = updated === expected[1] && all.every((r,i) => r === expected[i]) && all.length === 3;
        await expected[0].unregister();
        const replacement = await register('replacement.js', 'z/');
        const final = await sw.getRegistrations();
        const after = [expected[1], expected[2], replacement];
        globalThis.__registrationReplacement = [same, replacement !== expected[0],
          final.length === 3 && final.every((r,i) => r === after[i])].join(':');
      })().catch(error => {
        globalThis.__registrationReplacement = 'error:' + error.name + ':' + error.message;
      }).finally(() => { globalThis.__registrationReplacementDone = true; });
    "#).expect("registration replacement probe should evaluate");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(globalThis.__registrationReplacementDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.__registrationReplacement)")
            .unwrap(),
        "true:true:true"
    );
    server.await.expect("all worker scripts should be fetched");
}

#[tokio::test]
async fn service_worker_get_registration_in_blob_worker_uses_captured_native_origin() {
    let (base_url, server) = spawn_service_worker_script_server(vec!["/app/worker.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
        globalThis.__workerRegistrationDone = false;
        (async () => {
            const registration = await navigator.serviceWorker.register('worker.js');
            const source = `onmessage = async event => {
                try {
                    self.origin = 'https://different-origin.test';
                    const sw = navigator.serviceWorker;
                    const registration = await sw.getRegistration(event.data + 'page.html#fragment');
                    const relative = await sw.getRegistration('relative.html').then(() => 'resolved', e => e.name);
                    const foreign = await sw.getRegistration('https://different-origin.test/page.html').then(() => 'resolved', e => e.name);
                    postMessage([registration.scope === event.data, relative, foreign, self.origin].join('|'));
                } catch (error) { postMessage('error:' + error.name + ':' + error.message); }
            };`;
            const url = URL.createObjectURL(new Blob([source], {type:'text/javascript'}));
            const worker = new Worker(url);
            globalThis.__workerRegistration = await new Promise(resolve => {
                worker.onmessage = event => resolve(event.data);
                worker.onerror = event => resolve('worker-error:' + event.message);
                worker.postMessage(registration.scope);
            });
            worker.terminate();
            URL.revokeObjectURL(url);
        })().catch(error => { __workerRegistration = 'error:' + error.name + ':' + error.message; })
          .finally(() => { __workerRegistrationDone = true; });
    "#).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(__workerRegistrationDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("String(__workerRegistration)").unwrap(),
        "true|TypeError|SecurityError|https://different-origin.test"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_registration_queries_settle_in_tasks_and_freeze_lists() {
    let (base_url, server) = spawn_service_worker_script_server(vec!["/app/empty.js"]).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
        globalThis.__queryTaskDone = false;
        globalThis.__queryTaskChecks = [];
        async function observeQuery(call, inspect) {
            let marker = false;
            const observed = call().then(value => [marker, inspect(value)].join(':'),
                error => [marker, error.name].join(':'));
            queueMicrotask(() => { marker = true; });
            return observed;
        }
        (async () => {
            const sw = navigator.serviceWorker;
            __queryTaskChecks.push(...await Promise.all([
                observeQuery(() => sw.getRegistration(), value => value === undefined),
                observeQuery(() => sw.getRegistrations(), value => Array.isArray(value) && Object.isFrozen(value) && value.length === 0),
                observeQuery(() => sw.getRegistration('http://['), () => 'unexpected'),
                observeQuery(() => sw.getRegistration('https://different-origin.test/'), () => 'unexpected')
            ]));
            const registration = await sw.register('empty.js');
            const worker = registration.installing || registration.waiting || registration.active;
            if (worker.state !== 'activated') await new Promise(resolve => worker.addEventListener('statechange', () => {
                if (worker.state === 'activated') resolve();
            }));
            __queryTaskChecks.push(...await Promise.all([
                observeQuery(() => sw.getRegistration('page.html#fragment'), value => value === registration),
                observeQuery(() => sw.getRegistrations(), value => Object.isFrozen(value) && value.length === 1 && value[0] === registration),
                observeQuery(() => sw.getRegistration('/unregistered/'), value => value === undefined)
            ]));
            const first = await sw.getRegistrations(), second = await sw.getRegistrations();
            __queryTaskChecks.push(first !== second && Object.getPrototypeOf(first) === Array.prototype);
        })().catch(error => { __queryTaskChecks.push('error:' + error.name + ':' + error.message); })
          .finally(() => { __queryTaskDone = true; });
    "#).unwrap();
    assert_eq!(vm.eval("String(__queryTaskChecks.length)").unwrap(), "0");
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(__queryTaskDone)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("__queryTaskChecks.join('|')").unwrap(),
        "true:true|true:true|false:TypeError|false:SecurityError|true:true|true:true|true:true|true"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn worker_service_worker_registration_queries_settle_during_module_top_level_await() {
    const CLASSIC: &str = concat!(
        include_str!("service_worker_registration_query_worker.js"),
        "\nrun().then(value => postMessage(value), error => postMessage('error:' + error));"
    );
    const MODULE: &str = concat!(
        include_str!("service_worker_registration_query_worker.js"),
        "\npostMessage(await run());"
    );
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/app/empty.js",
            "text/javascript",
            "// empty service worker",
        ),
        ("/app/query-classic.js", "text/javascript", CLASSIC),
        ("/app/query-module.js", "text/javascript", MODULE),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/app/page.html"),
        &loader,
    );
    vm.eval(r#"
        globalThis.__workerQueryTaskDone = false;
        globalThis.__workerQueryTaskResults = [];
        (async () => {
            const reg = await navigator.serviceWorker.register('empty.js');
            const sw = reg.installing || reg.waiting || reg.active;
            if (sw.state !== 'activated') await new Promise(resolve => sw.addEventListener('statechange', () => {
                if (sw.state === 'activated') resolve();
            }));
            for (const type of ['classic', 'module']) {
                __workerQueryTaskResults.push(await new Promise((resolve, reject) => {
                    const worker = new Worker('query-' + type + '.js', {type});
                    worker.onmessage = event => { resolve(event.data); worker.terminate(); };
                    worker.onerror = event => reject(new Error(event.message));
                }));
            }
        })().catch(error => { __workerQueryTaskResults.push('error:' + error.name + ':' + error.message); })
          .finally(() => { __workerQueryTaskDone = true; });
    "#).unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(__workerQueryTaskDone)",
        "true",
    )
    .await;
    let expected = "true:true|true:true|true:true|false:TypeError|false:SecurityError|true";
    assert_eq!(
        vm.eval("__workerQueryTaskResults.join(';')").unwrap(),
        format!("{expected};{expected}")
    );
    server.await.unwrap();
}

#[tokio::test]
async fn service_worker_controller_getters_preserve_activating_state_and_wrapper_identity() {
    const PAGE: &str = concat!(
        "<!doctype html><body><script>",
        include_str!("service_worker_controller_state_client.js"),
        "</script>"
    );
    const CLIENT_WORKER: &str = include_str!("service_worker_controller_state_worker.js");
    let (base_url, server) = spawn_service_worker_response_server(vec![
        (
            "/control/first.js",
            "text/javascript",
            "// first controller",
        ),
        ("/control/client.html?mode=eager", "text/html", PAGE),
        (
            "/control/client-worker.js?type=classic",
            "text/javascript",
            CLIENT_WORKER,
        ),
        (
            "/control/client-worker.js?type=module",
            "text/javascript",
            CLIENT_WORKER,
        ),
        ("/control/client.html?mode=lazy", "text/html", PAGE),
        (
            "/control/second.js",
            "text/javascript",
            include_str!("service_worker_controller_state_upgrade.js"),
        ),
    ])
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        &format!("{base_url}/uncontrolled/root.html"),
        &loader,
    );
    vm.eval(include_str!("service_worker_controller_state_probe.js"))
        .unwrap();
    drain_service_worker_test_until_eval_equals(
        &mut vm,
        &runtime,
        &loader,
        "String(probeDone) + ':' + (results.error || '')",
        "true:",
    )
    .await;
    let result: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(results)").unwrap()).unwrap();
    assert_eq!(result["activationEntered"]["ownState"], "activating");
    assert_eq!(result["rootRegistrationBeforeRelease"], "activating");
    assert_eq!(result["unsupported"], serde_json::json!([]));
    let held = result["held"].as_array().unwrap();
    assert_eq!(held.len(), 4);
    for row in held {
        assert_eq!(row["first"], "activating", "{row}");
        assert_eq!(row["repeated"], "activating", "{row}");
        assert_eq!(row["microtask"], "activating", "{row}");
        assert_eq!(row["same"], true, "{row}");
        assert_eq!(row["url"], format!("{base_url}/control/second.js"));
        if row["label"] != "window-first-read" {
            assert_eq!(row["before"], "activating", "{row}");
            assert_eq!(row["registrationAfter"], "activating", "{row}");
            assert_eq!(row["alias"], true, "{row}");
        }
    }
    let after = result["after"].as_array().unwrap();
    assert_eq!(after.len(), 4);
    for row in after {
        assert_eq!(row["before"], "activated", "{row}");
        assert_eq!(row["after"], "activated", "{row}");
        assert_eq!(row["same"], true, "{row}");
        assert_eq!(row["events"], serde_json::json!(["activated"]), "{row}");
    }
    server.await.unwrap();
}
