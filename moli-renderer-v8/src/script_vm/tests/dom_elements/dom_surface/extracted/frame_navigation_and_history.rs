use super::*;

#[test]
fn document_own_enumerable_surface_matches_browser_location_shape() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const d = Object.getOwnPropertyDescriptor(document, "location");
              return JSON.stringify({
                keys: Object.keys(document),
                internalOwnNames: Object.getOwnPropertyNames(document)
                  .filter(name => name.startsWith("__moliWindowLocation")),
                ownLocation: Object.prototype.hasOwnProperty.call(document, "location"),
                locationEnumerable: !!d?.enumerable,
                locationConfigurable: !!d?.configurable,
                locationIdentity: document.location === window.location
              });
            })()
            "#,
        )
        .expect("document own enumerable surface probe should evaluate");

    assert_eq!(
        result,
        r#"{"keys":["location"],"internalOwnNames":[],"ownLocation":true,"locationEnumerable":true,"locationConfigurable":false,"locationIdentity":true}"#
    );
}
#[test]
fn top_level_lexical_bindings_can_shadow_replaceable_window_alias_names() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        const self = "self-shadow";
        const parent = "parent-shadow";
        const frames = "frames-shadow";
        globalThis.__aliasShadowProbe = [self, parent, frames].join("|");
        "#,
        None,
    )
    .expect("top-level lexical declarations should not conflict with replaceable aliases");

    let result = vm
        .eval("globalThis.__aliasShadowProbe")
        .expect("shadow probe should evaluate");

    assert_eq!(result, "self-shadow|parent-shadow|frames-shadow");
}
#[tokio::test]
async fn child_window_name_assignment_updates_parent_named_access() {
    let mut vm = new_storage_test_vm("https://dynamic-frame-name.test/");

    let initial = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.id = 'frame';
  frame.name = 'bar';
  (document.body || document.documentElement || document).appendChild(frame);
  return [
    'bar' in window,
    window.bar === frame.contentWindow,
    frame.contentWindow.name
  ].join('|');
})()
"#,
        )
        .expect("initial iframe browsing-context name should evaluate");
    assert_eq!(initial, "true|true|bar");

    vm.eval(
        r#"
document.getElementById('frame').srcdoc =
  "<script>window.name = 'foo'<\/script>";
"#,
    )
    .expect("child window.name assignment should queue through srcdoc navigation");
    run_realm_prerequisite_then_expected_child_frame_semantic_turn_for_test(
        &mut vm,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "child window.name assignment srcdoc should commit before parser work",
    )
    .await;
    run_realm_prerequisite_then_expected_child_frame_semantic_turn_for_test(
        &mut vm,
        ChildFrameSemanticTurnKind::DocumentScriptReady,
        "child window.name assignment should run as parser script",
    )
    .await;
    run_child_document_lifecycle_and_host_load_for_test(
        &mut vm,
        "child window.name assignment srcdoc",
    )
    .await;

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.getElementById('frame');
  return [
    'foo' in window,
    window.foo === frame.contentWindow,
    'bar' in window,
    window.bar === undefined,
    frame.name,
    frame.contentWindow.name
  ].join('|');
})()
"#,
        )
        .expect("dynamic iframe browsing-context name should evaluate");

    assert_eq!(result, "true|true|false|true|bar|foo");
}
#[test]
fn detached_iframe_navigation_entry_properties_are_invalidated() {
    let mut vm = new_storage_test_vm("https://detached-navigation-entry.test/page.html");

    vm.eval(
        r#"
const frame = document.createElement('iframe');
frame.srcdoc = '<p>committed child</p>';
(document.body || document.documentElement || document).appendChild(frame);
"#,
    )
    .expect("committed child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let result = vm
        .eval(
            r#"
const navigation = frame.contentWindow.navigation;
navigation.updateCurrentEntry({state: {value: 'child state'}});
const entry = navigation.currentEntry;
const before = [
  entry.sameDocument,
  typeof entry.url === 'string' && entry.url.length > 0,
  entry.key !== '',
  entry.id !== '',
  entry.index,
  entry.getState().value === 'child state'
].join(',');
frame.remove();
const after = [
  entry.sameDocument,
  entry.url === '',
  entry.key,
  entry.id,
  entry.index,
  entry.getState() === undefined
].join(',');
`${before}|${after}`
"#,
        )
        .expect("detached iframe navigation entry should evaluate");

    assert_eq!(result, "true,true,true,true,0,true|false,true,,,-1,true");
}
#[test]
fn navigation_runtime_state_ignores_proto_pollution_slots() {
    let mut vm = new_storage_test_vm("https://navigation-slot-pollution.test/page.html");

    let result = vm
        .eval(
            r##"
(() => {
  const accessorDescriptor = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    const setter = descriptor?.set;
    return [
      name,
      typeof descriptor?.get,
      descriptor?.get?.name,
      descriptor?.get?.length,
      typeof setter,
      setter ? setter.name : "none",
      setter ? setter.length : "none",
      descriptor?.enumerable,
      descriptor?.configurable
    ].join(":");
  };
  const historyDescriptors = [
    accessorDescriptor(History.prototype, "length"),
    accessorDescriptor(History.prototype, "state"),
    accessorDescriptor(History.prototype, "scrollRestoration")
  ];
  const navigationDescriptors = [
    accessorDescriptor(Navigation.prototype, "canGoBack"),
    accessorDescriptor(Navigation.prototype, "canGoForward"),
    accessorDescriptor(Navigation.prototype, "currentEntry"),
    accessorDescriptor(Navigation.prototype, "activation"),
    accessorDescriptor(Navigation.prototype, "transition")
  ];
  History.prototype.__lmHistoryLength = 99;
  History.prototype.__lmHistoryState = { polluted: true };
  History.prototype.__lmHistoryScrollRestoration = "manual";
  Navigation.prototype.__lmNavigationCurrentEntry = null;
  NavigationHistoryEntry.prototype.__lmNavigationEntryInitialIndex = 41;
  NavigationHistoryEntry.prototype.__lmNavigationEntryUrl = "https://proto.invalid/#bad";
  NavigationHistoryEntry.prototype.__lmNavigationEntryStateSnapshot = { value: "proto-state" };
  const internalHistoryNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name === "__moliWindowRuntimeOwner" ||
      name.startsWith("__lmHistory"))
    .sort();
  const internalNavigationNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name === "__moliWindowRuntimeOwner" ||
      name.startsWith("__lmNavigation"))
    .sort();
  const internalEntryNames = entry => Object.getOwnPropertyNames(entry)
    .filter(name => name === "state" ||
      name === "__moliWindowRuntimeOwner" ||
      name.startsWith("__lmNavigationEntry") ||
      name.startsWith("__lmHistoryEntry"))
    .sort();
  const historyOwnSlots = internalHistoryNames(history);
  const navigationOwnSlots = internalNavigationNames(navigation);
  const windowHolderOwnSlots = Object.getOwnPropertyNames(window)
    .filter(name => name === "__moliWindowHistory" ||
      name === "__moliWindowNavigation")
    .sort();
  Object.defineProperties(window, {
    __moliWindowHistory: {
      value: { length: 99 },
      configurable: true
    },
    __moliWindowNavigation: {
      value: { currentEntry: null },
      configurable: true
    }
  });
  Object.defineProperties(history, {
    __lmHistoryLength: { value: 99, configurable: true },
    __lmHistoryState: { value: { polluted: true }, configurable: true },
    __lmHistoryScrollRestoration: { value: "manual", configurable: true },
    __lmHistoryEntries: { value: [], configurable: true },
    __lmHistoryIndex: { value: 41, configurable: true },
    __moliWindowRuntimeOwner: { value: null, configurable: true }
  });
  Object.defineProperties(navigation, {
    __lmNavigationCurrentEntry: { value: null, configurable: true },
    __lmNavigationActivation: { value: { polluted: true }, configurable: true },
    __lmNavigationTransition: { value: { polluted: true }, configurable: true },
    __moliWindowRuntimeOwner: { value: null, configurable: true }
  });
  const first = navigation.currentEntry;
  navigation.updateCurrentEntry({ state: { value: "real-before" } });
  const firstOwnSlots = internalEntryNames(first);
  Object.defineProperties(first, {
    __lmNavigationEntryInitialIndex: { value: 41, configurable: true },
    __lmNavigationEntryUrl: { value: "https://own.invalid/#bad", configurable: true },
    __lmNavigationEntryId: { value: "own-id", configurable: true },
    __lmNavigationEntryKey: { value: "own-key", configurable: true },
    __lmNavigationEntryStateSnapshot: { value: { value: "own-state" }, configurable: true },
    __lmHistoryEntryStateSnapshot: { value: { step: 99 }, configurable: true },
    state: { value: { value: "own-exposed-state" }, configurable: true }
  });
  const before = {
    length: history.length,
    windowHistoryStable: window.history === history,
    windowNavigationStable: window.navigation === navigation,
    windowHolderSpoofed: Object.getOwnPropertyNames(window)
      .filter(name => name === "__moliWindowHistory" ||
        name === "__moliWindowNavigation")
      .sort()
      .join(","),
    historyStateNull: history.state === null,
    scrollRestoration: history.scrollRestoration,
    currentEntryPresent: navigation.currentEntry !== null,
    transitionNull: navigation.transition === null,
    index: first.index,
    hash: new URL(first.url).hash,
    keySpoofed: first.key === "own-key",
    idSpoofed: first.id === "own-id",
    state: first.getState().value
  };
  history.pushState({ step: 1 }, "", "#one");
  const current = navigation.currentEntry;
  navigation.updateCurrentEntry({ state: { value: "real-after" } });
  const currentOwnSlots = internalEntryNames(current);
  Object.defineProperties(current, {
    __lmNavigationEntryInitialIndex: { value: 41, configurable: true },
    __lmNavigationEntryUrl: { value: "https://own.invalid/#bad", configurable: true },
    __lmNavigationEntryId: { value: "own-current-id", configurable: true },
    __lmNavigationEntryKey: { value: "own-current-key", configurable: true },
    __lmNavigationEntryStateSnapshot: { value: { value: "own-current-state" }, configurable: true },
    state: { value: { value: "own-current-exposed-state" }, configurable: true }
  });
  const after = {
    length: history.length,
    historyStateStep: history.state.step,
    scrollRestoration: history.scrollRestoration,
    currentEntryPresent: navigation.currentEntry !== null,
    transitionNull: navigation.transition === null,
    index: current.index,
    indexes: navigation.entries().map(entry => entry.index).join(","),
    hash: new URL(current.url).hash,
    keySpoofed: current.key === "own-current-key",
    idSpoofed: current.id === "own-current-id",
    state: current.getState().value
  };
  return JSON.stringify({
    historyDescriptors,
    navigationDescriptors,
    historyOwnSlots,
    navigationOwnSlots,
    windowHolderOwnSlots,
    firstOwnSlots,
    currentOwnSlots,
    before,
    after
  });
})()
"##,
        )
        .expect("navigation runtime state should ignore prototype slots");

    assert_eq!(
        result,
        r##"{"historyDescriptors":["length:function:get length:0:undefined:none:none:true:true","state:function:get state:0:undefined:none:none:true:true","scrollRestoration:function:get scrollRestoration:0:function:set scrollRestoration:1:true:true"],"navigationDescriptors":["canGoBack:function:get canGoBack:0:undefined:none:none:true:true","canGoForward:function:get canGoForward:0:undefined:none:none:true:true","currentEntry:function:get currentEntry:0:undefined:none:none:true:true","activation:function:get activation:0:undefined:none:none:true:true","transition:function:get transition:0:undefined:none:none:true:true"],"historyOwnSlots":[],"navigationOwnSlots":[],"windowHolderOwnSlots":[],"firstOwnSlots":[],"currentOwnSlots":[],"before":{"length":1,"windowHistoryStable":true,"windowNavigationStable":true,"windowHolderSpoofed":"__moliWindowHistory,__moliWindowNavigation","historyStateNull":true,"scrollRestoration":"auto","currentEntryPresent":true,"transitionNull":true,"index":0,"hash":"","keySpoofed":false,"idSpoofed":false,"state":"real-before"},"after":{"length":2,"historyStateStep":1,"scrollRestoration":"auto","currentEntryPresent":true,"transitionNull":true,"index":1,"indexes":"0,1","hash":"#one","keySpoofed":false,"idSpoofed":false,"state":"real-after"}}"##
    );
}
#[test]
fn hyperlink_target_lookup_ignores_foreign_attributes() {
    let mut vm = new_storage_html_test_vm(
        "https://hyperlink-target-lookup-ignores-foreign-attributes.test/",
    );
    // The initial empty document does not receive navigate events.
    vm.eval(
        r#"
        for (const tag of ['a', 'area']) {
          for (const name of ['foreign', 'actual']) {
            const frame = document.createElement('iframe');
            frame.name = tag + name;
            frame.srcdoc = '<p>committed child</p>';
            document.body.append(frame);
          }
        }
        "#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    let result = vm
        .eval(
            r#"
        (() => {
          for (const tag of ['a', 'area']) {
            const events = [];
            for (const name of ['foreign', 'actual']) {
              const frame = document.querySelector('iframe[name="' + tag + name + '"]');
              frame.contentWindow.navigation.onnavigate = event => {
                events.push(name);
                event.preventDefault();
              };
            }
            const link = document.createElement(tag);
            link.href = '/next';
            document.body.append(link);
            link.setAttributeNS('urn:other', 'target', tag + 'foreign');
            link.setAttributeNS(null, 'target', tag + 'actual');
            link.click();
            if (events.join() !== 'actual') return false;
          }
          return true;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn targeted_anchor_click_dispatches_navigate_on_named_child_window() {
    let mut vm = new_storage_html_test_vm("https://targeted-child-navigate.test/page.html");

    vm.eval(
        r#"
const frame = document.createElement('iframe');
frame.srcdoc = '<p>committed child</p>';
frame.name = 'target';
const root = document.body || document.documentElement || document;
root.appendChild(frame);
"#,
    )
    .expect("committed child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let result = vm
        .eval(
            r#"
const link = document.createElement('a');
link.href = '/next.html';
link.target = 'target';
root.appendChild(link);
let seen = [];
frame.contentWindow.navigation.onnavigate = e => {
  seen.push([
    e.navigationType,
    e.cancelable,
    e.canIntercept,
    e.userInitiated,
    e.hashChange,
    e.formData === null,
    e.destination.url,
    e.destination.sameDocument,
    e.destination.key,
    e.destination.id,
    e.destination.index,
    e.sourceElement === link
  ].join(','));
};
link.click();
seen.join('|')
"#,
        )
        .expect("targeted anchor click should dispatch child navigate");

    // The child inherits the parent's origin, but its about:srcdoc URL cannot
    // be rewritten to an HTTPS URL, so this navigation cannot be intercepted.
    assert_eq!(
        result,
        "push,true,false,false,false,true,https://targeted-child-navigate.test/next.html,false,,,-1,true"
    );
}
#[test]
fn same_document_anchor_click_updates_navigation_current_entry() {
    let mut vm = new_storage_test_vm("https://same-document-anchor.test/page.html");

    let result = vm
        .eval(
            r##"
(() => {
  const link = document.createElement('a');
  link.href = '#section';
  (document.body || document.documentElement || document).appendChild(link);
  const startIndex = navigation.currentEntry.index;
  let seen = null;
  navigation.oncurrententrychange = e => {
    seen = [
      e.navigationType,
      e.from === navigation.entries()[startIndex],
      e.from.index,
      navigation.currentEntry.index,
      location.hash
    ].join('|');
  };
  link.click();
  return seen;
})()
"##,
        )
        .expect("same-document anchor click should update navigation current entry");

    assert_eq!(result, "push|true|0|1|#section");
}
#[test]
fn replace_state_detaches_previous_navigation_entry_index() {
    let mut vm = new_storage_test_vm("https://replace-entry-index.test/page.html");

    let result = vm
        .eval(
            r##"
(() => {
  const original = navigation.currentEntry;
  let seen = null;
  navigation.oncurrententrychange = e => {
    seen = [
      e.from === original,
      e.from.index,
      navigation.currentEntry.index,
      navigation.entries().includes(original)
    ].join('|');
  };
  history.replaceState(null, '', '#replaced');
  return seen;
})()
"##,
        )
        .expect("replaceState should detach the previous navigation entry index");

    assert_eq!(result, "true|-1|0|false");
}
#[test]
fn document_open_with_three_arguments_uses_associated_window() {
    let mut vm = new_storage_html_test_vm("https://document-open-window.test/");

    let result = vm
        .eval(
            r#"
(() => {
  window.open = function() { throw new Error('shadowed open should not run'); };
  const live = document.open('about:blank', '_blank', '');
  const original = document.documentElement;
  live.document.open();
  live.document.write('<title>output</title>');
  live.document.close();
  const detached = new DOMParser().parseFromString('', 'text/html');
  let detachedError = '';
  try {
    detached.open('/popup', '', '');
  } catch (error) {
    detachedError = error.name + ':' + error.code;
  }
  return [
    live !== window,
    live.opener === window,
    live.document.title === 'output',
    document.documentElement === original && document.title !== 'output',
    detached.defaultView === null,
    detachedError
  ].join('|');
})()
"#,
        )
        .expect("three-argument document.open should evaluate");

    assert_eq!(result, "true|true|true|true|true|InvalidAccessError:15");
}

#[test]
fn document_open_resolves_special_targets_from_the_receiver_window() {
    let mut vm = new_storage_html_test_vm("https://document-open-window.test/");
    let result = vm.eval(r##"
        (() => {
            const frame = document.body.appendChild(document.createElement('iframe'));
            const doc = frame.contentDocument, child = frame.contentWindow;
            const open = Document.prototype.open;
            Object.defineProperty(doc, 'defaultView', {get() { throw new Error('unexpected getter'); }});
            const topURL = location.href;
            const self = open.call(doc, 'about:blank#inner', '_self', '');
            const parent = doc.open(topURL + '#parent', '_parent', '');
            const first = location.hash;
            const top = open.call(doc, topURL + '#top', '_top', '');
            const other = open.call(doc, 'about:blank', '_blank', '');
            return JSON.stringify([self === child, child.location.hash, parent === window,
                first, top === window, location.hash, !!other && other !== child && other !== window]);
        })()
    "##).unwrap();
    assert_eq!(
        result,
        r##"[true,"#inner",true,"#parent",true,"#top",true]"##
    );
}
#[tokio::test(flavor = "current_thread")]
async fn iframe_javascript_url_replacement_preserves_later_fragment_for_reload() {
    const HOST: &str = "iframe-javascript-url-reload.test";

    let server = StaticHttpServer::spawn(2).await;
    let top_url = server.url_for_host(HOST, "/page.html");
    let child_url = server.url_for_host(HOST, "/blank.html");
    let child_fragment_url = server.url_for_host(HOST, "/blank.html#foo");
    let loader = static_http_loader([server.resolve_entry(HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__javascriptUrlReloadLoadCount = 0;
  globalThis.__javascriptUrlReloadChildUrl = {};
  globalThis.__javascriptUrlReloadFragmentUrl = {};
  const frame = document.createElement('iframe');
  frame.src = __javascriptUrlReloadChildUrl;
  frame.onload = () => {{
    globalThis.__javascriptUrlReloadLoadCount++;
  }};
  (document.body || document.documentElement || document).appendChild(frame);
}})()
"#,
        serde_json::to_string(child_url.as_str()).expect("serialize child URL"),
        serde_json::to_string(child_fragment_url.as_str()).expect("serialize fragment URL")
    ))
    .expect("javascript URL reload child setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__javascriptUrlReloadLoadCount)",
        "1",
        "initial child document should load",
    )
    .await;

    vm.eval(
        r#"
(() => {
  const frame = document.querySelector('iframe');
  frame.contentWindow.location =
    "javascript:'<html>javascript generated page</html>'";
  frame.contentWindow.location = __javascriptUrlReloadFragmentUrl;
})()
"#,
    )
    .expect("javascript URL followed by fragment navigation should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__javascriptUrlReloadLoadCount)",
        "2",
        "javascript URL replacement should dispatch load",
    )
    .await;

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  return [
    frame.contentDocument.URL,
    frame.contentDocument.body.textContent
  ].join('|');
})()
"#,
        )
        .expect("javascript URL replacement state should evaluate"),
        format!("{}|javascript generated page", child_fragment_url.as_str())
    );

    vm.eval("document.querySelector('iframe').contentWindow.location.reload()")
        .expect("replacement document reload should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__javascriptUrlReloadLoadCount)",
        "3",
        "replacement document should reload the network resource",
    )
    .await;

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  return [
    frame.contentDocument.URL,
    frame.contentDocument.body.textContent
  ].join('|');
})()
"#,
        )
        .expect("reloaded child document state should evaluate"),
        format!("{}|child fixture", child_fragment_url.as_str())
    );
    assert_eq!(
        server.finish_targets().await,
        vec!["/blank.html", "/blank.html"]
    );
}
#[tokio::test]
async fn queued_iframe_javascript_url_does_not_execute_after_scripting_is_disabled() {
    let mut vm = new_storage_test_vm("https://iframe-javascript-url-disabled.test/");

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.id = 'disabled-javascript-url-frame';
  frame.src = "javascript:document.documentElement.setAttribute('data-javascript-url-ran', 'yes')";
  (document.body || document.documentElement || document).appendChild(frame);
})()
"#,
    )
    .expect("disabled iframe javascript URL setup should evaluate as automation");
    let child_handle = vm
        .document_runtime
        .dom_host()
        .element_handle_by_id("disabled-javascript-url-frame")
        .expect("disabled javascript URL iframe owner");

    assert!(
        vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await,
        "NavigationCommit must publish the javascript URL work before scripting is disabled"
    );
    vm.set_script_execution_disabled(true);
    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::DocumentScriptReady,
        "the already-queued javascript URL work must be consumed as disabled",
    )
    .await;
    assert_eq!(
        vm.eval(
            "String(document.getElementById('disabled-javascript-url-frame').contentDocument.documentElement.getAttribute('data-javascript-url-ran'))"
        )
        .expect("disabled child document should remain observable to automation"),
        "null"
    );
    assert!(
        vm._context_host
            .borrow()
            .child_browsing_context_pending_live_navigation_for_test(child_handle)
            .is_none(),
        "disabled javascript URL work must settle its exact pending navigation"
    );
}
#[tokio::test]
async fn stale_iframe_javascript_url_work_cannot_finish_newer_navigation() {
    let mut vm = new_storage_test_vm("https://iframe-javascript-url-stale.test/");

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.id = 'stale-javascript-url-frame';
  (document.body || document.documentElement || document).appendChild(frame);
})()
"#,
    )
    .expect("stale javascript URL setup should evaluate");
    assert_initial_about_blank_child_completed_synchronously_for_test(
        &mut vm,
        "stale javascript URL setup should initialize the child document",
    )
    .await;
    let child_context_id = materialize_single_child_default_realm_for_test(
        &mut vm,
        "stale javascript URL initial child document",
    );
    let child_handle = vm
        .child_frame_realm_store
        .get(&child_context_id)
        .expect("child realm record should exist")
        .child_handle;

    vm.eval_in_child_default_context(
        child_context_id,
        "location.href = 'javascript:globalThis.__staleJavascriptUrlRan = true'",
    )
    .expect("first javascript URL navigation should queue");
    assert!(
        vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await,
        "first NavigationCommit should enqueue javascript URL work"
    );

    vm.eval_in_child_default_context(
        child_context_id,
        "location.href = 'javascript:globalThis.__freshJavascriptUrlRan = true'",
    )
    .expect("replacement javascript URL navigation should queue");
    assert!(
        vm.run_child_frame_task_source_once_for_test(
            ChildFrameSemanticTurnKind::DocumentScriptReady
        )
        .await,
        "the stale javascript URL work should be consumed as a typed stale task"
    );
    assert_eq!(
        vm.eval_in_child_default_context(
            child_context_id,
            "String(globalThis.__staleJavascriptUrlRan)",
        )
        .expect("stale javascript URL execution state should be readable"),
        "undefined",
        "stale javascript URL work must not execute in the still-current realm"
    );
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(child_handle)
        .expect("replacement navigation must remain pending after stale work is dropped");
    assert!(
        matches!(
            pending,
            crate::native_bridge::ChildBrowsingContextBootstrap::Url(ref url)
                if url.as_str().contains("__freshJavascriptUrlRan")
        ),
        "stale work must not clear the replacement navigation"
    );

    assert!(
        vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await,
        "replacement NavigationCommit should remain runnable"
    );
    assert!(
        vm.run_child_frame_task_source_once_for_test(
            ChildFrameSemanticTurnKind::DocumentScriptReady
        )
        .await,
        "replacement javascript URL should execute on its own ready turn"
    );
    assert_eq!(
        vm.eval_in_child_default_context(
            child_context_id,
            "JSON.stringify([globalThis.__staleJavascriptUrlRan, globalThis.__freshJavascriptUrlRan])",
        )
        .expect("replacement javascript URL execution state should be readable"),
        "[null,true]"
    );
    assert!(
        !vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::HostLoad)
            .await,
        "a subsequent non-string javascript URL navigation must not synthesize iframe load"
    );
}
#[tokio::test]
async fn no_src_iframe_initial_about_blank_has_no_navigation_activation_after_load() {
    let mut vm = new_storage_test_vm("https://iframe-initial-activation.test/");

    vm.eval(
        r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).appendChild(frame);
"#,
    )
    .expect("no-src iframe setup should evaluate");
    assert!(
        !vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::HostLoad)
            .await,
        "no-src iframe initial about:blank should finish synchronously"
    );

    let result = vm
        .eval(
            r#"
(() => {
const frame = document.querySelector('iframe');
return [
  frame.contentWindow.location.href,
  frame.contentWindow.navigation.entries().length,
  frame.contentWindow.navigation.currentEntry === null,
  frame.contentWindow.navigation.activation === null
].join('|')
})()
"#,
        )
        .expect("no-src iframe navigation activation should evaluate");

    assert_eq!(result, "about:blank|0|true|true");
}
#[test]
fn iframe_insertion_observers_do_not_create_later_siblings() {
    let mut vm = new_storage_html_test_vm("https://iframe-insertion-observers.test/");
    let script = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/iframe-insertion-observers.js"
    ));
    let result = vm
        .eval(&format!("JSON.stringify({script})"))
        .expect("iframe insertion observations should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["cases"], 28, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn initial_iframe_reads_the_joint_history_length() {
    let mut vm = new_parsed_test_vm(
        "https://initial-iframe-reads-the-joint.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  history.pushState('first', '');
  const frame = document.createElement('iframe');
  document.body.append(frame);
  const child = frame.contentWindow;
  const lengths = [];
  const read = () => lengths.push(history.length, child.history.length);
  read();
  history.replaceState('replacement', '');
  read();
  history.pushState('second', '');
  read();
  return [child.location.href, child.history.state, ...lengths].join('|');
})()
"#,
        )
        .expect("report joint history length to initial about:blank frames");
    assert_eq!(result, "about:blank||2|2|2|2|3|3");
}

