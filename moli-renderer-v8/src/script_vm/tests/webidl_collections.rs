use super::*;

#[test]
fn borrowed_setlike_iterators_observe_live_state_mutations() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm
        .eval(
            r#"(() => {
        class StateHost extends HTMLElement {
            constructor() {
                super();
                this.states = this.attachInternals().states;
            }
        }
        customElements.define('state-host', StateHost);
        const states = new StateHost().states;
        states.add('--a');
        states.add('--b');
        const steps = states.entries();
        const proto = Object.getPrototypeOf(steps);
        const first = proto.next.call(steps).value;
        if (first[0] !== '--a' || first[1] !== '--a') return 'first';
        states.delete('--b');
        states.add('--c');
        if (steps.next().value[0] !== '--c') return 'mutation';
        if (!proto.next.call(steps).done || !steps.next().done) return 'completion';
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dom_token_list_noop_toggle_and_replacement_serialize_differently() {
    let mut vm = new_parsed_test_vm(
        "https://dom-token-list-noop-toggle-and.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const element = document.createElement("div");
                const list = element.classList;
                const raw = "  alpha\talpha   ";
                element.className = raw;
                check(list.length === 1 && list.item(0) === "alpha", "ordered set");
                check(list.toggle("alpha", true) && element.className === raw, "no-op preserves spacing");
                check(list.replace("alpha", "alpha") && element.className === "alpha", "replace serializes");
                element.className = "first middle last";
                check(list.replace("first", "middle"), "merge");
                check(element.className === "middle last" && [...list].join() === "middle,last",
                      "merge preserves token order");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn borrowed_headers_collections_preserve_cookie_order_and_live_iterator_realms() {
    let mut vm = new_parsed_test_vm(
        "https://headers-borrowed-collections.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const headers = new w.Headers([['x-b','two'], ['x-a','one']]);
  const p = Headers.prototype;
  const pairs = p.entries.call(headers);
  if (Object.getPrototypeOf(pairs) !== Object.getPrototypeOf(headers.entries())) return 'prototype';
  const pair = pairs.next().value;
  if (!(pair instanceof w.Array) || pair.join() !== 'x-a,one') return 'pair';
  headers.append('x-c','three');
  if (pairs.next().value[0] !== 'x-b' || pairs.next().value[0] !== 'x-c') return 'live';
  headers.append('Set-Cookie','a=1');
  const first = p.getSetCookie.call(headers);
  headers.append('set-cookie','b=2');
  const next = p.getSetCookie.call(headers);
  if (!(first instanceof w.Array) || !(next instanceof w.Array)) return 'array';
  return first.join() === 'a=1' && next.join() === 'a=1,b=2' ? 'ok' : 'cookies';
})()
"##,
        )
        .expect("allocate Headers iterators and cookie lists in the Headers realm");
    assert_eq!(result, "ok");
}

#[test]
fn generated_maplike_and_setlike_for_each_use_typed_callback_semantics() {
    let mut vm = new_storage_test_vm("https://generated-collection-callback.test/");

    let result = vm
        .eval(
            r#"
(() => {
  class CollectionCallbackElement extends HTMLElement {
    constructor() {
      super();
      this.internals = this.attachInternals();
    }
  }
  customElements.define("collection-callback-element", CollectionCallbackElement);
  const states = new CollectionCallbackElement().internals.states;
  states.add("--a");
  states.add("--b");
  states.add("--c");

  const sheet = new CSSStyleSheet();
  sheet.insertRule(`@font-feature-values callback_family {
    @annotation {
      first: 1;
      second: 2;
    }
  }`, 0);
  const featureValues = sheet.cssRules[0].annotation;

  const probe = (collection, mutate) => {
    const receiver = { label: "receiver" };
    const seen = [];
    let applyCount = 0;
    const callback = new Proxy(function(value, key, owner) {
      seen.push([
        this.label,
        key,
        Array.isArray(value) ? value.join(",") : value,
        owner === collection,
        arguments.length
      ].join(":"));
      mutate?.(value, key, owner);
    }, {
      apply(target, thisArg, args) {
        applyCount += 1;
        return Reflect.apply(target, thisArg, args);
      }
    });
    collection.forEach(callback, receiver);

    let omittedThisIsUndefined = false;
    collection.forEach(function() {
      "use strict";
      omittedThisIsUndefined = this === undefined;
    });

    const marker = {};
    let abruptCount = 0;
    let abruptIdentity = false;
    try {
      collection.forEach(() => {
        abruptCount += 1;
        throw marker;
      });
    } catch (error) {
      abruptIdentity = error === marker;
    }

    return {
      seen,
      applyCount,
      omittedThisIsUndefined,
      abruptCount,
      abruptIdentity
    };
  };

  const setlike = probe(states, (value, _key, owner) => {
    if (value === "--a") {
      owner.delete("--b");
      owner.add("--d");
    }
  });
  const maplike = probe(featureValues);

  const revoked = Proxy.revocable(function() {}, {});
  revoked.revoke();
  let revokedError = "";
  try {
    states.forEach(revoked.proxy);
  } catch (error) {
    revokedError = error && error.name;
  }

  return JSON.stringify({
    setlike,
    setlikeValues: [...states],
    maplike,
    revokedError
  });
})()
"#,
        )
        .expect("generated collection callback-function probe should evaluate");

    assert_eq!(
        result,
        r#"{"setlike":{"seen":["receiver:--a:--a:true:3","receiver:--c:--c:true:3","receiver:--d:--d:true:3"],"applyCount":3,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"setlikeValues":["--a","--c","--d"],"maplike":{"seen":["receiver:first:1:true:3","receiver:second:2:true:3"],"applyCount":2,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"revokedError":"TypeError"}"#
    );
}

#[test]
fn borrowed_query_params_collections_stay_live_and_use_the_parameter_list_realm() {
    let mut vm = new_parsed_test_vm(
        "https://query-params-borrowed-collections.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const url = new w.URL('https://host.test/?q=a&q=b');
  const list = url.searchParams;
  const p = URLSearchParams.prototype;
  const snapshot = p.getAll.call(list, 'q');
  if (!(snapshot instanceof w.Array) || snapshot.join() !== 'a,b') return 'array';
  const pairs = p.entries.call(list);
  if (Object.getPrototypeOf(pairs) !== Object.getPrototypeOf(list.entries())) return 'iterator';
  const first = pairs.next().value;
  if (!(first instanceof w.Array) || first.join() !== 'q,a') return 'pair';
  url.search = '?q=changed&q=next&q=last';
  if (pairs.next().value.join() !== 'q,next' || snapshot.join() !== 'a,b') return 'live';
  try { p.getAll.call(list, Symbol()); return 'key'; }
  catch (e) { return e instanceof TypeError ? 'ok' : 'realm'; }
})()
"##,
        )
        .expect("allocate URLSearchParams results in their owner realm");
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn generated_maplike_and_setlike_for_each_use_callback_relevant_realm() {
    let mut vm = new_storage_test_vm("https://generated-collection-callback-realm.test/");

    vm.eval(
        r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement("html"));
  const body = document.body || root.appendChild(document.createElement("body"));
  const frame = document.createElement("iframe");
  body.appendChild(frame);
  globalThis.__collectionCallbackFrame = frame;
})()
"#,
    )
    .expect("generated collection callback realm setup should evaluate");
    assert_initial_about_blank_child_completed_synchronously_for_test(
        &mut vm,
        "generated collection callback realm setup",
    )
    .await;
    let _ = materialize_single_child_default_realm_for_test(
        &mut vm,
        "generated collection callback realm setup",
    );

    let result = vm
        .eval(
            r#"
(() => {
  class CollectionRealmElement extends HTMLElement {
    constructor() {
      super();
      this.internals = this.attachInternals();
    }
  }
  customElements.define("collection-realm-element", CollectionRealmElement);
  const states = new CollectionRealmElement().internals.states;
  states.add("--state");

  const sheet = new CSSStyleSheet();
  sheet.insertRule(`@font-feature-values realm_family {
    @annotation { feature: 9; }
  }`, 0);
  const featureValues = sheet.cssRules[0].annotation;

  const child = __collectionCallbackFrame.contentWindow;
  child.__collectionCallbackOwners = { states, featureValues };
  child.__collectionCallbackSeen = [];
  child.__collectionCallbackRealmMarker = "child";
  const makeCallback = child.Function(
    "kind",
    `return function(value, key, owner) {
      globalThis.__collectionCallbackSeen.push([
        globalThis.__collectionCallbackRealmMarker,
        this.receiverMarker,
        kind,
        key,
        Array.isArray(value) ? value.join(",") : value,
        owner === globalThis.__collectionCallbackOwners[kind]
      ].join(":"));
    }`
  );
  const setCallback = makeCallback("states");
  const mapCallback = makeCallback("featureValues");
  states.forEach(setCallback, { receiverMarker: "parent-this" });
  featureValues.forEach(mapCallback, { receiverMarker: "parent-this" });

  return JSON.stringify({
    setCallbackRealm:
      Object.getPrototypeOf(setCallback) === child.Function.prototype,
    mapCallbackRealm:
      Object.getPrototypeOf(mapCallback) === child.Function.prototype,
    seen: child.__collectionCallbackSeen
  });
})()
"#,
        )
        .expect("cross-Realm generated collection callbacks should evaluate");

    assert_eq!(
        result,
        r#"{"setCallbackRealm":true,"mapCallbackRealm":true,"seen":["child:parent-this:states:--state:--state:true","child:parent-this:featureValues:feature:9:true"]}"#
    );
}

