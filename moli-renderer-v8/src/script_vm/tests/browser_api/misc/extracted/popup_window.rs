use super::*;

#[test]
fn window_open_empty_url_reuses_lightweight_document_without_navigation() {
    let mut vm = new_storage_test_vm("https://example.com/");
    assert_eq!(
        vm.eval(
            r#"(() => {
              const popup = open("about:blank#report", "report");
              popup.marker = 73;
              popup.document.body.textContent = "keep this document";
              const document = popup.document;
              const historyLength = popup.history.length;
              const reused = open("", "report");
              return reused === popup && reused.document === document &&
                reused.marker === 73 && reused.document.body.textContent === "keep this document" &&
                reused.location.href === "about:blank#report" && reused.history.length === historyLength;
            })()"#,
        )
        .unwrap(),
        "true"
    );
    let actions = vm.take_pending_popup_activations();
    assert_eq!(actions.len(), 2);
    assert!(actions[0].navigation_requested());
    assert!(!actions[1].navigation_requested());
    assert_eq!(actions[0].popup_id(), actions[1].popup_id());
}

#[test]
fn window_open_empty_url_preserves_special_target_document() {
    let mut vm = new_storage_test_vm("https://example.com/");
    assert_eq!(
        vm.eval(
            r#"["_self", "_parent", "_top"].every(target => {
              const before = document;
              return open("", target) === window && document === before && location.href === "https://example.com/";
            })"#,
        )
        .unwrap(),
        "true"
    );
    assert!(vm.take_pending_popup_activations().is_empty());
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[test]
fn window_open_parent_target_uses_the_receiver_browsing_context() {
    for depth in [2, 3] {
        for target in ["_parent", "_PaReNt"] {
            for borrowed in [false, true] {
                for url in ["", "https://window-open-parent.test/destination"] {
                    let mut vm = new_parsed_test_vm(
                        "https://window-open-parent.test/source",
                        "<!doctype html><body></body>",
                    );
                    let description =
                        format!("depth={depth} target={target} borrowed={borrowed} url={url:?}");
                    let result = vm
                        .eval(&format!(
                            r#"(() => {{
                              let receiver = window;
                              for (let i = 0; i < {depth}; ++i) {{
                                const frame = receiver.document.createElement('iframe');
                                receiver.document.body.appendChild(frame);
                                frame.srcdoc = '<body></body>';
                                receiver = frame.contentWindow;
                              }}
                              const expected = receiver.parent;
                              const parentHref = expected.location.href;
                              const receiverHref = receiver.location.href;
                              const seen = [];
                              navigation.onnavigate = event => {{
                                seen.push('top');
                                event.preventDefault();
                              }};
                              const open = {borrowed} ? window.open : receiver.open;
                              const opened = open.call(receiver, {url:?}, {target:?});
                              return JSON.stringify([
                                expected !== window,
                                opened === expected,
                                opened === window,
                                expected.location.href === parentHref,
                                receiver.location.href === receiverHref,
                                location.href === 'https://window-open-parent.test/source',
                                seen
                              ]);
                            }})()"#
                        ))
                        .expect(&description);
                    assert_eq!(
                        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
                        serde_json::json!([true, true, false, true, true, true, []]),
                        "{description}"
                    );
                    assert!(
                        vm.take_pending_popup_activations().is_empty(),
                        "{description}"
                    );
                    assert!(
                        vm.take_pending_location_navigation_with_seed().is_none(),
                        "{description}"
                    );
                    if !url.is_empty() {
                        let pending = vm
                            ._context_host
                            .borrow()
                            .pending_live_child_browsing_context_navigation_snapshot();
                        assert!(
                            pending.iter().any(|(_, bootstrap)| matches!(
                                bootstrap,
                                crate::native_bridge::ChildBrowsingContextBootstrap::Url(target)
                                    if target.as_str() == url
                            )),
                            "{description} {pending:?}"
                        );
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn window_open_lightweight_named_reuse_updates_dom_opener_synchronously() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_page_task_executor_test_vm_with_loader("https://example.com/", &loader);
    vm.eval(
        r#"window.child=open('about:blank','child');
           const html='<script>opener.__siblingImmediate=open("", "child").opener===window;<\/script>';
           window.sibling=open(URL.createObjectURL(new Blob([html], {type:'text/html'})), 'sibling');"#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(window.__siblingImmediate)",
        "true",
        "sibling script should observe its updated DOM opener immediately",
    )
    .await;
    assert_eq!(
        vm.eval("child.opener === sibling && child.opener !== window")
            .unwrap(),
        "true"
    );
}

#[tokio::test]
async fn retained_popup_storage_managers_use_bound_popup_owner() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_network_offline(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://popup-storage-owner.test/page.html",
        &loader,
    );
    // Seed quota-managed bytes for the popup's origin independently of the
    // retained JS receiver. Reading through the opener's owner would report 0.
    {
        let store = vm.storage_bucket_store_for_test();
        let service = store.storage_service();
        let key = moli_storage_key::MoliStorageKey::first_party_from_url(
            &url::Url::parse("https://popup-storage-owner-child.test").unwrap(),
            None,
        )
        .serialized_storage_key();
        let locator = moli_storage_service::StorageBucketLocator::default_bucket(key);
        let bucket_key = moli_storage_service::StorageService::opfs_bucket_key(&locator).unwrap();
        let root = service.ensure_opfs_root(&locator).unwrap();
        let file = service
            .with_opfs(|opfs| opfs.get_file(&bucket_key, &root, "popup-usage.txt", true))
            .unwrap();
        service
            .with_opfs(|opfs| {
                opfs.write_file(&bucket_key, &file, b"popup quota-managed data", None)
            })
            .unwrap();
    }

    vm.exec(
        r#"
globalThis.__popupStorageOwnerProbe = "pending";
(async () => {
  const popup = open("https://popup-storage-owner-child.test/page.html");
  popup.localStorage.setItem("popup-local", "value");
  const storage = popup.navigator.storage;
  const buckets = popup.navigator.storageBuckets;
  const bucket = await buckets.open("popup-retained", { quota: 2048 });
  const popupEstimate = await storage.estimate();
  const topEstimate = await navigator.storage.estimate();
  return {
    storageIsTopStorage: storage === navigator.storage,
    bucketsIsTopBuckets: buckets === navigator.storageBuckets,
    popupUsagePositive: popupEstimate.usage > 0,
    topUsage: topEstimate.usage,
    bucketName: bucket.name,
    popupKeys: await buckets.keys(),
    topKeys: await navigator.storageBuckets.keys()
  };
})().then(
  value => { globalThis.__popupStorageOwnerProbe = JSON.stringify(value); },
  error => { globalThis.__popupStorageOwnerProbe = `error:${error && error.name}:${error && error.message}`; }
);
"#,
        None,
    )
    .expect("popup storage owner probe should schedule");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__popupStorageOwnerProbe !== 'pending')",
        "true",
        "popup storage owner probe should settle",
    )
    .await;
    let result = vm
        .eval("String(globalThis.__popupStorageOwnerProbe)")
        .unwrap();
    assert_eq!(
        result,
        r#"{"storageIsTopStorage":false,"bucketsIsTopBuckets":false,"popupUsagePositive":true,"topUsage":0,"bucketName":"popup-retained","popupKeys":["popup-retained"],"topKeys":[]}"#
    );
    assert_eq!(
        vm.storage_bucket_keys_for_test(
            &moli_storage_key::MoliStorageKey::first_party_from_url(
                &url::Url::parse("https://popup-storage-owner-child.test").unwrap(),
                None,
            )
            .serialized_storage_key()
        ),
        vec!["popup-retained"]
    );
    assert_eq!(
        vm.storage_bucket_keys_for_test(
            &moli_storage_key::MoliStorageKey::first_party_from_url(
                &url::Url::parse("https://popup-storage-owner.test").unwrap(),
                None,
            )
            .serialized_storage_key()
        ),
        Vec::<String>::new()
    );
}
#[test]
fn window_open_rejects_invalid_urls_before_selecting_a_target() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const probe = target => {
                try {
                  open("https://example.com\0mozilla.org", target);
                  return "allowed";
                } catch (error) {
                  return [
                    error.name,
                    error instanceof DOMException,
                    error.code
                  ].join(":");
                }
              };
              return [probe(), probe("_self")].join("|");
            })()
            "#,
        )
        .expect("invalid window.open URL probe should evaluate");

    assert_eq!(result, "SyntaxError:true:12|SyntaxError:true:12");
}
#[test]
fn window_open_validates_its_receiver_before_converting_arguments() {
    let mut vm = new_storage_test_vm("https://open-receiver.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
                const frame = document.createElement('iframe');
                (document.body || document.documentElement || document).appendChild(frame);
                const child = frame.contentWindow;
                const revoked = Proxy.revocable(child, {}); revoked.revoke();
                let conversions = 0;
                const arg = {toString() { ++conversions; return ''; }};
                const errors = [];
                for (const method of [open, child.open]) {
                    const TypeError = method === open ? window.TypeError : child.TypeError;
                    for (const receiver of [{}, Object.create(child), new Proxy(child, {}), revoked.proxy]) {
                        try { method.call(receiver, arg, arg, arg); errors.push(false); }
                        catch (error) { errors.push(error instanceof TypeError); }
                    }
                }
                return JSON.stringify([errors.every(Boolean), errors.length, conversions]);
            })()"#,
        )
        .unwrap(),
        "[true,8,0]",
    );
}