#[test]
fn inline_script_observes_frames_in_post_connection_order() {
    let mut vm = new_storage_html_test_vm("https://frame-post-connection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const events = [];
  const first = document.createElement('iframe');
  const last = document.createElement('iframe');
  first.onload = () => events.push('first load');
  last.onload = () => events.push('last load');
  globalThis.recordInsertedFrames = () => {
    events.push([
      first.contentWindow !== null,
      first.contentWindow === window.frames[0],
      last.isConnected,
      last.contentWindow === null,
      window.frames.length,
    ].join(','));
  };
  const script = document.createElement('script');
  script.textContent = 'recordInsertedFrames()';
  const container = document.body.appendChild(document.createElement('div'));
  container.replaceChildren(first, script, last);
  events.push(window.frames.length);
  return events.join('|');
})()
"#,
        )
        .expect("inline script should record the frame insertion order");
    assert_eq!(result, "first load|true,true,true,true,1|last load|2");
}

#[test]
fn no_src_iframe_initial_about_blank_load_is_synchronous_at_connection() {
    let mut vm = new_storage_test_vm("https://iframe-initial-load-timing.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const events = [];
  globalThis.initialBlankLoadEvents = events;
  queueMicrotask(() => events.push("microtask"));
  delete globalThis.Event;
  const frame = document.createElement("iframe");
  document.addEventListener("load", event => {
    if (event.target === frame) {
      events.push("capture");
    }
  }, true);
  frame.onload = () => events.push("handler");
  events.push("before");
  (document.body || document.documentElement || document).appendChild(frame);
  events.push("after");

  const late = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(late);
  late.onload = () => events.push("late");
  return events.join("|");
})()
"#,
        )
        .expect("initial about:blank load timing should evaluate");

    assert_eq!(result, "before|capture|handler|after");
    let settled = vm
        .eval("globalThis.initialBlankLoadEvents.join('|')")
        .expect("initial about:blank microtask order should evaluate");
    assert_eq!(settled, "before|capture|handler|after|microtask");
    assert!(
        !vm.has_ready_child_frame_semantic_turn_for_test(ChildFrameSemanticTurnKind::HostLoad),
        "synchronous initial about:blank delivery must not leave HostLoad work"
    );
}
#[tokio::test]
async fn joint_history_branch_shrinks_after_traversal() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://joint-history.test/", &loader);
    vm.eval("history.replaceState('A', ''); for (const state of ['B', 'C', 'D']) history.pushState(state, ''); history.go(-2); 'queued'")
        .expect("queue traversal to B");
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("traverse");
    assert_eq!(
        vm.eval("[history.state, history.length].join('|')")
            .unwrap(),
        "B|4"
    );
    assert_eq!(vm.eval("history.pushState('E', ''); [history.state, history.length, navigation.entries().length, navigation.canGoForward].join('|')").unwrap(), "E|3|3|false");
}
#[tokio::test]
async fn joint_history_siblings_share_steps_and_forward_pruning() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://joint-history.test/", &loader);
    vm.eval(
        r#"
      for (const id of ['a', 'b']) {
        const frame = document.createElement('iframe'); frame.id = id;
        frame.srcdoc = '<p>child</p>';
        (document.body || document.documentElement || document).appendChild(frame);
      }
      'ready'
    "#,
    )
    .expect("create siblings");
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("load siblings");
    assert_eq!(vm.eval(r#"
      globalThis.a = document.getElementById('a').contentWindow;
      globalThis.b = document.getElementById('b').contentWindow;
      globalThis.held = [history, a.history, b.history];
      globalThis.snapshot = () => held.map(h => h.length).concat(held.map(h => h.state)).join('|');
      history.replaceState('top', ''); a.history.replaceState('a0', ''); b.history.replaceState('b0', '');
      a.history.pushState('a1', ''); b.history.pushState('b1', ''); a.history.pushState('a2', '');
      snapshot()
    "#).unwrap(), "4|4|4|top|a2|b1");
    vm.eval("history.back(); 'queued'").unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("back targets a, not last iframe b");
    assert_eq!(vm.eval("snapshot()").unwrap(), "4|4|4|top|a1|b1");
    vm.eval("a.history.back(); 'queued'").unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("child caller traverses joint history to b0");
    assert_eq!(vm.eval("snapshot()").unwrap(), "4|4|4|top|a1|b0");
    assert_eq!(
        vm.eval("b.history.pushState('b2', ''); snapshot()")
            .unwrap(),
        "3|3|3|top|a1|b2"
    );
    assert_eq!(vm.eval("[a.navigation.entries().length, b.navigation.entries().length, a.navigation.canGoForward, b.navigation.canGoForward].join('|')").unwrap(), "2|2|false|false");
}
#[tokio::test]
async fn joint_history_navigation_traverse_uses_nearest_shared_step() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://joint-history.test/", &loader);
    vm.eval(
        r#"
      const frame = document.createElement('iframe'); frame.srcdoc = '<p>child</p>';
      (document.body || document.documentElement || document).appendChild(frame); 'ready'
    "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    vm.eval(
        r#"
      globalThis.child = document.querySelector('iframe').contentWindow;
      history.replaceState('top0', ''); child.history.replaceState('child0', '');
      child.history.pushState('child1', ''); history.pushState('top1', '');
      child.history.pushState('child2', ''); child.navigation.back(); 'queued'
    "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[history.state, child.history.state, history.length].join('|')")
            .unwrap(),
        "top1|child1|4"
    );
    assert_eq!(
        vm.eval("history.pushState('top2', ''); [history.length, child.history.length].join('|')")
            .unwrap(),
        "4|4"
    );
    // A History traversal can change more than one Document's entry; all live
    // views must be updated before observers see the committed state.
    vm.eval("history.go(-2); 'queued'").unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[history.state, child.history.state, history.length].join('|')")
            .unwrap(),
        "top0|child1|4"
    );
    vm.eval(r#"
      history.pushState('top3', '');
      globalThis.jointTraversalResult = 'pending';
      child.navigation.traverseTo(child.navigation.entries()[0].key).finished.then(entry => {
        jointTraversalResult = entry === child.navigation.currentEntry ? 'child-entry' : 'wrong-entry';
      }); 'queued'
    "#).unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[history.state, child.history.state, jointTraversalResult].join('|')")
            .unwrap(),
        "top0|child0|child-entry"
    );
}
#[tokio::test]
async fn joint_history_pending_cursor_is_shared_and_removed_frames_drop_their_steps() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://joint-history.test/", &loader);
    vm.eval(
        r#"
        for (const id of ['a', 'b']) {
            const f = document.createElement('iframe'); f.id = id; f.srcdoc = '<p>child</p>';
            (document.body || document.documentElement || document).append(f);
        }
        'ready'
    "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    vm.eval(
        r#"
        globalThis.a = document.getElementById('a').contentWindow;
        globalThis.b = document.getElementById('b').contentWindow;
        a.history.replaceState('a0', ''); b.history.replaceState('b0', '');
        a.history.pushState('a1', ''); b.history.pushState('b1', ''); a.history.pushState('a2', '');
        globalThis.childDocuments = [a.document, b.document];
        history.replaceState('replaced', '', '#replaced');
        history.back(); a.history.back(); 'queued'
    "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[a.history.state, b.history.state, history.length, a.document === childDocuments[0], b.document === childDocuments[1]].join('|')")
            .unwrap(),
        "a1|b0|4|true|true"
    );
    assert_eq!(
        vm.eval("document.getElementById('a').remove(); document.getElementById('b').remove(); globalThis.pops=0; onpopstate=()=>pops++; history.back(); history.length").unwrap(),
        "1"
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("history.pushState('branch', ''); [history.length, pops].join('|')")
            .unwrap(),
        "2|0"
    );
}
#[tokio::test]
async fn child_history_push_preserves_existing_top_history_length() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for parent_steps in [0, 1, 3] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://joint-child-length.test/page.html",
            &loader,
        );
        for _ in 0..parent_steps {
            vm.eval("history.pushState(null, ''); 'pushed'")
                .expect("parent history should advance");
        }
        vm.eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p>child</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
        )
        .expect("child history frame setup should evaluate");
        vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
            .await
            .expect("child should finish loading");

        let result = vm
            .eval(
                r#"
(() => {
  const child = document.querySelector('iframe').contentWindow;
  const lengths = [];
  const snapshot = () => lengths.push(history.length, child.history.length);
  snapshot();
  child.history.replaceState({ step: 0 }, '');
  snapshot();
  child.history.pushState({ step: 1 }, '');
  snapshot();
  child.history.pushState({ step: 2 }, '');
  snapshot();
  child.history.replaceState({ step: 3 }, '');
  snapshot();
  return lengths.concat(child.history.state.step).join('|');
})()
"#,
            )
            .expect("child history mutations should evaluate");
        let initial_length = parent_steps + 1;
        let first_push_length = initial_length + 1;
        let second_push_length = initial_length + 2;
        assert_eq!(
            result,
            format!(
                "{initial_length}|{initial_length}|{initial_length}|{initial_length}|\
                 {first_push_length}|{first_push_length}|{second_push_length}|{second_push_length}|\
                 {second_push_length}|{second_push_length}|3"
            ),
            "parent history steps: {parent_steps}"
        );

        vm.eval("document.querySelector('iframe').contentWindow.history.back(); 'queued'")
            .expect("child history back should queue traversal");
        vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
            .await
            .expect("child history traversal should finish");
        assert_eq!(
            vm.eval("document.querySelector('iframe').contentWindow.history.state.step")
                .expect("back should restore the first pushed state"),
            "1"
        );
        assert_eq!(
            vm.eval(
                r#"
(() => {
  const child = document.querySelector('iframe').contentWindow;
  child.history.pushState({ step: 4 }, '');
  return [history.length, child.history.length, child.history.state.step].join('|');
})()
"#,
            )
            .expect("push after back should replace the forward history step"),
            format!("{second_push_length}|{second_push_length}|4"),
            "parent history steps: {parent_steps}"
        );
    }
}
#[tokio::test]
async fn child_history_restores_select_state_and_selectedcontent_after_pageshow() {
    let loader = static_http_loader([]);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://select-history.test/", &loader);
    vm.exec(
        r#"
const frame = document.createElement('iframe');
globalThis.events = [];
let loads = 0;
frame.onload = () => ++loads;
frame.srcdoc = `<!doctype html>
<form>
  <select><button><selectedcontent></selectedcontent></button>
    <option value=a>first</option><option value=b><span>second</span></option></select>
  <select multiple><option value=x>1</option><option value=x>2</option><option>3</option></select>
  <select><option selected>default</option></select>
  <select><option>a</option><option>b</option></select>
  <select><option>a</option><option>b</option></select>
  <select autocomplete=off><option>a</option><option>b</option></select>
</form>
<script>
  onpageshow = () => parent.events.push(document.querySelector('select').value);
  oninput = onchange = () => parent.events.push('edited');
</script>`;
document.body.append(frame);
const selects = () => Array.from(frame.contentDocument.querySelectorAll('select'));
"#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "1",
        "original form",
    )
    .await;
    vm.exec(
        r#"
const [single, multi, empty, stale, reordered, off] = selects();
single.value = 'b';
multi.options[1].selected = true;
multi.options[2].selected = true;
empty.selectedIndex = -1;
stale.options[1].value = 'B';
stale.selectedIndex = 1;
reordered.prepend(reordered.options[1]);
reordered.value = 'b';
off.value = 'b';
frame.contentWindow.location.assign('about:blank?next');
"#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "2",
        "subsequent child document",
    )
    .await;
    vm.exec("frame.contentWindow.history.back()", None).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "3",
        "restored form",
    )
    .await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"JSON.stringify([
            events, selects().map(s => s.selectedIndex),
            Array.from(selects()[1].selectedOptions, o => o.text),
            selects()[0].querySelector('selectedcontent').innerHTML
        ])"#
        )
        .unwrap(),
        r#"[["a","a"],[1,1,-1,0,1,0],["2","3"],"<span>second</span>"]"#
    );
    assert_eq!(
        vm.eval("selects()[0].form.reset(); selects().map(s => s.selectedIndex).join(',')")
            .unwrap(),
        "0,-1,0,0,0,0"
    );
}