#[test]
fn highlight_collection_mutations_validate_native_values_and_keep_previous_entries() {
    let mut vm = new_parsed_test_vm(
        "https://highlight-collection-value-brands.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const range = document.createRange();
  const other = document.createRange();
  class Derived extends Highlight { add() { throw Error('override'); } }
  if (new Derived(range, other, range).size !== 2) return 'constructor';
  const h = new Highlight();
  if (h.add.length !== 1 || h.add(range, other) !== h || h.size !== 1 || h.has(other)) return 'add';
  const registry = CSS.highlights;
  registry.set('saved', h);
  for (const bad of [() => new Highlight({}), () => h.add(), () => h.has({}), () => h.delete(null),
                     () => registry.set('saved', Object.create(Highlight.prototype)),
                     () => registry.get(), () => registry.has(), () => registry.delete(),
                     () => registry.set(Symbol(), h)]) {
    try { bad(); return 'accepted'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
  return registry.get('saved') === h && h.size === 1 ? 'ok' : 'mutated';
})()
"##,
        )
        .expect("validate Highlight ranges and registry values before mutation");
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_highlight_iterators_preserve_range_and_registry_entries() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm
        .eval(
            r#"(() => {
        const a = document.createRange();
        const b = document.createRange();
        const c = document.createRange();
        const mark = new Highlight(a, b, c);
        CSS.highlights.set('one', mark);
        CSS.highlights.set('two', new Highlight(b));
        const ranges = mark.values();
        const items = CSS.highlights.entries();
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const nextRange = Object.getPrototypeOf(new child.Highlight().values()).next;
        const nextItem = Object.getPrototypeOf(child.CSS.highlights.entries()).next;
        for (const [next, it, wrong] of [[nextRange, ranges, items], [nextItem, items, ranges]]) {
            const proto = Object.getPrototypeOf(it);
            if (Object.hasOwn(proto, 'constructor')) return 'constructor';
            for (const bad of [wrong, proto, Object.create(it), new Proxy(it, {})]) {
                try { next.call(bad); return 'accepted'; }
                catch (e) { if (!(e instanceof child.TypeError)) return e.name; }
            }
        }
        if (ranges.next().value !== a) return 'first';
        mark.delete(b);
        Object.setPrototypeOf(ranges, null);
        if (nextRange.call(ranges).value !== c || !nextRange.call(ranges).done) return 'deletion';
        const [key, value] = items.next().value;
        if (key !== 'one' || value !== mark) return 'entry';
        Object.setPrototypeOf(items, null);
        if (nextItem.call(items).value[0] !== 'two' || !nextItem.call(items).done) return 'registry';
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn explicit_collection_for_each_uses_typed_call_semantics() {
    let mut vm = new_storage_test_vm("https://explicit-collection-callback.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const body = document.body ||
    (document.documentElement || document.appendChild(document.createElement("html")))
      .appendChild(document.createElement("body"));
  const styleTarget = document.createElement("div");
  styleTarget.style.cssText = "color: red; font-size: 17px";
  body.appendChild(styleTarget);
  const styleMap = styleTarget.computedStyleMap();

  const fontA = new FontFace("callback-font-a", "local(Arial)");
  const fontB = new FontFace("callback-font-b", "local(Arial)");
  const fontC = new FontFace("callback-font-c", "local(Arial)");
  const fonts = document.fonts;
  fonts.clear();
  fonts.add(fontA);
  fonts.add(fontB);

  const text = document.createTextNode("abc");
  body.appendChild(text);
  const range = (start, end) => {
    const value = new Range();
    value.setStart(text, start);
    value.setEnd(text, end);
    return value;
  };
  const rangeA = range(0, 1);
  const rangeB = range(1, 2);
  const rangeC = range(2, 3);
  const ranges = new Highlight(rangeA, rangeB);
  const rangeNames = new Map([
    [rangeA, "range-a"],
    [rangeB, "range-b"],
    [rangeC, "range-c"]
  ]);

  const pristineApply = Reflect.apply;
  const originalReflectApply = Reflect.apply;
  Reflect.apply = () => {
    throw new Error("page Reflect.apply must not be observed");
  };

  const emptyHighlight = new Highlight();
  CSS.highlights.clear();
  const emptyRegistry = CSS.highlights;
  const emptyNonCallableErrors = [emptyHighlight, emptyRegistry].map(collection => {
    try {
      collection.forEach({});
      return "none";
    } catch (error) {
      return error && error.name;
    }
  });
  const highlightA = new Highlight(rangeA);
  const highlightB = new Highlight(rangeB);
  const highlightC = new Highlight(rangeC);
  CSS.highlights.set("highlight-a", highlightA);
  CSS.highlights.set("highlight-b", highlightB);
  const registry = CSS.highlights;

  const exercise = (collection, describeKey, mutate) => {
    const receiver = {};
    const seen = [];
    let applyCount = 0;
    let ownCallCount = 0;
    let shapeIsExact = true;
    const target = function(value, key, owner) {
      "use strict";
      shapeIsExact &&= this === receiver &&
        owner === collection &&
        arguments.length === 3;
      seen.push(describeKey(key));
      mutate?.(value, key, owner, seen.length);
    };
    Object.defineProperty(target, "call", {
      value() {
        ownCallCount += 1;
        throw new Error("callback.call must not be read");
      }
    });
    const callback = new Proxy(target, {
      apply(target, thisArg, args) {
        applyCount += 1;
        return pristineApply(target, thisArg, args);
      }
    });
    collection.forEach(callback, receiver);

    let omittedThisIsUndefined = false;
    const omittedStop = {};
    try {
      collection.forEach(function() {
        "use strict";
        omittedThisIsUndefined = this === undefined;
        throw omittedStop;
      });
    } catch (error) {
      if (error !== omittedStop) {
        throw error;
      }
    }

    const abruptMarker = {};
    let abruptCount = 0;
    let abruptIdentity = false;
    try {
      collection.forEach(() => {
        abruptCount += 1;
        throw abruptMarker;
      });
    } catch (error) {
      abruptIdentity = error === abruptMarker;
    }

    return {
      seen,
      applyCount,
      ownCallCount,
      shapeIsExact,
      omittedThisIsUndefined,
      abruptCount,
      abruptIdentity
    };
  };

  const style = exercise(styleMap, key => key);
  const font = exercise(fonts, key => key.family, (_value, _key, owner, count) => {
    if (count === 1) {
      owner.delete(fontB);
      owner.add(fontC);
    }
  });
  const eventCounts = exercise(performance.eventCounts, key => key);
  const highlight = exercise(ranges, key => rangeNames.get(key), (_value, _key, owner, count) => {
    if (count === 1) {
      owner.delete(rangeB);
      owner.add(rangeC);
    }
  });
  const highlightRegistry = exercise(
    registry,
    key => key,
    (_value, _key, owner, count) => {
      if (count === 1) {
        owner.delete("highlight-b");
        owner.set("highlight-c", highlightC);
      }
    }
  );
  Reflect.apply = originalReflectApply;

  const revoked = Proxy.revocable(function() {}, {});
  revoked.revoke();
  const revokedErrors = [styleMap, ranges].map(collection => {
    try {
      collection.forEach(revoked.proxy);
      return "none";
    } catch (error) {
      return error && error.name;
    }
  });

  return JSON.stringify({
    style: {
      countMatchesSize: style.seen.length === styleMap.size,
      applyMatchesSize: style.applyCount === styleMap.size,
      ownCallCount: style.ownCallCount,
      shapeIsExact: style.shapeIsExact,
      omittedThisIsUndefined: style.omittedThisIsUndefined,
      abruptCount: style.abruptCount,
      abruptIdentity: style.abruptIdentity
    },
    font,
    currentFonts: [...fonts].map(face => face.family),
    eventCounts: {
      countMatchesSize: eventCounts.seen.length === performance.eventCounts.size,
      applyMatchesSize: eventCounts.applyCount === performance.eventCounts.size,
      ownCallCount: eventCounts.ownCallCount,
      shapeIsExact: eventCounts.shapeIsExact,
      omittedThisIsUndefined: eventCounts.omittedThisIsUndefined,
      abruptCount: eventCounts.abruptCount,
      abruptIdentity: eventCounts.abruptIdentity
    },
    highlight,
    highlightRegistry,
    emptyNonCallableErrors,
    revokedErrors
  });
})()
"#,
        )
        .expect("explicit collection callback-function probe should evaluate");

    assert_eq!(
        result,
        r#"{"style":{"countMatchesSize":true,"applyMatchesSize":true,"ownCallCount":0,"shapeIsExact":true,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"font":{"seen":["callback-font-a","callback-font-b"],"applyCount":2,"ownCallCount":0,"shapeIsExact":true,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"currentFonts":["callback-font-a","callback-font-c"],"eventCounts":{"countMatchesSize":true,"applyMatchesSize":true,"ownCallCount":0,"shapeIsExact":true,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"highlight":{"seen":["range-a","range-c"],"applyCount":2,"ownCallCount":0,"shapeIsExact":true,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"highlightRegistry":{"seen":["highlight-a","highlight-c"],"applyCount":2,"ownCallCount":0,"shapeIsExact":true,"omittedThisIsUndefined":true,"abruptCount":1,"abruptIdentity":true},"emptyNonCallableErrors":["TypeError","TypeError"],"revokedErrors":["TypeError","TypeError"]}"#
    );
}

