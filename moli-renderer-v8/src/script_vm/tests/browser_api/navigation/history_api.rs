use super::*;

#[test]
fn local_child_history_checks_the_document_url_separately_from_its_base() {
    let mut vm = new_storage_html_test_vm("https://parent.test/page");
    vm.exec(
        r#"
        const blank = document.createElement("iframe");
        const inline = document.createElement("iframe");
        inline.srcdoc = "<p>inline</p>";
        const root = document.body || document.documentElement || document;
        root.appendChild(blank);
        root.appendChild(inline);
        "#,
        None,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    let result = vm
        .eval(
            r##"
        [blank, inline].map(frame => {
            const w = frame.contentWindow;
            const url = w.location.href;
            const denied = ["/edited", "#relative"].map(target => {
                try { w.history.pushState(1, "", target); return "accepted"; }
                catch (error) { return error.name; }
            });
            w.history.replaceState(2, "", url + "#kept");
            w.history.replaceState(3, "");
            return [...denied, w.location.href, w.history.state].join("|");
        }).join(",")
        "##,
        )
        .unwrap();
    assert_eq!(
        result,
        "SecurityError|SecurityError|about:blank#kept|3,SecurityError|SecurityError|about:srcdoc#kept|3"
    );
}

#[test]
fn history_navigation_arguments_use_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const probe = (callback) => {
                try {
                  const value = callback();
                  return value === undefined ? "undefined" : String(value);
                } catch (error) {
                  return error && error.name;
                }
              };
              return [
                probe(() => history.pushState()),
                probe(() => history.pushState({ ok: 1 }, Symbol("unused"), "#bad")),
                probe(() => history.pushState({ ok: 1 }, {
                  toString() {
                    throw new RangeError("unused");
                  }
                }, "#bad")),
                probe(() => history.pushState({ ok: 1 }, "", Symbol("url"))),
                probe(() => history.replaceState({ ok: 2 }, "", {
                  toString() {
                    throw new RangeError("url");
                  }
                })),
                probe(() => history.pushState({ ok: 3 }, "", "#three")),
                location.hash,
                history.state.ok,
                probe(() => navigation.navigate()),
                probe(() => navigation.navigate(Symbol("url"))),
                probe(() => navigation.navigate({
                  toString() {
                    throw new RangeError("nav-url");
                  }
                })),
                probe(() => navigation.traverseTo()),
                probe(() => navigation.traverseTo(Symbol("key"))),
                probe(() => navigation.traverseTo({
                  toString() {
                    throw new RangeError("nav-key");
                  }
                }))
              ].join("|");
            })()
            "##,
        )
        .expect("history/navigation WebIDL argument probe should evaluate");

    assert_eq!(
        result,
        "TypeError|TypeError|RangeError|TypeError|RangeError|undefined|#three|3|TypeError|TypeError|RangeError|TypeError|TypeError|RangeError"
    );
}

#[test]
fn history_operations_reject_a_removed_child_document() {
    let mut vm = new_storage_test_vm("https://example.com/page.html");

    let result = vm
        .eval(
            r#"
            (() => {
              const root = document.documentElement ||
                document.appendChild(document.createElement("html"));
              const body = document.body || root.appendChild(document.createElement("body"));
              const frame = document.createElement("iframe");
              body.appendChild(frame);
              const childHistory = frame.contentWindow.history;
              const ChildDOMException = frame.contentWindow.DOMException;
              frame.remove();

              const probe = callback => {
                try {
                  callback();
                  return "no throw";
                } catch (error) {
                  return `${error.name}:${error instanceof ChildDOMException}`;
                }
              };
              return [
                probe(() => childHistory.length),
                probe(() => childHistory.scrollRestoration),
                probe(() => childHistory.state),
                probe(() => { childHistory.scrollRestoration = "manual"; }),
                probe(() => childHistory.go()),
                probe(() => childHistory.go(0)),
                probe(() => childHistory.go(-1)),
                probe(() => childHistory.go(1)),
                probe(() => childHistory.go(Infinity)),
                probe(() => childHistory.go(-Infinity)),
                probe(() => childHistory.back()),
                probe(() => childHistory.forward()),
                probe(() => childHistory.pushState(1, "", "?x=1")),
                probe(() => childHistory.replaceState(2, "", "?x=2"))
              ].join("|");
            })()
            "#,
        )
        .expect("removed child History operations should be rejected");

    assert_eq!(result, ["SecurityError:true"; 14].join("|"));
}