#[tokio::test]
async fn top_history_back_routes_to_child_joint_history_entry() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://joint-child-back.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p>child</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("child joint-history frame setup should evaluate");
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("child setup should use the selected-task dispatcher");
    let _ = vm
        .run_one_oldest_ready_page_task_executor_turn(&loader)
        .await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("child setup should use the selected-task dispatcher");

    let setup = vm
        .eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  frame.contentWindow.history.pushState(
    { child: true },
    '',
    'about:srcdoc#child'
  );
  return [
    location.href,
    history.length,
    frame.contentWindow.history.length,
    frame.contentWindow.location.href
  ].join('|');
})()
"#,
        )
        .expect("child joint-history setup should evaluate");

    assert_eq!(
        setup,
        "https://joint-child-back.test/page.html|2|2|about:srcdoc#child"
    );
    let _ = vm
        .run_one_oldest_ready_page_task_executor_turn(&loader)
        .await;

    vm.eval("history.back(); 'queued'")
        .expect("top history back should queue traversal");

    let mut result = String::new();
    for _ in 0..4 {
        assert!(
            vm.run_one_oldest_ready_page_task_executor_turn(&loader)
                .await
                .expect("wait driver should advance joint-history traversal")
        );
        result = vm
            .eval(
                r#"
(() => {
  const frame = document.querySelector('iframe');
  return [
    location.href,
    frame.contentWindow.location.href,
    frame.contentWindow.navigation.currentEntry.url,
    frame.contentWindow.navigation.currentEntry.index
  ].join('|');
})()
"#,
            )
            .expect("joint-history traversal result should evaluate");
        if result == "https://joint-child-back.test/page.html|about:srcdoc|about:srcdoc|0" {
            break;
        }
    }

    assert_eq!(
        result,
        "https://joint-child-back.test/page.html|about:srcdoc|about:srcdoc|0"
    );
}
#[tokio::test]
async fn top_history_back_ignores_removed_child_joint_history_entry() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_test_vm_with_loader("https://removed-child-joint-back.test/page.html", &loader);

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p>child</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("removed child joint-history frame setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let setup = vm
        .eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  frame.contentWindow.history.pushState(
    { child: true },
    '',
    'about:srcdoc#child'
  );
  return [
    location.href,
    navigation.entries().length,
    navigation.currentEntry.index,
    history.length,
    frame.contentWindow.history.length,
    frame.contentWindow.location.href
  ].join('|');
})()
"#,
        )
        .expect("removed child joint-history setup should evaluate");

    assert_eq!(
        setup,
        "https://removed-child-joint-back.test/page.html|1|0|2|2|about:srcdoc#child"
    );

    vm.eval("document.querySelector('iframe').remove(); history.back(); 'queued'")
        .expect("top history back after child removal should queue no traversal");

    let result = vm
        .eval(
            r#"
(() => [
  location.href,
  navigation.entries().length,
  navigation.currentEntry.index,
  history.length,
  document.querySelector('iframe') === null
].join('|'))()
"#,
        )
        .expect("top history back after child removal should remain a no-op");

    assert_eq!(
        result,
        "https://removed-child-joint-back.test/page.html|1|0|1|true"
    );
}
#[tokio::test]
async fn child_cross_document_pending_navigation_exposes_back_availability() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_test_vm_with_loader("https://child-cross-doc-back.test/page.html", &loader);

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p>child</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("frame setup");
    vm.drain_pending_child_frame_work_for_test();

    vm.eval("document.querySelector('iframe').contentWindow.navigation.navigate('?foo'); 'queued'")
        .expect("child navigate");
    vm.drain_pending_child_frame_work_for_test();

    let state = vm
        .eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  const n = frame.contentWindow.navigation;
  return [
    frame.contentWindow.location.href,
    frame.contentWindow.history.length,
    n.entries().map(e => `${e.index}:${e.url}`).join(','),
    n.currentEntry && `${n.currentEntry.index}:${n.currentEntry.url}`,
    n.canGoBack,
    n.canGoForward
  ].join('|');
})()
"#,
        )
        .expect("child cross-document navigation state should evaluate");

    assert_eq!(
        state,
        "about:srcdoc|1|0:about:srcdoc|0:about:srcdoc|true|false"
    );
}
#[tokio::test]
async fn detached_child_navigation_error_exposes_committed_entry_during_dispatch() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://child-detach-navigation-error.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p>child</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("child navigation-error frame setup should evaluate");
    for _ in 0..128 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("child navigation-error setup should use the selected-task dispatcher")
        {
            break;
        }
    }

    let initial = vm
        .eval(
            r##"
(() => {
  globalThis.__lmDetachedChildNavigateErrorLog = [];
  const child = document.querySelector('iframe').contentWindow;
  child.history.pushState({ child: true }, "", "about:srcdoc#one");
  return [
    child.navigation.entries().length,
    child.navigation.currentEntry.index,
    child.location.href
  ].join("|");
})()
"##,
        )
        .expect("child initial same-document navigation should evaluate");
    assert_eq!(initial, "2|1|about:srcdoc#one");

    let setup = vm
        .eval(
            r##"
(() => {
  const frame = document.querySelector('iframe');
  const child = frame.contentWindow;
  globalThis.__lmDetachedChildNavigateErrorLog.length = 0;
  const target = child.navigation.entries()[0];
  child.navigation.onnavigate = event => {
    event.intercept({
      handler() {
        setTimeout(() => frame.remove(), 0);
        return new Promise(resolve => setTimeout(resolve, 1));
      }
    });
  };
  child.navigation.onnavigatesuccess = () => {
    globalThis.__lmDetachedChildNavigateErrorLog.push("success");
  };
  child.navigation.onnavigateerror = event => {
    const current = child.navigation.currentEntry;
    globalThis.__lmDetachedChildNavigateErrorLog.push([
      "error",
      current === target,
      current instanceof child.NavigationHistoryEntry,
      event.error && event.error.name
    ].join(":"));
  };
  const result = child.navigation.traverseTo(target.key);
  result.committed.then(entry => {
    globalThis.__lmDetachedChildNavigateErrorLog.push(`committed:${entry === target}`);
  }, error => {
    globalThis.__lmDetachedChildNavigateErrorLog.push(`committed-rejected:${error.name}`);
  });
  result.finished.then(() => {
    globalThis.__lmDetachedChildNavigateErrorLog.push("finished");
  }, error => {
    globalThis.__lmDetachedChildNavigateErrorLog.push(`finished-rejected:${error.name}`);
  });
  return "queued";
})()
"##,
        )
        .expect("child detach navigation-error setup should evaluate");
    assert_eq!(setup, "queued");

    assert!(
        vm.run_one_history_traversal_executor_turn(&loader)
            .await
            .expect("child traversal should run through the production history source")
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("child detach navigation-error timeouts should drain");
    let settled = vm
        .eval(
            r#"
(() => {
  return [
    globalThis.__lmDetachedChildNavigateErrorLog.join("|"),
    document.querySelector("iframe") === null
  ].join("||");
})()
"#,
        )
        .expect("child detach navigation-error log should evaluate");

    assert_eq!(
        settled,
        "committed:true|error:true:true:AbortError|finished-rejected:AbortError||true"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn child_zero_delay_meta_refresh_waits_for_owner_load_in_page_task_executor() {
    let server = StaticHttpServer::spawn_with_responder(
        2,
        "Content-Type: text/html; charset=utf-8\r\n",
        |_, _| {
            r##"<!doctype html>
<script>
addEventListener('load', () => parent.messages.push('window:' + location.hash));
addEventListener('hashchange', () => parent.messages.push('hash:' + location.hash));
const meta = document.createElement('meta');
meta.httpEquiv = 'refresh';
meta.content = '0;url=#section';
document.head.appendChild(meta);
</script><p>source</p>"##
                .to_owned()
        },
    )
    .await;
    let loader = static_http_loader([server.resolve_entry("child-refresh-order.test")]);
    let parent = server.url_for_host("child-refresh-order.test", "/parent");
    let child = server.url_for_host("child-refresh-order.test", "/child");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent.as_str(), &loader);
    vm.eval(&format!(
        r#"
globalThis.messages = [];
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
frame.onload = () => messages.push('owner:' + frame.contentWindow.location.hash);
frame.src = {child:?};
root.appendChild(frame);
'queued'
"#,
        child = child.as_str(),
    ))
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(messages.includes('hash:#section'))",
        "true",
        "zero-delay refresh should finish through the production timer and navigation sources",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify(messages)").unwrap(),
        r#"["window:","owner:","hash:#section"]"#,
        "the first iframe load must observe the original URL before meta refresh changes it",
    );
}

#[tokio::test]
async fn child_meta_refresh_uses_the_current_url_to_classify_navigation() {
    for (delay, method, target, current, kind) in [
        (1, "replaceState", "/old", "/new", "replace"),
        (2, "replaceState", "/old", "/new", "push"),
        (2, "pushState", "/old", "/new", "push"),
        (2, "replaceState", "/target", "/target", "reload"),
        (2, "replaceState", "/target", "/target#kept", "reload"),
    ] {
        let server = StaticHttpServer::spawn(2).await;
        let loader = static_http_loader([]);
        let parent = server.base_url().join("parent").unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent.as_str(), &loader);
        vm.exec(
            r#"
globalThis.loads = 0;
const frame = document.createElement('iframe');
frame.onload = () => ++loads;
frame.src = '/old';
document.body.append(frame);
const child = frame.contentWindow;
"#,
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(loads)",
            "1",
            "the original child should load",
        )
        .await;
        vm.exec(
            &format!(
                r#"
const originalDocument = child.document;
const meta = child.document.createElement('meta');
meta.httpEquiv = 'refresh';
meta.content = '{delay};url={target}';
child.document.head.append(meta);
child.history.{method}(null, '', '{current}');
const beforeLength = child.history.length;
const beforeEntries = child.navigation.entries().length;
const beforeIndex = child.navigation.currentEntry.index;
const events = [];
child.navigation.addEventListener('navigate', event =>
  events.push([event.navigationType, event.destination.sameDocument, event.hashChange,
    event.destination.url]));
"#
            ),
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(loads)",
            "2",
            "meta refresh should load its fixed target",
        )
        .await;
        let result = vm
            .eval(
                r#"JSON.stringify({
href: child.location.href,
sameDocument: child.document === originalDocument,
historyDelta: child.history.length - beforeLength,
entriesDelta: child.navigation.entries().length - beforeEntries,
indexDelta: child.navigation.currentEntry.index - beforeIndex,
events})"#,
            )
            .unwrap();
        let pushes = i32::from(kind == "push");
        let expected_url = parent.join(target).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!({
                "href": expected_url.as_str(),
                "sameDocument": false,
                "historyDelta": pushes,
                "entriesDelta": pushes,
                "indexDelta": pushes,
                "events": [[kind, false, false, expected_url.as_str()]],
            }),
            "delay={delay}, method={method}, current={current}, target={target}",
        );
        assert_eq!(server.finish_targets().await, vec!["/old", target]);
    }
}

#[tokio::test]
async fn child_meta_refresh_to_the_current_fragment_preserves_the_document() {
    for fragment in ["#target", "#"] {
        let server = StaticHttpServer::spawn(1).await;
        let loader = static_http_loader([]);
        let parent = server.base_url().join("parent").unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent.as_str(), &loader);
        vm.exec(
            r#"
globalThis.loads = 0;
const frame = document.createElement('iframe');
frame.onload = () => ++loads;
frame.src = '/child#start';
document.body.append(frame);
const child = frame.contentWindow;
"#,
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(loads)",
            "1",
            "the fragment child should load",
        )
        .await;
        vm.exec(
            &format!(
                r#"
const originalDocument = child.document;
const meta = child.document.createElement('meta');
meta.httpEquiv = 'refresh';
meta.content = '1;url=/child{fragment}';
child.document.head.append(meta);
globalThis.hashChanges = 0;
child.addEventListener('hashchange', () => ++hashChanges);
child.location.hash = {fragment:?};
"#
            ),
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(hashChanges)",
            "1",
            "the child should reach the refresh fragment first",
        )
        .await;
        vm.exec(
            r#"
const beforeLength = child.history.length;
const beforeEntries = child.navigation.entries().length;
const beforeIndex = child.navigation.currentEntry.index;
const events = [];
child.navigation.addEventListener('navigate', event =>
  events.push([event.navigationType, event.destination.sameDocument, event.hashChange]));
"#,
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(events.length)",
            "1",
            "the exact-fragment refresh should navigate",
        )
        .await;
        assert!(
            !vm.has_pending_child_navigation_commit_for_test(),
            "an exact-fragment refresh must not queue a replacement Document: {fragment}",
        );
        let result = vm
            .eval(
                r#"JSON.stringify({
sameDocument: child.document === originalDocument,
loads, hashChanges,
historyDelta: child.history.length - beforeLength,
entriesDelta: child.navigation.entries().length - beforeEntries,
indexDelta: child.navigation.currentEntry.index - beforeIndex,
events})"#,
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!({
                "sameDocument": true,
                "loads": 1,
                "hashChanges": 1,
                "historyDelta": 1,
                "entriesDelta": 1,
                "indexDelta": 1,
                "events": [["push", true, false]],
            }),
            "fragment={fragment}",
        );
        assert_eq!(server.finish_targets().await, vec!["/child"]);
    }
}

async fn assert_child_meta_refresh_candidate_priority(
    initial_delay: u32,
    inserted_delay: u32,
    inserted_target: &str,
    expected_target: &str,
) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for insert_during_owner_load in [false, true] {
        let mut vm =
            new_storage_test_vm_with_loader("https://child-refresh-priority.test/", &loader);
        vm.eval(&format!(
            r##"
globalThis.loads = 0;
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
function insertRefresh() {{
  const meta = frame.contentDocument.createElement('meta');
  meta.httpEquiv = 'refresh';
  meta.content = '{inserted_delay};url=about:srcdoc#{inserted_target}';
  frame.contentDocument.head.appendChild(meta);
}}
frame.onload = () => {{
  ++loads;
  if ({insert_during_owner_load}) insertRefresh();
}};
frame.srcdoc = '<!doctype html><meta http-equiv="refresh" content="{initial_delay};url=about:srcdoc#early"><p>child</p>';
root.appendChild(frame);
'queued'
"##
        ))
        .expect("the child refresh priority fixture should attach");
        vm.drain_pending_child_frame_work_for_test();
        assert_eq!(vm.eval("String(loads)").unwrap(), "1");
        vm.eval("globalThis.retainedChildDocument = frame.contentDocument")
            .unwrap();

        if !insert_during_owner_load {
            let original_deadline = vm.next_timeout_deadline().expect("original refresh timer");
            vm.eval("insertRefresh(); 'inserted'").unwrap();
            let updated_deadline = vm.next_timeout_deadline().expect("selected refresh timer");
            if inserted_delay > initial_delay {
                assert_eq!(
                    updated_deadline, original_deadline,
                    "a slower declaration must retain the original deadline"
                );
            } else if inserted_delay < initial_delay {
                assert!(
                    updated_deadline < original_deadline,
                    "a faster declaration must replace the pending refresh"
                );
            } else {
                assert!(
                    updated_deadline > original_deadline,
                    "a new equal-delay declaration must replace the old refresh"
                );
            }
        }
        assert!(
            vm.ms_to_next_timeout().is_some_and(|delay| delay <= 1_000),
            "the one-second refresh must win, including before owner load finishes"
        );
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .expect("the selected refresh should execute");
        assert_eq!(
            vm.eval("JSON.stringify([frame.contentWindow.location.hash, loads, frame.contentDocument === retainedChildDocument])")
                .unwrap(),
            format!(r##"["#{expected_target}",1,true]"##),
            "the selected declaration must navigate the original Document; insert during owner load={insert_during_owner_load}"
        );
    }
}

#[tokio::test]
async fn child_meta_refresh_slower_candidate_preserves_target_and_deadline() {
    assert_child_meta_refresh_candidate_priority(1, 30, "late", "early").await;
}

#[tokio::test]
async fn child_meta_refresh_faster_candidate_replaces_pending_refresh() {
    assert_child_meta_refresh_candidate_priority(30, 1, "late", "late").await;
}

#[tokio::test]
async fn child_meta_refresh_equal_delay_uses_the_latest_target() {
    assert_child_meta_refresh_candidate_priority(1, 1, "late", "late").await;
}

#[tokio::test]
async fn child_meta_refresh_new_identical_declaration_restarts_the_deadline() {
    assert_child_meta_refresh_candidate_priority(1, 1, "early", "early").await;
}

#[tokio::test]
async fn child_meta_refresh_reinsertion_and_equivalent_content_restart_the_deadline() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for mutation in [
        "meta.remove(); frame.contentDocument.head.append(meta)",
        "meta.content = '1;url=about:srcdoc#early'",
    ] {
        let mut vm = new_storage_test_vm_with_loader("https://refresh-reprocessing.test/", &loader);
        vm.eval(r##"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
frame.srcdoc = '<!doctype html><meta http-equiv="refresh" content="1;about:srcdoc#early"><body>child';
root.append(frame);
"##).unwrap();
        vm.drain_pending_child_frame_work_for_test();
        let original = vm.next_timeout_deadline().unwrap();
        vm.eval("const meta = frame.contentDocument.querySelector('meta')")
            .unwrap();
        vm.eval(mutation).unwrap();
        assert!(vm.next_timeout_deadline().unwrap() > original, "{mutation}");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("frame.contentWindow.location.hash").unwrap(),
            "#early"
        );
    }
}

#[tokio::test]
async fn child_meta_refresh_same_value_attribute_sets_restart_the_deadline() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for mutation in [
        "meta.content = meta.content",
        "meta.setAttribute('content', meta.getAttribute('content'))",
        "meta.setAttributeNS(null, 'content', meta.getAttribute('content'))",
        "meta.httpEquiv = meta.httpEquiv",
        "meta.setAttributeNS(null, 'http-equiv', meta.getAttribute('http-equiv'))",
    ] {
        let mut vm = new_storage_test_vm_with_loader("https://refresh-same-value.test/", &loader);
        vm.eval(r##"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
frame.srcdoc = '<!doctype html><meta http-equiv="refresh" content="1;about:srcdoc#timer"><body>child';
root.append(frame);
"##).unwrap();
        vm.drain_pending_child_frame_work_for_test();
        vm.eval("const originalDocument = frame.contentDocument; const meta = originalDocument.querySelector('meta')")
            .unwrap();
        let original = vm.next_timeout_deadline().unwrap();
        vm.eval(mutation).unwrap();
        assert!(vm.next_timeout_deadline().unwrap() > original, "{mutation}");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([frame.contentWindow.location.hash, frame.contentDocument === originalDocument])").unwrap(),
            r##"["#timer",true]"##,
        );
    }
}

#[tokio::test]
async fn child_meta_refresh_repeated_load_work_and_unrelated_mutations_keep_the_deadline() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_test_vm_with_loader("https://refresh-observation.test/", &loader);
    vm.eval(r##"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
frame.srcdoc = '<!doctype html><meta http-equiv="refresh" content="1;about:srcdoc#early"><body>child';
root.append(frame);
"##).unwrap();
    vm.drain_pending_child_frame_work_for_test();
    let original = vm.next_timeout_deadline().unwrap();
    vm.drain_pending_child_frame_work_for_test();
    vm.eval("frame.contentDocument.body.append(frame.contentDocument.createElement('div'))")
        .unwrap();
    assert_eq!(vm.next_timeout_deadline(), Some(original));
}

#[tokio::test]
async fn child_meta_refresh_uses_exact_attribute_identity() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (mutation, restarts) in [
        ("meta.setAttributeNS(null, 'CONTENT', String(i))", false),
        ("meta.setAttributeNS('', 'HTTP-EQUIV', String(i))", false),
        (
            "meta.setAttributeNS('urn:test', 'content', String(i))",
            false,
        ),
        ("meta.setAttribute('CONTENT', meta.content)", true),
        ("meta.setAttribute('HTTP-EQUIV', meta.httpEquiv)", true),
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://refresh-attribute-identity.test/",
            &loader,
        );
        vm.eval(
            r##"
const frame = document.createElement('iframe');
frame.srcdoc = '<!doctype html><meta http-equiv="refresh" content="1;url=about:srcdoc#done"><body>child';
globalThis.refreshChildLoads = 0;
frame.onload = () => ++refreshChildLoads;
const root = document.documentElement || document.appendChild(document.createElement('html'));
root.append(frame);
"##,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(refreshChildLoads)",
            "1",
            "the refresh child should finish its native Page load",
        )
        .await;
        vm.eval("const originalDocument = frame.contentDocument; const meta = originalDocument.querySelector('meta')").unwrap();
        let mut deadline = vm.next_timeout_deadline().unwrap();
        for i in 0..3 {
            vm.eval(&format!("{{const i = {i}; {mutation};}}")).unwrap();
            let updated = vm.next_timeout_deadline().unwrap();
            if restarts {
                assert!(updated > deadline, "{mutation}");
            } else {
                assert_eq!(updated, deadline, "{mutation}");
            }
            deadline = updated;
        }
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "frame.contentWindow.location.hash",
            "#done",
            "child_meta_refresh_uses_exact_attribute_identity",
        )
        .await;
        assert_eq!(vm.eval("JSON.stringify([frame.contentWindow.location.hash, frame.contentDocument === originalDocument])").unwrap(), r##"["#done",true]"##, "{mutation}");
    }
}

#[tokio::test]
async fn child_parser_refresh_declarations_keep_their_processing_order_before_load() {
    for (initial, inserted, insert_from_script, expected) in [
        (1, 1, true, "#last"),
        (1, 3, true, "#first"),
        (3, 1, true, "#last"),
        (1, 1, false, "#last"),
    ] {
        let server = StaticHttpServer::spawn_with_responder(
            1,
            "Content-Type: text/html; charset=utf-8\r\n",
            move |_, _| {
                let last = if insert_from_script {
                    format!(r#"<script>
const last = document.createElement('meta');
last.httpEquiv = 'refresh'; last.content = '{inserted};url=#last';
document.head.append(last);
</script>"#)
                } else {
                    format!(r##"<meta http-equiv="refresh" content="{inserted};url=#last">"##)
                };
                format!(r##"<!doctype html><meta id=first http-equiv="refresh" content="{initial};url=#first">
{last}<script>addEventListener('load', () => document.getElementById('first').remove())</script><body>child"##)
            },
        ).await;
        let loader = static_http_loader([]);
        let parent = server.base_url().join("parent").unwrap();
        let child_url = server.base_url().join("child").unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent.as_str(), &loader);
        vm.eval(&format!(
            r#"
globalThis.loads = 0;
const frame = document.createElement('iframe');
frame.onload = () => ++loads;
frame.src = {child:?}; document.body.append(frame);
"#,
            child = child_url.as_str()
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(loads)",
            "1",
            "child should load",
        )
        .await;
        vm.eval("const originalDocument = frame.contentDocument")
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "frame.contentWindow.location.hash",
            expected,
            "the selected declaration should navigate",
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify([loads, frame.contentDocument === originalDocument])")
                .unwrap(),
            "[1,true]"
        );
        assert_eq!(server.finish_targets().await, vec!["/child"]);
    }
}

#[tokio::test]
async fn child_meta_refresh_candidates_and_deadlines_are_independent_between_frames() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-refresh-isolation.test/", &loader);
    vm.eval(
        r##"
globalThis.loads = [0, 0];
const root = document.documentElement || document.appendChild(document.createElement('html'));
globalThis.framesToRefresh = [1, 30].map((delay, index) => {
  const frame = document.createElement('iframe');
  frame.onload = () => ++loads[index];
  frame.srcdoc = '<!doctype html><meta http-equiv="refresh" content="' + delay + ';url=about:srcdoc#original-' + index + '"><p>child</p>';
  root.appendChild(frame);
  return frame;
});
'queued'
"##,
    ).unwrap();
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(vm.eval("JSON.stringify(loads)").unwrap(), "[1,1]");
    let original_deadline = vm.next_timeout_deadline().expect("first frame timer");
    vm.eval(
        r##"
globalThis.retainedDocuments = framesToRefresh.map(frame => frame.contentDocument);
[30, 1].forEach((delay, index) => {
  const document = framesToRefresh[index].contentDocument;
  const meta = document.createElement('meta');
  meta.httpEquiv = 'refresh';
  meta.content = delay + ';url=about:srcdoc#replacement-' + index;
  document.head.appendChild(meta);
});
'updated'
"##,
    )
    .unwrap();
    assert_eq!(
        vm.next_timeout_deadline(),
        Some(original_deadline),
        "changing the second frame and adding a slower first-frame candidate must preserve the first deadline",
    );
    for _ in 0..2 {
        if vm.ms_to_next_timeout().is_none() {
            break;
        }
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
    }
    assert_eq!(
        vm.eval("JSON.stringify(framesToRefresh.map((frame, index) => [frame.contentWindow.location.hash, loads[index], frame.contentDocument === retainedDocuments[index]]))").unwrap(),
        r##"[["#original-0",1,true],["#replacement-1",1,true]]"##,
        "each frame must consume its own selected candidate without replacing its Document",
    );
}

async fn assert_child_meta_refresh_can_be_inserted_during_load(in_window_load: bool) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);
    vm.eval(&format!(
        "globalThis.insertInWindowLoad = {in_window_load};"
    ))
    .unwrap();
    vm.eval(
        r#"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
frame.onload = () => {
  if (!insertInWindowLoad) {
    frame.contentDocument.body.innerHTML = '<meta http-equiv="refresh" content="0;url=about:srcdoc#dynamic">';
  }
};
frame.srcdoc = `<script>
  onload = () => {
    if (parent.insertInWindowLoad) {
      document.body.innerHTML = '<meta http-equiv="refresh" content="0;url=about:srcdoc#dynamic">';
    }
  };
<\/script><p>source</p>`;
root.appendChild(frame);
'queued'
"#,
    )
    .expect("dynamic child refresh setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval("String(frame.contentDocument.querySelectorAll('meta').length)")
            .unwrap(),
        "1",
        "the load callback should insert the refresh element",
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("dynamically inserted refresh should run");
    assert_eq!(
        vm.eval("frame.contentWindow.location.href").unwrap(),
        "about:srcdoc#dynamic",
        "a refresh inserted by a load callback must be scheduled",
    );
}