#[test]
fn window_open_resolves_relative_urls_against_the_entry_function_realm() {
    let mut vm = new_storage_html_test_vm("https://entry-realm.test/top/page.html");

    let result = vm
        .eval(
            r#"
            (() => {
              const parent = document.body || document.documentElement || document;
              const makeFrame = base => {
                const frame = document.createElement("iframe");
                parent.appendChild(frame);
                frame.contentDocument.open();
                frame.contentDocument.write(
                  `<!doctype html><base href="https://entry-realm.test/${base}/">`
                );
                frame.contentDocument.close();
                return frame.contentWindow;
              };
              const current = makeFrame("current");
              const relevant = makeFrame("relevant");
              const entry = makeFrame("function");
              entry.openArgs = { open: current.open, relevant };

              const makeEntryFunction = target => entry.Function(
                `window.openArgs.open.call(
                   window.openArgs.relevant,
                   "resources/window-to-open.html",
                   "${target}"
                 );`
              );
              Promise.resolve().then(makeEntryFunction("promise-entry"));

              const startFunction = makeEntryFunction("wasm-entry");
              const startModule = new WebAssembly.Module(new Uint8Array([
                0, 97, 115, 109, 1, 0, 0, 0,
                1, 4, 1, 96, 0, 0,
                2, 19, 1, 6, 109, 111, 100, 117, 108, 101,
                8, 105, 109, 112, 111, 114, 116, 101, 100, 0, 0,
                8, 1, 0
              ]));
              new WebAssembly.Instance(startModule, {
                module: { imported: startFunction }
              });
              return "queued";
            })()
            "#,
        )
        .expect("cross-realm entry window.open calls should evaluate");
    assert_eq!(result, "queued");

    let mut activations = vm.take_pending_popup_activations();
    activations.sort_by(|left, right| left.target_name().cmp(right.target_name()));
    assert_eq!(activations.len(), 2);
    assert_eq!(activations[0].target_name(), "promise-entry");
    assert_eq!(activations[1].target_name(), "wasm-entry");
    assert!(activations.iter().all(|activation| {
        activation.url() == "https://entry-realm.test/function/resources/window-to-open.html"
    }));
}
#[test]
fn window_open_about_blank_returns_lightweight_popup_window() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              const popup = open("about:blank#1");
              const closeDescriptor = Object.getOwnPropertyDescriptor(popup, "close");
              const closeValue = closeDescriptor && closeDescriptor.value;
              const closeShape = [
                typeof closeValue,
                closeValue && closeValue.name,
                closeValue && closeValue.length,
                closeDescriptor && closeDescriptor.enumerable,
                closeDescriptor && closeDescriptor.configurable,
                closeDescriptor && closeDescriptor.writable,
                /\[native code\]/.test(String(closeValue))
              ].join(":");
              popup.navigation.oncurrententrychange = () => {
                popup.__unexpectedCurrentEntryChange = true;
              };
              const before = [
                String(popup),
                popup.opener === window,
                popup.location.href,
                popup.navigation.currentEntry === null,
                closeShape,
                String(popup.close())
              ].join("|");
              popup.location.href = "about:blank#2";
              return [
                before,
                popup.location.href,
                popup.__unexpectedCurrentEntryChange === true
              ].join(";");
            })()
            "##,
        )
        .expect("about:blank popup probe should evaluate");

    assert_eq!(
        result,
        "[object Window]|true|about:blank#1|true|function:close:0:false:true:true:true|undefined;about:blank#2;false"
    );
}
#[test]
fn window_open_blank_targets_expose_mutable_empty_browsing_context_names() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              const implicit = open("about:blank#implicit");
              const empty = open("about:blank#empty", "");
              const blank = open("about:blank#blank", "_blank");
              const mixedBlank = open("about:blank#mixed", "_BlAnK");
              const initialNames = [implicit, empty, blank, mixedBlank]
                .map(popup => popup.name);
              const initialTypes = [implicit, empty, blank, mixedBlank]
                .map(popup => typeof popup.name);
              let conversions = 0;
              empty.name = {
                toString() {
                  conversions++;
                  return "renamed-popup";
                }
              };
              blank.name = 42;
              const reused = open("about:blank#reused", "renamed-popup");
              return JSON.stringify({
                initialNames,
                initialTypes,
                conversions,
                emptyName: empty.name,
                blankName: blank.name,
                reused: reused === empty,
                reusedName: reused.name
              });
            })()
            "##,
        )
        .expect("blank-target popup Window.name probe should evaluate");

    assert_eq!(
        result,
        r#"{"initialNames":["","","",""],"initialTypes":["string","string","string","string"],"conversions":1,"emptyName":"renamed-popup","blankName":"42","reused":true,"reusedName":"renamed-popup"}"#
    );
}
#[test]
fn window_open_existing_context_special_targets_never_enter_the_popup_carrier() {
    for target in ["_self", "_parent", "_top", "_SeLf", "_PaReNt", "_TOP"] {
        let mut vm = new_storage_test_vm("https://example.com/source");
        let result = vm
            .eval(&format!(
                "String(window.open('https://example.com/{target}', '{target}'))"
            ))
            .expect("special-target window.open should evaluate");
        assert_eq!(result, "[object Window]");
        assert!(
            vm.take_pending_popup_activations().is_empty(),
            "{target} must use existing-context navigation authority"
        );
        let navigation = vm
            .take_pending_location_navigation_with_seed()
            .unwrap_or_else(|| panic!("{target} should record existing-context navigation"));
        assert_eq!(
            navigation.url.as_str(),
            format!("https://example.com/{target}")
        );
    }
}
#[test]
fn window_open_special_target_parsing_is_case_insensitive_but_does_not_trim() {
    let mut blank_vm = new_storage_test_vm("https://example.com/source");
    assert_eq!(
        blank_vm
            .eval("String(window.open('about:blank#mixed-blank', '_BlAnK'))")
            .expect("mixed-case _blank should evaluate"),
        "[object Window]"
    );
    let blank_activations = blank_vm.take_pending_popup_activations();
    assert_eq!(blank_activations.len(), 1);
    assert_eq!(blank_activations[0].target_name(), "_BlAnK");
    assert!(
        blank_vm
            .take_pending_location_navigation_with_seed()
            .is_none(),
        "_blank must not enter existing-context navigation"
    );

    let mut named_vm = new_storage_test_vm("https://example.com/source");
    assert_eq!(
        named_vm
            .eval(
                "(() => {\
                    const spaced = window.open('about:blank#spaced-name', ' _self ');\
                    return JSON.stringify({\
                        spacedString: String(spaced),\
                        spacedName: spaced.name,\
                    });\
                })()",
            )
            .expect("whitespace-padded target name should evaluate"),
        r#"{"spacedString":"[object Window]","spacedName":" _self "}"#
    );
    let named_activations = named_vm.take_pending_popup_activations();
    assert_eq!(named_activations.len(), 1);
    assert_eq!(named_activations[0].target_name(), " _self ");
    assert!(
        named_vm
            .take_pending_location_navigation_with_seed()
            .is_none(),
        "Chromium passes the raw target to FrameTree; whitespace must not turn a name into _self"
    );
}
#[test]
fn window_open_lightweight_popup_location_assignment_uses_window_setter() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              const popup = open("about:blank#initial");
              const descriptor = Object.getOwnPropertyDescriptor(popup, "location");
              popup.location = "about:blank#assigned";
              return [
                typeof descriptor.get,
                descriptor.get.name,
                typeof descriptor.set,
                descriptor.set.name,
                descriptor.enumerable,
                descriptor.configurable,
                popup.location.href
              ].join("|");
            })()
            "##,
        )
        .expect("popup Window.location assignment probe should evaluate");

    assert_eq!(
        result,
        "function|get location|function|set location|true|false|about:blank#assigned"
    );
}
#[test]
fn lightweight_popup_location_uses_its_exposed_dom_exception_constructor() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              const popup = open("about:blank");
              const originalHref = popup.location.href;
              const descriptor = Object.getOwnPropertyDescriptor(popup, "DOMException");
              let thrown;
              try {
                popup.location.href = "https://example.com:notaport/common/blank.html";
              } catch (error) {
                thrown = [
                  error.name,
                  error.code,
                  error.constructor === popup.DOMException,
                  error instanceof popup.DOMException
                ].join(":");
              }
              return [
                typeof popup.DOMException,
                descriptor.enumerable,
                descriptor.configurable,
                descriptor.writable,
                thrown,
                popup.location.href === originalHref
              ].join("|");
            })()
            "##,
        )
        .expect("popup invalid Location URL probe should evaluate");

    assert_eq!(
        result,
        "function|false|true|true|SyntaxError:12:true:true|true"
    );
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "invalid popup Location navigation must not escape to the opener"
    );
}
#[tokio::test]
async fn lightweight_popup_fragment_navigation_dispatches_popstate_and_hashchange() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://example.com/", &loader);

    let after_set = vm
        .eval(
            r##"
(() => {
  const popup = open("about:blank#one");
  globalThis.__popupFragmentEvents = [];
  popup.addEventListener("popstate", event => {
    __popupFragmentEvents.push([
      "popstate",
      event.target === popup,
      event.currentTarget === popup,
      event.state === null,
      popup.location.href
    ].join(":"));
  });
  popup.addEventListener("hashchange", event => {
    __popupFragmentEvents.push([
      "hashchange",
      event.oldURL,
      event.newURL,
      event.target === popup,
      event.currentTarget === popup,
      popup.location.href
    ].join(":"));
  });
  popup.location.href = "about:blank#two";
  return [
    popup.location.href,
    __popupFragmentEvents.join("|")
  ].join("|");
})()
"##,
        )
        .expect("popup fragment navigation setup should evaluate");

    assert_eq!(
        after_set,
        "about:blank#two|popstate:true:true:true:about:blank#two"
    );

    assert!(
        !vm.has_ready_timeout(),
        "popup hashchange must not acquire a PageTimer descriptor"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::HashChange,
            &loader,
        )
        .await
        .expect("popup fragment hashchange task should run")
    );
    assert_eq!(
        vm.eval("__popupFragmentEvents.join('|')")
            .expect("popup fragment events should evaluate"),
        "popstate:true:true:true:about:blank#two|hashchange:about:blank#one:about:blank#two:true:true:about:blank#two"
    );
}
#[test]
fn window_open_noopener_false_preserves_opener() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
(() => {
  const popup = open("about:blank#keeps-opener", "", "noopener=false");
  const zeroPopup = open("about:blank#zero-opener", "", "noopener=0");
  return [
    popup !== null,
    popup.opener === window,
    zeroPopup !== null,
    zeroPopup.opener === window
  ].join("|");
})()
"#,
        )
        .expect("noopener=false popup probe should evaluate");

    assert_eq!(result, "true|true|true|true");
}
#[test]
fn window_open_lightweight_popup_clones_and_isolates_session_storage() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              sessionStorage.clear();
              sessionStorage.setItem("FOO", "BAR");
              const popup = open("about:blank#session");
              const initial = popup.sessionStorage.getItem("FOO");
              sessionStorage.setItem("BAZ", "QUX");
              popup.sessionStorage.setItem("FOO", "BAR-POPUP");
              return JSON.stringify({
                distinctArea: popup.sessionStorage !== sessionStorage,
                stableArea: popup.sessionStorage === popup.sessionStorage,
                initial,
                popupFoo: popup.sessionStorage.getItem("FOO"),
                openerFoo: sessionStorage.getItem("FOO"),
                popupBaz: popup.sessionStorage.getItem("BAZ"),
                openerBaz: sessionStorage.getItem("BAZ")
              });
            })()
            "##,
        )
        .expect("popup sessionStorage clone probe should evaluate");

    assert_eq!(
        result,
        r#"{"distinctArea":true,"stableArea":true,"initial":"BAR","popupFoo":"BAR-POPUP","openerFoo":"BAR","popupBaz":null,"openerBaz":"QUX"}"#
    );
}
#[tokio::test]
async fn storage_manager_estimate_excludes_lightweight_popup_session_storage() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_page_task_executor_test_vm_with_loader("https://example.com/", &loader);

    let result = vm
        .eval(
            r##"
(() => {
  globalThis.__popupStorageEstimateMessages = [];
  addEventListener("message", event => {
    __popupStorageEstimateMessages.push(String(event.data));
  });
  localStorage.clear();
  sessionStorage.clear();
  sessionStorage.setItem("top", "AAAAA");
  const html = `
    <!doctype html>
    <script>
      sessionStorage.setItem("popup", "BBBBBBBBBBB");
      navigator.storage.estimate().then(
        estimate => opener.postMessage(JSON.stringify({
          usage: estimate.usage,
          indexedDB: estimate.usageDetails.indexedDB ?? null,
          topValue: sessionStorage.getItem("top"),
          popupValue: sessionStorage.getItem("popup")
        }), "*"),
        error => opener.postMessage("error:" + (error && error.name), "*")
      );
    <\/script>
  `;
  const popup = open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  sessionStorage.setItem("top", "T");
  return String(__popupStorageEstimateMessages.length) + "|" + (popup !== null);
})()
"##,
        )
        .expect("popup StorageManager estimate setup should evaluate");
    assert_eq!(result, "0|true");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupStorageEstimateMessages.length)",
        "1",
        "popup StorageManager estimate",
    )
    .await;

    assert_eq!(
        vm.eval("__popupStorageEstimateMessages[0]")
            .expect("popup StorageManager estimate message should evaluate"),
        r#"{"usage":0,"indexedDB":null,"topValue":"AAAAA","popupValue":"BBBBBBBBBBB"}"#
    );
}
#[test]
fn window_open_named_lightweight_popup_reuses_without_recloning_session_storage() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              sessionStorage.clear();
              const popup = open("", "sessionStorageTestWindow");
              const initial = popup.sessionStorage.getItem("FOO");
              sessionStorage.setItem("FOO", "BAR");
              const reopened = open("", "sessionStorageTestWindow");
              return JSON.stringify({
                sameWindow: popup === reopened,
                popupName: popup.name,
                initial,
                openerFoo: sessionStorage.getItem("FOO"),
                popupFoo: popup.sessionStorage.getItem("FOO")
              });
            })()
            "##,
        )
        .expect("named popup sessionStorage reopen probe should evaluate");

    assert_eq!(
        result,
        r#"{"sameWindow":true,"popupName":"sessionStorageTestWindow","initial":null,"openerFoo":"BAR","popupFoo":null}"#
    );
}
#[tokio::test]
async fn window_open_named_lightweight_popup_reuse_pushes_history_and_back_traverses() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__namedPopupHistoryEvents = [];
  const firstHtml = `<!doctype html><script>
    opener.__namedPopupHistoryEvents.push("first:" + location.href);
  <\/script>`;
  const secondHtml = `<!doctype html><script>
    opener.__namedPopupHistoryEvents.push("second:" + history.length + ":" + location.href);
  <\/script>`;
  globalThis.__namedPopupFirstUrl = URL.createObjectURL(new Blob([firstHtml], { type: "text/html" }));
  globalThis.__namedPopupSecondUrl = URL.createObjectURL(new Blob([secondHtml], { type: "text/html" }));
  globalThis.__namedPopup = open(__namedPopupFirstUrl, "namedPopupHistoryWindow");
  return [
    __namedPopup.location.href === 'about:blank',
    __namedPopup.history.length,
    __namedPopupHistoryEvents.length
  ].join("|");
})()
"#,
        )
        .expect("named popup history setup should evaluate");
    assert_eq!(setup, "true|1|0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__namedPopupHistoryEvents.length)",
        "1",
        "first named popup document should load",
    )
    .await;

    let reopened = vm
        .eval(
            r#"
(() => {
  const reopened = open(__namedPopupSecondUrl, "namedPopupHistoryWindow");
  return JSON.stringify({
    sameWindow: reopened === __namedPopup,
    hrefIsFirst: reopened.location.href === __namedPopupFirstUrl,
    historyLength: reopened.history.length,
    eventCount: __namedPopupHistoryEvents.length
  });
})()
"#,
        )
        .expect("named popup reopen should evaluate");
    assert_eq!(
        reopened,
        r#"{"sameWindow":true,"hrefIsFirst":true,"historyLength":1,"eventCount":1}"#
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__namedPopupHistoryEvents[1] === 'second:2:' + __namedPopupSecondUrl)",
        "true",
        "second named popup document should load",
    )
    .await;

    vm.eval("__namedPopup.history.back()")
        .expect("named popup history.back should queue");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__namedPopupHistoryEvents.length)",
        "3",
        "named popup back traversal should load previous document",
    )
    .await;

    let result = vm
        .eval(
            r#"
JSON.stringify({
  hrefIsFirst: __namedPopup.location.href === __namedPopupFirstUrl,
  events: __namedPopupHistoryEvents.map(value => value.split(":")[0])
})
"#,
        )
        .expect("named popup back traversal result should evaluate");
    assert_eq!(
        result,
        r#"{"hrefIsFirst":true,"events":["first","second","first"]}"#
    );

    // A pending assignment must not truncate the forward list if its
    // response turns out to be a download.
    vm.eval("open('data:application/octet-stream;base64,AQID', 'namedPopupHistoryWindow')")
        .unwrap();
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "ignored popup data download",
    )
    .await;
    assert_eq!(
        vm.eval("__namedPopup.location.href === __namedPopupFirstUrl")
            .unwrap(),
        "true"
    );
    vm.eval("__namedPopup.history.forward()").unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__namedPopupHistoryEvents[3] === 'second:2:' + __namedPopupSecondUrl)",
        "true",
        "forward entry survives an ignored popup navigation",
    )
    .await;
}
#[tokio::test]
async fn window_open_popup_history_forward_from_restored_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/page.html", &loader);
    vm.eval(
        r#"
        globalThis.popupHistoryLoads = [];
        globalThis.popupHistoryRestoring = false;
        globalThis.popupFirstUrl = URL.createObjectURL(new Blob([`<!doctype html><script>
            onload = () => {
                opener.popupHistoryLoads.push('first');
                if (opener.popupHistoryRestoring) history.forward();
            };
        <\/script>`], {type:'text/html'}));
        globalThis.popupSecondUrl = URL.createObjectURL(new Blob([`<!doctype html><script>
            onload = () => opener.popupHistoryLoads.push('second');
        <\/script>`], {type:'text/html'}));
        globalThis.historyPopup = open(popupFirstUrl, 'historyForwardPopup');
        "#,
    )
    .expect("popup setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "popupHistoryLoads.join(',')",
        "first",
        "first popup load",
    )
    .await;
    vm.eval("open(popupSecondUrl, 'historyForwardPopup')")
        .expect("second popup navigation should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "popupHistoryLoads.join(',')",
        "first,second",
        "second popup load",
    )
    .await;
    vm.eval("popupHistoryRestoring = true; historyPopup.history.back()")
        .expect("popup back traversal should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "popupHistoryLoads.join(',')",
        "first,second,first,second",
        "restored popup load should be able to traverse forward",
    )
    .await;
    assert_eq!(
        vm.eval(
            "[historyPopup.location.href === popupSecondUrl, historyPopup.history.length].join('|')"
        )
        .expect("restored popup history should evaluate"),
        "true|2"
    );
}
#[tokio::test]
async fn popup_history_back_from_departing_document_keeps_first_traversal() {
    assert_popup_consecutive_history_back(true).await;
}
#[tokio::test]
async fn popup_history_back_from_opener_keeps_first_traversal() {
    assert_popup_consecutive_history_back(false).await;
}
#[tokio::test]
async fn lightweight_popup_cross_document_navigation_clears_old_onload_handler() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__popupOnloadEvents = [];
  globalThis.__popupSecondLoadDone = false;
  const firstHtml = `<!doctype html><script>
    opener.__popupOnloadEvents.push("first-script");
    window.onload = () => opener.__popupOnloadEvents.push("first-load");
    window.addEventListener("load", () => opener.__popupOnloadEvents.push("first-listener"));
  <\/script>`;
  const secondHtml = `<!doctype html><script>
    opener.__popupOnloadEvents.push("second-script:" + (window.onload === null));
    window.addEventListener("load", () => {
      opener.__popupOnloadEvents.push("second-load");
      opener.__popupSecondLoadDone = true;
    });
  <\/script>`;
  globalThis.__popupOnloadFirstUrl = URL.createObjectURL(new Blob([firstHtml], { type: "text/html" }));
  globalThis.__popupOnloadSecondUrl = URL.createObjectURL(new Blob([secondHtml], { type: "text/html" }));
  globalThis.__popupOnloadWindow = open(__popupOnloadFirstUrl, "popupOnloadClearWindow");
  return String(__popupOnloadEvents.length);
})()
"#,
        )
        .expect("popup onload clear setup should evaluate");
    assert_eq!(setup, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__popupOnloadEvents.length)",
        "3",
        "first popup document script and load listeners should run",
    )
    .await;

    let reopened = vm
        .eval(
            r#"
(() => {
  if (typeof Object.getOwnPropertyDescriptor(__popupOnloadWindow, "onload").set !== "function") {
    throw new Error("popup script exports replaced the Window handler accessor");
  }
  const reopened = open(__popupOnloadSecondUrl, "popupOnloadClearWindow");
  return [
    reopened === __popupOnloadWindow,
    reopened.history.length,
    __popupOnloadEvents.join("|")
  ].join("|");
})()
"#,
        )
        .expect("popup onload clear reopen should evaluate");
    assert_eq!(reopened, "true|1|first-script|first-load|first-listener");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__popupSecondLoadDone)",
        "true",
        "second popup document load listener should run",
    )
    .await;

    let result = vm
        .eval("globalThis.__popupOnloadEvents.join('|')")
        .expect("popup onload clear events should evaluate");
    assert_eq!(
        result,
        "first-script|first-load|first-listener|second-script:true|second-load"
    );
}
#[test]
fn window_open_closed_named_lightweight_popup_creates_new_window() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              const first = open("about:blank#first", "closedNamedPopup");
              first.close();
              const second = open("about:blank#second", "closedNamedPopup");
              return JSON.stringify({
                sameWindow: first === second,
                firstClosed: first.closed,
                secondClosed: second.closed,
                secondName: second.name,
                secondHref: second.location.href
              });
            })()
            "##,
        )
        .expect("closed named popup reopen probe should evaluate");

    assert_eq!(
        result,
        r##"{"sameWindow":false,"firstClosed":true,"secondClosed":false,"secondName":"closedNamedPopup","secondHref":"about:blank#second"}"##
    );
}
#[tokio::test]
async fn window_open_noopener_lightweight_popup_uses_fresh_session_storage() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_broadcast_channel_page_test_vm_with_loader("https://example.com/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  sessionStorage.clear();
  sessionStorage.setItem("FOO", "BAR");
  globalThis.__noopenerPopupMessages = [];
  const channel = new BroadcastChannel("storage-session-window-noopener-reduced");
  channel.onmessage = event => __noopenerPopupMessages.push(event.data);
  const html = `
    <!doctype html>
    <script>
      const assertions = {
        openerIsNull: opener === null && window.opener === null,
        initial: sessionStorage.getItem("FOO")
      };
      sessionStorage.setItem("FOO", "BAR-NEWWINDOW");
      assertions.afterSet = sessionStorage.getItem("FOO");
      new BroadcastChannel("storage-session-window-noopener-reduced").postMessage(assertions);
      window.close();
    <\/script>
  `;
  const url = URL.createObjectURL(new Blob([html], { type: "text/html" }));
  const popup = open(url, "_blank", "noopener");
  return JSON.stringify({
    returnedNull: popup === null,
    openerFoo: sessionStorage.getItem("FOO"),
    messages: __noopenerPopupMessages.length
  });
})()
"#,
        )
        .expect("noopener popup setup should evaluate");

    assert_eq!(
        result,
        r#"{"returnedNull":true,"openerFoo":"BAR","messages":0}"#
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__noopenerPopupMessages.length)",
        "1",
        "noopener popup should publish its session-storage result",
    )
    .await;
    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
              popup: __noopenerPopupMessages[0],
              openerFoo: sessionStorage.getItem("FOO")
            })"#,
        )
        .expect("noopener popup message should evaluate"),
        r#"{"popup":{"openerIsNull":true,"initial":null,"afterSet":"BAR-NEWWINDOW"},"openerFoo":"BAR"}"#
    );
    let popups = vm.take_pending_popup_activations();
    assert_eq!(popups.len(), 1);
    assert!(matches!(
        popups[0].source(),
        crate::RendererPopupActivationSource::Window {
            window: crate::RendererWindowDocumentSource::RootFrame,
            exposes_opener: false,
            ..
        }
    ));
}
#[tokio::test]
async fn lightweight_popup_session_storage_events_do_not_fire_on_opener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/page.html",
        &loader,
    );

    let result = vm
        .eval(
            r##"
            (() => {
              sessionStorage.clear();
              globalThis.__popupStorageEvents = [];
              addEventListener("storage", event => {
                __popupStorageEvents.push(`${event.key}:${event.newValue}`);
              });
              const popup = open("about:blank#session-event");
              popup.sessionStorage.setItem("k", "v");
              return __popupStorageEvents.length;
            })()
            "##,
        )
        .expect("popup sessionStorage event setup should evaluate");

    assert_eq!(result, "0");
    for _ in 0..4 {
        let _ = vm
            .run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::StorageEvent,
                &loader,
            )
            .await
            .expect("selected dispatcher should drain popup sessionStorage tasks");
    }
    assert_eq!(
        vm.eval("__popupStorageEvents.join('|')")
            .expect("popup sessionStorage event log should evaluate"),
        ""
    );
}
#[tokio::test]
async fn lightweight_popup_local_storage_events_fire_on_opener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/page.html",
        &loader,
    );

    let result = vm
        .eval(
            r##"
            (() => {
              localStorage.clear();
              globalThis.__popupLocalStorageEvents = [];
              addEventListener("storage", event => {
                __popupLocalStorageEvents.push({
                  key: event.key,
                  oldValue: event.oldValue,
                  newValue: event.newValue,
                  url: event.url,
                  storageArea: event.storageArea === localStorage
                });
              });
              const popup = open("about:blank#local-event");
              popup.localStorage.setItem("k", "v");
              return __popupLocalStorageEvents.length;
            })()
            "##,
        )
        .expect("popup localStorage event setup should evaluate");

    assert_eq!(result, "0");
    for _ in 0..4 {
        if vm
            .eval("__popupLocalStorageEvents.length")
            .expect("popup localStorage event length should evaluate")
            == "1"
        {
            break;
        }
        let _ = vm
            .run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::StorageEvent,
                &loader,
            )
            .await
            .expect("selected dispatcher should drain popup localStorage tasks");
    }
    assert_eq!(
        vm.eval("JSON.stringify(__popupLocalStorageEvents)")
            .expect("popup localStorage event log should evaluate"),
        r##"[{"key":"k","oldValue":null,"newValue":"v","url":"about:blank#local-event","storageArea":true}]"##
    );
}
#[test]
fn window_open_lightweight_popup_inherits_opener_viewport_surface() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r##"
            (() => {
              for (const [name, value] of Object.entries({
                innerWidth: 320,
                innerHeight: 240,
                outerWidth: 321,
                outerHeight: 241,
                devicePixelRatio: 2.5
              })) {
                Object.defineProperty(globalThis, name, {
                  configurable: true,
                  get: () => value
                });
              }
              const popup = open("about:blank#surface");
              return JSON.stringify({
                width: popup.innerWidth,
                height: popup.innerHeight,
                outerWidth: popup.outerWidth,
                outerHeight: popup.outerHeight,
                dpr: popup.devicePixelRatio
              });
            })()
            "##,
        )
        .expect("popup viewport surface probe should evaluate");

    assert_eq!(
        result,
        r#"{"width":320,"height":240,"outerWidth":321,"outerHeight":241,"dpr":2.5}"#
    );
}
#[tokio::test]
async fn window_open_non_about_returns_lightweight_popup_and_dispatches_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/base/page.html",
        &loader,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              globalThis.__popupLoadEvents = [];
              const markup = `<!doctype html><title>popup</title>
                <svg onload="this.setAttribute('data-load', [document.readyState, event.target === this, event instanceof Event].join('/'))"></svg>`;
              const url = URL.createObjectURL(new Blob([markup], { type: "text/html" }));
              const popup = open(url);
              popup.onload = () => {
                __popupLoadEvents.push([
                  popup.location.href.startsWith("blob:https://example.com/"),
                  popup.opener === window,
                  typeof popup.close,
                  popup.document.querySelector("svg").getAttribute("data-load")
                ].join("|"));
              };
              return [
                String(popup),
                popup.location.href === "about:blank",
                popup.opener === window,
                typeof popup.close
              ].join("|");
            })()
            "#,
        )
        .expect("non-about popup should be returned synchronously");

    assert_eq!(result, "[object Window]|true|true|function");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupLoadEvents.length)",
        "1",
        "non-about popup load event",
    )
    .await;
    assert_eq!(
        vm.eval("globalThis.__popupLoadEvents.join(',')")
            .expect("popup load event log should evaluate"),
        "true|true|function|complete/true/true"
    );
}
#[tokio::test]
async fn lightweight_popup_load_keeps_live_callback_realms_and_rejects_retired_ones() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://popup-callback-realm.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
globalThis.__popupCallbackRealmEvents = [];
const makeFrame = () => {
  const frame = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(frame);
  return frame;
};
globalThis.__popupSourceWindow = makeFrame().contentWindow;
globalThis.__popupLiveCallbackWindow = makeFrame().contentWindow;
globalThis.__popupRetiredCallbackFrame = makeFrame();
globalThis.__popupRetiredCallbackWindow = __popupRetiredCallbackFrame.contentWindow;
globalThis.__popupRetiredCallback = __popupRetiredCallbackWindow.Function(
  "parent.__popupCallbackRealmEvents.push('retired');"
);
__popupRetiredCallbackFrame.remove();
"removed"
"#,
    )
    .expect("popup callback realms should be created before retirement");
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("removed callback Window should retire through Page tasks");

    assert_eq!(
        vm.eval(
            r#"
(document.body || document.documentElement || document).appendChild(__popupRetiredCallbackFrame);
String(__popupRetiredCallbackWindow !== __popupRetiredCallbackFrame.contentWindow)
"#,
        )
        .expect("reinserted iframe should expose a new Window"),
        "true"
    );

    vm.eval(
        r#"
const popupURL = URL.createObjectURL(new Blob([
  "<!doctype html><title>cross-realm callback</title>"
], { type: "text/html" }));
globalThis.__popupCallbackRealmWindow = __popupSourceWindow.open(popupURL);
__popupCallbackRealmWindow.onload = function(event) {
  __popupCallbackRealmEvents.push([
    "parent", window === top, this === __popupCallbackRealmWindow, event.target === this
  ].join(":"));
};
__popupCallbackRealmWindow.addEventListener("load", __popupRetiredCallback);
__popupCallbackRealmWindow.addEventListener("load", __popupLiveCallbackWindow.Function(
  "event",
  `parent.__popupCallbackRealmEvents.push([
    "child", window === parent.__popupLiveCallbackWindow,
    this === parent.__popupCallbackRealmWindow, event.target === this
  ].join(":"));`
));
"queued"
"#,
    )
    .expect("popup load callbacks should register across Window realms");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupCallbackRealmEvents.includes('child:true:true:true'))",
        "true",
        "popup load callback from another live Window realm",
    )
    .await;
    assert_eq!(
        vm.eval("__popupCallbackRealmEvents.join('|')")
            .expect("popup callback realm events should evaluate"),
        "parent:true:true:true|child:true:true:true",
        "live callback realms must run and reinsertion must not revive a retired callback"
    );
}
#[tokio::test]
async fn lightweight_popup_document_write_during_load_replaces_existing_body() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
            (() => {
              globalThis.__popupWriteDuringLoad = "pending";
              const html = `
                <!doctype html>
                <script>
                  onload = () => {
                    document.write("<body>Filler Text<div id='log'></div>");
                    opener.__popupWriteDuringLoad = document.body.textContent;
                  };
                <\/script>
                <body>FAIL`;
              const url = URL.createObjectURL(new Blob([html], { type: "text/html" }));
              const popup = open(url);
              return popup !== null && __popupWriteDuringLoad;
            })()
            "#,
        )
        .expect("popup document.write during load setup should evaluate");

    assert_eq!(result, "pending");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupWriteDuringLoad)",
        "Filler Text",
        "popup document.write during load",
    )
    .await;

    assert_eq!(
        vm.eval("__popupWriteDuringLoad")
            .expect("popup document.write during load result should evaluate"),
        "Filler Text"
    );
}
#[tokio::test]
async fn lightweight_popup_promise_handshake_survives_source_close() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_page_task_executor_test_vm_with_loader(
        "https://popup-message-handshake.test/page.html",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupHandshakeResult = "pending";
  let resolveReady;
  const ready = new Promise(resolve => { resolveReady = resolve; });
  let popup;
  addEventListener("message", event => {
    if (event.data === "ready") {
      resolveReady({ source: event.source, origin: event.origin });
      return;
    }
    if (event.data && event.data.kind === "response") {
      __popupHandshakeResult = JSON.stringify({
        responseOrigin: event.origin,
        sourceIsPopup: event.source === popup,
        popupClosed: popup.closed,
        sourceWasOpener: event.data.sourceWasOpener,
        requestOrigin: event.data.requestOrigin
      });
    }
  });
  const html = `<!doctype html><script>
    addEventListener("message", event => {
      event.source.postMessage({
        kind: "response",
        sourceWasOpener: event.source === opener,
        requestOrigin: event.origin
      }, event.origin);
      close();
    });
    opener.postMessage("ready", "*");
  <\/script>`;
  popup = open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  ready.then(({ source, origin }) => {
    source.postMessage("request", origin);
  });
  return __popupHandshakeResult;
})()
"#,
        )
        .expect("popup message handshake should schedule");

    assert_eq!(result, "pending");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__popupHandshakeResult === 'pending')",
        "false",
        "popup ready/request/response handshake",
    )
    .await;

    assert_eq!(
        vm.eval("String(globalThis.__popupHandshakeResult)")
            .expect("popup message handshake result should evaluate"),
        r#"{"responseOrigin":"https://popup-message-handshake.test","sourceIsPopup":true,"popupClosed":true,"sourceWasOpener":true,"requestOrigin":"https://popup-message-handshake.test"}"#
    );
}
#[tokio::test]
async fn lightweight_popup_parent_is_self_and_parent_post_message_stays_in_popup() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupParentProbe = [];
  globalThis.__popupParentMessages = [];
  addEventListener("message", event => {
    __popupParentMessages.push(String(event.data));
  });
  const html = `
    <!doctype html>
    <script>
      opener.__popupParentProbe.push({
        parentEqSelf: parent === self,
        topEqSelf: top === self,
        openerEqWindowOpener: opener === window.opener
      });
      const send = data => {
        if (window.parent !== null) {
          window.parent.postMessage("parent:" + data, "*");
        }
        if (window.opener !== null) {
          window.opener.postMessage("opener:" + data, "*");
        }
      };
      send("one");
      send("two");
      send("three");
    <\/script>
  `;
  open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  return __popupParentMessages.length;
})()
"#,
        )
        .expect("popup parent postMessage probe should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupParentMessages.length)",
        "3",
        "popup parent messages",
    )
    .await;

    assert_eq!(
        vm.eval("JSON.stringify({probe: __popupParentProbe, messages: __popupParentMessages})")
            .expect("popup parent postMessage result should evaluate"),
        r#"{"probe":[{"parentEqSelf":true,"topEqSelf":true,"openerEqWindowOpener":true}],"messages":["opener:one","opener:two","opener:three"]}"#
    );
}
#[tokio::test]
async fn lightweight_popup_child_frame_can_message_popup_opener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupChildFrameMessages = [];
  addEventListener("message", event => {
    __popupChildFrameMessages.push(String(event.data));
  });
  const html = `
    <!doctype html>
    <script>
      opener.__popupChildFrameMessages.push("popup-start:" + Boolean(document.documentElement));
      const frame = document.createElement("iframe");
      frame.srcdoc = \`
        <script>
          const payload = [
            parent !== self,
            top === parent,
            parent.opener !== null,
            typeof parent.opener.postMessage
          ].join("|");
          parent.opener.postMessage("child:" + payload, "*");
        <\\/script>
      \`;
      (document.body || document.documentElement || document).appendChild(frame);
    <\/script>
  `;
  open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  return __popupChildFrameMessages.length;
})()
"#,
        )
        .expect("popup child frame opener setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__popupChildFrameMessages.length",
        "2",
        "popup child frame message",
    )
    .await;

    assert_eq!(
        vm.eval("__popupChildFrameMessages.join('|')")
            .expect("popup child frame message should evaluate"),
        "popup-start:true|child:true|true|true|function"
    );
}
#[tokio::test]
async fn lightweight_popup_external_child_frame_can_message_popup_opener() {
    let (child_url, server) = spawn_popup_external_child_frame_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);
    let child_url_literal = serde_json::to_string(&child_url).expect("child URL should serialize");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupExternalChildFrameMessages = [];
  addEventListener("message", event => {{
    __popupExternalChildFrameMessages.push(String(event.data));
  }});
    const html = `
      <!doctype html>
      <iframe src={child_url_literal}></iframe>
      <script>opener.__popupExternalChildFrameMessages.push("popup-start");<\/script>
    `;
  open(URL.createObjectURL(new Blob([html], {{ type: "text/html" }})));
  return __popupExternalChildFrameMessages.length;
}})()
"#
        ))
        .expect("popup external child frame setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__popupExternalChildFrameMessages.length",
        "2",
        "popup external child frame message",
    )
    .await;

    assert_eq!(
        vm.eval("__popupExternalChildFrameMessages.join('|')")
            .expect("popup external child frame message should evaluate"),
        "popup-start|external:true|true|function"
    );
    server
        .await
        .expect("popup external child frame server should finish");
}
#[tokio::test]
async fn lightweight_popup_load_waits_for_external_child_frame_and_focus_handlers() {
    let (child_url, server) = spawn_popup_external_child_frame_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);
    let child_url_literal = serde_json::to_string(&child_url).expect("child URL should serialize");

    let result = vm
        .eval(&format!(
            r##"
(() => {{
  globalThis.__popupChildLoadFocusEvents = [];
  addEventListener("message", event => {{
    __popupChildLoadFocusEvents.push(String(event.data));
  }});
  const html = `
    <!doctype html>
    <input id="popup-input">
    <iframe src={child_url_literal}></iframe>
    <script>
      const frame = document.querySelector("iframe");
      frame.addEventListener("load", () => {{
        opener.__popupChildLoadFocusEvents.push("iframe-load");
      }});
      window.addEventListener("load", () => {{
        opener.__popupChildLoadFocusEvents.push("popup-load");
        frame.focus();
        document.querySelector("#popup-input").focus();
      }});
    <\/script>
  `;
  open(URL.createObjectURL(new Blob([html], {{ type: "text/html" }})));
  return __popupChildLoadFocusEvents.length;
}})()
"##
        ))
        .expect("popup child load/focus setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupChildLoadFocusEvents.length)",
        "5",
        "popup child load/focus events",
    )
    .await;

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  iframeBeforePopup: __popupChildLoadFocusEvents.indexOf("iframe-load") < __popupChildLoadFocusEvents.indexOf("popup-load"),
  popupBeforeFocus: __popupChildLoadFocusEvents.indexOf("popup-load") < __popupChildLoadFocusEvents.indexOf("child-window-focus"),
  focusBeforeBlur: __popupChildLoadFocusEvents.indexOf("child-window-focus") < __popupChildLoadFocusEvents.indexOf("child-window-blur"),
  externalLoadObserved: __popupChildLoadFocusEvents.some(value => value.startsWith("external:"))
})"#
        )
        .expect("popup child load/focus ordering should evaluate"),
        r#"{"iframeBeforePopup":true,"popupBeforeFocus":true,"focusBeforeBlur":true,"externalLoadObserved":true}"#
    );
    server
        .await
        .expect("popup external child frame server should finish");
}
#[tokio::test]
async fn lightweight_popup_post_message_interleaves_opener_promise_waiters() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupWatcherLog = [];
  let waiting = "first";
  addEventListener("message", event => {
    if (!waiting) {
      __popupWatcherLog.push("unexpected:" + event.data);
      return;
    }
    __popupWatcherLog.push("message:" + event.data + ":" + waiting);
    waiting = "";
    Promise.resolve().then(() => {
      __popupWatcherLog.push("microtask-after:" + event.data);
      if (__popupWatcherLog.filter(item => item.startsWith("message:")).length < 3) {
        waiting = "next";
      }
    });
  });
  const html = `
    <!doctype html>
    <script>
      function post_message(data) {
        if (window.parent !== null) {
          window.parent.postMessage(data, { targetOrigin: "*" });
        }
        if (window.opener !== null) {
          window.opener.postMessage(data, { targetOrigin: "*" });
        }
      }
      Promise.reject(new DOMException("", "SecurityError"))
        .catch(error => post_message("open:" + error.name));
      Promise.reject(new DOMException("", "SecurityError"))
        .catch(error => post_message("keys:" + error.name));
      Promise.reject(new DOMException("", "SecurityError"))
        .catch(error => post_message("delete:" + error.name));
    <\/script>
  `;
  open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  return __popupWatcherLog.length;
})()
"#,
        )
        .expect("popup EventWatcher-like postMessage setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupWatcherLog.filter(item => item.startsWith('message:')).length)",
        "3",
        "popup watcher messages",
    )
    .await;

    assert_eq!(
        vm.eval("JSON.stringify(__popupWatcherLog)")
            .expect("popup watcher log should evaluate"),
        r#"["message:open:SecurityError:first","microtask-after:open:SecurityError","message:keys:SecurityError:next","microtask-after:keys:SecurityError","message:delete:SecurityError:next","microtask-after:delete:SecurityError"]"#
    );
}
#[tokio::test]
async fn csp_sandbox_popup_storage_bucket_messages_reach_opener_once() {
    let (popup_url, server) = spawn_csp_sandbox_storage_bucket_popup_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__cspSandboxPopupMessages = [];
  let waiting = "first";
  addEventListener("message", event => {{
    if (!waiting) {{
      __cspSandboxPopupMessages.push("unexpected:" + event.data);
      return;
    }}
    __cspSandboxPopupMessages.push(String(event.data) + ":" + waiting);
    waiting = "";
    Promise.resolve().then(() => {{
      if (__cspSandboxPopupMessages.filter(item => !item.startsWith("unexpected:")).length < 3) {{
        waiting = "next";
      }}
    }});
  }});
  const popup = open({popup_url_literal});
  return String(__cspSandboxPopupMessages.length) + "|" + (popup !== null);
}})()
"#
        ))
        .expect("CSP sandbox popup storage bucket setup should evaluate");

    assert_eq!(result, "0|true");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__cspSandboxPopupMessages.length",
        "3",
        "CSP sandbox popup messages",
    )
    .await;
    server
        .await
        .expect("CSP sandbox popup server should finish");

    assert_eq!(
        vm.eval("JSON.stringify(__cspSandboxPopupMessages)")
            .expect("CSP sandbox popup messages should evaluate"),
        r#"["navigator.storageBuckets.open(): REJECTED: SecurityError:first","navigator.storageBuckets.keys(): REJECTED: SecurityError:next","navigator.storageBuckets.delete(): REJECTED: SecurityError:next"]"#
    );
}
#[tokio::test]
async fn sandbox_child_about_blank_popup_reloads_self_without_escape_and_messages_top() {
    assert_sandbox_child_about_blank_popup_reloads_self_and_messages_top(
        "allow-scripts allow-popups",
        "null",
    )
    .await;
}
#[tokio::test]
async fn sandbox_child_about_blank_popup_reloads_self_with_escape_and_messages_top() {
    assert_sandbox_child_about_blank_popup_reloads_self_and_messages_top(
        "allow-scripts allow-popups allow-popups-to-escape-sandbox",
        "http://127.0.0.1",
    )
    .await;
}
#[tokio::test]
async fn initial_popup_response_finalizes_the_existing_resource_loader() {
    for escape in [false, true] {
        let (popup_url, server) = spawn_lightweight_popup_response_html_server(
            "initial popup",
            "initial popup",
            if escape {
                "Cache-Control: no-store"
            } else {
                "Content-Security-Policy: sandbox allow-scripts"
            },
            "<!doctype html><p>loaded</p>",
        )
        .await;
        let final_url = Url::parse(&popup_url).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let start = format!("http://{}/start", listener.local_addr().unwrap());
        let redirect = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_storage_bucket_partition_request_head(&mut stream)
                .await
                .unwrap();
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {popup_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(&start, &loader);
        if escape {
            vm.set_main_navigation_policy_container(
                crate::document_runtime::DocumentPolicyContainer {
                    response_content_security_policies: vec![
                        "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox".into(),
                    ],
                    ..Default::default()
                },
            );
        }
        vm.eval(&format!("open({start:?}); true")).unwrap();
        let popup_id = vm._context_host.borrow().open_lightweight_popup_ids()[0];
        let scope = crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id);
        let initial = vm
            ._context_host
            .borrow()
            .document_resource_loader_for_dispatch_scope(scope)
            .unwrap();
        wait_for_one_page_resource_completion_selected_task_executor_test_turn(
            &mut vm,
            &loader,
            "initial popup response",
        )
        .await;
        redirect.await.unwrap();
        server.await.unwrap();

        let host = vm._context_host.borrow();
        let committed = host
            .document_resource_loader_for_dispatch_scope(scope)
            .unwrap();
        assert!(committed.shares_authority_with(&initial));
        let context = committed.fetch_context();
        assert_eq!(context.document_url(), &final_url);
        assert_eq!(context.base_url(), &final_url);
        assert_eq!(
            context.origin(),
            host.lightweight_popup_origin(popup_id).unwrap()
        );
        assert_eq!(context.request_origin().is_opaque(), !escape);
        let site = committed.request_client().browser_site_context().unwrap();
        assert_eq!(site.top_frame_origin_url.as_ref(), Some(&final_url));
    }
}