#[test]
fn history_argument_errors_precede_inactive_document_errors() {
    let mut vm = new_storage_test_vm("https://example.com/page.html");

    let result = vm
        .eval(
            r#"
            (() => {
              const root = document.documentElement ||
                document.appendChild(document.createElement("html"));
              const body = document.body || root.appendChild(document.createElement("body"));
              const frame = document.createElement("iframe");
              body.appendChild(frame);
              const childHistory = frame.contentWindow.history;
              frame.remove();

              const conversionError = new RangeError("conversion");
              const rejected = {
                [Symbol.toPrimitive]() { throw conversionError; }
              };
              const probe = callback => {
                try {
                  callback();
                  return "no throw";
                } catch (error) {
                  return error === conversionError ? "conversion" : error.name;
                }
              };
              return [
                probe(() => childHistory.go(Symbol())),
                probe(() => childHistory.go(1n)),
                probe(() => childHistory.go(rejected)),
                probe(() => { childHistory.scrollRestoration = Symbol(); }),
                probe(() => { childHistory.scrollRestoration = rejected; }),
                probe(() => { childHistory.scrollRestoration = "invalid"; }),
                probe(() => childHistory.pushState()),
                probe(() => childHistory.pushState(null, Symbol())),
                probe(() => childHistory.replaceState(null, "", Symbol())),
                probe(() => childHistory.pushState(null, rejected)),
                probe(() => childHistory.replaceState(null, "", rejected)),
                probe(() => childHistory.pushState(() => {}, "")),
                probe(() => childHistory.replaceState(() => {}, ""))
              ].join("|");
            })()
            "#,
        )
        .expect("inactive History should preserve conversion and serialization error ordering");

    assert_eq!(
        result,
        "TypeError|TypeError|conversion|TypeError|conversion|no throw|TypeError|TypeError|TypeError|conversion|conversion|SecurityError|SecurityError"
    );
}

#[test]
fn history_activity_is_checked_after_argument_conversion() {
    let mut vm = new_storage_test_vm("https://example.com/page.html");

    let result = vm
        .eval(
            r#"
            (() => {
              const root = document.documentElement ||
                document.appendChild(document.createElement("html"));
              const body = document.body || root.appendChild(document.createElement("body"));
              const operations = [
                (history, convert) => history.go(convert(0)),
                (history, convert) => history.go(convert(-1)),
                (history, convert) => history.go(convert(Infinity)),
                (history, convert) => { history.scrollRestoration = convert("manual"); },
                (history, convert) => history.pushState(() => {}, convert("")),
                (history, convert) => history.replaceState(() => {}, "", convert("?x=2"))
              ];
              return operations.map(operation => {
                const frame = document.createElement("iframe");
                body.appendChild(frame);
                const childHistory = frame.contentWindow.history;
                let conversions = 0;
                const convert = value => ({
                  [Symbol.toPrimitive]() {
                    conversions++;
                    frame.remove();
                    return value;
                  }
                });
                try {
                  operation(childHistory, convert);
                  return "no throw";
                } catch (error) {
                  return `${error.name}:${conversions}`;
                }
              }).join("|");
            })()
            "#,
        )
        .expect("History should reject a document removed during argument conversion");

    assert_eq!(result, ["SecurityError:1"; 6].join("|"));
}