#[tokio::test]
async fn child_meta_refresh_can_be_inserted_in_window_load_callback() {
    assert_child_meta_refresh_can_be_inserted_during_load(true).await;
}

#[tokio::test]
async fn child_meta_refresh_can_be_inserted_in_owner_load_callback() {
    assert_child_meta_refresh_can_be_inserted_during_load(false).await;
}

async fn assert_child_meta_refresh_survives_adoption_during_load(
    source_loads_first: bool,
    source_sandboxed: bool,
) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);
    vm.eval(&format!("globalThis.sourceSandboxed = {source_sandboxed};"))
        .unwrap();
    vm.eval(
        r#"
globalThis.sourceLoads = 0;
globalThis.destinationLoads = 0;
const root = document.documentElement || document.appendChild(document.createElement('html'));
const source = document.createElement('iframe');
const destination = document.createElement('iframe');
(sourceSandboxed ? source : destination).setAttribute('sandbox', 'allow-same-origin');
function adoptMetaWhenBothFramesHaveLoaded() {
  if (sourceLoads === 1 && destinationLoads === 1) {
    destination.contentDocument.body.appendChild(source.contentDocument.querySelector('meta'));
  }
}
source.onload = () => { ++sourceLoads; adoptMetaWhenBothFramesHaveLoaded(); };
destination.onload = () => { ++destinationLoads; adoptMetaWhenBothFramesHaveLoaded(); };
source.srcdoc = '<meta http-equiv="refresh" content="0;url=about:srcdoc#refreshed"><p>source</p>';
destination.srcdoc = '<p>destination</p>';
'prepared'
"#,
    )
    .expect("meta adoption setup should evaluate");
    let (first, second) = if source_loads_first {
        ("source", "destination")
    } else {
        ("destination", "source")
    };
    vm.eval(&format!("root.appendChild({first}); 'queued'"))
        .expect("first frame should attach");
    vm.drain_pending_child_frame_work_for_test();
    vm.eval(&format!("root.appendChild({second}); 'queued'"))
        .expect("second frame should attach");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval("String(destination.contentDocument.querySelectorAll('meta').length)")
            .unwrap(),
        "1",
        "the load callback should adopt the refresh element into the destination document",
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("the original document's scheduled refresh should run");
    assert_eq!(
        vm.eval("JSON.stringify([source.contentWindow.location.href, destination.contentWindow.location.href, sourceLoads, destinationLoads])")
            .unwrap(),
        if source_sandboxed {
            r#"["about:srcdoc","about:srcdoc#refreshed",1,1]"#
        } else {
            r#"["about:srcdoc#refreshed","about:srcdoc",1,1]"#
        },
        "refreshes belong to each document's sandbox policy when the meta is processed",
    );
}

#[tokio::test]
async fn child_meta_refresh_survives_adoption_when_source_loads_last() {
    assert_child_meta_refresh_survives_adoption_during_load(false, false).await;
}

#[tokio::test]
async fn child_meta_refresh_survives_adoption_when_destination_loads_last() {
    assert_child_meta_refresh_survives_adoption_during_load(true, false).await;
}

#[tokio::test]
async fn child_meta_refresh_adoption_into_loaded_unsandboxed_document_when_source_loads_last() {
    assert_child_meta_refresh_survives_adoption_during_load(false, true).await;
}

#[tokio::test]
async fn child_meta_refresh_adoption_into_unsandboxed_document_when_destination_loads_last() {
    assert_child_meta_refresh_survives_adoption_during_load(true, true).await;
}

async fn assert_child_meta_refresh_insertion_after_load(in_shadow_tree: bool) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);
    vm.eval(
        r#"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const frame = document.createElement('iframe');
frame.srcdoc = '<p>loaded</p>';
root.appendChild(frame);
'queued'
"#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    vm.eval(&format!(
        "globalThis.insertInShadowTree = {in_shadow_tree};"
    ))
    .unwrap();
    vm.eval(
        r#"
const container = frame.contentDocument.createElement('div');
frame.contentDocument.body.appendChild(container);
const target = insertInShadowTree ? container.attachShadow({mode:'open'}) : container;
target.innerHTML = '<meta http-equiv="refresh" content="0;url=about:srcdoc#inserted">';
String(target.querySelectorAll('meta').length)
"#,
    )
    .map(|count| assert_eq!(count, "1"))
    .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("frame.contentWindow.location.href").unwrap(),
        if in_shadow_tree {
            "about:srcdoc"
        } else {
            "about:srcdoc#inserted"
        },
        "a post-load refresh must apply only in the document's light tree",
    );
}

#[tokio::test]
async fn child_meta_refresh_applies_to_insertion_after_load() {
    assert_child_meta_refresh_insertion_after_load(false).await;
}

#[tokio::test]
async fn child_meta_refresh_ignores_insertion_into_shadow_tree_after_load() {
    assert_child_meta_refresh_insertion_after_load(true).await;
}

#[tokio::test]
async fn child_meta_refresh_timer_is_canceled_when_frame_reloads() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);

    vm.eval(
        r#"
(() => {
  globalThis.__lmChildMetaRefreshLoads = [];
  const frame = document.createElement('iframe');
  frame.onload = () => {
    __lmChildMetaRefreshLoads.push(frame.contentDocument.body.textContent.trim());
  };
  frame.srcdoc = '<meta http-equiv="refresh" content="0"><p>first</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("child meta refresh setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let first_loads = vm
        .eval("globalThis.__lmChildMetaRefreshLoads.join('|')")
        .expect("child first meta refresh load log should evaluate");
    assert_eq!(first_loads, "first");

    vm.eval(
        r#"
(() => {
  document.querySelector('iframe').srcdoc = '<p>second</p>';
  return 'queued';
})()
"#,
    )
    .expect("child replacement srcdoc should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let replaced_loads = vm
        .eval("globalThis.__lmChildMetaRefreshLoads.join('|')")
        .expect("child replacement load log should evaluate");
    assert_eq!(replaced_loads, "first|second");

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("stale child meta refresh timer should drain without firing");
    let final_loads = vm
        .eval("globalThis.__lmChildMetaRefreshLoads.join('|')")
        .expect("child meta refresh final load log should evaluate");
    assert_eq!(final_loads, "first|second");
}
#[tokio::test]
async fn child_meta_refresh_navigate_event_cancellation_prevents_reload() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);

    vm.eval(
        r#"
(() => {
  globalThis.__lmChildMetaRefreshLoadCount = 0;
  globalThis.__lmChildMetaRefreshNavigateEvents = [];
  const frame = document.createElement('iframe');
  frame.onload = () => {
    __lmChildMetaRefreshLoadCount += 1;
    frame.contentWindow.navigation.onnavigate = event => {
      __lmChildMetaRefreshNavigateEvents.push([
        event.navigationType,
        event.cancelable,
        event.canIntercept,
        event.destination.sameDocument
      ].join(':'));
      event.preventDefault();
    };
  };
  frame.srcdoc = '<meta http-equiv="refresh" content="0"><p>first</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("child meta refresh cancellation setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("canceled child meta refresh timer should settle");
    vm.drain_pending_child_frame_work_for_test();

    let state = vm
        .eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  return [
    __lmChildMetaRefreshLoadCount,
    __lmChildMetaRefreshNavigateEvents.join('|'),
    frame.contentDocument.body.textContent.trim(),
    frame.contentWindow.location.href
  ].join('||');
})()
"#,
        )
        .expect("child meta refresh cancellation state should evaluate");
    assert_eq!(state, "1||reload:true:true:false||first||about:srcdoc");
}
#[tokio::test]
async fn child_meta_refresh_rejects_javascript_urls() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = `<script>globalThis.x = 1<\/script>
    <meta http-equiv="refresh" content="0;url=javascript:globalThis.x=2">`;
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("child javascript refresh setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("child timer lane should settle");

    assert_eq!(
        vm.eval("String(document.querySelector('iframe').contentWindow.x)")
            .expect("child script state should remain observable"),
        "1",
        "declarative refresh must never execute a javascript: URL"
    );
}
#[tokio::test]
async fn child_sandbox_blocks_meta_refresh_when_it_is_created() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-meta-refresh.test/", &loader);

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-same-origin');
  frame.srcdoc = '<meta http-equiv="refresh" content="0;url=#blocked"><p>source</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("sandboxed child refresh setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    vm.eval("document.querySelector('iframe').removeAttribute('sandbox'); 'removed'")
        .expect("sandbox removal should evaluate");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("child timer lane should settle");

    assert_eq!(
        vm.eval("document.querySelector('iframe').contentWindow.location.href")
            .expect("child URL should remain observable"),
        "about:srcdoc",
        "removing the sandbox later must not revive a refresh rejected at creation time"
    );
}
#[tokio::test]
async fn child_meta_refresh_remains_scheduled_when_sandbox_is_added_later() {
    let server = StaticHttpServer::spawn(1).await;
    let parent_url = server.url_for_host("child-meta-refresh.test", "/");
    let loader = static_http_loader([server.resolve_entry("child-meta-refresh.test")]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  globalThis.__childMetaRefreshLoads = 0;
  frame.onload = () => {
    if (++__childMetaRefreshLoads === 1) {
      frame.setAttribute('sandbox', 'allow-same-origin');
    }
  };
  frame.srcdoc = '<meta http-equiv="refresh" content="0;url=#allowed"><p>source</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  return 'ready';
})()
"#,
    )
    .expect("unsandboxed child refresh setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__childMetaRefreshLoads)",
        "2",
        "the scheduled refresh should load after the sandbox is added",
    )
    .await;

    assert_eq!(
        vm.eval("document.querySelector('iframe').contentWindow.location.href")
            .expect("child URL should remain observable"),
        format!("{parent_url}#allowed"),
        "the sandbox policy is checked when the refresh is created, not again when it becomes due"
    );
    assert_eq!(server.finish_targets().await, ["/"]);
}
#[tokio::test]
async fn child_window_load_replacement_stops_old_delivery_before_owner_output() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://child-load-phases.test/", &loader);

    vm.eval(
        r#"
(() => {
  globalThis.__childLoadPhaseEvents = [];
  globalThis.__childLoadPhaseReplacement = `
    <script>
      addEventListener("load", () => parent.__childLoadPhaseEvents.push("new-window"));
      addEventListener("pageshow", () => parent.__childLoadPhaseEvents.push("new-pageshow"));
      addEventListener("pagehide", () => parent.__childLoadPhaseEvents.push("new-pagehide"));
      addEventListener("unload", () => parent.__childLoadPhaseEvents.push("new-unload"));
    <\/script>
    <body data-version="new">new</body>`;
  const frame = document.createElement("iframe");
  frame.id = "load-phase-frame";
  frame.name = "load-phase-frame-client";
  frame.onload = () => {
    __childLoadPhaseEvents.push(`frame:${frame.contentDocument.body.dataset.version}`);
  };
  frame.srcdoc = `
    <script>
      addEventListener("load", () => {
        window.__oldWindowLoadInvoked = true;
        parent.__childLoadPhaseEvents.push("old-window");
        parent.document.getElementById("load-phase-frame").srcdoc =
          parent.__childLoadPhaseReplacement;
      });
      addEventListener("pagehide", () => parent.__childLoadPhaseEvents.push("old-pagehide"));
      addEventListener("unload", () => parent.__childLoadPhaseEvents.push("old-unload"));
      addEventListener("pageshow", () => parent.__childLoadPhaseEvents.push("old-pageshow"));
    <\/script>
    <body data-version="old">old</body>`;
  (document.body || document.documentElement || document).appendChild(frame);
})()
"#,
    )
    .expect("child load-phase replacement setup should evaluate");

    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "old child load-phase srcdoc should commit before parser work",
    )
    .await;
    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::DocumentScriptReady,
        "old child load handler should install",
    )
    .await;
    let child_handle = vm
        .document_runtime
        .dom_host()
        .element_handle_by_id("load-phase-frame")
        .expect("load-phase iframe should remain in the main document");
    {
        let context_host = vm._context_host.borrow();
        let load_callback_identities =
            context_host.child_window_event_callback_identities_for_test(child_handle, "load");
        assert_eq!(
            load_callback_identities.len(),
            1,
            "old Window load listener must be registered against the reused LocalWindow"
        );
        assert!(
            load_callback_identities
                .iter()
                .filter_map(|(relevant, _)| *relevant)
                .all(|identity| context_host
                    .window_execution_context_identity_is_current(identity)),
            "old Window load listener must retain a current callback relevant realm"
        );
    }
    for context in ["old DOMContentLoaded", "old complete"] {
        expect_child_frame_task_source_after_realm_prerequisite(
            &mut vm,
            ChildFrameSemanticTurnKind::DocumentLifecycle,
            context,
        )
        .await;
    }
    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::HostLoad,
        "old Window load should begin exact-owner delivery",
    )
    .await;
    assert_eq!(
        vm.eval(
            "String(document.getElementById('load-phase-frame').contentWindow.__oldWindowLoadInvoked === true)"
        )
        .expect("old child Window load invocation marker should evaluate"),
        "true",
        "HostLoad must invoke the old Window listener before it observes replacement"
    );
    assert_eq!(
        vm.eval("__childLoadPhaseEvents.join('|')")
            .expect("old child load-phase trace should evaluate"),
        "old-window",
        "replacement in Window load must suppress old iframe load and pageshow"
    );
    assert_eq!(
        vm.completed_child_frame_navigation_load_count(),
        0,
        "stale old delivery must not publish frame/protocol completion"
    );

    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "Window-load replacement should commit on its navigation source",
    )
    .await;
    expect_one_child_frame_task_source(
        &mut vm,
        ChildFrameSemanticTurnKind::RealmMaterialization,
        "Window-load replacement realm materialization must survive stale context retirement",
    )
    .await;
    expect_one_child_frame_task_source(
        &mut vm,
        ChildFrameSemanticTurnKind::DocumentScriptReady,
        "replacement child load handlers should install",
    )
    .await;
    for context in ["replacement DOMContentLoaded", "replacement complete"] {
        expect_child_frame_task_source_after_realm_prerequisite(
            &mut vm,
            ChildFrameSemanticTurnKind::DocumentLifecycle,
            context,
        )
        .await;
    }
    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::HostLoad,
        "replacement load delivery should finish independently",
    )
    .await;

    assert_eq!(
        vm.eval("__childLoadPhaseEvents.join('|')")
            .expect("replacement child load-phase trace should evaluate"),
        "old-window|old-pagehide|new-window|frame:new|new-pageshow",
        "the outgoing document must dispatch pagehide once before replacement"
    );
    let snapshots = vm.take_completed_child_frame_navigation_loads();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(
        snapshots[0].name.as_deref(),
        Some("load-phase-frame-client")
    );
    assert_eq!(
        snapshots[0].url, "about:srcdoc",
        "srcdoc load snapshots should expose the committed document URL, not its inherited base URL"
    );
    let replacement_loader_id = snapshots[0]
        .loader_id
        .as_deref()
        .expect("completed child navigation should expose its DocumentLoader identity")
        .to_owned();
    let frame_tree = vm.child_browsing_context_frame_tree_snapshot_for_protocol();
    assert_eq!(frame_tree.len(), 1);
    assert_eq!(frame_tree[0].loader_id, replacement_loader_id);
    assert_eq!(
        frame_tree[0].name.as_deref(),
        Some("load-phase-frame-client")
    );
    assert_eq!(
        frame_tree[0].owner_element_id.as_deref(),
        Some("load-phase-frame")
    );

    vm.eval(
        r#"document.getElementById("load-phase-frame").srcdoc = "<body data-version='third'>third</body>""#,
    )
    .expect("second replacement navigation should queue");
    expect_child_frame_task_source_after_realm_prerequisite(
        &mut vm,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "second replacement should retire the second exact document owner",
    )
    .await;
    assert_eq!(
        vm.eval("__childLoadPhaseEvents.join('|')")
            .expect("second replacement lifecycle trace should evaluate"),
        "old-window|old-pagehide|new-window|frame:new|new-pageshow|new-pagehide",
        "each outgoing document must dispatch its own pagehide"
    );
    let second_replacement_tree = vm.child_browsing_context_frame_tree_snapshot_for_protocol();
    assert_eq!(second_replacement_tree.len(), 1);
    assert_ne!(
        second_replacement_tree[0].loader_id, replacement_loader_id,
        "a cross-document child navigation must replace its DocumentLoader identity"
    );
}
#[test]
fn no_src_iframe_initial_about_blank_fragment_location_does_not_change_current_entry() {
    let mut vm = new_storage_test_vm("https://iframe-initial-currententry.test/");

    let result = vm
        .eval(
            r##"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).appendChild(frame);
const child = frame.contentWindow;
const events = [];
child.navigation.oncurrententrychange = event => {
  events.push(`${event.navigationType}:${child.location.href}:${child.navigation.currentEntry.url}`);
};
child.location.href = "about:blank#1";
child.location.href = "about:blank#2";
[
  child.location.href,
  child.navigation.entries().length,
  child.navigation.currentEntry === null,
  events.join(",")
].join("|")
"##,
        )
        .expect("initial about:blank fragment navigation should evaluate");

    assert_eq!(result, "about:blank#2|0|true|");
}
#[tokio::test]
async fn initial_about_blank_iframe_assign_replaces_history_after_same_document_update() {
    for update_fragment in [false, true] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://initial-blank-history.test/",
            &loader,
        );
        vm.exec(
            r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).appendChild(frame);