#[tokio::test]
async fn popup_history_keeps_an_explicit_blank_after_the_first_commit() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_page_task_executor_test_vm_with_loader("https://example.com/", &loader);
    vm.eval(
        r#"
        globalThis.pages = ['a', 'b'].map(label =>
            URL.createObjectURL(new Blob([label], {type: 'text/html'})));
        globalThis.popup = open(pages[0], 'report');
        "#,
    )
    .unwrap();
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "first popup page",
    )
    .await;
    vm.eval("popup.location.assign('about:blank')").unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "popup.document.URL",
        "about:blank",
        "explicit blank document",
    )
    .await;
    assert_eq!(
        vm.eval("[popup.history.length, popup.navigation.canGoBack, popup.navigation.currentEntry.index].join('|')").unwrap(),
        "2|true|1"
    );
    vm.eval("popup.history.replaceState(null, '', 'about:blank#kept')")
        .unwrap();
    vm.eval("open(pages[1], 'report')").unwrap();
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup page after explicit blank",
    )
    .await;
    assert_eq!(
        vm.eval(
            r#"[
                popup.history.length,
                popup.navigation.currentEntry.index,
                popup.navigation.entries().map(entry => entry.url).join() === [pages[0], 'about:blank#kept', pages[1]].join()
            ].join('|')"#
        ).unwrap(),
        "3|2|true"
    );
    vm.eval("popup.close(); pages.forEach(url => URL.revokeObjectURL(url))")
        .unwrap();
}