#[test]
fn history_mutation_empty_url_preserves_current_document_url() {
    let mut vm = new_storage_test_vm("https://example.com/path/page.html?query=value#initial");

    let result = vm
        .eval(
            r#"
            (() => {
              const root = document.documentElement ||
                document.appendChild(document.createElement("html"));
              const head = document.head ||
                root.insertBefore(document.createElement("head"), root.firstChild);
              const base = document.createElement("base");
              base.href = "https://example.com/different/base/";
              head.appendChild(base);

              const before = location.href;
              history.pushState({ kind: "push" }, "", "");
              const afterPush = location.href;
              history.replaceState({ kind: "replace" }, "", "");

              return JSON.stringify({
                before,
                afterPush,
                afterReplace: location.href,
                baseURI: document.baseURI,
                length: history.length,
                state: history.state.kind,
                entryUrl: navigation.currentEntry.url
              });
            })()
            "#,
        )
        .expect("empty history URL should preserve the current document URL");

    assert_eq!(
        result,
        r#"{"before":"https://example.com/path/page.html?query=value#initial","afterPush":"https://example.com/path/page.html?query=value#initial","afterReplace":"https://example.com/path/page.html?query=value#initial","baseURI":"https://example.com/different/base/","length":2,"state":"replace","entryUrl":"https://example.com/path/page.html?query=value#initial"}"#
    );
}

#[test]
fn history_state_preserves_structured_clone_values_not_representable_as_json() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const sourceBuffer = new Uint8Array([1, 2, 255]).buffer;
              const source = {
                map: new Map([["answer", 42]]),
                set: new Set(["alpha", "beta"]),
                date: new Date("2024-03-04T05:06:07.000Z"),
                buffer: sourceBuffer,
                bigint: 9007199254740993n
              };
              history.pushState(source, "", "#rich");
              source.map.set("later", 9);
              new Uint8Array(sourceBuffer)[0] = 99;
              const stored = history.state;
              return JSON.stringify({
                hash: location.hash,
                brands: [
                  stored.map instanceof Map,
                  stored.set instanceof Set,
                  stored.date instanceof Date,
                  stored.buffer instanceof ArrayBuffer
                ],
                identities: [stored !== source, stored.map !== source.map, stored.buffer !== sourceBuffer],
                map: Array.from(stored.map),
                set: Array.from(stored.set),
                date: stored.date.toISOString(),
                bytes: Array.from(new Uint8Array(stored.buffer)),
                bigint: String(stored.bigint)
              });
            })()
            "##,
        )
        .expect("rich structured-clone history state should evaluate");

    assert_eq!(
        result,
        r##"{"hash":"#rich","brands":[true,true,true,true],"identities":[true,true,true],"map":[["answer",42]],"set":["alpha","beta"],"date":"2024-03-04T05:06:07.000Z","bytes":[1,2,255],"bigint":"9007199254740993"}"##
    );
}

#[test]
fn navigation_navigate_file_url_rejects_without_pending_location_navigation() {
    let mut vm = new_storage_test_vm("https://file-navigation.test/page.html");

    let setup = vm
        .eval(
            r#"
globalThis.__fileNavigationRejectLog = [];
const result = navigation.navigate("file://");
result.committed.then(
  () => globalThis.__fileNavigationRejectLog.push("committed:fulfilled"),
  error => globalThis.__fileNavigationRejectLog.push(`committed:${error.name}`)
);
result.finished.then(
  () => globalThis.__fileNavigationRejectLog.push("finished:fulfilled"),
  error => globalThis.__fileNavigationRejectLog.push(`finished:${error.name}`)
);
undefined;
"#,
        )
        .expect("file navigation setup should evaluate");
    assert_eq!(setup, "undefined");

    let settled = vm
        .eval("globalThis.__fileNavigationRejectLog.join('|')")
        .expect("file navigation rejection log should evaluate");
    assert_eq!(settled, "committed:AbortError|finished:AbortError");
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "file URL navigation rejection should not queue a pending location navigation"
    );
}

#[test]
fn navigation_navigate_seed_uses_current_document_referrer_policy() {
    let mut vm = new_storage_test_vm("https://navigation-policy.test/start.html");
    vm.set_response_referrer_policy(Some("no-referrer".to_owned()));

    let result = vm
        .eval(
            r#"
const result = navigation.navigate("/next.html");
result.committed.catch(() => {});
result.finished.catch(() => {});
"queued"
"#,
        )
        .expect("navigation policy setup should evaluate");
    assert_eq!(result, "queued");

    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("navigation.navigate should queue pending location navigation");
    assert_eq!(
        pending.url.as_str(),
        "https://navigation-policy.test/next.html"
    );
    let seed = pending
        .entry_seed
        .expect("cross-document navigation should carry history entry seed");
    let current_entry = seed
        .entries
        .iter()
        .find(|entry| entry.url == "https://navigation-policy.test/start.html")
        .expect("current document entry should be serialized into navigation seed");
    assert_eq!(
        current_entry.referrer_policy.as_deref(),
        Some("no-referrer"),
        "navigation seed must read the current document policy container"
    );
    let activation_from = seed
        .activation
        .as_ref()
        .and_then(|activation| activation.from.as_ref())
        .expect("same-origin navigation activation should expose from entry");
    assert_eq!(
        activation_from.referrer_policy.as_deref(),
        Some("no-referrer"),
        "activation.from should preserve the current document policy snapshot"
    );
}