const initialDocument = frame.contentDocument;
"#,
            None,
        )
        .expect("initial about:blank frame should be created");
        if update_fragment {
            vm.exec("frame.contentWindow.location.hash = 'updated';", None)
                .expect("initial document fragment should update");
        }
        assert_eq!(
            vm.eval(
                r#"[
  frame.contentDocument === initialDocument,
  frame.contentDocument.readyState,
  history.length,
  frame.contentWindow.history.length
].join('|')"#,
            )
            .expect("initial document state should evaluate"),
            "true|complete|1|1"
        );

        vm.exec(
            "frame.contentWindow.location.assign('about:blank?next');",
            None,
        )
        .expect("initial document navigation should queue");
        advance_page_task_executor_until_eval_equals(
            &mut vm, &loader,
            "String(frame.contentDocument !== initialDocument && frame.contentDocument.readyState === 'complete')",
            "true", "replacement Document must complete after queued hashchange delivery",
        ).await;

        assert_eq!(
            vm.eval(
                r#"[
  frame.contentWindow.location.href,
  frame.contentDocument.readyState,
  history.length,
  frame.contentWindow.history.length,
  frame.contentDocument === initialDocument
].join('|')"#,
            )
            .expect("initial document replacement should evaluate"),
            "about:blank?next|complete|1|1|false",
            "same-document fragment update: {update_fragment}"
        );
    }
}
#[test]
fn initial_about_blank_navigation_activation_uses_child_realm() {
    let mut vm = new_storage_test_vm("https://activation-realm.test/");
    assert_eq!(
        vm.eval(
            r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).appendChild(frame);
String(frame.contentWindow.navigation.activation === null)
"#,
        )
        .expect("initial child should have no activation"),
        "true"
    );
    vm.exec(
        "frame.contentWindow.navigation.navigate('about:blank?next');",
        None,
    )
    .expect("parent should navigate the initial child");
    vm.drain_pending_child_frame_work_for_test();

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const child = frame.contentWindow;
  const activation = child.navigation.activation;
  return JSON.stringify([
    activation.entry === child.navigation.currentEntry,
    Object.getPrototypeOf(activation) === child.NavigationActivation.prototype,
    Object.getPrototypeOf(activation.entry) === child.NavigationHistoryEntry.prototype,
    activation.from === null,
    activation.navigationType
  ]);
})()
"#,
        )
        .expect("activation and its entries should belong to the child realm"),
        r#"[true,true,true,true,"replace"]"#
    );
}
#[tokio::test]
async fn child_activation_snapshot_survives_history_updates_and_isolate_replacement() {
    for has_from in [false, true] {
        for shadow in ["none", "values", "getters", "prototype", "frozen"] {
            let request_count = if has_from { 2 } else { 1 };
            let server = StaticHttpServer::spawn(request_count).await;
            let base = server.base_url().origin().ascii_serialization();
            let loader = static_http_loader([]);
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                &format!("{base}/parent"),
                &loader,
            );
            vm.exec(
                &format!(
                    r#"
const frame = document.createElement('iframe');
let loads = 0;
frame.addEventListener('load', () => loads++);
frame.src = {base:?} + '/source';
(document.body || document.documentElement || document).appendChild(frame);
"#
                ),
                None,
            )
            .unwrap();
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(loads)",
                "1",
                "activation source Document",
            )
            .await;
            if has_from {
                vm.exec(
                    r#"
frame.contentWindow.history.replaceState({history: 41}, '');
frame.contentWindow.navigation.updateCurrentEntry({state: {navigation: 42}});
frame.contentWindow.location.assign('/arrived');
"#,
                    None,
                )
                .unwrap();
                advance_page_task_executor_until_eval_equals(
                    &mut vm,
                    &loader,
                    "String(loads)",
                    "2",
                    "activation destination Document",
                )
                .await;
            }
            let handle = vm
                ._context_host
                .borrow()
                .child_browsing_context_handles_in_document_order()[0];
            let mut expected = vm
                ._context_host
                .borrow()
                .child_browsing_context_navigation_seed_snapshot(handle)
                .unwrap()
                .committed_navigation_entry_seed
                .activation
                .expect("cross-document navigation must have activation");
            assert_eq!(expected.from.is_some(), has_from);
            // pushState saves the outgoing viewport on the activated entry.
            expected.entry.scroll_offset = Some(moli_history::ScrollOffset::new(0.0, 0.0));
            // Bootstrap seeds carry allocator IDs; wrapper snapshots use their
            // public tokens. Both must identify exactly the same native entries.
            for entry in std::iter::once(&mut expected.entry).chain(expected.from.iter_mut()) {
                entry.id = moli_page_types::NavigationHistoryEntryId::from_serialized(
                    crate::context_bootstrap::navigation_entry_public_token(entry.id.as_str()),
                );
                entry.key = moli_session_history::NavigationHistoryEntryKey::from_serialized(
                    crate::context_bootstrap::navigation_entry_public_token(entry.key.as_str()),
                );
            }
            vm.exec(
                &format!(
                    r#"
const child = frame.contentWindow;
const activation = child.navigation.activation;
let authorReads = 0;
const shadow = {shadow:?};
for (const name of ['entry', 'from', 'navigationType']) {{
  if (shadow === 'values') {{
    Object.defineProperty(activation, name, {{value: null, configurable: true}});
  }} else if (shadow === 'getters' || shadow === 'prototype') {{
    Object.defineProperty(shadow === 'getters' ? activation : child.NavigationActivation.prototype,
      name, {{configurable: true, get() {{ authorReads++; throw new Error(name); }}}});
  }}
}}
if (shadow === 'frozen') Object.freeze(activation);
child.history.pushState({{current: 43}}, '', '#pushed');
child.history.replaceState({{current: 44}}, '', '#replaced');
child.navigation.updateCurrentEntry({{state: {{current: 45}}}});
"#,
                ),
                None,
            )
            .unwrap();
            assert_eq!(vm.eval("String(authorReads)").unwrap(), "0", "{shadow}");
            let seed = vm
                ._context_host
                .borrow()
                .child_browsing_context_navigation_seed_snapshot(handle)
                .unwrap()
                .committed_navigation_entry_seed;
            assert_eq!(
                seed.activation.as_ref(),
                Some(&expected),
                "{has_from}/{shadow}"
            );
            let url = seed
                .entries
                .iter()
                .find(|entry| entry.history_index == seed.current_index)
                .unwrap()
                .url
                .clone();
            drop(vm);

            let mut restored = new_storage_test_vm(&url);
            restored.install_navigation_bootstrap_entry(Some(seed));
            let expected_view = serde_json::json!([
                expected.navigation_type,
                expected.entry.url,
                expected.entry.id.as_str(),
                expected.entry.key.as_str(),
                expected.from.as_ref().map(|entry| &entry.url),
                false,
                true,
                true,
                44,
                45,
            ]);
            let view = restored
                .eval(
                    r#"
JSON.stringify([
  navigation.activation.navigationType,
  navigation.activation.entry.url,
  navigation.activation.entry.id,
  navigation.activation.entry.key,
  navigation.activation.from?.url ?? null,
  navigation.activation.entry === navigation.currentEntry,
  navigation.activation instanceof NavigationActivation,
  navigation.activation.entry instanceof NavigationHistoryEntry,
  history.state.current,
  navigation.currentEntry.getState().current
])
"#,
                )
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&view).unwrap(),
                expected_view,
                "restored {has_from}/{shadow}"
            );
            if has_from {
                assert_eq!(
                    restored
                        .eval(
                            r#"JSON.stringify([
navigation.activation.from instanceof NavigationHistoryEntry,
navigation.activation.from.getState().navigation
])"#
                        )
                        .unwrap(),
                    "[true,42]"
                );
            }
            assert_eq!(server.finish_targets().await.len(), request_count);
        }
    }
}

#[test]
fn non_initial_about_blank_iframe_assign_appends_history_after_replace() {
    for initial_srcdoc in [false, true] {
        let mut vm = new_storage_test_vm("https://non-initial-blank-history.test/");
        vm.exec(
            r#"
const frame = document.createElement('iframe');
const historySnapshot = () => [
  frame.contentWindow.location.href,
  frame.contentDocument.readyState,
  history.length,
  frame.contentWindow.history.length
].join('|');
"#,
            None,
        )
        .expect("frame should be created");
        if initial_srcdoc {
            vm.exec("frame.srcdoc = '<!doctype html><body>loaded';", None)
                .expect("srcdoc should be set before connecting the frame");
        }
        vm.exec(
            "(document.body || document.documentElement || document).appendChild(frame);",
            None,
        )
        .expect("frame should connect");
        vm.drain_pending_child_frame_work_for_test();
        assert_eq!(
            vm.eval("historySnapshot()")
                .expect("loaded frame state should evaluate"),
            if initial_srcdoc {
                "about:srcdoc|complete|1|1"
            } else {
                "about:blank|complete|1|1"
            }
        );

        vm.exec(
            r#"
const documentBeforeReplace = frame.contentDocument;
frame.contentWindow.location.replace('about:blank');
"#,
            None,
        )
        .expect("document replacement should queue");
        vm.drain_pending_child_frame_work_for_test();
        assert_eq!(
            vm.eval(
                "[historySnapshot(), frame.contentDocument === documentBeforeReplace].join('|')"
            )
            .expect("loaded non-initial about:blank state should evaluate"),
            "about:blank|complete|1|1|false"
        );

        let (handle, previous_entry_id) = {
            let host = vm._context_host.borrow();
            let handle = host.child_browsing_context_handles_in_document_order()[0];
            let seed = host
                .child_browsing_context_navigation_seed_snapshot(handle)
                .expect("loaded child should have a navigation seed")
                .committed_navigation_entry_seed;
            let current_entry = seed
                .entries
                .iter()
                .find(|entry| entry.history_index == seed.current_index)
                .expect("loaded child should have a current history entry");
            (handle, current_entry.id.clone())
        };
        vm.exec(
            "frame.contentWindow.location.assign('about:blank?next');",
            None,
        )
        .expect("non-initial document navigation should queue");
        vm.drain_pending_child_frame_work_for_test();
        assert_eq!(
            vm.eval("historySnapshot()")
                .expect("non-initial document history should evaluate"),
            "about:blank?next|complete|2|2",
            "initial srcdoc: {initial_srcdoc}"
        );
        let seed = vm
            ._context_host
            .borrow()
            .child_browsing_context_navigation_seed_snapshot(handle)
            .expect("navigated child should have a navigation seed")
            .committed_navigation_entry_seed;
        assert!(
            seed.entries.iter().any(|entry| {
                crate::context_bootstrap::navigation_entry_public_token(entry.id.as_str())
                    == crate::context_bootstrap::navigation_entry_public_token(
                        previous_entry_id.as_str(),
                    )
                    && entry.history_index < seed.current_index
            }),
            "assign must retain the previous history step; initial srcdoc: {initial_srcdoc}"
        );
    }
}
#[tokio::test]
async fn child_script_document_open_after_location_navigation_is_noop() {
    let mut vm = new_storage_test_vm("https://child-script-location-open.test/");

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__childTextAfterNavigation = 'unset';
  globalThis.__abortedChildDclCount = 0;
  globalThis.__childLoadHandlerStage = 'unset';
  globalThis.__childLoadListenerStage = 'unset';
  const frame = document.createElement('iframe');
  frame.__childLoadHandlerStage = 'unset';
  frame.__childLoadListenerStage = 'unset';
  frame.srcdoc = `
    <script>
      document.addEventListener('DOMContentLoaded', () => parent.__abortedChildDclCount++);
      const blob = new Blob(['PASS'], { type: 'text/html' });
      location.href = URL.createObjectURL(blob);
      frameElement.onload = () => {
        frameElement.__childLoadHandlerStage = 'entered';
        parent.__childTextAfterNavigation = frameElement.contentDocument.body.textContent;
        frameElement.__childLoadHandlerStage = 'completed';
      };
      frameElement.addEventListener('load', () => {
        frameElement.__childLoadListenerStage = 'entered';
        parent.__childLoadListenerStage = 'entered';
      });
      document.open();
      document.write('FAIL');
      document.close();
    <\/script>`;
  (document.body || document.documentElement || document).appendChild(frame);
  return String(frame.contentDocument.body.textContent).includes('FAIL');
})()
"#,
        )
        .expect("child script document.open after location navigation should evaluate");

    assert_eq!(result, "false");
    assert!(
        !vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::HostLoad)
            .await,
        "initial srcdoc navigation must not dispatch load before commit"
    );
    assert!(
        vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await,
        "initial srcdoc must commit on its own navigation turn"
    );
    for label in [
        "initial-empty realm retirement before srcdoc script",
        "srcdoc realm materialization before parser script",
    ] {
        expect_one_child_frame_task_source(
            &mut vm,
            ChildFrameSemanticTurnKind::RealmMaterialization,
            label,
        )
        .await;
    }
    expect_one_child_frame_task_source(
        &mut vm,
        ChildFrameSemanticTurnKind::DocumentScriptReady,
        "srcdoc parser script must execute on DocumentScriptReady",
    )
    .await;
    assert_eq!(
        vm.eval("globalThis.__childTextAfterNavigation")
            .expect("child load handler precondition should evaluate"),
        "unset",
        "navigation and script turns must not dispatch iframe load inline"
    );
    assert_eq!(
        vm.eval("typeof document.querySelector('iframe').onload")
            .expect("child load handler registration should evaluate"),
        "function",
        "the child callback must be registered on the parent-owned frame element"
    );
    assert!(
        vm.run_child_frame_task_source_once_for_test(ChildFrameSemanticTurnKind::NavigationCommit)
            .await,
        "the blob URL assigned by the child script must commit on a later navigation turn"
    );
    expect_one_child_frame_task_source(
        &mut vm,
        ChildFrameSemanticTurnKind::RealmMaterialization,
        "blob replacement must materialize its exact realm",
    )
    .await;
    // Navigation aborted the srcdoc parser before EOF, so it must not enqueue
    // the old Document's DOMContentLoaded task.
    for transition in ["interactive", "DOMContentLoaded", "complete"] {
        expect_child_frame_task_source_after_realm_prerequisite(
            &mut vm,
            ChildFrameSemanticTurnKind::DocumentLifecycle,
            &format!("blob replacement should run {transition} before HostLoad"),
        )
        .await;
    }
    assert_eq!(
        vm.eval("document.querySelector('iframe').onload === null")
            .expect("retired child callback projection should evaluate"),
        "true",
        "LocalWindow retirement must tombstone handler properties instead of rediscovering the old callback from its wrapper"
    );
    expect_one_child_frame_task_source(
        &mut vm,
        ChildFrameSemanticTurnKind::HostLoad,
        "the committed blob document should settle load from a later HostLoad turn",
    )
    .await;
    assert_eq!(
        vm.eval("document.querySelector('iframe').__childLoadHandlerStage")
            .expect("deferred load delivery stage should evaluate"),
        "unset",
        "the later HostLoad turn must not invoke a callback owned by the retired child LocalWindow"
    );
    assert_eq!(
        vm.eval("document.querySelector('iframe').__childLoadListenerStage")
            .expect("deferred load listener stage should evaluate"),
        "unset",
        "the later HostLoad turn must not invoke a listener owned by the retired child LocalWindow"
    );

    assert_eq!(
        vm.eval(
            r#"
[
  document.querySelector('iframe').__childLoadHandlerStage,
  document.querySelector('iframe').__childLoadListenerStage,
  globalThis.__childTextAfterNavigation,
  globalThis.__childLoadListenerStage,
  document.querySelector('iframe').contentDocument.URL.startsWith('blob:'),
  document.querySelector('iframe').contentDocument.body.textContent,
  frames[0].document.body.textContent,
  String(document.querySelector('iframe').contentDocument.body.textContent).includes('FAIL')
].join('|')
"#
        )
        .expect("child navigation result should evaluate"),
        "unset|unset|unset|unset|true|PASS|PASS|false"
    );
    assert_eq!(vm.eval("String(__abortedChildDclCount)").unwrap(), "0");
}
#[tokio::test(flavor = "current_thread")]
async fn document_domain_full_access_requires_both_documents_and_resets_on_navigation() {
    const INITIAL_CHILD_HOST: &str = "sub.example.test";
    const REPLACEMENT_CHILD_HOST: &str = "other.example.test";

    let initial_server = StaticHttpServer::spawn(1).await;
    let replacement_server = StaticHttpServer::spawn(1).await;
    let initial_child_url = initial_server.url_for_host(INITIAL_CHILD_HOST, "/child.html");
    let replacement_child_url =
        replacement_server.url_for_host(REPLACEMENT_CHILD_HOST, "/replacement.html");
    let loader = static_http_loader([
        initial_server.resolve_entry(INITIAL_CHILD_HOST),
        replacement_server.resolve_entry(REPLACEMENT_CHILD_HOST),
    ]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "http://www.example.test:8443/page.html",
        &loader,
    );
    vm.eval(&format!(
        "globalThis.__initialDomainChildUrl = {}; globalThis.__replacementDomainChildUrl = {};",
        serde_json::to_string(initial_child_url.as_str())
            .expect("serialize initial document.domain child URL"),
        serde_json::to_string(replacement_child_url.as_str())
            .expect("serialize replacement document.domain child URL")
    ))
    .expect("document.domain child URLs should install");

    vm.exec(
        r#"
const frame = document.createElement("iframe");
globalThis.__domainAccessLoadCount = 0;
frame.onload = () => { globalThis.__domainAccessLoadCount += 1; };
frame.src = globalThis.__initialDomainChildUrl;
(document.body || document.documentElement || document).appendChild(frame);
globalThis.__domainAccessFrame = frame;
globalThis.__probeDomainChildDocument = () => {
  try {
    return frame.contentWindow.document.domain;
  } catch (error) {
    return `${error && error.name}:${error instanceof DOMException}`;
  }
};
"#,
        None,
    )
    .expect("cross-origin document.domain frame setup should run");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__domainAccessLoadCount)",
        "1",
        "initial document.domain child should load",
    )
    .await;

    let initial_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("cross-origin child realm should materialize");
    assert_eq!(
        vm.eval("__probeDomainChildDocument()")
            .expect("initial cross-origin access probe should evaluate"),
        "SecurityError:true"
    );

    assert_eq!(
        vm.eval("document.domain = 'example.test'; __probeDomainChildDocument()")
            .expect("one-sided parent document.domain probe should evaluate"),
        "SecurityError:true"
    );
    assert_eq!(
        vm.eval_in_child_default_context(
            initial_context_id,
            r#"
(() => {
  const before = (() => {
    try {
      return parent.document.domain;
    } catch (error) {
      return `${error && error.name}:${error instanceof DOMException}`;
    }
  })();
  document.domain = "example.test";
  return [before, parent.document.domain, top.document.domain].join("|");
})()
"#,
        )
        .expect("child document.domain access probe should evaluate"),
        "SecurityError:true|example.test|example.test"
    );
    assert_eq!(
        vm.eval(
            "[__probeDomainChildDocument(), __domainAccessFrame.contentDocument.domain].join('|')",
        )
        .expect("two-sided document.domain access probe should evaluate"),
        "example.test|example.test"
    );

    vm.exec(
        r#"
__domainAccessFrame.src = globalThis.__replacementDomainChildUrl;
"#,
        None,
    )
    .expect("replacement cross-origin child navigation should start");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__domainAccessLoadCount)",
        "2",
        "replacement document.domain child should load",
    )
    .await;

    let replacement_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("replacement cross-origin child realm should materialize");
    assert_ne!(replacement_context_id, initial_context_id);
    assert_eq!(
        vm.eval("__probeDomainChildDocument()")
            .expect("replacement one-sided document.domain probe should evaluate"),
        "SecurityError:true"
    );
    assert_eq!(
        vm.eval_in_child_default_context(
            replacement_context_id,
            "document.domain = 'example.test'; parent.document.domain",
        )
        .expect("replacement child document.domain access probe should evaluate"),
        "example.test"
    );
    assert_eq!(initial_server.finish_targets().await, vec!["/child.html"]);
    assert_eq!(
        replacement_server.finish_targets().await,
        vec!["/replacement.html"]
    );
}

#[test]
fn initial_empty_iframe_reload_methods_replace_document_and_dispatch_load() {
    for reload in ["location.reload()", "history.go(0)", "navigation.reload()"] {
        let mut vm = new_storage_test_vm("https://initial-empty-reload.test/page.html");

        vm.exec(
            &format!(
                r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).appendChild(frame);
globalThis.__initialReloadFrame = frame;
globalThis.__initialReloadDocument = frame.contentDocument;
globalThis.__initialReloadLoads = 0;
frame.onload = () => ++__initialReloadLoads;
frame.contentWindow.{reload};
"#
            ),
            None,
        )
        .expect("initial-empty iframe reload should evaluate");
        assert!(
            vm.has_pending_child_navigation_commit_for_test(),
            "reloading an ordinary initial about:blank iframe must queue a navigation"
        );

        vm.drain_pending_child_frame_work_for_test();
        assert_eq!(
            vm.eval(
                r#"[
  __initialReloadFrame.contentDocument !== __initialReloadDocument,
  __initialReloadLoads,
  __initialReloadFrame.contentWindow.location.href
].join('|')"#,
            )
            .expect("initial-empty iframe reload result should evaluate"),
            "true|1|about:blank"
        );
    }
}

#[test]
fn initial_empty_iframe_reload_preserves_pending_attribute_navigation_result_shape() {
    let mut vm = new_storage_test_vm("https://initial-empty-reload.test/page.html");

    let setup = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.loading = 'lazy';
  frame.hidden = true;
  frame.src = '/pending-attribute-navigation.html';
  (document.body || document.documentElement || document).appendChild(frame);
  const child = frame.contentWindow;
  const log = [];
  const optionReads = [];
  child.navigation.onnavigate = () => log.push('navigate');
  child.navigation.onnavigatesuccess = () => log.push('navigatesuccess');
  child.navigation.onnavigateerror = () => log.push('navigateerror');

  const options = {};
  Object.defineProperties(options, {
    info: {
      get() {
        optionReads.push('info');
        return 'initial-empty';
      }
    },
    state: {
      get() {
        optionReads.push('state');
        return { initialEmpty: true };
      }
    }
  });
  const result = child.navigation.reload(options);
  result.committed.then(
    () => log.push('committed:fulfilled'),
    () => log.push('committed:rejected')
  );
  result.finished.then(
    () => log.push('finished:fulfilled'),
    () => log.push('finished:rejected')
  );
  child.location.reload();
  child.history.go(0);
  Promise.resolve().then(() => log.push('checkpoint'));
  globalThis.__initialEmptyReloadFrame = frame;
  globalThis.__initialEmptyReloadLog = log;

  return JSON.stringify({
    href: child.location.href,
    resultRealm: Object.getPrototypeOf(result) === child.Object.prototype,
    keys: Reflect.ownKeys(result),
    committedPromise: result.committed instanceof child.Promise,
    finishedPromise: result.finished instanceof child.Promise,
    distinctPromises: result.committed !== result.finished,
    optionReads,
    log
  });
})()
"#,
        )
        .expect("initial-empty reload setup should evaluate");

    assert_eq!(
        setup,
        r#"{"href":"about:blank","resultRealm":true,"keys":["committed","finished"],"committedPromise":true,"finishedPromise":true,"distinctPromises":true,"optionReads":["info","state"],"log":[]}"#
    );
    assert_eq!(
        vm.eval("globalThis.__initialEmptyReloadLog.join('|')")
            .expect("initial-empty reload microtask log should evaluate"),
        "checkpoint"
    );
    assert_eq!(
        vm.eval("globalThis.__initialEmptyReloadFrame.contentWindow.location.href")
            .expect("initial-empty reload location should evaluate"),
        "about:blank"
    );
}