#[test]
fn highlight_collection_descriptors_preserve_default_iterator_identity_and_tags() {
    let mut vm = new_parsed_test_vm(
        "https://highlight-prototype-descriptors.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const h = new Highlight();
  const registry = CSS.highlights;
  for (const [x, type, primary, keys] of [[h, Highlight, 'values', ['type','add','size','has']],
        [registry, HighlightRegistry, 'entries', ['get','set','size','highlightsFromPoint']]]) {
    const proto = type.prototype;
    const names = Object.keys(proto);
    if (!keys.every(name => names.includes(name)) || names.includes('constructor')) return 'keys';
    if (x[Symbol.iterator] !== x[primary]) return 'iterator';
    if (Object.prototype.propertyIsEnumerable.call(proto, Symbol.iterator)) return 'symbol';
    if (Object.prototype.toString.call(x) !== '[object ' + type.name + ']') return 'tag';
  }
  return Reflect.set(HighlightRegistry, 'prototype', {}) ? 'prototype' : 'ok';
})()
"##,
        )
        .expect("align Highlight and registry collection prototype descriptors");
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn explicit_collection_for_each_uses_callback_relevant_realm() {
    let mut vm = new_storage_test_vm("https://explicit-collection-callback-realm.test/");

    vm.eval(
        r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement("html"));
  const body = document.body || root.appendChild(document.createElement("body"));
  const frame = document.createElement("iframe");
  body.appendChild(frame);
  globalThis.__explicitCollectionCallbackFrame = frame;
})()
"#,
    )
    .expect("explicit collection callback realm setup should evaluate");
    assert_initial_about_blank_child_completed_synchronously_for_test(
        &mut vm,
        "explicit collection callback realm setup",
    )
    .await;
    let _ = materialize_single_child_default_realm_for_test(
        &mut vm,
        "explicit collection callback realm setup",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const body = document.body || document.documentElement;
  const styleTarget = document.createElement("div");
  styleTarget.style.color = "red";
  body.appendChild(styleTarget);
  const styleMap = styleTarget.computedStyleMap();
  const fonts = document.fonts;
  fonts.clear();
  fonts.add(new FontFace("realm-font", "local(Arial)"));
  const eventCounts = performance.eventCounts;
  const text = document.createTextNode("x");
  body.appendChild(text);
  const range = new Range();
  range.setStart(text, 0);
  range.setEnd(text, 1);
  const highlight = new Highlight(range);
  CSS.highlights.clear();
  CSS.highlights.set("realm-highlight", highlight);
  const registry = CSS.highlights;

  const child = __explicitCollectionCallbackFrame.contentWindow;
  child.__explicitCollectionOwners = {
    styleMap,
    fonts,
    eventCounts,
    highlight,
    registry
  };
  child.__explicitCollectionSeen = {};
  child.__explicitCollectionRealmMarker = "child";
  const makeCallback = child.Function(
    "kind",
    `return function(value, key, owner) {
      if (!(kind in globalThis.__explicitCollectionSeen)) {
        globalThis.__explicitCollectionSeen[kind] = [
          globalThis.__explicitCollectionRealmMarker,
          this.receiverMarker,
          arguments.length,
          owner === globalThis.__explicitCollectionOwners[kind]
        ].join(":");
      }
    }`
  );
  const callbacks = {};
  for (const [kind, collection] of Object.entries(
    child.__explicitCollectionOwners
  )) {
    const callback = makeCallback(kind);
    callbacks[kind] =
      Object.getPrototypeOf(callback) === child.Function.prototype;
    collection.forEach(callback, { receiverMarker: "parent-this" });
  }

  return JSON.stringify({
    callbacks,
    seen: child.__explicitCollectionSeen
  });
})()
"#,
        )
        .expect("cross-Realm explicit collection callbacks should evaluate");

    assert_eq!(
        result,
        r#"{"callbacks":{"styleMap":true,"fonts":true,"eventCounts":true,"highlight":true,"registry":true},"seen":{"styleMap":"child:parent-this:3:true","fonts":"child:parent-this:3:true","eventCounts":"child:parent-this:3:true","highlight":"child:parent-this:3:true","registry":"child:parent-this:3:true"}}"#
    );
}