#[test]
fn initial_popup_history_rewrites_only_the_blank_documents_fragment() {
    let mut vm = new_storage_test_vm("https://example.com/opener");
    assert_eq!(
        vm.eval(
            r##"(() => {
                const popup = open('about:blank');
                const attempts = ['/popup', '#fragment', location.href].map(target => {
                    try {
                        popup.history.replaceState(null, '', target);
                        return 'accepted';
                    } catch (error) {
                        return error.name;
                    }
                });
                popup.history.replaceState(null, '');
                attempts.push(popup.location.href);
                popup.history.replaceState(null, '', 'about:blank#fragment');
                attempts.push(popup.location.href);
                return attempts.join('|');
            })()"##
        )
        .unwrap(),
        "SecurityError|SecurityError|SecurityError|about:blank|about:blank#fragment"
    );
}

#[test]
fn popup_blank_commit_preserves_the_document_opened_by_currententrychange() {
    for action in [
        "open('about:blank?first', 'report')",
        "popup.location.assign('about:blank?first')",
    ] {
        let mut vm = new_storage_test_vm("https://example.com/");
        vm.eval(
            r#"
            globalThis.popup = open('', 'report');
            popup.navigation.oncurrententrychange = () => {
                popup.navigation.oncurrententrychange = null;
                popup.location.assign('about:blank?second');
                globalThis.second = popup.document;
            };
            "#,
        )
        .unwrap();
        vm.eval(action).unwrap();
        assert_eq!(
            vm.eval("[popup.document === globalThis.second, popup.location.href].join('|')")
                .unwrap(),
            "true|about:blank?second",
            "{action}"
        );
    }
}