#[test]
fn navigation_state_uses_storage_serialization_before_dispatch() {
    let mut vm = new_storage_test_vm("https://history-snapshot.test/current");
    let script = include_str!("history_state_storage.js");
    vm.eval(&format!(
        "{script}\nglobalThis.storageResult = null; historyStateStoragePolicy().then(value => storageResult = value);"
    )).unwrap();
    let result: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(storageResult)").unwrap()).unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "errors": ["DataCloneError", "DataCloneError", "DataCloneError", "DataCloneError", "DataCloneError", "DataCloneError"],
            "events": 0, "entryUnchanged": true, "history": "safe", "navigation": true,
            "runtimeCloneAllowed": true,
        })
    );
}

#[test]
fn cross_document_pending_navigation_slot_is_not_script_writable() {
    let mut vm = new_storage_test_vm("https://cross-document-pending-slot.test/start.html");

    let setup = vm
        .eval(
            r#"
(() => {
  globalThis.__lmCrossDocumentPendingSlotLog = [];
  const first = navigation.navigate("/first.html");
  first.committed.then(
    () => __lmCrossDocumentPendingSlotLog.push("firstCommitted"),
    error => __lmCrossDocumentPendingSlotLog.push(`firstCommittedRejected:${error.name}`)
  );
  first.finished.then(
    () => __lmCrossDocumentPendingSlotLog.push("firstFinished"),
    error => __lmCrossDocumentPendingSlotLog.push(`firstFinishedRejected:${error.name}`)
  );
  const exposedBefore = "__lmNavigationActiveCrossDocumentPending" in navigation;
  navigation.__lmNavigationActiveCrossDocumentPending = null;
  const second = navigation.navigate("/second.html");
  second.committed.catch(error => __lmCrossDocumentPendingSlotLog.push(`secondCommittedRejected:${error.name}`));
  second.finished.catch(error => __lmCrossDocumentPendingSlotLog.push(`secondFinishedRejected:${error.name}`));
  return JSON.stringify({
    exposedBefore,
    ownCrossDocumentSlots: Object.getOwnPropertyNames(navigation)
      .filter(name => name.startsWith("__lmCrossDocumentPending"))
      .join(","),
    publicSpoof: Object.hasOwn(navigation, "__lmNavigationActiveCrossDocumentPending"),
    log: __lmCrossDocumentPendingSlotLog.join("|")
  });
})()
"#,
        )
        .expect("cross-document pending slot setup should evaluate");

    assert_eq!(
        setup,
        r#"{"exposedBefore":false,"ownCrossDocumentSlots":"","publicSpoof":true,"log":""}"#
    );

    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("second cross-document navigation should remain pending");
    assert_eq!(
        pending.url.as_str(),
        "https://cross-document-pending-slot.test/second.html"
    );

    let settled = vm
        .eval("globalThis.__lmCrossDocumentPendingSlotLog.join('|')")
        .expect("cross-document pending slot log should evaluate");
    assert_eq!(
        settled,
        "firstCommittedRejected:AbortError|firstFinishedRejected:AbortError"
    );
}