#[test]
fn non_initial_about_blank_iframe_remains_reloadable() {
    let mut vm = new_storage_test_vm("https://non-initial-blank-reload.test/page.html");

    vm.exec(
        r#"
const frame = document.createElement('iframe');
frame.srcdoc = '<p>first committed document</p>';
(document.body || document.documentElement || document).appendChild(frame);
globalThis.__nonInitialBlankReloadFrame = frame;
"#,
        None,
    )
    .expect("committed child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    vm.exec(
        r#"
__nonInitialBlankReloadFrame.src = 'about:blank';
__nonInitialBlankReloadFrame.removeAttribute('srcdoc');
"#,
        None,
    )
    .expect("non-initial about:blank navigation should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval("__nonInitialBlankReloadFrame.contentWindow.location.href")
            .expect("non-initial about:blank location should evaluate"),
        "about:blank"
    );

    vm.exec(
        r#"
globalThis.__nonInitialBlankReloadLoads = 0;
__nonInitialBlankReloadFrame.onload = () => {
  globalThis.__nonInitialBlankReloadLoads += 1;
};
globalThis.__nonInitialBlankNavigationResult =
  __nonInitialBlankReloadFrame.contentWindow.navigation.reload();
"#,
        None,
    )
    .expect("non-initial about:blank reload should evaluate");
    assert!(
        vm.has_pending_child_navigation_commit_for_test(),
        "a committed about:blank Document must be admitted to the reload pipeline"
    );

    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r#"[
  __nonInitialBlankReloadFrame.contentWindow.location.href,
  __nonInitialBlankReloadLoads
].join('|')"#,
        )
        .expect("non-initial about:blank reload result should evaluate"),
        "about:blank|1"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn initial_empty_lazy_iframe_reload_preserves_pending_attribute_navigation() {
    const PARENT_HOST: &str = "lazy-iframe-reload.test";

    let server = StaticHttpServer::spawn(3).await;
    let parent_url = server.url_for_host(PARENT_HOST, "/page.html");
    let location_url = server.url_for_host(PARENT_HOST, "/location-child.html");
    let navigation_url = server.url_for_host(PARENT_HOST, "/navigation-child.html");
    let history_url = server.url_for_host(PARENT_HOST, "/history-child.html");
    let loader = static_http_loader([server.resolve_entry(PARENT_HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);

    vm.exec(
        r#"
globalThis.__lazyReloadLoads = { location: 0, navigation: 0, history: 0 };
globalThis.__lazyNavigationReloadSettled = 'pending';
globalThis.__lazyNavigationReloadOptionReads = [];

const locationFrame = document.createElement('iframe');
locationFrame.loading = 'lazy';
locationFrame.hidden = true;
locationFrame.src = '/location-child.html';
locationFrame.onload = () => { globalThis.__lazyReloadLoads.location += 1; };
(document.body || document.documentElement || document).appendChild(locationFrame);
locationFrame.contentWindow.location.reload();
locationFrame.hidden = false;
globalThis.__lazyLocationReloadFrame = locationFrame;

const navigationFrame = document.createElement('iframe');
navigationFrame.loading = 'lazy';
navigationFrame.hidden = true;
navigationFrame.src = '/navigation-child.html';
navigationFrame.onload = () => { globalThis.__lazyReloadLoads.navigation += 1; };
(document.body || document.documentElement || document).appendChild(navigationFrame);
const reloadOptions = {};
Object.defineProperties(reloadOptions, {
  state: {
    get() {
      globalThis.__lazyNavigationReloadOptionReads.push('state');
      return { retained: true };
    }
  },
  info: {
    get() {
      globalThis.__lazyNavigationReloadOptionReads.push('info');
      return 'retained';
    }
  }
});
const reloadResult = navigationFrame.contentWindow.navigation.reload(reloadOptions);
Promise.all([reloadResult.committed, reloadResult.finished]).then(
  () => { globalThis.__lazyNavigationReloadSettled = 'fulfilled'; },
  () => { globalThis.__lazyNavigationReloadSettled = 'rejected'; }
);
navigationFrame.hidden = false;
globalThis.__lazyNavigationReloadFrame = navigationFrame;

const historyFrame = document.createElement('iframe');
historyFrame.loading = 'lazy';
historyFrame.hidden = true;
historyFrame.src = '/history-child.html';
historyFrame.onload = () => { globalThis.__lazyReloadLoads.history += 1; };
(document.body || document.documentElement || document).appendChild(historyFrame);
historyFrame.contentWindow.history.go(0);
historyFrame.hidden = false;
globalThis.__lazyHistoryReloadFrame = historyFrame;
"#,
        None,
    )
    .expect("lazy iframe reload setup should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__lazyReloadLoads.location === 1 && __lazyReloadLoads.navigation === 1 && __lazyReloadLoads.history === 1)",
        "true",
        "all reload entry points should preserve the pending attribute navigation",
    )
    .await;

    assert_eq!(
        vm.eval(
            r#"[
  __lazyLocationReloadFrame.contentWindow.location.href,
  __lazyNavigationReloadFrame.contentWindow.location.href,
  __lazyHistoryReloadFrame.contentWindow.location.href,
  __lazyReloadLoads.location,
  __lazyReloadLoads.navigation,
  __lazyReloadLoads.history,
  __lazyNavigationReloadSettled,
  __lazyNavigationReloadOptionReads.join(',')
].join('|')"#,
        )
        .expect("lazy iframe reload result should evaluate"),
        format!("{location_url}|{navigation_url}|{history_url}|1|1|1|pending|info,state")
    );
    let mut request_targets = server.finish_targets().await;
    request_targets.sort();
    assert_eq!(
        request_targets,
        vec![
            "/history-child.html",
            "/location-child.html",
            "/navigation-child.html"
        ]
    );
}
#[tokio::test(flavor = "current_thread")]
async fn lazy_iframe_location_replace_cancels_pending_attribute_navigation() {
    const PARENT_HOST: &str = "lazy-iframe-replace.test";
    const CROSS_ORIGIN_HOST: &str = "cross-origin.test";

    let server = StaticHttpServer::spawn(2).await;
    let parent_url = server.url_for_host(PARENT_HOST, "/page.html");
    let same_origin_navigation_url = server.url_for_host(PARENT_HOST, "/same-nav.html");
    let cross_origin_navigation_url = server.url_for_host(CROSS_ORIGIN_HOST, "/nav.html");
    let loader = static_http_loader([
        server.resolve_entry(PARENT_HOST),
        server.resolve_entry(CROSS_ORIGIN_HOST),
    ]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
    vm.eval(&format!(
        "globalThis.__lazyCrossOriginNavigationUrl = {};",
        serde_json::to_string(cross_origin_navigation_url.as_str())
            .expect("serialize lazy cross-origin navigation URL")
    ))
    .expect("lazy cross-origin navigation URL should install");

    vm.exec(
        r#"
const frame = document.createElement('iframe');
frame.loading = 'lazy';
frame.hidden = true;
frame.src = '/src.html';
(document.body || document.documentElement || document).appendChild(frame);
frame.contentWindow.location.replace('data:text/html,<body>navigated</body>');
frame.hidden = false;
globalThis.__lazyReplaceFrame = frame;

const sameOriginFrame = document.createElement('iframe');
sameOriginFrame.loading = 'lazy';
sameOriginFrame.hidden = true;
sameOriginFrame.src = '/same-src.html';
globalThis.__lazySameOriginLoaded = false;
sameOriginFrame.onload = () => { globalThis.__lazySameOriginLoaded = true; };
(document.body || document.documentElement || document).appendChild(sameOriginFrame);
sameOriginFrame.contentWindow.location.replace('/same-nav.html');
sameOriginFrame.hidden = false;
globalThis.__lazySameOriginReplaceFrame = sameOriginFrame;

const crossOriginFrame = document.createElement('iframe');
crossOriginFrame.loading = 'lazy';
crossOriginFrame.hidden = true;
crossOriginFrame.src = '/cross-src.html';
globalThis.__lazyCrossOriginLoaded = false;
crossOriginFrame.onload = () => { globalThis.__lazyCrossOriginLoaded = true; };
(document.body || document.documentElement || document).appendChild(crossOriginFrame);
crossOriginFrame.contentWindow.location.replace(globalThis.__lazyCrossOriginNavigationUrl);
crossOriginFrame.hidden = false;
globalThis.__lazyCrossOriginReplaceFrame = crossOriginFrame;
"#,
        None,
    )
    .expect("lazy iframe replace setup should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__lazySameOriginLoaded && globalThis.__lazyCrossOriginLoaded)",
        "true",
        "replacement child navigations should complete",
    )
    .await;

    let result = vm
        .eval(
            r#"
(() => {
  const probeHref = () => {
    try {
      __lazyReplaceFrame.contentWindow.location.href;
      return "no-throw";
    } catch (error) {
      return error && error.name;
    }
  };
  const probeCrossOriginHref = () => {
    try {
      __lazyCrossOriginReplaceFrame.contentWindow.location.href;
      return "no-throw";
    } catch (error) {
      return error && error.name;
    }
  };
  return [
    __lazyReplaceFrame.contentDocument === null,
    probeHref(),
    __lazySameOriginReplaceFrame.contentWindow.location.href,
    __lazyCrossOriginReplaceFrame.contentDocument === null,
    probeCrossOriginHref()
  ].join('|');
})()
"#,
        )
        .expect("lazy iframe replace result should evaluate");

    assert_eq!(
        result,
        format!("true|SecurityError|{same_origin_navigation_url}|true|SecurityError")
    );
    let mut request_targets = server.finish_targets().await;
    request_targets.sort();
    assert_eq!(request_targets, vec!["/nav.html", "/same-nav.html"]);
}
#[test]
fn window_named_access_uses_its_realm_during_child_history_callbacks() {
    let mut vm = new_storage_test_vm("https://joint-history.test/parent");
    vm.eval(
        r#"
      const frame = document.createElement('iframe');
      frame.id = 'topFrame';
      frame.srcdoc = '<p id="childOnly">child</p>';
      (document.body || document.documentElement || document).appendChild(frame);
    "#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    let child = vm
        ._context_host
        .borrow()
        .child_browsing_context_handles_in_document_order()[0];
    let context = &vm.current_main_world().unwrap().context as *const v8::Global<v8::Context>;
    vm.with_context_scope_by_ptr(context, |scope, _| {
        crate::native_bridge::enter_active_child_window_scope(scope, Some(child));
        Ok(())
    })
    .unwrap();
    let result =
        vm.eval("[topFrame.id, typeof childOnly, frame.contentWindow.childOnly.id].join('|')");
    vm.with_context_scope_by_ptr(context, |scope, _| {
        crate::native_bridge::enter_active_child_window_scope(scope, None);
        Ok(())
    })
    .unwrap();
    assert_eq!(result.unwrap(), "topFrame|undefined|childOnly");
}
#[test]
fn dynamic_about_blank_iframe_navigation_uses_origin_referrer() {
    let mut vm = new_storage_test_vm(
        "http://dynamic-about-blank-referrer.test/source/parent.html?query#fragment",
    );

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  globalThis.__dynamicBlankFrame = frame;
})()
"#,
    )
    .expect("initial about:blank child should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    vm.eval(
        r#"
(() => {
  globalThis.__dynamicBlankLoadCount = 0;
  __dynamicBlankFrame.onload = () => globalThis.__dynamicBlankLoadCount++;
  __dynamicBlankFrame.src = 'about:blank';
})()
"#,
    )
    .expect("dynamic about:blank navigation should evaluate");

    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r#"(() => {
  const frame = document.querySelector('iframe');
  return JSON.stringify({
    referrer: frame.contentDocument.referrer,
    loads: __dynamicBlankLoadCount,
    href: frame.contentWindow.location.href,
    historyLength: frame.contentWindow.history.length
  });
})()"#,
        )
        .expect("dynamic about:blank result should evaluate"),
        r#"{"referrer":"http://dynamic-about-blank-referrer.test/","loads":1,"href":"about:blank","historyLength":1}"#
    );
}

#[test]
fn about_document_fragment_updates_preserve_relative_element_urls() {
    for kind in ["srcdoc", "popup"] {
        let mut vm = new_storage_test_vm("https://inherited-base.test/path/page.html");
        vm.exec(
            &format!(
                r#"
let child;
if ('{kind}' === 'popup') {{
  child = open();
}} else {{
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p>child</p>';
  (document.body || document.documentElement || document).append(frame);
  child = frame.contentWindow;
}}
"#
            ),
            None,
        )
        .expect("about Document should be created");
        vm.drain_pending_child_frame_work_for_test();
        assert_eq!(
            vm.eval(
                r#"
(() => {
  const saved = child.document;
  const href = child.location.href + '#updated';
  child.location.href = href;
  const anchor = saved.createElement('a'); anchor.href = 'next.html';
  const image = saved.createElement('img'); image.src = 'next.html';
  const form = saved.createElement('form'); form.action = 'next.html';
  const expected = 'https://inherited-base.test/path/next.html';
  return [saved === child.document, saved.URL === href,
    saved.baseURI === 'https://inherited-base.test/path/page.html',
    anchor.href === expected, image.src === expected, form.action === expected].join('|');
})()
"#
            )
            .expect("relative URL resolution after fragment update should evaluate"),
            "true|true|true|true|true|true",
            "{kind}"
        );
    }
}

#[test]
fn main_window_indexed_child_deletion_is_live_and_not_cached() {
    let mut vm = new_storage_test_vm("https://window-indexed-delete.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '';
  let absentDeletesSucceeded = true;
  for (let i = 0; i < 1e5; i++) {
    absentDeletesSucceeded &&= delete window[0];
  }
  (document.body || document.documentElement || document).appendChild(frame);
  const presentAfterAbsent = delete window[0];
  let presentDeletesFailed = true;
  for (let i = 0; i < 1e5; i++) {
    presentDeletesFailed &&= !delete window[0];
  }
  frame.remove();
  return JSON.stringify({
    absentDeletesSucceeded,
    presentAfterAbsent,
    presentDeletesFailed,
    absentAfterPresent: delete window[0]
  });
})()
"#,
        )
        .expect("live Window indexed deletion probe should evaluate");

    assert_eq!(
        result,
        r#"{"absentDeletesSucceeded":true,"presentAfterAbsent":false,"presentDeletesFailed":true,"absentAfterPresent":true}"#
    );
}

#[tokio::test]
async fn nested_initial_blank_load_compiles_inline_handlers_before_the_first_script() {
    let server = StaticHttpServer::spawn_with_bodies(vec![
        r#"<!doctype html>
<body onload="parent.recordNestedLoad('window')">
<iframe onload="parent.recordNestedLoad('first:' + document.compatMode)"></iframe>
<iframe onload="parent.recordNestedLoad('second:' + document.compatMode)"></iframe>"#
            .to_owned(),
    ])
    .await;
    let loader = static_http_loader([server.resolve_entry("www.example.test")]);
    let parent_url = server.url_for_host("www.example.test", "/parent.html");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
    vm.exec(
        r#"
globalThis.nestedLoadEvents = [];
globalThis.recordNestedLoad = value => nestedLoadEvents.push(value);
const frame = document.createElement('iframe');
frame.src = '/child.html';
frame.onload = () => nestedLoadEvents.push('owner');
(document.body || document.documentElement || document).appendChild(frame);
"#,
        None,
    )
    .expect("nested frame setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(nestedLoadEvents.includes('owner'))",
        "true",
        "the outer iframe load should finish",
    )
    .await;
    assert_eq!(
        vm.eval("nestedLoadEvents.join('|')").unwrap(),
        "first:CSS1Compat|second:CSS1Compat|window|owner"
    );
    assert_eq!(server.finish_targets().await, ["/child.html"]);
}

#[test]
fn constructed_documents_share_legacy_unforgeable_location_accessors() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const first = new Document();
              const second = new Document();
              const firstDescriptor = Object.getOwnPropertyDescriptor(first, "location");
              const secondDescriptor = Object.getOwnPropertyDescriptor(second, "location");
              const throwsName = callback => {
                try {
                  callback();
                  return "returned";
                } catch (error) {
                  return error && error.name;
                }
              };

              const original = window.location.href;
              let conversions = 0;
              const value = { toString() { conversions++; return '#wrong'; } };
              for (const descriptor of [firstDescriptor, secondDescriptor]) {
                const getError = throwsName(() => descriptor.get.call(window));
                const setError = throwsName(() => descriptor.set.call(window, value));
                if (getError !== "TypeError" || setError !== "TypeError") {
                  throw new Error("Document.location accessors must reject a Window");
                }
              }
              if (conversions !== 0 || window.location.href !== original) {
                throw new Error("receiver validation must precede location conversion");
              }

              return JSON.stringify({
                firstValue: first.location,
                secondValue: second.location,
                own: Object.prototype.hasOwnProperty.call(first, "location"),
                getType: typeof firstDescriptor.get,
                setType: typeof firstDescriptor.set,
                getName: firstDescriptor.get.name,
                getLength: firstDescriptor.get.length,
                setName: firstDescriptor.set.name,
                setLength: firstDescriptor.set.length,
                getSame: firstDescriptor.get === secondDescriptor.get,
                setSame: firstDescriptor.set === secondDescriptor.set,
                enumerable: firstDescriptor.enumerable,
                configurable: firstDescriptor.configurable,
                assign: throwsName(() => {
                  "use strict";
                  first.location = "https://example.org/";
                }),
                badGet: throwsName(() => firstDescriptor.get.call({})),
                badSet: throwsName(() => firstDescriptor.set.call({}, "x")),
                windowGet: throwsName(() => firstDescriptor.get.call(window)),
                windowSet: throwsName(() => firstDescriptor.set.call(window, '#wrong')),
              });
            })()
            "#,
        )
        .expect("constructed Document location accessor probe should evaluate");

    assert_eq!(
        result,
        r#"{"firstValue":null,"secondValue":null,"own":true,"getType":"function","setType":"function","getName":"get location","getLength":0,"setName":"set location","setLength":1,"getSame":true,"setSame":true,"enumerable":true,"configurable":false,"assign":"TypeError","badGet":"TypeError","badSet":"TypeError","windowGet":"TypeError","windowSet":"TypeError"}"#
    );
}

#[test]
fn embedded_resource_selection_skips_non_fetchable_script_scheme() {
    let mut vm = new_storage_html_test_vm("https://embedded-resource.test/");
    let result = vm
        .eval(
            r#"(() => {
                const object = document.createElement('object');
                object.type = 'text/html';
                object.data = 'javascript:';
                const embed = document.createElement('embed');
                embed.type = 'text/html';
                embed.src = 'javascript:';
                const frame = document.createElement('iframe');
                document.body.append(object, embed, frame);
                return [window.length, object.contentWindow === null,
                    object.contentDocument === null, frame.contentDocument !== null].join('|');
            })()"#,
        )
        .expect("embedded resource selection probe should evaluate");
    assert_eq!(result, "1|true|true|true");
}

#[test]
fn main_window_indexed_set_and_define_reject_every_array_index() {
    let mut vm = new_storage_test_vm("https://window-indexed-write.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const child = frame.contentWindow;
  const strictSetThrows = index => {
    'use strict';
    try {
      window[index] = 'strict';
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const defineThrows = (index, descriptor) => {
    try {
      Object.defineProperty(window, index, descriptor);
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  window[0] = 'sloppy';
  window[1] = 'sloppy';
  window[4294967294] = 'sloppy';
  const result = {
    existingChildPreserved: window[0] === child,
    existingStrictSetThrows: strictSetThrows(0),
    existingReflectSet: Reflect.set(window, 0, 'reflect'),
    existingReflectDefine: Reflect.defineProperty(window, 0, { value: 'reflect' }),
    existingDefineThrows: defineThrows(0, { get: () => 'getter' }),
    missingRemainsAbsent: window[1] === undefined,
    missingStrictSetThrows: strictSetThrows(1),
    missingReflectSet: Reflect.set(window, 1, 'reflect'),
    missingReflectDefine: Reflect.defineProperty(window, 1, { value: 'reflect' }),
    missingDefineThrows: defineThrows(1, { value: 'defined' }),
    maxIndexRemainsAbsent: window[4294967294] === undefined,
    maxIndexStrictSetThrows: strictSetThrows(4294967294),
    maxIndexReflectSet: Reflect.set(window, 4294967294, 'reflect'),
    maxIndexReflectDefine: Reflect.defineProperty(window, 4294967294, { value: 'reflect' })
  };
  window[4294967295] = 1;
  result.nonIndexSet = window[4294967295];
  result.nonIndexReflectSet = Reflect.set(window, 4294967295, 2);
  result.nonIndexAfterReflectSet = window[4294967295];
  result.nonIndexReflectDefine = Reflect.defineProperty(window, 4294967295, { value: 3 });
  result.nonIndexAfterDefine = window[4294967295];
  return JSON.stringify(result);
})()
"#,
        )
        .expect("Window indexed write and define probe should evaluate");

    assert_eq!(
        result,
        r#"{"existingChildPreserved":true,"existingStrictSetThrows":true,"existingReflectSet":false,"existingReflectDefine":false,"existingDefineThrows":true,"missingRemainsAbsent":true,"missingStrictSetThrows":true,"missingReflectSet":false,"missingReflectDefine":false,"missingDefineThrows":true,"maxIndexRemainsAbsent":true,"maxIndexStrictSetThrows":true,"maxIndexReflectSet":false,"maxIndexReflectDefine":false,"nonIndexSet":1,"nonIndexReflectSet":true,"nonIndexAfterReflectSet":2,"nonIndexReflectDefine":true,"nonIndexAfterDefine":3}"#
    );
}

#[test]
fn no_src_iframe_initial_about_blank_has_a_quirks_empty_document() {
    let mut vm = new_storage_test_vm("https://iframe-initial-document.test/page.html");
    vm.document_runtime
        .set_document_character_set("windows-1252");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(frame);
  const doc = frame.contentDocument;
  return JSON.stringify({
    compatMode: doc.compatMode,
    contentType: doc.contentType,
    readyState: doc.readyState,
    documentURI: doc.documentURI,
    url: doc.URL,
    doctypeIsNull: doc.doctype === null,
    characterSet: doc.characterSet,
    documentChildCount: doc.childNodes.length,
    documentElement: doc.documentElement.tagName,
    documentElementChildCount: doc.documentElement.childNodes.length,
    head: doc.documentElement.firstChild.tagName,
    headChildCount: doc.head.childNodes.length,
    body: doc.documentElement.lastChild.tagName,
    bodyChildCount: doc.body.childNodes.length
  });
})()
"#,
        )
        .expect("initial about:blank document shape should evaluate");

    assert_eq!(
        result,
        r#"{"compatMode":"BackCompat","contentType":"text/html","readyState":"complete","documentURI":"about:blank","url":"about:blank","doctypeIsNull":true,"characterSet":"UTF-8","documentChildCount":1,"documentElement":"HTML","documentElementChildCount":2,"head":"HEAD","headChildCount":0,"body":"BODY","bodyChildCount":0}"#
    );
}