async fn take_popup_request(listener: &TcpListener, path: &str) -> tokio::net::TcpStream {
    let (mut stream, _) =
        tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
            .await
            .unwrap_or_else(|_| panic!("popup never requested {path}"))
            .unwrap();
    let request = read_storage_bucket_partition_request_head(&mut stream)
        .await
        .unwrap();
    assert_eq!(request.split_ascii_whitespace().nth(1), Some(path));
    stream
}

async fn finish_popup_response(
    vm: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
    mut stream: tokio::net::TcpStream,
    body: Option<&str>,
) {
    let response = match body {
        Some(html) => format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        ),
        None => "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_owned(),
    };
    stream.write_all(response.as_bytes()).await.unwrap();
    drop(stream);
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        vm,
        loader,
        "popup navigation",
    )
    .await;
}

#[tokio::test]
async fn popup_currententrychange_keeps_the_committed_document_when_next_response_is_ignored() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    vm.eval("globalThis.popup = open('/a', 'report')").unwrap();
    let a = take_popup_request(&listener, "/a").await;
    finish_popup_response(&mut vm, &loader, a, Some("<p>A</p>")).await;
    vm.eval(
        r#"
        globalThis.first = popup.document;
        globalThis.bEvents = [];
        popup.navigation.oncurrententrychange = () => {
            popup.navigation.oncurrententrychange = null;
            globalThis.second = popup.document;
            popup.location.assign('/c');
        };
        open('/b', 'report');
        "#,
    )
    .unwrap();
    let b = take_popup_request(&listener, "/b").await;
    let html = r#"<script>
        opener.bEvents.push('script');
        window.addEventListener('load', () => opener.bEvents.push('load'));
    </script><p>B</p><iframe srcdoc="<script>parent.opener.bEvents.push('frame')</script>"></iframe>"#;
    finish_popup_response(&mut vm, &loader, b, Some(html)).await;
    let c = take_popup_request(&listener, "/c").await;
    let state = r#"[
        popup.document === second, second !== first, popup.document.body.textContent,
        popup.location.pathname, new URL(popup.document.URL).pathname,
        new URL(popup.navigation.currentEntry.url).pathname, popup.history.length
    ].join('|')"#;
    assert_eq!(vm.eval(state).unwrap(), "true|true|B|/b|/b|/b|2");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "bEvents.join('|')",
        "script|frame|load",
        "committed popup should finish loading while a later navigation is pending",
    )
    .await;
    finish_popup_response(&mut vm, &loader, c, None).await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(vm.eval(state).unwrap(), "true|true|B|/b|/b|/b|2");
    assert_eq!(vm.eval("bEvents.join('|')").unwrap(), "script|frame|load");

    // A synchronous replacement must still stop the retired document's scripts.
    vm.eval(
        r#"
        globalThis.ranScript = false;
        popup.navigation.oncurrententrychange = () => {
            popup.navigation.oncurrententrychange = null;
            popup.location.assign('about:blank?replacement');
        };
        popup.location.assign('/d');
        "#,
    )
    .unwrap();
    let d = take_popup_request(&listener, "/d").await;
    finish_popup_response(
        &mut vm,
        &loader,
        d,
        Some("<script>opener.ranScript = true</script>"),
    )
    .await;
    assert_eq!(
        vm.eval("[popup.document.URL, ranScript].join('|')")
            .unwrap(),
        "about:blank?replacement|false"
    );
}

#[tokio::test]
async fn popup_pending_script_survives_an_ignored_navigation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    vm.eval("globalThis.events = []; globalThis.popup = open('/a')")
        .unwrap();
    let a = take_popup_request(&listener, "/a").await;
    let html = r#"<script src="/slow.js"></script><script>
        opener.events.push('inline');
        window.addEventListener('load', () => opener.events.push('load'));
    </script>"#;
    finish_popup_response(&mut vm, &loader, a, Some(html)).await;
    let mut script = take_popup_request(&listener, "/slow.js").await;
    vm.eval("popup.location.assign('/ignored')").unwrap();
    let ignored = take_popup_request(&listener, "/ignored").await;
    finish_popup_response(&mut vm, &loader, ignored, None).await;
    assert_eq!(vm.eval("events.length").unwrap(), "0");
    script
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nConnection: close\r\n\r\nopener.events.push('external');")
        .await
        .unwrap();
    drop(script);
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "events.join('|')",
        "external|inline|load",
        "ignored popup navigation should retain the parser script and its continuation",
    )
    .await;
}

#[tokio::test]
async fn popup_redirected_traversal_replaces_only_the_target_document() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    vm.eval("globalThis.popup = open('/a', 'report')").unwrap();
    let a = take_popup_request(&listener, "/a").await;
    finish_popup_response(&mut vm, &loader, a, Some("<p>A</p>")).await;
    vm.eval(
        r#"
        popup.history.pushState(2, '', '/go');
        globalThis.key = popup.navigation.currentEntry.key;
        popup.location.assign('/c');
        "#,
    )
    .unwrap();
    let c = take_popup_request(&listener, "/c").await;
    finish_popup_response(&mut vm, &loader, c, Some("<p>C</p>")).await;
    vm.eval("popup.history.back()").unwrap();
    let mut go = take_popup_request(&listener, "/go").await;
    go.write_all(
        b"HTTP/1.1 302 Found\r\nLocation: /d\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    drop(go);
    let d = take_popup_request(&listener, "/d").await;
    finish_popup_response(&mut vm, &loader, d, Some("<p>D</p>")).await;
    let snapshot = r#"[
        popup.location.pathname, popup.navigation.currentEntry.key !== key,
        popup.history.state === null, popup.navigation.canGoForward
    ].join('|')"#;
    assert_eq!(vm.eval(snapshot).unwrap(), "/d|true|true|true");
    vm.eval("popup.history.back()").unwrap();
    let previous = take_popup_request(&listener, "/a").await;
    finish_popup_response(&mut vm, &loader, previous, Some("<p>A</p>")).await;
    assert_eq!(vm.eval("popup.document.body.textContent").unwrap(), "A");
}

#[tokio::test]
async fn popup_location_commits_use_the_live_history_and_publish_activation_before_events() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    vm.eval("globalThis.popup = open('/a', 'report')").unwrap();
    let a = take_popup_request(&listener, "/a").await;
    finish_popup_response(&mut vm, &loader, a, Some("<title>A</title>")).await;

    vm.eval(
        r#"
        globalThis.changes = [];
        popup.navigation.oncurrententrychange = event => {
            const nav = popup.navigation;
            changes.push([
                event.navigationType, nav.activation.navigationType, popup.document.title,
                nav.activation.entry === nav.currentEntry, event.from.key === nav.activation.from.key,
                popup.history.length
            ].join('|'));
        };
        popup.location.assign('/b');
        "#,
    )
    .unwrap();
    let b = take_popup_request(&listener, "/b").await;
    finish_popup_response(&mut vm, &loader, b, Some("<title>B</title>")).await;
    vm.eval("popup.location.replace('/c')").unwrap();
    let c = take_popup_request(&listener, "/c").await;
    finish_popup_response(&mut vm, &loader, c, Some("<title>C</title>")).await;
    assert_eq!(
        vm.eval("changes.join(',')").unwrap(),
        "push|push|B|true|true|2,replace|replace|C|true|true|2"
    );

    vm.eval(
        r#"
        popup.navigation.oncurrententrychange = null;
        popup.history.replaceState(1, '');
        globalThis.outgoing = popup.navigation.activation;
        popup.location.reload();
        "#,
    )
    .unwrap();
    let reload = take_popup_request(&listener, "/c").await;
    assert_eq!(
        vm.eval(
            r#"
            popup.history.pushState(2, '', '/d');
            globalThis.pushed = popup.navigation.currentEntry.key;
            popup.navigation.activation === outgoing
            "#,
        )
        .unwrap(),
        "true"
    );
    finish_popup_response(&mut vm, &loader, reload, Some("<title>Reload</title>")).await;
    assert_eq!(
        vm.eval(
            r#"[
                popup.document.title, popup.location.pathname, popup.history.length,
                popup.history.state === null, popup.navigation.activation.navigationType,
                popup.navigation.currentEntry.key === pushed, popup.navigation.activation.from.key === pushed,
                popup.navigation.entries()[1].sameDocument
            ].join('|')"#,
        )
        .unwrap(),
        "Reload|/c|3|true|reload|true|true|false"
    );
    vm.eval("popup.history.back()").unwrap();
    let back = take_popup_request(&listener, "/c").await;
    finish_popup_response(&mut vm, &loader, back, Some("<title>Back</title>")).await;
    assert_eq!(
        vm.eval(
            "[popup.document.title, popup.history.state, popup.navigation.canGoForward].join('|')"
        )
        .unwrap(),
        "Back|1|true"
    );
}

#[tokio::test]
async fn popup_pending_back_preserves_replace_state_in_the_forward_entry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    for (action, path) in [
        ("globalThis.popup = open('/a', 'report')", "/a"),
        ("popup.location.assign('/b')", "/b"),
    ] {
        vm.eval(action).unwrap();
        let request = take_popup_request(&listener, path).await;
        finish_popup_response(&mut vm, &loader, request, Some("<p>page</p>")).await;
    }
    vm.eval("popup.history.back()").unwrap();
    let back = take_popup_request(&listener, "/a").await;
    vm.eval(
        r#"
        popup.history.replaceState({ value: 42 }, '', '/edited');
        globalThis.editedId = popup.navigation.currentEntry.id;
        "#,
    )
    .unwrap();
    finish_popup_response(&mut vm, &loader, back, Some("<p>A</p>")).await;
    assert_eq!(
        vm.eval(
            r#"[
                popup.location.pathname, popup.history.length, popup.navigation.canGoForward,
                popup.navigation.entries()[1].id === editedId,
                new URL(popup.navigation.entries()[1].url).pathname
            ].join('|')"#
        )
        .unwrap(),
        "/a|2|true|true|/edited"
    );
    vm.eval("popup.history.forward()").unwrap();
    let forward = take_popup_request(&listener, "/edited").await;
    finish_popup_response(&mut vm, &loader, forward, Some("<p>B</p>")).await;
    assert_eq!(
        vm.eval("[popup.location.pathname, popup.history.state.value, popup.navigation.currentEntry.id === editedId].join('|')").unwrap(),
        "/edited|42|true"
    );
}

#[tokio::test]
async fn popup_history_keeps_the_forward_list_until_the_response_commits() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    vm.eval(
        r#"
        globalThis.popupState = () => {
            const nav = popup.navigation;
            return [
                popup.location.pathname, new URL(popup.document.URL).pathname,
                popup.history.length, nav.canGoBack, nav.canGoForward, nav.currentEntry.index,
                nav.entries().map(entry => new URL(entry.url).pathname).join(',')
            ].join('|');
        };
        "#,
    )
    .unwrap();
    let a = "/a|/a|1|false|false|0|/a";
    let b = "/b|/b|2|true|false|1|/a,/b";
    let c = "/c|/c|3|true|false|2|/a,/b,/c";
    let back_at_a = "/a|/a|3|false|true|0|/a,/b,/c";
    let d = "/d|/d|2|true|false|1|/a,/d";
    let page = Some("<p>1</p>");
    for (action, path, response, before, after) in [
        (
            "globalThis.popup = open('/a', 'report'); true",
            "/a",
            page,
            None,
            a,
        ),
        ("open('/b', 'report') === popup", "/b", page, Some(a), b),
        ("popup.location.assign('/c'); true", "/c", page, Some(b), c),
        ("popup.history.go(-2); true", "/a", page, Some(c), back_at_a),
        (
            "open('/204', 'report') === popup",
            "/204",
            None,
            Some(back_at_a),
            back_at_a,
        ),
        (
            "popup.location.assign('/d'); true",
            "/d",
            page,
            Some(back_at_a),
            d,
        ),
    ] {
        assert_eq!(vm.eval(action).unwrap(), "true", "{action}");
        // Keep the response gated until the request and the outgoing
        // document's complete history projection have both been observed.
        let stream = take_popup_request(&listener, path).await;
        if let Some(before) = before {
            assert_eq!(vm.eval("popupState()").unwrap(), before, "pending {action}");
        }
        finish_popup_response(&mut vm, &loader, stream, response).await;
        assert_eq!(
            vm.eval("popupState()").unwrap(),
            after,
            "completed {action}"
        );
    }
}