#[test]
fn replace_state_reserializes_the_current_cyclic_graph_and_retains_internal_aliases() {
    let mut vm = new_parsed_test_vm(
        "https://history-replace-cyclic-snapshot.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const shared = { value: 4 };
  const state = { a: shared, b: shared };
  state.self = state;
  history.pushState(state, '');
  const pushed = history.state;
  shared.value = 9;
  const before = [
    pushed === history.state, pushed.self === pushed, pushed.a === pushed.b, pushed.a.value,
  ];
  history.replaceState(pushed, '');
  const replaced = history.state;
  return [
    ...before, pushed !== replaced, replaced.self === replaced,
    replaced.a === replaced.b, replaced.a.value,
  ].join('|');
})()
"#,
        )
        .expect("reserialize cyclic history state with shared references on replace");
    assert_eq!(result, "true|true|true|4|true|true|true|4");
}

#[test]
fn location_hash_clear_stays_in_the_current_document() {
    let mut vm = new_storage_test_vm("https://location-hash-clear.test/index.html#start");
    let result = vm
        .eval(
            r#"
            (() => {
              const before = document;
              const events = [];
              navigation.onnavigate = event => events.push([
                event.destination.sameDocument, event.hashChange
              ]);
              location.hash = '';
              return JSON.stringify({
                href: location.href,
                hash: location.hash,
                sameDocument: document === before,
                events
              });
            })()
            "#,
        )
        .expect("clearing a hash should navigate within the existing Document");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!({
            "href": "https://location-hash-clear.test/index.html#",
            "hash": "",
            "sameDocument": true,
            "events": [[true, true]]
        })
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[test]
fn location_hash_reassignment_compares_the_encoded_fragment() {
    let mut vm = new_storage_test_vm("https://location-same-hash.test/index.html#te%3Cst");
    let result = vm
        .eval(
            r#"
            (() => {
              let events = 0;
              navigation.onnavigate = () => ++events;
              location.hash = 'te<st';
              return JSON.stringify([location.href, events]);
            })()
            "#,
        )
        .expect("reassigning the same encoded hash should be a no-op");
    assert_eq!(
        result,
        r#"["https://location-same-hash.test/index.html#te%3Cst",0]"#
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[test]
fn location_navigates_to_the_current_fragment_without_adding_history() {
    for (fragment, reference) in [("#te%3Cst", "#te<st"), ("#", "#")] {
        let url = format!("https://repeat-fragment.test/index.html{fragment}");
        let mut vm = new_storage_test_vm(&url);
        let result = vm
            .eval(&format!(
                r#"
                (() => {{
                  const original = document;
                  const length = history.length;
                  const events = [];
                  navigation.onnavigate = event => events.push([
                    event.navigationType, event.destination.sameDocument, event.hashChange
                  ]);
                  location.hash = {reference:?};
                  location.href = location.href;
                  location.assign({reference:?});
                  location.replace({reference:?});
                  return JSON.stringify([location.href, document === original,
                    history.length - length, events]);
                }})()
                "#
            ))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!([
                url,
                true,
                0,
                [
                    ["replace", true, false],
                    ["replace", true, false],
                    ["replace", true, false]
                ]
            ]),
        );
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
    }
}

#[test]
fn pending_location_navigation_keeps_the_address_of_the_current_document() {
    for navigation in [
        "location.href = '/late'",
        "location = '/late'",
        "location.assign('/late')",
        "location.replace('/late')",
        "location.pathname = '/late'",
    ] {
        let mut vm = new_storage_test_vm("https://pending-address.test/page");
        let result = vm
            .eval(&format!(
                r#"
                {navigation};
                JSON.stringify([location.href, document.URL, document.baseURI, history.length]);
                "#
            ))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!([
                "https://pending-address.test/page",
                "https://pending-address.test/page",
                "https://pending-address.test/page",
                1
            ]),
            "{navigation}"
        );

        let pending = vm
            .take_pending_document_location_navigation()
            .expect("the navigation should be pending");
        assert_eq!(pending.url.as_str(), "https://pending-address.test/late");
    }
}

#[test]
fn same_document_history_changes_keep_a_pending_location_navigation() {
    for (destination, change, changed_address) in [
        (
            "https://pending-address.test/late",
            "location.hash = 'x'",
            "https://pending-address.test/page#x",
        ),
        (
            "https://pending-address.test/late",
            "history.pushState(null, '', 'x')",
            "https://pending-address.test/x",
        ),
        (
            "https://other-address.test/late",
            "history.pushState(null, '', 'x')",
            "https://pending-address.test/x",
        ),
    ] {
        let mut vm = new_storage_test_vm("https://pending-address.test/page");
        // Before that, a new fragment replaces the history entry.
        vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
            .unwrap();
        let result = vm
            .eval(&format!(
                r#"
                location.href = {destination:?};
                {change};
                JSON.stringify([location.href, document.URL, history.length]);
                "#
            ))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!([changed_address, changed_address, 2]),
            "{destination} {change}"
        );

        let pending = vm
            .take_pending_document_location_navigation()
            .expect("the first navigation should still be pending");
        assert_eq!(pending.url.as_str(), destination, "{change}");
        assert_eq!(vm.eval("location.href").unwrap(), changed_address);
    }
}