#[test]
fn borrowed_snapshot_iterators_advance_the_same_font_cursor() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const a = new FontFace('CursorA', 'local(Arial)');
        const b = new FontFace('CursorB', 'local(Arial)');
        document.fonts.add(a);
        document.fonts.add(b);
        const pairs = document.fonts.entries();
        const fonts = document.fonts.values();
        const pairsProto = Object.getPrototypeOf(pairs);
        const fontsProto = Object.getPrototypeOf(fonts);
        const head = pairsProto.next.call(pairs).value;
        if (head[0] !== a || head[1] !== a) return 'pair';
        if (pairs.next().value[1] !== b || !pairsProto.next.call(pairs).done) return 'tail';
        if (fonts.next().value !== a || fontsProto.next.call(fonts).value !== b || !fonts.next().done) return 'values';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn event_counts_for_each_agrees_with_entries_and_stops_at_the_throwing_key() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        const counts = performance.eventCounts;
        const expected = Array.from(counts.entries());
        const seen = [];
        counts.forEach((value, key, owner) => {
            if (owner !== counts || counts.get(key) !== value) throw Error(key);
            seen.push([key, value]);
        });
        if (seen.length !== counts.size || JSON.stringify(seen) !== JSON.stringify(expected))
            return 'order';
        const marker = {};
        let visited = 0;
        try { counts.forEach(() => { if (++visited === 2) throw marker; }); }
        catch (e) { if (e !== marker) throw e; }
        return visited === 2 ? 'ok' : 'termination';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn window_collection_iterators_accept_borrowed_next_only_for_their_own_interface() {
    use moli_webapi::webidl_iterator::{
        SetlikeWebIdlIteratorKind, SetlikeWebIdlIteratorMethod, new_setlike_webidl_iterator,
    };
    let mut vm = new_storage_html_test_vm("https://iterator-signatures.test/");
    // No GPU adapter is needed to exercise the two native feature-set iterators.
    vm.with_default_context_scope(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for (key, kind) in [
            (
                "wgslIterator",
                SetlikeWebIdlIteratorKind::WgslLanguageFeatures,
            ),
            (
                "gpuIterator",
                SetlikeWebIdlIteratorKind::GpuSupportedFeatures,
            ),
        ] {
            let set = v8::Set::new(scope);
            let iterator =
                new_setlike_webidl_iterator(scope, set, kind, SetlikeWebIdlIteratorMethod::Values)
                    .expect("feature-set iterator");
            let key = v8::String::new(scope, key).unwrap();
            assert_eq!(global.set(scope, key.into(), iterator.into()), Some(true));
        }
        Ok(())
    })
    .unwrap();
    let result = vm
        .eval(
            r#"(() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        function iterators(w) {
            const sheet = new w.CSSStyleSheet();
            sheet.replaceSync('@font-feature-values Test { @styleset { alt: 1; } }');
            class StateHost extends w.HTMLElement {
                constructor() {
                    super();
                    this.states = this.attachInternals().states;
                }
            }
            w.customElements.define('x-window-state-host', StateHost);
            return [
                new StateHost().states.values(),
                w.document.fonts.values(),
                new w.FormData().entries(),
                new w.Headers().keys(),
                new w.URLSearchParams('x=1').values(),
                w.performance.eventCounts.entries(),
                w.document.body.attributeStyleMap.keys(),
                sheet.cssRules[0].styleset.entries(),
                w.document.startViewTransition({types:['first']}).types.values()
            ];
        }
        const own = [...iterators(window), wgslIterator, gpuIterator];
        const other = [...iterators(child), wgslIterator, gpuIterator];
        let traps = 0;
        for (const [i, it] of own.entries()) {
            const proto = Object.getPrototypeOf(it);
            const next = proto.next;
            const proxy = new Proxy(it, {get() { traps++; }, getPrototypeOf() { traps++; }});
            for (const wrong of [proto, Object.create(it), proxy, own[(i + 1) % own.length]]) {
                try { next.call(wrong); return 'accepted ' + i; }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
            if (typeof next.call(other[i]).done !== 'boolean') return 'borrow ' + i;
            Object.setPrototypeOf(it, null);
            if (typeof next.call(it).done !== 'boolean') return 'prototype ' + i;
        }
        return traps === 0 ? 'ok' : 'proxy trap';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