#[tokio::test]
async fn ignored_named_popup_navigation_preserves_document_and_history() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nContent-Length: 8\r\nConnection: close\r\n\r\n<p>1</p>";
        let empty = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
        for (path, response) in [
            (
                "/start",
                "HTTP/1.1 302 Found\r\nLocation: /original\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ),
            ("/original", page),
            ("/204", empty),
            (
                "/205",
                "HTTP/1.1 205 Reset Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ),
            ("/second", page),
            ("/original", empty),
            ("/original", page),
            (
                "/original",
                "HTTP/1.1 302 Found\r\nLocation: /reloaded\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ),
            ("/reloaded", page),
            ("/second", page),
            ("/reloaded", page),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_storage_bucket_partition_request_head(&mut stream)
                .await
                .unwrap();
            assert_eq!(request.split_ascii_whitespace().nth(1), Some(path));
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&origin, &loader);
    vm.eval(&format!(
        "globalThis.popup = open('{origin}/start', 'report'); true"
    ))
    .unwrap();
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "original named popup",
    )
    .await;
    vm.eval("globalThis.original = popup.document; true")
        .unwrap();
    for action in [
        format!("open('{origin}/204', 'report') === popup"),
        format!("popup.location.replace('{origin}/205'); true"),
    ] {
        assert_eq!(vm.eval(&action).unwrap(), "true");
        wait_for_one_page_resource_completion_selected_task_executor_test_turn(
            &mut vm,
            &loader,
            "ignored popup HTTP response",
        )
        .await;
        assert_eq!(
            vm.eval(
                "[popup.location.href, popup.document === original, popup.history.length].join('|')"
            )
            .unwrap(),
            format!("{origin}/original|true|1"),
            "{action}"
        );
    }
    // The first Back is ignored. A second Back must still reach the
    // committed redirect destination using the same history step.
    for (action, expected) in [
        ("open('/second', 'report')", "second"),
        ("popup.history.back()", "second"),
        ("popup.history.back()", "original"),
        // Reload must retain the forward list and replace only the current URL.
        ("popup.location.reload()", "reloaded"),
        ("popup.history.forward()", "second"),
        ("popup.history.back()", "reloaded"),
    ] {
        vm.eval(action).unwrap();
        wait_for_one_page_resource_completion_selected_task_executor_test_turn(
            &mut vm,
            &loader,
            "popup history traversal",
        )
        .await;
        assert_eq!(
            vm.eval("[popup.location.href, popup.history.length].join('|')")
                .unwrap(),
            format!("{origin}/{expected}|2"),
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn ignored_initial_popup_response_restores_the_creators_empty_document() {
    let opener = Url::parse("http://opener.test/base/page.html").unwrap();
    for (response, current_url) in [
        (
            "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
            "about:blank#kept",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Disposition: attachment\r\nContent-Type: text/html\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest",
            "about:blank",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/file", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_storage_bucket_partition_request_head(&mut stream)
                .await
                .unwrap();
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(opener.as_str(), &loader);
        vm.eval(&format!("globalThis.popup = open({target:?}); true"))
            .unwrap();
        if current_url != "about:blank" {
            // Establish a fragment entry before rewriting it while the first
            // network navigation is pending.
            vm.eval("popup.location.href = 'about:blank#seed'").unwrap();
            vm.eval(&format!(
                "popup.history.replaceState(null, '', {current_url:?})"
            ))
            .unwrap();
        }
        let popup_id = vm._context_host.borrow().open_lightweight_popup_ids()[0];
        let scope = crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id);
        let initial = vm
            ._context_host
            .borrow()
            .document_resource_loader_for_dispatch_scope(scope)
            .unwrap();
        wait_for_one_page_resource_completion_selected_task_executor_test_turn(
            &mut vm,
            &loader,
            "ignored initial popup response",
        )
        .await;
        server.await.unwrap();
        assert_eq!(
            vm.eval("[popup.location.href, popup.document.URL, popup.history.length].join('|')")
                .unwrap(),
            format!("{current_url}|{current_url}|1")
        );
        let host = vm._context_host.borrow();
        let current = host
            .document_resource_loader_for_dispatch_scope(scope)
            .unwrap();
        assert!(current.shares_authority_with(&initial));
        let context = current.fetch_context();
        assert_eq!(context.document_url().as_str(), current_url);
        assert_eq!(context.base_url(), &opener);
        assert_eq!(context.origin(), "http://opener.test");
        assert_eq!(
            host.lightweight_popup_document_url(popup_id).as_ref(),
            Some(context.document_url())
        );
        assert_eq!(
            host.lightweight_popup_origin(popup_id).as_deref(),
            Some(context.origin())
        );
    }
}

#[tokio::test]
async fn sandbox_child_inside_popup_cannot_navigate_popup_top() {
    let (popup_url, server) = spawn_sandbox_child_top_navigation_popup_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__sandboxPopupTopNavigationMessages = [];
  addEventListener("message", event => {{
    __sandboxPopupTopNavigationMessages.push(String(event.data));
    event.source.close();
  }});
  window.open({popup_url_literal});
  return __sandboxPopupTopNavigationMessages.length;
}})()
"#
        ))
        .expect("sandbox popup top navigation setup should evaluate");
    assert_eq!(setup, "0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__sandboxPopupTopNavigationMessages.length",
        "1",
        "sandbox popup top navigation message",
    )
    .await;
    server
        .await
        .expect("sandbox popup top navigation server should finish");

    assert_eq!(
        vm.eval("__sandboxPopupTopNavigationMessages.join('|')")
            .expect("sandbox popup top navigation message should evaluate"),
        "cannot navigate"
    );
}
#[tokio::test]
async fn window_open_204_popup_ignores_navigation_and_preserves_initial_empty_history() {
    let (popup_url, loaded_url, server) = spawn_lightweight_popup_204_then_loaded_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popup204Events = [];
  const popup = open({popup_url_literal});
  popup.onload = () => __popup204Events.push("load");
  globalThis.__popup204 = popup;
  return [
    popup.location.href,
    popup.history.length
  ].join("|");
}})()
"#
        ))
        .expect("204 popup setup should evaluate");
    assert_eq!(setup, "about:blank|1");

    let result = vm
        .eval(
            r#"
(() => {
  __popup204.location.href = "about:blank#foo";
  return [
    __popup204.location.href,
    __popup204.location.hash,
    __popup204.history.length,
    __popup204Events.join("|")
  ].join("|");
})()
"#,
        )
        .expect("204 popup fragment navigation result should evaluate");

    assert_eq!(result, "about:blank#foo|#foo|1|");

    wait_for_one_page_resource_completion_executor_test_turn(&mut vm, "popup 204 completion").await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("post-fragment popup work should use the selected-task dispatcher");
    assert_eq!(
        vm.eval("[__popup204.location.href, __popup204.location.hash, __popup204.history.length, __popup204Events.join('|')].join('|')")
            .expect("post-204 ignored popup fragment state should evaluate"),
        "about:blank#foo|#foo|1|"
    );

    let after_navigation = vm
        .eval(
            r#"
(() => {
  globalThis.__popup204Messages = [];
  addEventListener("message", event => __popup204Messages.push(event.data));
  const code = `
    window.onload = () => {
      window.opener.postMessage("loaded", "*")
    }
  `;
  __popup204.location.href = "resources/code-injector.html?2&pipe=sub(none)&code=" + encodeURIComponent(code);
  return [
    __popup204.location.href,
    __popup204.history.length,
    __popup204Messages.length
  ].join("|");
})()
"#
        )
        .expect("204 popup follow-up navigation should evaluate");
    assert_eq!(after_navigation, "about:blank#foo|1|0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__popup204Messages.length",
        "1",
        "popup 204 follow-up load message",
    )
    .await;
    server.await.expect("popup 204 server should finish");
    let expected_loaded_url_prefix =
        loaded_url.trim_end_matches("loaded.html").to_owned() + "resources/code-injector.html";
    assert!(
        vm.eval("__popup204.location.href")
            .unwrap()
            .starts_with(&expected_loaded_url_prefix)
    );
    assert_eq!(
        vm.eval("[__popup204.history.length, __popup204Messages.join('|')].join('|')")
            .expect("popup 204 loaded result should evaluate"),
        "1|loaded"
    );
}
#[tokio::test]
async fn window_open_without_url_replaces_initial_empty_history_on_first_navigation() {
    let (origin, server) = spawn_lightweight_popup_relative_navigation_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&origin)
        .expect("popup server origin")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__initialEmptyPopupMessages = [];
  addEventListener("message", event => __initialEmptyPopupMessages.push(event.data));
  const popup = open();
  globalThis.__initialEmptyPopup = popup;
  const initial = [popup.location.href, popup.history.length].join("|");
  popup.location.href = "resources/popup.html?1";
  return [initial, __initialEmptyPopupMessages.length].join("|");
})()
"#,
        )
        .expect("initial empty popup navigation setup should evaluate");
    assert_eq!(setup, "about:blank|1|0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__initialEmptyPopupMessages.length",
        "1",
        "initial empty popup replacement load message",
    )
    .await;
    assert_eq!(
        vm.eval(
            "[__initialEmptyPopup.location.href, __initialEmptyPopup.history.length, __initialEmptyPopupMessages.join('|')].join('|')"
        )
        .expect("initial empty popup replacement result should evaluate"),
        format!("{origin}/base/resources/popup.html?1|1|loaded")
    );

    vm.eval("__initialEmptyPopup.location.href = 'resources/popup.html?2'")
        .expect("second opener-relative popup navigation should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__initialEmptyPopupMessages.length",
        "2",
        "second opener-relative popup load message",
    )
    .await;
    assert_eq!(
        vm.eval(
            "[__initialEmptyPopup.location.href, __initialEmptyPopup.history.length, __initialEmptyPopupMessages.join('|')].join('|')"
        )
        .expect("second opener-relative popup result should evaluate"),
        format!("{origin}/base/resources/popup.html?2|2|loaded|loaded")
    );
    let request_paths = server
        .await
        .expect("popup relative navigation server should finish");
    assert_eq!(
        request_paths,
        vec![
            "/base/resources/popup.html?1".to_owned(),
            "/base/resources/popup.html?2".to_owned(),
        ]
    );
}
#[tokio::test]
async fn window_open_document_with_initial_iframe_keeps_one_joint_history_entry() {
    let (popup_url, server) = spawn_lightweight_popup_response_html_server(
        "popup initial iframe history test server",
        "popup initial iframe history",
        "",
        r#"<!doctype html>
<script>
  opener.postMessage("script:" + history.length, "*");
  onload = () => opener.postMessage("load:" + history.length, "*");
</script>
<iframe srcdoc="<!doctype html><p>child</p>"></iframe>"#,
    )
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&popup_url, &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let setup = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupInitialIframeHistory = [];
  addEventListener("message", event => {{
    __popupInitialIframeHistory.push(String(event.data));
  }});
  window.open({popup_url_literal});
  return __popupInitialIframeHistory.length;
}})()
"#
        ))
        .expect("popup initial iframe history setup should evaluate");
    assert_eq!(setup, "0");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__popupInitialIframeHistory.length",
        "2",
        "popup initial iframe history messages",
    )
    .await;
    server
        .await
        .expect("popup initial iframe history server should finish");
    assert_eq!(
        vm.eval("__popupInitialIframeHistory.join('|')")
            .expect("popup initial iframe history result should evaluate"),
        "script:1|load:1"
    );
}
#[tokio::test]
async fn lightweight_popup_javascript_url_navigation_runs_async_with_opener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__topMarker = 7;
  globalThis.__popupHrefEvents = [];
  const popup = open();
  popup.location.href = "javascript:window.opener.__popupHrefEvents.push('href:' + (window.opener.__topMarker === 7) + ':' + (document.defaultView === window));";
  __popupHrefEvents.push("after-setter");
  return [
    __popupHrefEvents.join("|"),
    popup.location.href,
    popup.opener === window
  ].join("|");
})()
"#,
    )
    .expect("popup javascript location setup should evaluate");

    assert_eq!(setup, "after-setter|about:blank|true");
    vm.drain_pending_child_frame_work_for_test();
    assert!(
        vm.run_next_due_timer_callback_for_test(&loader)
            .await
            .expect("popup javascript location timer should run"),
        "javascript: location navigation must enter through its exact timer turn"
    );
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval("__popupHrefEvents.join('|')")
            .expect("popup href javascript URL events should evaluate"),
        "after-setter|href:true:true"
    );

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__popupOpenEvents = [];
  const popup = open("javascript:window.opener.__popupOpenEvents.push('open:' + (window.opener.__topMarker === 7) + ':' + (document.defaultView === window));");
  __popupOpenEvents.push("after-open");
  return [
    __popupOpenEvents.join("|"),
    popup.location.href,
    popup.opener === window
  ].join("|");
})()
"#,
    )
    .expect("popup javascript open setup should evaluate");

    assert_eq!(setup, "after-open|about:blank|true");
    vm.drain_pending_child_frame_work_for_test();
    assert!(
        vm.run_next_due_timer_callback_for_test(&loader)
            .await
            .expect("popup javascript open timer should run"),
        "javascript: open navigation must enter through its exact timer turn"
    );
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval("__popupOpenEvents.join('|')")
            .expect("popup open javascript URL events should evaluate"),
        "after-open|open:true:true"
    );
}
#[tokio::test]
async fn lightweight_popup_javascript_url_string_completion_replaces_document() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__stringCompletionPopup = open();
  __stringCompletionPopup.location.href =
    "javascript:'<!doctype html><main id=javascript-url-result>replaced</main>'";
  return `${__stringCompletionPopup.location.href}|${__stringCompletionPopup.document.body.textContent}`;
})()
"#,
        )
        .expect("popup javascript string completion setup should evaluate");

    assert_eq!(setup, "about:blank|");
    vm.drain_pending_child_frame_work_for_test();
    assert!(
        vm.run_next_due_timer_callback_for_test(&loader)
            .await
            .expect("popup javascript URL timer should run")
    );
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r##"JSON.stringify([
  __stringCompletionPopup.location.href,
  __stringCompletionPopup.document.querySelector("#javascript-url-result").textContent,
  __stringCompletionPopup.document.defaultView === __stringCompletionPopup,
  __stringCompletionPopup.opener === window
])"##,
        )
        .expect("popup javascript string completion should replace the document"),
        r#"["about:blank","replaced",true,true]"#
    );
}
#[tokio::test]
async fn loaded_lightweight_popup_can_replace_itself_from_javascript_url_string_completion() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const html = `<!doctype html><script>
    open("javascript:'<main id=javascript-url-self-result>self replaced</main>'", "_self");
  <\/script>`;
  globalThis.__selfReplacingPopup =
    open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  return __selfReplacingPopup.document.body.textContent;
})()
"#,
        )
        .expect("self-replacing popup setup should evaluate"),
        ""
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(Boolean(__selfReplacingPopup.document.querySelector('#javascript-url-self-result')))",
        "true",
        "loaded popup javascript URL string completion",
    )
    .await;
    assert_eq!(
        vm.eval(
            "__selfReplacingPopup.document.querySelector('#javascript-url-self-result').textContent",
        )
        .expect("self-replaced popup document should remain observable"),
        "self replaced"
    );
}
#[tokio::test]
async fn popup_javascript_url_string_document_keeps_inherited_frame_src_policy() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://popup-javascript-url-frame-csp.test/",
        &loader,
    );
    vm.set_response_content_security_policies(&["frame-src 'none'".to_owned()]);

    assert_eq!(
        vm.eval(
            r#"
(() => {
  globalThis.__popupJavascriptUrlFrameCspEvents = [];
  addEventListener("message", event => {
    __popupJavascriptUrlFrameCspEvents.push(String(event.data));
  });
  globalThis.__javascriptUrlCspPopup = open();
  __javascriptUrlCspPopup.addEventListener("securitypolicyviolation", event => {
    __javascriptUrlCspPopup.opener.postMessage(
      `${event.violatedDirective}:${event.blockedURI}`, "*");
  });
  const markup = '<iframe src="https://blocked-frame.test/fail.html"></iframe>';
  __javascriptUrlCspPopup.location.href = "javascript:" + JSON.stringify(markup);
  return __popupJavascriptUrlFrameCspEvents.length;
})()
"#,
        )
        .expect("popup javascript URL inherited CSP setup should evaluate"),
        "0"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .lightweight_popup_policy_container(1)
            .expect("popup policy container")
            .response_content_security_policies
            .iter()
            .map(|policy| policy.as_str())
            .collect::<Vec<_>>(),
        ["frame-src 'none'".to_owned()]
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(Boolean(__javascriptUrlCspPopup.document.querySelector('iframe')))",
        "true",
        "popup javascript URL replacement iframe",
    )
    .await;
    assert_eq!(
        vm.eval(
            r#"(() => {
  const frame = __javascriptUrlCspPopup.document.querySelector('iframe');
  return `${frame.contentWindow !== null}|${frame.contentDocument !== null}`;
})()"#,
        )
        .expect("popup javascript URL nested frame projection should be observable"),
        "true|true"
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupJavascriptUrlFrameCspEvents.length)",
        "1",
        "popup javascript URL inherited frame-src violation",
    )
    .await;
    assert_eq!(
        vm.eval("__popupJavascriptUrlFrameCspEvents.join('|')")
            .expect("popup javascript URL inherited CSP result should evaluate"),
        "frame-src:https://blocked-frame.test/fail.html"
    );
    assert_eq!(
        vm.eval("__javascriptUrlCspPopup.location.href")
            .expect("popup javascript URL replacement should retain its prior URL"),
        "about:blank"
    );
}
#[tokio::test]
async fn lightweight_popup_javascript_url_uses_inline_navigation_csp_not_eval_csp() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut allowed = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/base/page.html",
        &loader,
    );
    allowed.set_response_content_security_policies(&[
        "script-src 'unsafe-hashes' 'sha256-IIiAJ8UuliU8o1qAv6CV4P3R8DeTf/v3MrsCwXW171Y='"
            .to_owned(),
    ]);

    assert_eq!(
        allowed
            .eval(
                r#"
(() => {
  globalThis.__javascriptUrlMessages = [];
  globalThis.__javascriptUrlViolations = [];
  onmessage = event => __javascriptUrlMessages.push(event.data);
  document.addEventListener("securitypolicyviolation", event => {
    __javascriptUrlViolations.push(`${event.effectiveDirective}:${event.blockedURI}`);
  });
  return open("javascript:opener.postMessage('pass', '*')") !== null;
})()
"#,
            )
            .expect("allowed javascript URL setup should evaluate"),
        "true"
    );
    // V8 foreground work can run between popup load, the javascript: task
    // and message delivery. The number of intervening turns is unbounded.
    advance_page_task_executor_until_eval_equals(
        &mut allowed,
        &loader,
        "String(__javascriptUrlMessages.length)",
        "1",
        "popup javascript URL allowed by the inline navigation hash",
    )
    .await;
    assert_eq!(
        allowed
            .eval("JSON.stringify([__javascriptUrlMessages, __javascriptUrlViolations])")
            .expect("javascript URL CSP result should evaluate"),
        r#"[["pass"],[]]"#
    );

    let mut blocked = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/base/page.html",
        &loader,
    );
    blocked.set_response_content_security_policies(&["script-src 'none'".to_owned()]);
    assert_eq!(
        blocked
            .eval(
                r#"
(() => {
  const violations = [];
  document.addEventListener("securitypolicyviolation", event => {
    violations.push(`${event.effectiveDirective}:${event.blockedURI}`);
  });
  globalThis.__blockedJavascriptUrlViolations = violations;
  const popup = open("javascript:opener.postMessage('blocked', '*')");
  return `${popup === null}|${violations.join(',')}`;
})()
"#,
            )
            .expect("blocked javascript URL setup should evaluate"),
        "true|"
    );
    assert_eq!(
        drain_pre_domcontentloaded_non_script_page_tasks_for_test(&mut blocked),
        1
    );
    assert_eq!(
        blocked
            .eval("globalThis.__blockedJavascriptUrlViolations.join(',')")
            .expect("queued javascript URL CSP violation should be observable"),
        "script-src-elem:inline"
    );
}
#[tokio::test]
async fn lightweight_popup_javascript_url_eval_permit_is_one_shot() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://popup-javascript-url-eval.test/",
        &loader,
    );
    vm.set_response_content_security_policies(&["script-src 'unsafe-inline'".to_owned()]);

    vm.eval(
        r#"
globalThis.__popupJavascriptUrlEvalResults = [];
onmessage = event => __popupJavascriptUrlEvalResults.push(String(event.data));
const popup = open();
popup.location.href = `javascript:
  try {
    eval("globalThis.__nestedEvalRan = true");
    opener.postMessage("nested:allowed", "*");
  } catch (error) {
    opener.postMessage("nested:" + error.name, "*");
  }
`;
"queued"
"#,
    )
    .expect("popup javascript URL nested eval should queue");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupJavascriptUrlEvalResults.length)",
        "1",
        "popup javascript URL nested eval policy result",
    )
    .await;
    assert_eq!(
        vm.eval("__popupJavascriptUrlEvalResults.sort().join('|')")
            .expect("popup javascript URL nested eval result should evaluate"),
        "nested:EvalError"
    );
}
#[tokio::test]
async fn lightweight_popup_nested_eval_uses_popup_response_csp() {
    let result = lightweight_popup_nested_eval_result(
        "script-src 'unsafe-inline' 'unsafe-eval'",
        "Content-Security-Policy: script-src 'unsafe-inline'",
        "EvalError",
    )
    .await;
    assert_eq!(result, "EvalError");
}
#[tokio::test]
async fn lightweight_popup_nested_eval_uses_popup_response_trusted_types() {
    let result = lightweight_popup_nested_eval_result(
        "script-src 'unsafe-inline' 'unsafe-eval'",
        "Content-Security-Policy: script-src 'unsafe-inline' 'unsafe-eval'; require-trusted-types-for 'script'",
        "EvalError",
    )
    .await;
    assert_eq!(result, "EvalError");
}
#[tokio::test]
async fn lightweight_popup_post_message_round_trips_with_wasm_module() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/base/page.html",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupMessageEvents = [];
  const module = new WebAssembly.Module(
    new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])
  );
  globalThis.__popupSentModule = module;
  const html = `<!doctype html><script>
    onmessage = event => {
      const instance = new WebAssembly.Instance(event.data.module, {});
      opener.__popupMessageEvents.push({
        target: "popup",
        module: event.data.module instanceof WebAssembly.Module,
        clone: event.data.module !== opener.__popupSentModule,
        sourceIsTop: event.source === opener,
        origin: event.origin,
        exports: Object.keys(instance.exports).length
      });
      opener.postMessage({ message: "reply", module: event.data.module }, "*");
    };
    opener.postMessage("ready", "*");
  <\/script>`;
  const popup = open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  onmessage = event => {
    if (event.data === "ready") {
      popup.postMessage({ message: "send module", module }, "*");
      return;
    }
    const instance = new WebAssembly.Instance(event.data.module, {});
    __popupMessageEvents.push({
      target: "top",
      module: event.data.module instanceof WebAssembly.Module,
      sourceIsPopup: event.source === popup,
      origin: event.origin,
      exports: Object.keys(instance.exports).length
    });
  };
  return __popupMessageEvents.length;
})()
"#,
        )
        .expect("lightweight popup postMessage setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__popupMessageEvents.length",
        "2",
        "typed popup Window.postMessage roundtrip",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify(__popupMessageEvents)")
            .expect("popup message events should evaluate"),
        r#"[{"target":"popup","module":true,"clone":true,"sourceIsTop":true,"origin":"https://example.com","exports":0},{"target":"top","module":true,"sourceIsPopup":true,"origin":"https://example.com","exports":0}]"#
    );
}
#[tokio::test]
async fn lightweight_popup_blob_document_executes_before_load_and_handles_wasm_message() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupEvents = [];
  const html = `
    <!doctype html>
    <script>
      opener.__popupEvents.push("script:" + (document.defaultView === self) + ":" + (opener === window.opener));
      self.onmessage = ({ data }) => {
        const instance = new WebAssembly.Instance(data.module, {});
        opener.__popupEvents.push("popup:" + (data.module instanceof WebAssembly.Module) + ":" + Object.keys(instance.exports).length);
        opener.postMessage({ message: "module received", module: data.module }, "*");
      };
    <\/script>
  `;
  const popup = open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  const module = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
  onmessage = event => {
    const instance = new WebAssembly.Instance(event.data.module, {});
    __popupEvents.push("top:" + (event.source === popup) + ":" + (event.data.module instanceof WebAssembly.Module) + ":" + Object.keys(instance.exports).length);
  };
  popup.onload = () => {
    __popupEvents.push("load:" + (popup.document.defaultView === popup));
    popup.postMessage({ message: "send module", module }, "*");
  };
  return __popupEvents.length;
})()
"#,
        )
        .expect("popup blob document setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupEvents.length)",
        "4",
        "popup blob document and message round trip",
    )
    .await;
    assert_eq!(
        vm.eval("__popupEvents.join('|')")
            .expect("popup event log should evaluate"),
        "script:true:true|load:true|popup:true:0|top:true:true:0"
    );
}