#[test]
fn document_named_item_does_not_shadow_legacy_unforgeable_location() {
    let mut vm = new_storage_test_vm("https://example.com/current/path");

    let result = vm
        .eval(
            r#"
            (() => {
              if (!document.documentElement) {
                document.appendChild(document.createElement("html"));
              }
              if (!document.body) {
                document.documentElement.appendChild(document.createElement("body"));
              }

              const originalLocation = document.location;
              const originalPathname = originalLocation.pathname;
              const locationForm = document.createElement("form");
              locationForm.name = "location";
              const ordinaryForm = document.createElement("form");
              ordinaryForm.name = "namedProbe";
              document.body.append(locationForm, ordinaryForm);

              const whileConnected = [
                document.location === originalLocation,
                document.location.pathname === originalPathname,
                document.namedProbe === ordinaryForm,
              ];
              locationForm.remove();

              return JSON.stringify({
                whileConnected,
                afterRemoval: document.location === originalLocation,
              });
            })()
            "#,
        )
        .expect("legacy-unforgeable document location probe should evaluate");

    assert_eq!(
        result,
        r#"{"whileConnected":[true,true,true],"afterRemoval":true}"#
    );
}

#[tokio::test]
async fn iframe_unhandled_initial_src_keeps_the_blank_document() {
    let loader = static_http_loader([]);
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://parent.test/", &loader);
    vm.exec(
        r#"
const frame = document.createElement('iframe');
frame.src = 'external-app:open';
document.body.append(frame);
const original = frame.contentDocument;
"#,
        None,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[frame.contentDocument === original, frame.contentWindow.location.href, original.readyState].join('|')").unwrap(),
        "true|about:blank|complete"
    );
}

#[tokio::test]
async fn iframe_unhandled_scheme_keeps_document_and_history_for_later_navigation() {
    let server = StaticHttpServer::spawn_with_bodies(vec![
        r#"<!doctype html><script>location.href = 'external-app:open';</script><p id=tail>parsed</p>"#.to_owned(),
        "<!doctype html><p>next</p>".to_owned(),
    ])
    .await;
    let loader = static_http_loader([]);
    let parent = server.base_url().join("parent").unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent.as_str(), &loader);
    vm.exec(
        r#"
globalThis.loads = 0;
const frame = document.createElement('iframe');
frame.onload = () => ++loads;
frame.src = '/child#keep';
document.body.append(frame);
const child = frame.contentWindow;
"#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "1",
        "an unhandled navigation during parsing should let the child finish loading",
    )
    .await;
    assert_eq!(
        vm.eval("child.document.getElementById('tail').textContent")
            .unwrap(),
        "parsed"
    );

    vm.exec(
        r#"
const original = child.document;
const entry = child.navigation.currentEntry;
const lengthBefore = child.history.length;
child.location.href = 'external-app:open';
"#,
        None,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert!(!vm.has_pending_child_navigation_commit_for_test());
    assert_eq!(
        vm.eval(
            r#"[loads, child.document === original, child.location.pathname + child.location.hash,
                child.navigation.currentEntry === entry, child.history.length - lengthBefore].join('|')"#,
        )
        .unwrap(),
        "1|true|/child#keep|true|0"
    );

    vm.exec("child.location.href = '/next'", None).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "2",
        "a later child navigation should load",
    )
    .await;
    assert_eq!(vm.eval("child.location.pathname").unwrap(), "/next");
    assert_eq!(server.finish_targets().await, vec!["/child", "/next"]);
}

#[tokio::test]
async fn popup_document_location_forwards_hash_changes_to_its_own_window() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_page_task_executor_test_vm_with_loader(
        "https://popup-document-location.test/",
        &loader,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const popup = open();
  const d = popup.document;
  const descriptor = Object.getOwnPropertyDescriptor(d, 'location');
  const initial = [d.location === popup.location, typeof descriptor.get,
    typeof descriptor.set, descriptor.enumerable, descriptor.configurable];
  d.location.hash = 'document';
  const hash = popup.location.hash;
  popup.close();
  return JSON.stringify({initial, hash, openerHash:location.hash});
})()
"#,
        )
        .expect("popup document Location should forward to its Window");
    assert_eq!(
        result,
        r##"{"initial":[true,"function","function",true,false],"hash":"#document","openerHash":""}"##
    );
}

#[tokio::test]
async fn embed_and_object_reject_script_scheme_resources_without_child_navigation() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://embedded-javascript-attribute.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__embeddedJavascriptAttributeEvents = [];
  const root = document.body || document.documentElement || document;
  for (const [tag, attribute] of [["embed", "src"], ["object", "data"]]) {
    const element = document.createElement(tag);
    element[attribute] =
      `javascript:parent.__embeddedJavascriptAttributeEvents.push("executed-${tag}")`;
    element.onload = () => {
      __embeddedJavascriptAttributeEvents.push(`load-${tag}`);
    };
    if (tag === "object") {
      element.onerror = event => {
        __embeddedJavascriptAttributeEvents.push(
          `error-object:${event.isTrusted}:${element.contentDocument === null}`
        );
      };
    }
    root.appendChild(element);
  }
})()
"#,
    )
    .expect("embedded javascript attribute setup should evaluate");

    assert_eq!(vm.eval("String(frames.length)").unwrap(), "0");
    assert!(
        !vm.has_pending_child_frame_realm_materialization(),
        "resource attributes must not schedule javascript execution in child realms"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ObjectResourceSelection,
            &loader,
        )
        .await
        .expect("object resource selection task should run")
    );
    assert!(
        !vm._context_host.borrow().has_pending_child_document_loads(),
        "rejected resources must not start child document loads"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__embeddedJavascriptAttributeEvents)")
            .expect("embedded javascript attribute events should evaluate"),
        r#"["error-object:true:true"]"#,
        "resource failures must not execute javascript or load, and object must enter fallback"
    );
}

#[test]
fn iframe_in_shadow_tree_is_not_a_window_child_property() {
    let mut vm = new_storage_test_vm("https://shadow-iframe-named-property.test/");

    let result = vm
        .eval(
            r#"
const host = document.createElement('div');
(document.body || document.documentElement || document).appendChild(host);
const shadow = host.attachShadow({ mode: 'open' });
const shadowFrame = document.createElement('iframe');
shadowFrame.name = 'shadowTarget';
shadow.appendChild(shadowFrame);
const lightFrame = document.createElement('iframe');
lightFrame.name = 'lightTarget';
(document.body || document.documentElement || document).appendChild(lightFrame);
[
  window.length,
  window.frames.length,
  window[0] === lightFrame.contentWindow,
  window[1] === undefined,
  'shadowTarget' in window,
  window.shadowTarget === undefined,
  shadowFrame.contentWindow !== null,
  'lightTarget' in window,
  window.lightTarget === lightFrame.contentWindow
].join('|')
"#,
        )
        .expect("shadow iframe named property probe should evaluate");

    assert_eq!(result, "1|1|true|true|false|true|true|true|true");
}

#[tokio::test(flavor = "current_thread")]
async fn base_target_navigation_exposes_replacement_document_before_iframe_load() {
    const HOST: &str = "anchor-base-target.test";

    let server = StaticHttpServer::spawn(3).await;
    let top_url = server.url_for_host(HOST, "/path/page.html");
    let replacement_url = server.url_for_host(HOST, "/replacement.html");
    let loader = static_http_loader([server.resolve_entry(HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  globalThis.__targetLoadCount = 0;
  globalThis.__targetLoadAccess = "pending";
  globalThis.__frameLoadCount = 0;
  globalThis.__baseTargetOwnerRealm = "pending";

  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  document.addEventListener('load', () => { __frameLoadCount += 1; }, true);
  body.innerHTML = `
    <iframe id="base-target-source" name="sourceFrame" src="/source.html"></iframe>
    <iframe id="base-target-target" name="targetFrame" src="/target.html"></iframe>
  `;
})()
"#,
    )
    .expect("base-target network child setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__frameLoadCount)",
        "2",
        "initial parser-created base-target child documents should load",
    )
    .await;

    vm.eval(
        r#"
(() => {
  const source = document.getElementById('base-target-source');
  const target = document.getElementById('base-target-target');
  __baseTargetOwnerRealm = [
    source instanceof HTMLIFrameElement,
    target instanceof HTMLIFrameElement,
    target instanceof target.contentWindow.HTMLIFrameElement,
    target.contentWindow.frameElement === target
  ].join('|');

  const doc = source.contentDocument;
  const firstBase = doc.createElement('base');
  firstBase.target = 'targetFrame';
  const secondBase = doc.createElement('base');
  secondBase.target = '_self';
  doc.head.append(firstBase, secondBase);

  const link = doc.createElement('a');
  link.href = '/replacement.html';
  link.setAttribute('target', '');
  doc.body.appendChild(link);

  target.addEventListener('load', () => {
    __targetLoadCount += 1;
    try {
      __targetLoadAccess = target.contentDocument.location.href;
    } catch (error) {
      __targetLoadAccess = `${error && error.name}:${error && error.message}`;
    }
  }, true);
  link.click();
})()
"#,
    )
    .expect("base-target replacement navigation should start");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__targetLoadCount)",
        "1",
        "base-target replacement document should load",
    )
    .await;

    assert_eq!(
        vm.eval("__baseTargetOwnerRealm")
            .expect("base-target frame owner realm result should evaluate"),
        "true|true|false|true",
        "parser-created frame elements and window.frameElement must use the owner Document realm"
    );
    assert_eq!(
        vm.eval("__targetLoadAccess")
            .expect("target load callback access result should evaluate"),
        replacement_url.as_str(),
        "the replacement Document must be same-origin accessible during the iframe load callback"
    );

    let mut targets = server.finish_targets().await;
    targets.sort();
    assert_eq!(
        targets,
        ["/replacement.html", "/source.html", "/target.html"]
    );
}

#[test]
fn removing_iframe_discards_retained_window_relations_synchronously() {
    let mut vm = new_storage_test_vm("https://iframe-discard-window-relations.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const child = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(child);
  const childWindow = child.contentWindow;
  const childDocument = childWindow.document;

  const grandchild = childDocument.createElement("iframe");
  childDocument.body.appendChild(grandchild);
  const grandchildWindow = grandchild.contentWindow;
  const grandchildDocument = grandchildWindow.document;

  const before = {
    childContentWindowIsStable: child.contentWindow === childWindow,
    childParentIsTop: childWindow.parent === window,
    childTopIsTop: childWindow.top === window,
    childFrameElementIsOwner: childWindow.frameElement === child,
    grandchildContentWindowIsStable: grandchild.contentWindow === grandchildWindow,
    grandchildParentIsChild: grandchildWindow.parent === childWindow,
    grandchildTopIsTop: grandchildWindow.top === window,
    grandchildFrameElementIsOwner: grandchildWindow.frameElement === grandchild
  };

  child.parentNode.removeChild(child);
  const after = {
    childContentWindowIsNull: child.contentWindow === null,
    childParentIsNull: childWindow.parent === null,
    childTopIsNull: childWindow.top === null,
    childFrameElementIsNull: childWindow.frameElement === null,
    childDocumentIsRetained: childWindow.document === childDocument,
    grandchildContentWindowIsNull: grandchild.contentWindow === null,
    grandchildParentIsNull: grandchildWindow.parent === null,
    grandchildTopIsNull: grandchildWindow.top === null,
    grandchildFrameElementIsNull: grandchildWindow.frameElement === null,
    grandchildDocumentIsRetained: grandchildWindow.document === grandchildDocument
  };
  return JSON.stringify({ before, after });
})()
"#,
        )
        .expect("iframe discard relation probe should evaluate");

    assert_eq!(
        result,
        r#"{"before":{"childContentWindowIsStable":true,"childParentIsTop":true,"childTopIsTop":true,"childFrameElementIsOwner":true,"grandchildContentWindowIsStable":true,"grandchildParentIsChild":true,"grandchildTopIsTop":true,"grandchildFrameElementIsOwner":true},"after":{"childContentWindowIsNull":true,"childParentIsNull":true,"childTopIsNull":true,"childFrameElementIsNull":true,"childDocumentIsRetained":true,"grandchildContentWindowIsNull":true,"grandchildParentIsNull":true,"grandchildTopIsNull":true,"grandchildFrameElementIsNull":true,"grandchildDocumentIsRetained":true}}"#
    );
}

#[test]
fn discarded_child_window_names_stay_empty_after_reattachment() {
    let mut vm = new_storage_html_test_vm("https://iframe-name.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement("iframe");
  frame.name = "initial";
  document.body.append(frame);
  const old = frame.contentWindow;
  const name = Object.getOwnPropertyDescriptor(window, "name");
  const before = old.name;
  old.name = "live";
  const nested = old.document.body.appendChild(old.document.createElement("iframe"));
  const inner = nested.contentWindow;
  inner.name = "inner";
  const live = old.name;
  let during;
  old.addEventListener("pagehide", () => { during = old.name; });
  frame.remove();
  const detached = [old.name, inner.name, frame.name];
  name.set.call(old, "ignored");
  document.body.append(frame);
  const current = frame.contentWindow;
  current.name = "fresh";
  old.name = "stale";
  return JSON.stringify({
    before, live, during, detached, after: [name.get.call(old), current.name, frame.name],
    sameTarget: window.open("", "fresh") === current
  });
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"{"before":"initial","live":"live","during":"live","detached":["","","initial"],"after":["","fresh","initial"],"sameTarget":true}"#
    );
}

#[test]
fn window_name_checks_the_child_after_string_conversion() {
    let mut vm = new_storage_html_test_vm("https://iframe-name-conversion.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.body.appendChild(document.createElement("iframe"));
  const old = frame.contentWindow;
  let conversions = 0;
  old.name = {toString() {
    conversions++;
    frame.remove();
    document.body.append(frame);
    frame.contentWindow.name = "replacement";
    return "late";
  }};
  old.name = {toString() { conversions++; return "ignored"; }};
  return JSON.stringify([conversions, old.name, window.open("", "replacement") === frame.contentWindow]);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, r#"[2,"",true]"#);
}

#[test]
fn moving_iframe_into_own_child_document_discards_retained_window_relations() {
    let mut vm = new_storage_test_vm("https://iframe-own-child-document.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(iframe);
  const childWindow = iframe.contentWindow;
  const childDocument = childWindow.document;

  const before = {
    parentIsTop: childWindow.parent === window,
    topIsTop: childWindow.top === window,
    frameElementIsOwner: childWindow.frameElement === iframe,
    contentWindowIsStable: iframe.contentWindow === childWindow
  };

  childDocument.body.appendChild(iframe);
  const after = {
    parentIsNull: childWindow.parent === null,
    topIsNull: childWindow.top === null,
    frameElementIsNull: childWindow.frameElement === null,
    contentWindowIsNull: iframe.contentWindow === null,
    documentIsRetained: childWindow.document === childDocument,
    movedIntoChildDocument: iframe.ownerDocument === childDocument,
    remainsInserted: childDocument.body.firstChild === iframe
  };
  return JSON.stringify({ before, after });
})()
"#,
        )
        .expect("self-descendant iframe move probe should evaluate");

    assert_eq!(
        result,
        r#"{"before":{"parentIsTop":true,"topIsTop":true,"frameElementIsOwner":true,"contentWindowIsStable":true},"after":{"parentIsNull":true,"topIsNull":true,"frameElementIsNull":true,"contentWindowIsNull":true,"documentIsRetained":true,"movedIntoChildDocument":true,"remainsInserted":true}}"#
    );
}

#[test]
fn reattaching_iframe_does_not_resurrect_retired_window_relations() {
    let mut vm = new_storage_test_vm("https://loaded-iframe-discard-relations.test/");

    vm.eval(
        r#"
(() => {
  const child = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(child);
  const grandchild = child.contentDocument.createElement("iframe");
  grandchild.srcdoc = "<!doctype html><p>loaded grandchild</p>";
  child.contentDocument.body.appendChild(grandchild);
  globalThis.__loadedDiscardChild = child;
  globalThis.__loadedDiscardGrandchild = grandchild;
  return "scheduled";
})()
"#,
    )
    .expect("loaded descendant frame setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let result = vm
        .eval(
            r#"
(() => {
  const child = globalThis.__loadedDiscardChild;
  const grandchild = globalThis.__loadedDiscardGrandchild;
  const childWindow = child.contentWindow;
  const grandchildWindow = grandchild.contentWindow;
  const before = {
    grandchildLoaded: grandchildWindow.document.body.textContent === "loaded grandchild",
    childParentIsTop: childWindow.parent === window,
    childTopIsTop: childWindow.top === window,
    grandchildParentIsChild: grandchildWindow.parent === childWindow,
    grandchildTopIsTop: grandchildWindow.top === window
  };

  child.remove();
  const detached = {
    childParentIsNull: childWindow.parent === null,
    childTopIsNull: childWindow.top === null,
    grandchildParentIsNull: grandchildWindow.parent === null,
    grandchildTopIsNull: grandchildWindow.top === null
  };

  (document.body || document.documentElement || document).appendChild(child);
  const reattached = {
    newChildWindow: child.contentWindow !== childWindow,
    oldChildParentIsNull: childWindow.parent === null,
    oldChildTopIsNull: childWindow.top === null,
    oldGrandchildParentIsNull: grandchildWindow.parent === null,
    oldGrandchildTopIsNull: grandchildWindow.top === null,
    oldGrandchildRemoved: child.contentDocument.querySelector("iframe") === null
  };
  return JSON.stringify({ before, detached, reattached });
})()
"#,
        )
        .expect("loaded descendant frame discard probe should evaluate");

    assert_eq!(
        result,
        r#"{"before":{"grandchildLoaded":true,"childParentIsTop":true,"childTopIsTop":true,"grandchildParentIsChild":true,"grandchildTopIsTop":true},"detached":{"childParentIsNull":true,"childTopIsNull":true,"grandchildParentIsNull":true,"grandchildTopIsNull":true},"reattached":{"newChildWindow":true,"oldChildParentIsNull":true,"oldChildTopIsNull":true,"oldGrandchildParentIsNull":true,"oldGrandchildTopIsNull":true,"oldGrandchildRemoved":true}}"#
    );
}

#[test]
fn explicit_about_blank_iframe_variants_reuse_initial_empty_document_synchronously() {
    let mut vm = new_storage_html_test_vm("https://iframe-explicit-initial-blank.test/page.html");

    let result = vm
        .eval(
            r##"
(() => {
  if (!document.documentElement) document.appendChild(document.createElement("html"));
  const root = document.body || document.documentElement;
  const variants = ["about:blank", "about:blank#foo", "about:blank?foo"];
  const initialJointLength = history.length;
  globalThis.__explicitInitialBlankFrames = [];
  const observed = variants.map(src => {
    const frame = document.createElement("iframe");
    const frameEvents = [];
    frame.addEventListener("load", () => frameEvents.push("load"));
    frame.src = src;
    root.appendChild(frame);
    const child = frame.contentWindow;
    const windowEvents = [];
    child.addEventListener("load", () => windowEvents.push("load"));
    child.addEventListener("pageshow", () => windowEvents.push("pageshow"));
    child.document.body.textContent = src;
    globalThis.__explicitInitialBlankFrames.push({frame, child, windowEvents});
    return [
      frameEvents.join(","),
      child.location.href,
      child.document.URL,
      child.document.body.textContent,
      child.navigation.entries().map(entry => entry.url).join(","),
      child.navigation.activation === null,
      child.history.length,
      history.length,
    ].join("|");
  });
  return JSON.stringify({initialJointLength, observed});
})()
"##,
        )
        .expect("explicit initial about:blank variants should evaluate");

    assert_eq!(
        result,
        r##"{"initialJointLength":1,"observed":["load|about:blank|about:blank|about:blank||true|1|1","load|about:blank#foo|about:blank#foo|about:blank#foo||true|1|1","load|about:blank?foo|about:blank?foo|about:blank?foo||true|1|1"]}"##
    );
    assert!(
        !vm.has_pending_child_navigation_commit_for_test(),
        "matching about:blank iframe URLs must not schedule a replacement NavigationCommit"
    );
    assert!(
        !vm.has_ready_child_frame_semantic_turn_for_test(ChildFrameSemanticTurnKind::HostLoad),
        "synchronous matching about:blank loads must not leave HostLoad work"
    );

    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r##"
JSON.stringify({
  jointLength: history.length,
  frames: __explicitInitialBlankFrames.map(({child, windowEvents}) => [
    child.location.href,
    child.document.body.textContent,
    child.history.length,
    windowEvents.join(","),
  ]),
})
"##,
        )
        .expect("explicit initial about:blank state should remain stable"),
        r##"{"jointLength":1,"frames":[["about:blank","about:blank",1,""],["about:blank#foo","about:blank#foo",1,""],["about:blank?foo","about:blank?foo",1,""]]}"##
    );
}

#[test]
fn nested_initial_about_blank_iframe_dispatches_load_without_navigation() {
    let mut vm = new_storage_html_test_vm("https://nested-initial-blank.test/");
    let result = vm
        .eval(
            r##"
(() => {
    const outer = document.createElement("iframe");
    outer.src = "about:blank";
    (document.body || document.documentElement).appendChild(outer);
    const doc = outer.contentDocument;
    return JSON.stringify([null, "about:blank", "about:blank#inner"].map(src => {
        const frame = doc.createElement("iframe");
        const events = [];
        frame.addEventListener("load", () => events.push(frame.contentDocument.readyState));
        if (src !== null) frame.src = src;
        doc.body.appendChild(frame);
        return [events, frame.contentDocument.URL, frame.contentWindow.navigation.activation];
    }));
})()
"##,
        )
        .expect("nested initial iframe loads should dispatch");
    assert_eq!(
        result,
        r##"[[["complete"],"about:blank",null],[["complete"],"about:blank",null],[["complete"],"about:blank#inner",null]]"##
    );
    assert!(!vm.has_pending_child_navigation_commit_for_test());
    assert!(!vm.has_ready_child_frame_semantic_turn_for_test(ChildFrameSemanticTurnKind::HostLoad));
}