#[test]
fn changing_a_location_component_ignores_the_pending_address() {
    let mut vm = new_storage_test_vm("https://pending-address.test/page");
    vm.eval("location.href = '/late'; location.search = '?q';")
        .unwrap();

    let pending = vm
        .take_pending_document_location_navigation()
        .expect("the second navigation should be pending");
    assert_eq!(pending.url.as_str(), "https://pending-address.test/page?q");
}

#[tokio::test]
async fn assigning_the_current_srcdoc_fragment_keeps_the_loaded_document() {
    let mut vm = new_parsed_test_vm("https://repeat-fragment.test/", "<!doctype html><body>");
    vm.eval(
        r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = '<p>child</p>';
        document.body.append(frame);
    "#,
    )
    .unwrap();
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "srcdoc fragment").await;
    let result = vm.eval(r#"
        (() => {
          const child = frame.contentWindow;
          const original = child.document;
          child.location.hash = "te<st";
          const length = child.history.length;
          const events = [];
          child.navigation.onnavigate = event => events.push([
            event.navigationType, event.destination.sameDocument, event.hashChange
          ]);
          child.location.href = "about:srcdoc#te<st";
          child.location.assign("about:srcdoc#te%3Cst");
          return JSON.stringify([child.document === original, child.history.length - length, events]);
        })()
    "#).unwrap();
    assert_eq!(
        result,
        r#"[true,0,[["replace",true,false],["replace",true,false]]]"#
    );
    assert!(
        !vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await
    );
}

#[test]
fn location_hash_empty_and_absent_fragments_are_equal_for_assignment() {
    for (initial, value) in [("", ""), ("", "#"), ("#", ""), ("#", "#")] {
        let href = format!("https://location-hash-noop.test/index.html{initial}");
        let mut vm = new_storage_test_vm(&href);
        let value = serde_json::to_string(value).unwrap();
        let result = vm
            .eval(&format!(
                r#"
                (() => {{
                  const before = document;
                  const length = history.length;
                  let events = 0;
                  navigation.onnavigate = () => ++events;
                  location.hash = {value};
                  return JSON.stringify({{
                    href: location.href,
                    hash: location.hash,
                    sameDocument: document === before,
                    sameHistory: history.length === length,
                    events
                  }});
                }})()
                "#,
            ))
            .expect("assigning an equivalent empty hash should be a no-op");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!({
                "href": href,
                "hash": "",
                "sameDocument": true,
                "sameHistory": true,
                "events": 0
            }),
            "initial fragment {initial:?}, assigned hash {value}"
        );
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
    }
}