#[tokio::test]
async fn popup_live_document_csp_blocked_script_cannot_execute_after_adoption() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://popup-live-blocked-adoption.test/",
        "<!doctype html><body>opener",
        &loader,
    );
    let result = vm.eval(r#"
(() => {
  const w = open(), d = w.document;
  globalThis.__popupBlockedStream = 0;
  try {
    d.open();
    d.write('<!doctype html><meta http-equiv="Content-Security-Policy" content="script-src &apos;none&apos;"><body><script id=s>window.__popupBlockedStream++</script>');
    d.close();
    document.body.appendChild(d.getElementById('s'));
    return String(__popupBlockedStream);
  } finally { w.close(); }
})()
"#).unwrap();
    assert_eq!(result, "0");
}

#[tokio::test]
async fn lightweight_popup_document_script_scan_uses_native_dom_after_page_method_tamper() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupNativeScanEvents = [];
  const html = `
    <!doctype html>
    <script>
      opener.__popupNativeScanEvents.push("first");
      document.getElementsByTagName = () => {
        opener.__popupNativeScanEvents.push("getElementsByTagName");
        throw new Error("popup script runner should not call page document methods");
      };
      Element.prototype.getAttribute = function() {
        opener.__popupNativeScanEvents.push("getAttribute");
        throw new Error("popup script runner should not call page element methods");
      };
      Object.defineProperty(Node.prototype, "textContent", {
        configurable: true,
        get() {
          opener.__popupNativeScanEvents.push("textContent");
          throw new Error("popup script runner should not read page textContent");
        }
      });
    <\/script>
    <script>
      opener.__popupNativeScanEvents.push("second:" + document.currentScript.tagName);
    <\/script>
  `;
  const popup = open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  popup.onload = () => {
    __popupNativeScanEvents.push("load");
  };
  return __popupNativeScanEvents.length;
})()
"#,
        )
        .expect("popup native scan setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupNativeScanEvents.length)",
        "3",
        "popup native script scan",
    )
    .await;
    assert_eq!(
        vm.eval("__popupNativeScanEvents.join('|')")
            .expect("popup native scan event log should evaluate"),
        "first|second:SCRIPT|load"
    );
}
#[tokio::test]
async fn lightweight_popup_external_classic_script_does_not_block_page_owner() {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").expect("bind delayed popup script server");
    let addr = listener.local_addr().expect("delayed popup script address");
    let (script_requested_tx, script_requested_rx) = std::sync::mpsc::sync_channel(1);
    let (release_script_tx, release_script_rx) = std::sync::mpsc::sync_channel(1);
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};

        let mut document_stream = accept_popup_redirect_test_connection(&listener)
            .expect("accept delayed popup document request");
        let mut buffer = [0; 1024];
        let _ = document_stream
            .read(&mut buffer)
            .expect("read delayed popup document request");
        let body = r#"<!doctype html>
<script>opener.__popupAsyncScriptEvents.push("inline-before");</script>
<script src="/slow.js"></script>
<script>opener.__popupAsyncScriptEvents.push("inline-after");</script>"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        document_stream
            .write_all(response.as_bytes())
            .expect("write delayed popup document response");

        let mut script_stream = accept_popup_redirect_test_connection(&listener)
            .expect("accept delayed popup script request");
        let _ = script_stream
            .read(&mut buffer)
            .expect("read delayed popup script request");
        script_requested_tx
            .send(())
            .expect("publish delayed popup script request");
        let released_by_page_test = release_script_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .is_ok();
        let body = r#"opener.__popupAsyncScriptEvents.push("external");"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        script_stream
            .write_all(response.as_bytes())
            .expect("write delayed popup script response");
        released_by_page_test
    });

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = format!("http://{addr}/owner.html");
    let popup_url = format!("http://{addr}/popup.html");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");
    assert_eq!(
        vm.eval(&format!(
            r#"
(() => {{
  globalThis.__popupAsyncScriptEvents = [];
  const popup = open({popup_url_literal});
  popup.onload = () => __popupAsyncScriptEvents.push("load");
  return __popupAsyncScriptEvents.length;
}})()
"#
        ))
        .expect("open delayed-script popup"),
        "0"
    );

    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "delayed popup document completion",
    )
    .await;
    script_requested_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("popup external script request should start asynchronously");
    assert_eq!(
        vm.eval("JSON.stringify([1 + 1, __popupAsyncScriptEvents])")
            .expect("Page owner should remain script-responsive"),
        r#"[2,["inline-before"]]"#
    );

    assert!(
        release_script_tx.send(()).is_ok(),
        "popup document completion returned only after the script gate watchdog fired"
    );
    assert!(
        server
            .join()
            .expect("delayed popup script server should finish"),
        "popup script response was released by the watchdog, not by a responsive Page owner"
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupAsyncScriptEvents.length)",
        "4",
        "delayed popup script continuation and load",
    )
    .await;
    assert_eq!(
        vm.eval("__popupAsyncScriptEvents.join('|')")
            .expect("read delayed popup script ordering"),
        "inline-before|external|inline-after|load"
    );
}
#[tokio::test]
async fn lightweight_popup_document_csp_blocks_inline_scripts() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__popupCspEvents = [];
  const html = `
    <!doctype html>
    <meta http-equiv="Content-Security-Policy" content="script-src 'none'">
    <script>opener.__popupCspEvents.push("script");<\/script>
  `;
  const popup = open(URL.createObjectURL(new Blob([html], { type: "text/html" })));
  popup.onload = () => {
    __popupCspEvents.push("load:" + (popup.document.defaultView === popup));
  };
  return __popupCspEvents.length;
})()
"#,
        )
        .expect("popup CSP setup should evaluate");

    assert_eq!(result, "0");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupCspEvents.length)",
        "1",
        "popup CSP load dispatch",
    )
    .await;
    assert_eq!(
        vm.eval("__popupCspEvents.join('|')")
            .expect("popup CSP event log should evaluate"),
        "load:true"
    );
}
#[tokio::test]
async fn lightweight_popup_document_response_csp_blocks_inline_scripts() {
    let (popup_url, server) = spawn_lightweight_popup_response_csp_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupResponseCspEvents = [];
  const popup = open({popup_url_literal});
  popup.onload = () => {{
    __popupResponseCspEvents.push("load:" + (popup.document.defaultView === popup));
  }};
  return __popupResponseCspEvents.length;
}})()
"#
        ))
        .expect("popup response CSP setup should evaluate");

    assert_eq!(result, "0");
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup response CSP completion",
    )
    .await;
    server
        .await
        .expect("popup response CSP server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupResponseCspEvents.length)",
        "1",
        "popup response CSP load event",
    )
    .await;
    assert_eq!(
        vm.eval("__popupResponseCspEvents.join('|')")
            .expect("popup response CSP event log should evaluate"),
        "load:true"
    );
}