#[test]
fn child_joint_history_pushes_drop_steps_from_removed_frames() {
    let mut vm = new_storage_test_vm("https://joint-child-length.test/page.html");

    vm.exec(
        r#"
const first = document.createElement('iframe');
first.srcdoc = '<p>first</p>';
(document.body || document.documentElement || document).appendChild(first);
globalThis.__firstJointLengthFrame = first;
"#,
        None,
    )
    .expect("first child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const child = __firstJointLengthFrame.contentWindow;
  const before = history.length;
  child.history.pushState(null, '', 'about:srcdoc#first');
  return [before, history.length, child.history.length].join('|');
})()
"#,
        )
        .expect("first child history push should evaluate"),
        "1|2|2"
    );

    vm.exec(
        r#"
__firstJointLengthFrame.remove();
const second = document.createElement('iframe');
second.srcdoc = '<p>second</p>';
(document.body || document.documentElement || document).appendChild(second);
globalThis.__secondJointLengthFrame = second;
"#,
        None,
    )
    .expect("second child setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const child = __secondJointLengthFrame.contentWindow;
  const before = history.length;
  child.history.pushState(null, '', 'about:srcdoc#second');
  return [before, history.length, child.history.length].join('|');
})()
"#,
        )
        .expect("second child history push should evaluate"),
        "1|2|2"
    );
}

#[test]
fn initial_empty_child_history_can_rewrite_about_blank_fragment() {
    let mut vm = new_storage_test_vm("https://initial-empty-history.test/page.html");

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const child = frame.contentWindow;
  const before = history.length;
  child.history.pushState({ step: 1 }, '', 'about:blank#pushed');
  child.history.replaceState({ step: 2 }, '', 'about:blank#replaced');
  return [
    child.location.href,
    child.history.state.step,
    history.length,
    before,
  ].join('|');
})()
"#,
        )
        .expect("initial empty child history mutation should evaluate"),
        "about:blank#replaced|2|1|1"
    );
}

#[test]
fn initial_empty_child_history_mutation_preserves_pending_srcdoc_navigation() {
    let mut vm = new_storage_test_vm("https://pending-child-history.test/page.html");

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<p id="committed">child</p>';
  (document.body || document.documentElement || document).appendChild(frame);
  frame.contentWindow.history.pushState(null, '', 'about:blank#before-commit');
  globalThis.__pendingHistoryFrame = frame;
  return frame.contentWindow.location.href;
})()
"#,
        )
        .expect("pending child history mutation should evaluate"),
        "about:blank#before-commit"
    );

    vm.drain_pending_child_frame_work_for_test();
    assert_eq!(
        vm.eval(
            "[__pendingHistoryFrame.contentWindow.location.href, Boolean(__pendingHistoryFrame.contentDocument.getElementById('committed'))].join('|')"
        )
        .expect("pending srcdoc navigation should still commit"),
        "about:srcdoc|true"
    );
}

#[test]
fn about_document_history_updates_preserve_relative_element_urls() {
    for kind in ["blank", "srcdoc", "popup"] {
        for mutation in ["fragment", "pushState", "replaceState"] {
            let mut vm = new_storage_test_vm("https://inherited-base.test/path/page.html");
            vm.exec(
                &format!(
                    r#"
const frame = document.createElement('iframe');
if ('{kind}' === 'srcdoc') frame.srcdoc = '<p>child</p>';
(document.body || document.documentElement || document).append(frame);
const child = '{kind}' === 'popup' ? open() : frame.contentWindow;
"#
                ),
                None,
            )
            .expect("about Document should be created");
            vm.drain_pending_child_frame_work_for_test();
            assert_eq!(
                vm.eval(&format!(
                    r#"
(() => {{
  const saved = child.document;
  const href = child.location.href + '#updated';
  if ('{mutation}' === 'fragment') child.location.href = href;
  else child.history['{mutation}'](null, '', href);
  const anchor = saved.createElement('a'); anchor.href = 'next.html';
  const image = saved.createElement('img'); image.src = 'next.html';
  const form = saved.createElement('form'); form.action = 'next.html';
  const expected = 'https://inherited-base.test/path/next.html';
  return [saved === child.document, saved.URL === href,
    saved.baseURI === 'https://inherited-base.test/path/page.html',
    anchor.href === expected, image.src === expected, form.action === expected].join('|');
}})()
"#
                ))
                .expect("relative URL resolution after history update should evaluate"),
                "true|true|true|true|true|true",
                "{kind}: {mutation}"
            );
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn child_location_function_uses_executing_document_as_navigation_referrer() {
    const HOST: &str = "child-location-referrer.test";

    let server = StaticHttpServer::spawn(2).await;
    let top_url = server.url_for_host(HOST, "/source/navigate-child-function.html");
    let child_url = server.url_for_host(HOST, "/source/support/location-set.html");
    let loader = static_http_loader([server.resolve_entry(HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__childLocationReferrerLoadCount = 0;
  const frame = document.createElement('iframe');
  frame.src = {};
  frame.onload = () => {{
    globalThis.__childLocationReferrerLoadCount++;
  }};
  (document.body || document.documentElement || document).appendChild(frame);
}})()
"#,
        serde_json::to_string(child_url.as_str()).expect("serialize child URL")
    ))
    .expect("child Location referrer setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__childLocationReferrerLoadCount)",
        "1",
        "initial child document should load",
    )
    .await;

    let child_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("loaded child realm should exist");
    vm.eval_in_child_default_context(
        child_context_id,
        "globalThis.go = function() { location.href = 'support/dummy.html'; }",
    )
    .expect("child navigation function should install");
    vm.eval("document.querySelector('iframe').contentWindow.go()")
        .expect("parent should call the child navigation function");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__childLocationReferrerLoadCount)",
        "2",
        "child Location navigation should load",
    )
    .await;

    let document_referrer = vm
        .eval("document.querySelector('iframe').contentDocument.referrer")
        .expect("child navigation referrer should evaluate");
    let requests = server.finish().await;
    assert_eq!(requests[0].target, "/source/support/location-set.html");
    assert_eq!(
        requests[1].header_value("referer"),
        Some(child_url.as_str())
    );
    assert_eq!(document_referrer, child_url.as_str());
}

#[tokio::test(flavor = "current_thread")]
async fn parent_location_assignment_uses_parent_document_as_navigation_referrer() {
    const HOST: &str = "parent-location-referrer.test";

    let server = StaticHttpServer::spawn(2).await;
    let top_url = server.url_for_host(HOST, "/source/navigate-child-function-parent.html");
    let child_url = server.url_for_host(HOST, "/source/initial.html");
    let loader = static_http_loader([server.resolve_entry(HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__parentLocationReferrerLoadCount = 0;
  const frame = document.createElement('iframe');
  frame.src = {};
  frame.onload = () => {{
    globalThis.__parentLocationReferrerLoadCount++;
  }};
  (document.body || document.documentElement || document).appendChild(frame);
}})()
"#,
        serde_json::to_string(child_url.as_str()).expect("serialize child URL")
    ))
    .expect("parent Location referrer setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__parentLocationReferrerLoadCount)",
        "1",
        "initial child document should load",
    )
    .await;

    vm.eval("document.querySelector('iframe').contentWindow.location = 'support/dummy.html'")
        .expect("parent should navigate the child Location");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__parentLocationReferrerLoadCount)",
        "2",
        "parent-initiated child Location navigation should load",
    )
    .await;

    let document_referrer = vm
        .eval("document.querySelector('iframe').contentDocument.referrer")
        .expect("parent-initiated child navigation referrer should evaluate");
    let requests = server.finish().await;
    assert_eq!(requests[0].target, "/source/initial.html");
    assert_eq!(requests[1].header_value("referer"), Some(top_url.as_str()));
    assert_eq!(document_referrer, top_url.as_str());
}

#[tokio::test(flavor = "current_thread")]
async fn child_meta_refresh_after_same_document_navigation_uses_child_referrer() {
    const HOST: &str = "child-meta-refresh-referrer.test";

    let server = StaticHttpServer::spawn_with_bodies(vec![
        r#"<!doctype html>
<script>location.hash = '#section'</script>
<meta http-equiv="refresh" content="0; url=/refresh/target.html">"#
            .to_owned(),
        "<!doctype html><body>refresh target</body>".to_owned(),
    ])
    .await;
    let top_url = server.url_for_host(HOST, "/refresh/parent.html");
    let child_url = server.url_for_host(HOST, "/refresh/source.html");
    let target_url = server.url_for_host(HOST, "/refresh/target.html");
    let loader = static_http_loader([server.resolve_entry(HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__childMetaRefreshReferrerLoadCount = 0;
  const frame = document.createElement('iframe');
  frame.src = {};
  frame.onload = () => {{
    globalThis.__childMetaRefreshReferrerLoadCount++;
  }};
  (document.body || document.documentElement || document).appendChild(frame);
}})()
"#,
        serde_json::to_string(child_url.as_str()).expect("serialize meta refresh child URL")
    ))
    .expect("child meta refresh referrer setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__childMetaRefreshReferrerLoadCount)",
        "1",
        "initial meta refresh child document should load",
    )
    .await;

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__childMetaRefreshReferrerLoadCount)",
        "2",
        "child meta refresh navigation should load",
    )
    .await;

    let state = vm
        .eval(
            r#"
(() => {
  const frame = document.querySelector('iframe');
  return [frame.contentWindow.location.href, frame.contentDocument.referrer].join('|');
})()
"#,
        )
        .expect("child meta refresh referrer state should evaluate");
    assert_eq!(state, format!("{target_url}|{child_url}"));

    let requests = server.finish().await;
    assert_eq!(requests[0].target, "/refresh/source.html");
    assert_eq!(requests[0].header_value("referer"), Some(top_url.as_str()));
    assert_eq!(requests[1].target, "/refresh/target.html");
    assert_eq!(
        requests[1].header_value("referer"),
        Some(child_url.as_str())
    );
}

#[tokio::test]
async fn popup_document_location_tracks_its_active_browsing_context() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_page_task_executor_test_vm_with_loader(
        "https://popup-document-location.test/",
        &loader,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const popup = open();
  const d = globalThis.__retainedPopupLocationDocument = popup.document;
  const descriptor = Object.getOwnPropertyDescriptor(d, 'location');
  const initial = [d.location === popup.location, typeof descriptor.get,
    typeof descriptor.set, descriptor.enumerable, descriptor.configurable];
  d.location.hash = 'document';
  const hash = popup.location.hash;
  popup.close();
  return JSON.stringify({initial, hash, openerHash:location.hash});
})()
"#,
        )
        .expect("popup document Location should forward to its Window");
    assert_eq!(
        result,
        r##"{"initial":[true,"function","function",true,false],"hash":"#document","openerHash":""}"##
    );
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__retainedPopupLocationDocument.defaultView === null)",
        "true",
        "popup browsing context destruction",
    )
    .await;
    assert_eq!(
        vm.eval("String(__retainedPopupLocationDocument.location === null)")
            .unwrap(),
        "true"
    );
}

#[tokio::test]
async fn same_document_history_updates_preserve_an_ongoing_child_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for update in [
        "child.location.hash = '#same'",
        "child.navigation.navigate('about:blank?current#same')",
        "child.history.pushState(null, '', 'about:blank?current#same')",
        "child.history.replaceState(null, '', 'about:blank?current#same')",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://overlapping-child-navigation.test/",
            &loader,
        );
        vm.exec(
            r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement).append(frame);
const initialDocument = frame.contentDocument;
frame.contentWindow.location.replace('about:blank?current');
"#,
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(frame.contentDocument !== initialDocument && frame.contentDocument.URL === 'about:blank?current' && frame.contentDocument.readyState === 'complete')",
            "true",
            "the first replacement Document must finish loading",
        )
        .await;
        vm.exec(
            &format!(
                r#"
const originalDocument = frame.contentDocument;
const child = frame.contentWindow;
let loaded = 0;
let result = 'pending';
frame.addEventListener('load', () => ++loaded);
child.navigation.navigate('about:blank?next').finished.then(
  () => result = 'fulfilled', error => result = error.name);
{update};
const lengthBeforeCommit = child.history.length;
"#
            ),
            None,
        )
        .unwrap();
        assert_eq!(
            vm.eval("String(frame.contentDocument === originalDocument && child.location.hash === '#same')").unwrap(),
            "true",
            "the same-document update must commit synchronously for {update}"
        );
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(frame.contentDocument !== originalDocument && child.location.search === '?next' && loaded === 1)",
            "true",
            update,
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify([result, child.history.length - lengthBeforeCommit])")
                .unwrap(),
            r#"["AbortError",1]"#,
            "{update}"
        );
    }
}

#[tokio::test]
async fn iframe_src_fragment_preserves_document_and_initial_history_replacement() {
    for mode in ["src", "setAttribute", "setAttributeNS", "attrValue"] {
        for initial_document in [true, false] {
            let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                "https://iframe-attribute-fragment.test/page.html",
                &loader,
            );
            vm.exec(
                r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).append(frame);
const initialDocument = frame.contentDocument;
"#,
                None,
            )
            .expect("initial iframe should connect");
            if !initial_document {
                vm.exec(
                    "frame.contentWindow.location.replace('about:blank?committed');",
                    None,
                )
                .expect("non-initial document should navigate");
                advance_page_task_executor_until_eval_equals(&mut vm, &loader,
                    "String(frame.contentDocument !== initialDocument && frame.contentDocument.readyState === 'complete')",
                    "true", "non-initial document should finish").await;
                vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
                    .await
                    .unwrap();
            }
            let loader_id = vm.child_browsing_context_frame_tree_snapshot_for_protocol()[0]
                .loader_id
                .clone();
            vm.exec(&format!(r#"
const savedDocument = frame.contentDocument;
const savedWindow = frame.contentWindow;
const beforeLength = history.length;
const beforeHref = savedWindow.location.href;
const fragmentHref = beforeHref + '#fragment';
const events = [];
savedWindow.addEventListener('hashchange', event => events.push('hash:' + event.oldURL + '>' + event.newURL));
savedWindow.addEventListener('unload', () => events.push('unload'));
frame.addEventListener('load', () => events.push('load'));
const setSrc = url => {{
  if ('{mode}' === 'setAttribute') frame.setAttribute('src', url);
  else if ('{mode}' === 'setAttributeNS') frame.setAttributeNS(null, 'src', url);
  else if ('{mode}' === 'attrValue') {{
    const attribute = frame.getAttributeNode('src');
    if (attribute) attribute.value = url;
    else {{
      const created = document.createAttribute('src');
      created.value = url;
      frame.setAttributeNode(created);
    }}
  }} else frame.src = url;
}};
setSrc(fragmentHref);
"#), None).expect("attribute fragment navigation should start");
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(events.some(event => event.startsWith('hash:') || event === 'load'))",
                "true",
                "attribute navigation must deliver its event",
            )
            .await;
            assert_eq!(
                vm.eval(
                    r#"[
  savedDocument === frame.contentDocument,
  savedWindow.location.href === fragmentHref,
  events.join('|') === 'hash:' + beforeHref + '>' + fragmentHref,
  history.length - beforeLength
].join('|')"#
                )
                .unwrap(),
                format!("true|true|true|{}", i32::from(!initial_document)),
                "{mode}, initial: {initial_document}"
            );
            assert_eq!(
                vm.child_browsing_context_frame_tree_snapshot_for_protocol()[0].loader_id,
                loader_id
            );

            vm.exec("setSrc(fragmentHref);", None).unwrap();
            vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
                .await
                .unwrap();
            assert_eq!(
                vm.eval("String(savedDocument === frame.contentDocument && events.length === 1)")
                    .unwrap(),
                "true"
            );

            vm.exec("frame.src = beforeHref;", None).unwrap();
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(frame.contentDocument !== savedDocument && events.includes('load'))",
                "true",
                "the next real attribute navigation should commit",
            )
            .await;
            assert_eq!(
                vm.eval("history.length - beforeLength").unwrap(),
                if initial_document { "0" } else { "2" },
                "the initial Document must still be replaced after its fragment updates"
            );
        }
    }
}

#[tokio::test]
async fn cross_origin_iframe_fragment_load_is_coalesced_and_document_owned() {
    let server = StaticHttpServer::spawn_with_responder(
        1,
        "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n",
        |_, _| {
            r#"<!doctype html>
<script>
addEventListener('load', () => parent.postMessage('window load', '*'));
addEventListener('hashchange', () => parent.postMessage(location.hash, '*'));
navigation.addEventListener('navigate', event => {
  if (event.destination.url.endsWith('#cancel')) {
    event.preventDefault();
    parent.postMessage('canceled', '*');
  }
});
</script>"#
                .to_owned()
        },
    )
    .await;
    let child_host = "fragment-child.test";
    let loader = static_http_loader([server.resolve_entry(child_host)]);
    let child = server.url_for_host(child_host, "/child");
    let parent = server.url_for_host("fragment-parent.test", "/parent");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(parent.as_str(), &loader);
    vm.exec(
        &format!(
            r#"
const baseUrl = {child:?};
const frame = document.createElement('iframe');
const loads = [];
const messages = [];
let settled = 0;
const waitForNotifications = () => setTimeout(() => settled++, 250);
addEventListener('message', event => messages.push(event.data));
frame.addEventListener('load', event => {{
  loads.push(event.isTrusted && event instanceof Event && event.target === frame);
  if (loads.length === 1) {{
    frame.src = baseUrl + '#first';
    frame.getAttributeNode('src').value = baseUrl + '#second';
    frame.setAttribute('src', baseUrl + '#second');
    waitForNotifications();
  }}
}});
frame.src = baseUrl;
(document.body || document.documentElement || document).append(frame);
"#,
            child = child.as_str(),
        ),
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(settled === 1 && messages.includes('#second'))",
        "true",
        "fragment navigation and its delayed frame notification",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify([loads, messages.filter(message => message === 'window load')])")
            .unwrap(),
        r#"[[true,true],["window load"]]"#
    );

    vm.exec(
        "frame.src = baseUrl + '#cancel'; waitForNotifications();",
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(settled === 2 && messages.includes('canceled'))",
        "true",
        "canceled fragments should have no load notification",
    )
    .await;
    assert_eq!(vm.eval("loads.length").unwrap(), "2");

    vm.exec(
        "frame.src = baseUrl + '#detached'; frame.remove(); waitForNotifications();",
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(settled === 3)",
        "true",
        "the old frame notification should expire after detachment",
    )
    .await;
    assert_eq!(vm.eval("loads.length").unwrap(), "2");
    assert_eq!(server.finish_targets().await, ["/child"]);
}

#[tokio::test]
async fn canceled_iframe_src_fragment_does_not_queue_document_replacement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://iframe-canceled-fragment.test/page.html",
        &loader,
    );
    vm.exec(
        r#"
const frame = document.createElement('iframe');
(document.body || document.documentElement || document).append(frame);
const initialDocument = frame.contentDocument;
frame.contentWindow.location.replace('about:blank?committed');
"#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(&mut vm, &loader,
        "String(frame.contentDocument !== initialDocument && frame.contentDocument.readyState === 'complete')",
        "true", "a committed Document should expose navigation events").await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    vm.exec(
        r#"
const savedDocument = frame.contentDocument;
const beforeLength = history.length;
let navigations = 0, loads = 0, hashes = 0;
frame.addEventListener('load', () => loads++);
frame.contentWindow.addEventListener('hashchange', () => hashes++);
frame.contentWindow.navigation.addEventListener('navigate', event => {
  navigations++;
  event.preventDefault();
});
frame.src = 'about:blank?committed#canceled';
"#,
        None,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"[
  savedDocument === frame.contentDocument,
  frame.contentWindow.location.href,
  history.length === beforeLength, navigations, loads, hashes
].join('|')"#
        )
        .unwrap(),
        "true|about:blank?committed|true|1|0|0"
    );
}

#[test]
fn iframe_src_navigation_uses_owner_document_encoding_for_query() {
    let mut vm = new_storage_test_vm("https://iframe-src-encoding.test/page.html");
    vm.document_runtime
        .set_document_character_set("windows-1252");

    let reflected_src = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement("iframe");
  frame.id = "encoded-src-frame";
  frame.src = "resources/frame.html?\u00DF";
  (document.body || document.documentElement || document).appendChild(frame);
  return frame.src;
})()
"#,
        )
        .expect("legacy-encoded iframe src setup should evaluate");
    assert_eq!(
        reflected_src,
        "https://iframe-src-encoding.test/resources/frame.html?%DF"
    );

    let child_handle = vm
        .document_runtime
        .dom_host()
        .element_handle_by_id("encoded-src-frame")
        .expect("encoded src iframe owner");
    let attribute_bootstrap = vm
        ._context_host
        .borrow()
        .child_browsing_context_attribute_bootstrap_for_test(child_handle)
        .expect("encoded src attribute bootstrap should exist");
    assert!(
        matches!(
            attribute_bootstrap,
            crate::native_bridge::ChildBrowsingContextBootstrap::Url(ref url)
                if url.as_str()
                    == "https://iframe-src-encoding.test/resources/frame.html?%DF"
        ),
        "iframe navigation must use the same owner-document encoding as its reflected src: {attribute_bootstrap:?}"
    );
}