#[tokio::test]
async fn clearing_a_srcdoc_hash_preserves_the_child_document_and_origin() {
    let mut vm = new_storage_test_vm("https://srcdoc-hash-clear.test/");
    vm.eval(
        r#"
        (() => {
          const root = document.documentElement ||
            document.appendChild(document.createElement('html'));
          const frame = document.createElement('iframe');
          frame.id = 'hash-clear-srcdoc';
          frame.srcdoc = '<p id="start">child</p>';
          root.appendChild(frame);
        })()
        "#,
    )
    .expect("srcdoc child should be created");
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "srcdoc hash clear").await;
    let result = vm
        .eval(
            r#"
            (() => {
              const hashChild = document.getElementById('hash-clear-srcdoc').contentWindow;
              const initialHref = hashChild.location.href;
              const before = hashChild.document;
              const events = [];
              hashChild.navigation.onnavigate = event => events.push([
                event.destination.sameDocument, event.hashChange
              ]);
              hashChild.location.hash = '#';
              const emptyHashNoOpHref = hashChild.location.href;
              hashChild.location.hash = 'start';
              hashChild.location.hash = '';
              hashChild.location.hash = '';
              hashChild.location.hash = '#';
              return JSON.stringify({
                initialHref,
                emptyHashNoOpHref,
                href: hashChild.location.href,
                sameDocument: hashChild.document === before,
                sameOrigin: hashChild.origin === window.origin,
                events
              });
            })()
            "#,
        )
        .expect("clearing a srcdoc hash must keep the original child accessible");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!({
            "initialHref": "about:srcdoc",
            "emptyHashNoOpHref": "about:srcdoc",
            "href": "about:srcdoc#",
            "sameDocument": true,
            "sameOrigin": true,
            "events": [[true, true], [true, true]]
        })
    );
    assert!(
        !vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await,
        "hash-only changes must not queue a child document replacement"
    );
}

#[test]
fn location_hash_empty_fragment_serializes_empty_and_clears_target() {
    let mut vm = new_parsed_test_vm(
        "https://location-empty-fragment.test/#target",
        r##"
        <!doctype html>
        <html>
          <body>
            <a id="clear" href="#"></a>
            <div id="target"></div>
          </body>
        </html>
        "##,
    );

    let result = vm
        .eval(
            r##"
(() => {
  const target = document.getElementById("target");
  const initial = [location.hash, target.matches(":target")].join("/");
  document.getElementById("clear").click();
  return [
    initial,
    location.href.endsWith("#"),
    location.hash,
    target.matches(":target"),
    document.querySelector(":target") === null
  ].join("|");
})()
"##,
        )
        .expect("empty fragment hash probe should evaluate");

    assert_eq!(result, "#target/true|true||false|true");
}

#[test]
fn empty_location_urls_follow_the_live_entry_document_base() {
    for operation in [
        "location.href = input",
        "location.assign(input)",
        "location.replace(input)",
    ] {
        let mut vm = new_parsed_test_vm(
            "https://navigation-base.test/entry/page.html",
            "<!doctype html><head><base href='/initial/'></head><body></body>",
        );
        vm.eval(&format!(
            r#"
const input = {{toString() {{
  document.querySelector('base').href = '/converted/target.html?q=empty#discard';
  return '';
}}}};
{operation};
"#
        ))
        .unwrap();
        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("empty URL resolves to a cross-document navigation");
        assert_eq!(
            pending.url.as_str(),
            "https://navigation-base.test/converted/target.html?q=empty",
            "{operation}"
        );
    }
}

#[test]
fn location_navigation_encodes_queries_with_the_entry_document_encoding() {
    for (operation, input, expected) in [
        (
            "location.href = input",
            "next.html?q=ß#ß",
            "https://location-encoding.test/base/next.html?q=%DF#%C3%9F",
        ),
        (
            "location.assign(input)",
            "https://location-encoding.test/absolute.html?q=ß",
            "https://location-encoding.test/absolute.html?q=%DF",
        ),
        (
            "location.replace(input)",
            "?q=ß",
            "https://location-encoding.test/base/?q=%DF",
        ),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://location-encoding.test/entry/page.html",
            "<!doctype html><head><base href='/base/'></head><body></body>",
        );
        vm.document_runtime
            .set_document_character_set("windows-1252");
        vm.eval(&format!("const input = {input:?}; {operation}; void 0;"))
            .expect("legacy-encoded Location operation should evaluate");
        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("Location operation should queue a cross-document navigation");
        assert_eq!(pending.url.as_str(), expected, "{operation}");
    }
}

#[test]
fn window_location_assignment_uses_the_href_setter_conversion() {
    for value in ["null", "undefined"] {
        let mut vm = new_storage_test_vm("https://location-forwarding.test/folder/page.html");
        vm.eval(&format!("window.location = {value}; void 0"))
            .unwrap();
        assert_eq!(
            vm.take_pending_location_navigation_with_seed()
                .unwrap()
                .url
                .as_str(),
            format!("https://location-forwarding.test/folder/{value}")
        );
    }
}