#[tokio::test]
async fn lightweight_popup_inline_script_csp_checks_nonce_hash_and_report_only() {
    let (popup_url, server) = spawn_lightweight_popup_response_html_server(
        "popup inline script CSP server",
        "popup inline script CSP",
        concat!(
            "Content-Security-Policy: script-src 'nonce-good' 'unsafe-inline' ",
            "'sha256-nB4Y8qyRmtpYG+OiTWFgYJn7HXrWA+MDvU4DI20Fl+8='\r\n",
            "Content-Security-Policy-Report-Only: script-src 'nonce-good' 'unsafe-inline'",
        ),
        r#"<!doctype html>
<script nonce="good">opener.__runs.push("nonce")</script>
<script> opener.__runs.push("hash") </script>
<script>opener.__runs.push("blocked")</script>"#,
    )
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .unwrap()
        .join("/base/page.html")
        .unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    vm.eval(&format!(
        r#"
globalThis.__runs = [];
globalThis.__violations = [];
globalThis.__loaded = false;
const popup = open({popup_url:?});
popup.addEventListener("securitypolicyviolation", e => {{
  __violations.push([e.disposition, e.effectiveDirective, e.blockedURI].join(":"));
}});
popup.onload = () => {{ __loaded = true; }};
"#
    ))
    .expect("open popup and listen for violations");

    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup inline script CSP response",
    )
    .await;
    server.await.unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__loaded)",
        "true",
        "popup inline script CSP load",
    )
    .await;

    assert_eq!(vm.eval("__runs.join('|')").unwrap(), "nonce|hash");
    assert_eq!(
        vm.eval("__violations.sort().join('|')").unwrap(),
        "enforce:script-src-elem:inline|report:script-src-elem:inline|report:script-src-elem:inline"
    );
}

#[tokio::test]
async fn lightweight_popup_response_csp_sandbox_without_allow_scripts_blocks_inline_scripts() {
    let (popup_url, server) = spawn_lightweight_popup_response_html_server(
        "response CSP sandbox popup test server",
        "response CSP sandbox popup",
        "Content-Security-Policy: sandbox allow-same-origin",
        r#"<!doctype html><script>opener.__popupResponseSandboxScriptEvents.push("script");</script><noscript><span id="popup-response-sandbox-fallback"></span></noscript>"#,
    )
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupResponseSandboxScriptEvents = [];
  const popup = open({popup_url_literal});
  popup.onload = () => {{
    const fallback = popup.document.createElement("div");
    fallback.innerHTML =
      "<noscript><span id=popup-sandbox-fallback></span></noscript>";
    (popup.document.body || popup.document.documentElement).appendChild(fallback);
    __popupResponseSandboxScriptEvents.push([
      "load",
      popup.document.defaultView === popup,
      popup.document.getElementById("popup-response-sandbox-fallback") !== null,
      popup.document.getElementById("popup-sandbox-fallback") !== null
    ].join(":"));
  }};
  return __popupResponseSandboxScriptEvents.length;
}})()
"#
        ))
        .expect("popup response CSP sandbox script setup should evaluate");

    assert_eq!(result, "0");
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup response CSP sandbox completion",
    )
    .await;
    server
        .await
        .expect("popup response CSP sandbox server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupResponseSandboxScriptEvents.length)",
        "1",
        "popup response CSP sandbox load event",
    )
    .await;
    assert_eq!(
        vm.eval("__popupResponseSandboxScriptEvents.join('|')")
            .expect("popup response CSP sandbox event log should evaluate"),
        "load:true:true:true"
    );
}
#[tokio::test]
async fn lightweight_popup_document_domain_self_assignment_uses_popup_owner_state() {
    let (popup_url, server) = spawn_lightweight_popup_document_domain_server(None).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupDomainProbe = [];
  const popup = open({popup_url_literal});
  popup.onload = () => {{
    try {{
      const initial = popup.document.domain;
      popup.document.domain = popup.document.domain;
      __popupDomainProbe.push(`${{initial}}|${{popup.document.domain}}`);
    }} catch (error) {{
      __popupDomainProbe.push(`${{error.name}}:${{error instanceof DOMException}}:${{error.code}}`);
    }}
  }};
  return __popupDomainProbe.length;
}})()
"#
        ))
        .expect("popup document.domain setup should evaluate");

    assert_eq!(result, "0");
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup document-domain completion",
    )
    .await;
    server
        .await
        .expect("popup document-domain server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupDomainProbe.length)",
        "1",
        "popup document-domain load event",
    )
    .await;

    assert_eq!(
        vm.eval("__popupDomainProbe.join('|')")
            .expect("popup document-domain result should evaluate"),
        "127.0.0.1|127.0.0.1"
    );
}
#[tokio::test]
async fn lightweight_popup_response_csp_sandbox_disallows_document_domain_setter() {
    let (popup_url, server) = spawn_lightweight_popup_document_domain_server(Some(
        "Content-Security-Policy: sandbox allow-scripts allow-same-origin",
    ))
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupResponseSandboxDomainProbe = [];
  const popup = open({popup_url_literal});
  popup.onload = () => {{
    try {{
      const initial = popup.document.domain;
      popup.document.domain = popup.document.domain;
      __popupResponseSandboxDomainProbe.push(`${{initial}}|${{popup.document.domain}}`);
    }} catch (error) {{
      __popupResponseSandboxDomainProbe.push(`${{error.name}}:${{error instanceof DOMException}}:${{error.code}}`);
    }}
  }};
  return __popupResponseSandboxDomainProbe.length;
}})()
"#
        ))
        .expect("popup response CSP sandbox document.domain setup should evaluate");

    assert_eq!(result, "0");
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup response CSP sandbox document-domain completion",
    )
    .await;
    server
        .await
        .expect("popup response CSP sandbox server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupResponseSandboxDomainProbe.length)",
        "1",
        "popup response CSP sandbox document-domain load event",
    )
    .await;

    assert_eq!(
        vm.eval("__popupResponseSandboxDomainProbe.join('|')")
            .expect("popup response CSP sandbox document-domain result should evaluate"),
        "SecurityError:true:18"
    );
}
#[tokio::test]
async fn lightweight_popup_document_response_csp_blocks_external_scripts() {
    let (popup_url, server) = spawn_lightweight_popup_response_csp_external_script_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupResponseCspExternalEvents = [];
  const popup = open({popup_url_literal});
  popup.onload = () => {{
    __popupResponseCspExternalEvents.push("load:" + (popup.document.defaultView === popup));
  }};
  return __popupResponseCspExternalEvents.length;
}})()
"#
        ))
        .expect("popup response external CSP setup should evaluate");

    assert_eq!(result, "0");
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup response external CSP completion",
    )
    .await;
    let external_script_requested = server
        .await
        .expect("popup response external CSP server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupResponseCspExternalEvents.length)",
        "1",
        "popup response external CSP load event",
    )
    .await;

    assert!(
        !external_script_requested,
        "response CSP should block external popup scripts before fetch"
    );
    assert_eq!(
        vm.eval("__popupResponseCspExternalEvents.join('|')")
            .expect("popup response external CSP event log should evaluate"),
        "load:true"
    );
}
#[tokio::test]
async fn lightweight_popup_external_script_redirect_final_url_obeys_csp() {
    let (popup_url, final_script_url, source_server, target_server) =
        spawn_lightweight_popup_response_csp_redirect_external_script_servers().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = Url::parse(&popup_url)
        .expect("popup url")
        .join("/base/page.html")
        .expect("document url");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(document_url.as_str(), &loader);
    let popup_url_literal = serde_json::to_string(&popup_url).expect("serialize popup url");

    let result = vm
        .eval(&format!(
            r#"
(() => {{
  globalThis.__popupRedirectCspEvents = [];
  const popup = open({popup_url_literal});
  popup.addEventListener("securitypolicyviolation", event => {{
    __popupRedirectCspEvents.push([
      event.blockedURI,
      event.effectiveDirective,
      event.disposition,
      event instanceof SecurityPolicyViolationEvent
    ].join("|"));
  }});
  popup.onload = () => {{
    __popupRedirectCspEvents.push("load:" + (popup.document.defaultView === popup));
  }};
  return __popupRedirectCspEvents.length;
}})()
"#
        ))
        .expect("popup redirect final URL CSP setup should evaluate");

    assert_eq!(result, "0");
    wait_for_one_page_resource_completion_selected_task_executor_test_turn(
        &mut vm,
        &loader,
        "popup redirect CSP completion",
    )
    .await;
    source_server
        .join()
        .expect("popup redirect CSP source server should finish");
    target_server
        .join()
        .expect("popup redirect CSP target server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupRedirectCspEvents.length)",
        "2",
        "popup redirect CSP load event",
    )
    .await;

    assert_eq!(
        vm.eval("__popupRedirectCspEvents.join('||')")
            .expect("popup redirect final URL CSP event log should evaluate"),
        format!("{final_script_url}|script-src-elem|enforce|true||load:true")
    );
}

#[test]
fn lightweight_blank_popup_documents_have_no_doctype() {
    let mut vm = new_storage_test_vm("https://blank-popup-tree.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const popup = open('about:blank', 'blank-popup-tree');
  const initial = popup.document.doctype === null;
  open('about:blank?replacement', 'blank-popup-tree');
  const replacement = popup.document.doctype === null;
  popup.close();
  return String(initial && replacement);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn window_open_retains_lightweight_popup_position_on_named_reuse() {
    let mut vm = new_storage_test_vm("https://example.com/");
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        outer_width: 800,
        outer_height: 600,
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
              const popup = open("", "geometry", "screenX=51.5,top=73");
              const position = () => [popup.screenX, popup.screenLeft, popup.screenY, popup.screenTop];
              const before = position();
              const same = open("", "geometry", "left=111,top=112") === popup;
              const after = position();
              const opener = [window.screenX, window.screenY];
              popup.close();
              return JSON.stringify([before, after, same, opener]);
            })()"#,
        )
        .unwrap(),
        "[[51,51,73,73],[51,51,73,73],true,[0,0]]"
    );
}

#[test]
fn popup_live_document_custom_element_callback_can_replace_the_active_parser() {
    let mut vm = new_storage_test_vm("https://popup-live-ce-open.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), d = w.document;
  try {
    const registry = new CustomElementRegistry();
    registry.initialize(d);
    registry.define('popup-stream-opener', class extends HTMLElement {
      connectedCallback() {
        d.open();
        d.write('<!doctype html><p>replacement</p>');
        d.close();
      }
    });
    d.open();
    d.write('<!doctype html><body><popup-stream-opener></popup-stream-opener><p>stale tail</p>');
    return JSON.stringify([d.body.textContent, d.readyState]);
  } finally { w.close(); }
})()
"#,
        )
        .unwrap();
    assert_eq!(result, r#"["replacement","complete"]"#);
}

#[tokio::test]
async fn popup_navigation_parser_uses_the_live_base_for_relative_requests() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://popup-navigation-base.test/",
        "<!doctype html><body>opener",
        &loader,
    );
    vm.eval(
        r#"
globalThis.__popupParseBase = [];
const html = '<!doctype html><head><base href="https://popup-navigation-base.test/resources/">' +
  '<script>opener.__popupParseBase.push(document.baseURI,new Request("asset").url);</script>';
globalThis.__basePopup = open(URL.createObjectURL(new Blob([html], {type:'text/html'})));
__basePopup.onload = () => __popupParseBase.push('load');
"#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "JSON.stringify(__popupParseBase)",
        r#"["https://popup-navigation-base.test/resources/","https://popup-navigation-base.test/resources/asset","load"]"#,
        "popup navigation parser base URL",
    )
    .await;
    vm.eval("__basePopup.close()").unwrap();
}

#[tokio::test]
async fn window_open_named_reuse_before_first_commit_replaces_the_initial_entry() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://example.com/base/page.html", &loader);

    assert_eq!(
        vm.eval(
            r#"
(() => {
  globalThis.loaded = [];
  const source = label => URL.createObjectURL(new Blob([
    '<script>opener.loaded.push("' + label + '")<\/script>'
  ], { type: 'text/html' }));
  globalThis.firstUrl = source('first');
  globalThis.secondUrl = source('second');
  globalThis.popup = open(firstUrl, 'pendingNamedPopup');
  const reopened = open(secondUrl, 'pendingNamedPopup');
  return [
    popup === reopened,
    reopened.location.href,
    reopened.history.length,
    reopened.navigation.currentEntry === null,
    reopened.navigation.entries().length
  ].join('|');
})()
"#,
        )
        .expect("pending named popup reuse should evaluate"),
        "true|about:blank|1|true|0"
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "loaded.join(',')",
        "second",
        "only the second named popup navigation should commit",
    )
    .await;
    assert_eq!(
        vm.eval(
            "[popup.location.href === secondUrl, popup.history.length, popup.navigation.canGoBack, \
             popup.navigation.entries().length, popup.navigation.currentEntry.url === secondUrl].join('|')"
        )
        .unwrap(),
        "true|1|false|1|true"
    );
    vm.eval("popup.close(); URL.revokeObjectURL(firstUrl); URL.revokeObjectURL(secondUrl)")
        .unwrap();
}
