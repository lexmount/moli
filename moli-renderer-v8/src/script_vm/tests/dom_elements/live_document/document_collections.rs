use super::*;

#[test]
fn document_has_storage_access_is_false_for_insecure_context() {
    let mut vm = new_storage_test_vm("http://example.com/");

    vm.exec(
        r#"
        globalThis.__insecureStorageAccessProbe = "pending";
        document.hasStorageAccess().then(
          value => { globalThis.__insecureStorageAccessProbe = String(value); },
          error => { globalThis.__insecureStorageAccessProbe = `error:${error && error.name}`; }
        );
        "#,
        None,
    )
    .expect("insecure storage access probe should schedule");

    let result = vm
        .eval("String(globalThis.__insecureStorageAccessProbe)")
        .expect("insecure storage access probe should settle");

    assert_eq!(result, "false");
}

#[test]
fn document_request_storage_access_rejects_insecure_context() {
    let mut vm = new_storage_test_vm("http://example.com/");

    vm.exec(
        r#"
        globalThis.__insecureRequestStorageAccessProbe = "pending";
        document.requestStorageAccess().then(
          () => { globalThis.__insecureRequestStorageAccessProbe = "resolved"; },
          error => {
            globalThis.__insecureRequestStorageAccessProbe =
              `${error && error.name}:${error instanceof DOMException}`;
          }
        );
        "#,
        None,
    )
    .expect("insecure requestStorageAccess probe should schedule");

    let result = vm
        .eval("String(globalThis.__insecureRequestStorageAccessProbe)")
        .expect("insecure requestStorageAccess probe should settle");

    assert_eq!(result, "NotAllowedError:true");
}

#[test]
fn document_storage_access_rejects_non_fully_active_documents() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        globalThis.__inactiveStorageAccessProbe = "pending";
        (async () => {
          const rejectionName = async (promise) => {
            try {
              await promise;
              return "resolved";
            } catch (error) {
              return `${error && error.name}:${error instanceof DOMException}`;
            }
          };
          const xml = document.implementation.createDocument("", null);
          const html = document.implementation.createHTMLDocument("");
          return [
            await rejectionName(xml.hasStorageAccess()),
            await rejectionName(xml.requestStorageAccess()),
            await rejectionName(html.hasStorageAccess()),
            await rejectionName(html.requestStorageAccess())
          ].join("|");
        })().then(
          value => { globalThis.__inactiveStorageAccessProbe = value; },
          error => { globalThis.__inactiveStorageAccessProbe = `error:${error && error.name}`; }
        );
        "#,
        None,
    )
    .expect("inactive storage access probe should schedule");

    let result = vm
        .eval("String(globalThis.__inactiveStorageAccessProbe)")
        .expect("inactive storage access probe should settle");

    assert_eq!(
        result,
        "InvalidStateError:true|InvalidStateError:true|InvalidStateError:true|InvalidStateError:true"
    );
}

#[test]
fn live_document_cookie_descriptor_matches_chromium_prototype_shape() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const proto = Object.getPrototypeOf(document);
              const proto2 = proto && Object.getPrototypeOf(proto);
              const summarize = (obj, key) => {
                const d = obj && Object.getOwnPropertyDescriptor(obj, key);
                if (!d) return null;
                return {
                  enumerable: !!d.enumerable,
                  configurable: !!d.configurable,
                  writable: Object.prototype.hasOwnProperty.call(d, "writable") ? !!d.writable : null,
                  hasGetter: typeof d.get === "function",
                  hasSetter: typeof d.set === "function",
                  valueType: Object.prototype.hasOwnProperty.call(d, "value") ? typeof d.value : null
                };
              };
              return JSON.stringify({
                ctor: document.constructor && document.constructor.name,
                ownCookie: Object.prototype.hasOwnProperty.call(document, "cookie"),
                documentCookie: summarize(document, "cookie"),
                protoName: proto && proto.constructor && proto.constructor.name,
                protoCookie: summarize(proto, "cookie"),
                proto2Name: proto2 && proto2.constructor && proto2.constructor.name,
                proto2Cookie: summarize(proto2, "cookie"),
                documentProtoCookie: typeof Document !== "undefined" ? summarize(Document.prototype, "cookie") : null,
                htmlDocumentProtoCookie: typeof HTMLDocument !== "undefined" ? summarize(HTMLDocument.prototype, "cookie") : null
              });
            })()
            "#,
        )
        .expect("document cookie descriptor probe should evaluate");

    assert_eq!(
        result,
        r#"{"ctor":"HTMLDocument","ownCookie":false,"documentCookie":null,"protoName":"HTMLDocument","protoCookie":null,"proto2Name":"Document","proto2Cookie":{"enumerable":true,"configurable":true,"writable":null,"hasGetter":true,"hasSetter":true,"valueType":null},"documentProtoCookie":{"enumerable":true,"configurable":true,"writable":null,"hasGetter":true,"hasSetter":true,"valueType":null},"htmlDocumentProtoCookie":null}"#
    );
}

#[test]
fn live_document_cookie_getter_returns_string_when_cookie_store_is_empty() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => JSON.stringify({
              type: typeof document.cookie,
              value: document.cookie,
              missingMatch: document.cookie.match(/missing_cookie/)
            }))()
            "#,
        )
        .expect("document cookie empty getter probe should evaluate");

    assert_eq!(
        result,
        r#"{"type":"string","value":"","missingMatch":null}"#
    );
}

#[test]
fn live_document_cookie_follows_current_resource_backend() {
    let url = Url::parse("https://example.com/").unwrap();
    let mut vm = new_storage_test_vm(url.as_str());
    let initial = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let replacement = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let store_generations =
        [(&initial, "initial"), (&replacement, "replacement")].map(|(client, value)| {
            let store = client.cookie_store();
            let mut store = store.lock().unwrap();
            store.store_response_headers(
                &url,
                &[(
                    "Set-Cookie".into(),
                    format!("backend={value}; Path=/").into_bytes(),
                )],
            );
            store.document_cookie_generation()
        });
    assert_eq!(store_generations[0], store_generations[1]);

    vm.replace_document_resource_runtime(&initial);
    assert_eq!(vm.eval("document.cookie").unwrap(), "backend=initial");
    vm.exec("document.open(); document.close();", None).unwrap();
    assert_eq!(vm.eval("document.cookie").unwrap(), "backend=initial");

    vm.replace_document_resource_runtime(&replacement);
    assert_eq!(vm.eval("document.cookie").unwrap(), "backend=replacement");

    vm.retire_document_resource_authorities();
    assert_eq!(
        vm.eval("[navigator.cookieEnabled, document.cookie].join('|')")
            .unwrap(),
        "false|"
    );
}

#[test]
fn live_document_cookie_write_uses_prototype_accessor_without_creating_own_property() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              document.cookie = "probe_cookie=ok; Path=/";
              return JSON.stringify({
                cookieIncludesProbe: document.cookie.includes("probe_cookie=ok"),
                ownCookie: Object.prototype.hasOwnProperty.call(document, "cookie"),
                ownCookieDesc: Object.getOwnPropertyDescriptor(document, "cookie") ?? null,
                protoCookieGetterType: typeof Object.getOwnPropertyDescriptor(Document.prototype, "cookie")?.get,
                protoCookieSetterType: typeof Object.getOwnPropertyDescriptor(Document.prototype, "cookie")?.set
              });
            })()
            "#,
        )
        .expect("document cookie write probe should evaluate");

    assert_eq!(
        result,
        r#"{"cookieIncludesProbe":true,"ownCookie":false,"ownCookieDesc":null,"protoCookieGetterType":"function","protoCookieSetterType":"function"}"#
    );
}

#[test]
fn live_document_all_matches_chromium_htmldda_surface() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body><div id=\"probe\"></div></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => JSON.stringify({
              type: typeof document.all,
              loose: document.all == undefined,
              strict: document.all === undefined,
              bool: !!document.all,
              tag: Object.prototype.toString.call(document.all),
              string: String(document.all),
              ctorDirect: document.all.constructor && document.all.constructor.name,
              noArgType: typeof document.all(),
              noArgNull: document.all() === null,
              item0: document.all(0)?.tagName ?? null,
              item999Null: document.all(999) === null,
              namedHit: document.all("probe") === document.getElementById("probe"),
              itemMethodNull: document.all.item(999) === null,
              namedMethodNull: document.all.namedItem('missing') === null
            }))()
            "#,
        )
        .expect("live document.all probe should evaluate");

    assert_eq!(
        result,
        r#"{"type":"undefined","loose":true,"strict":false,"bool":false,"tag":"[object HTMLAllCollection]","string":"[object HTMLAllCollection]","ctorDirect":"HTMLAllCollection","noArgType":"object","noArgNull":true,"item0":"HTML","item999Null":true,"namedHit":true,"itemMethodNull":true,"namedMethodNull":true}"#
    );
}

#[test]
fn live_document_all_obeys_legacy_named_and_indexed_semantics() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        r#"<!doctype html><html><body>
          <div id="dupe"></div><div id="dupe"></div>
          <form id="same" name="same"></form>
          <span id="42"></span>
          <span id="043"></span>
          <span id="4294967294"></span>
          <span id="4294967295"></span>
          <span id="undefined"></span>
        </body></html>"#,
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const all = document.all;
              const collections = [
                all.dupe,
                all.namedItem("dupe"),
                all("dupe", 0),
                all.item("dupe"),
              ];
              const matches = collections[0];
              const first = document.querySelectorAll("#dupe")[0];
              const second = document.querySelectorAll("#dupe")[1];
              const initial = [
                collections.every(collection => collection instanceof HTMLCollection),
                collections.every((collection, index) =>
                  collections.slice(index + 1).every(other => collection !== other)),
                matches.length,
                matches[0] === first,
                matches[1] === second,
                all("same") === document.getElementById("same")
              ];
              const numericNames = [
                all[42] === undefined,
                all[4294967294] === undefined,
                all["043"] === document.getElementById("043"),
                all[4294967295] === document.getElementById("4294967295"),
              ];
              let namedItemMissingThrows = false;
              try {
                all.namedItem();
              } catch (error) {
                namedItemMissingThrows = error instanceof TypeError;
              }
              const explicitUndefined =
                all.namedItem(undefined) === document.getElementById("undefined");
              const namedItemLength = all.namedItem.length;
              const third = document.createElement("div");
              third.id = "dupe";
              document.body.appendChild(third);
              const appended = collections.every(collection =>
                collection.length === 3 && collection[2] === third);
              second.remove();
              const removed = collections.every(collection =>
                collection.length === 2 && collection[0] === first && collection[1] === third);
              return JSON.stringify({
                initial,
                numericNames,
                namedItemMissingThrows,
                explicitUndefined,
                namedItemLength,
                appended,
                removed,
              });
            })()
            "##,
        )
        .expect("document.all multiple named matches should evaluate");

    assert_eq!(
        result,
        r#"{"initial":[true,true,2,true,true,true],"numericNames":[true,true,true,true],"namedItemMissingThrows":true,"explicitUndefined":true,"namedItemLength":1,"appended":true,"removed":true}"#
    );
}

#[test]
fn document_all_keeps_its_document_and_realm_across_mutations_and_borrowed_calls() {
    let mut vm = new_parsed_test_vm(
        "https://document-all.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.querySelector('iframe').contentWindow;
  for (const [source, target] of [[window, child], [child, window]]) {
    const p = source.HTMLAllCollection.prototype;
    const length = Object.getOwnPropertyDescriptor(p, 'length').get;
    let converted = false;
    for (const method of [length, p.item, p.namedItem]) {
      for (const receiver of [Object.create(p), target.document.forms, new Proxy(target.document.all, {})]) {
        try {
          method.call(receiver, {toString() { converted = true; return 'foo'; }});
          return 'accepted incompatible receiver';
        } catch (e) {
          if (!(e instanceof source.TypeError)) return 'wrong error realm';
        }
      }
    }
    if (converted) return 'converted before brand check';
    for (const doc of [target.document, target.document.implementation.createHTMLDocument(''),
                       target.document.implementation.createDocument(null, 'root')]) {
      const all = doc.all;
      const parent = doc.body || doc.documentElement;
      const initial = length.call(all);
      const first = doc.createElement('div');
      first.id = 'item';
      parent.appendChild(first);
      if (all !== doc.all || all.length !== initial + 1 || all[initial] !== first ||
          Array.from(all).at(-1) !== first) return 'index after insertion';
      if (typeof all.item !== 'function' || all.namedItem('item') !== first ||
          all.item('toString') !== null) return 'prototype name collision';
      if (p.item.call(all, {toString() { first.id = 'foo'; return 'foo'; }}) !== first ||
          Reflect.apply(all, source.document.all, ['foo']) !== first) return 'lookup after conversion';
      const second = first.cloneNode();
      parent.appendChild(second);
      const matches = p.namedItem.call(all, 'foo');
      if (!(matches instanceof target.HTMLCollection) || matches === all.foo ||
          matches.length !== 2 || matches[0] !== first || matches[1] !== second) return 'duplicates';
      first.remove();
      if (matches.length !== 1 || matches[0] !== second ||
          all.foo !== second || all('foo') !== second) return 'single remaining match';
      second.remove();
      if (matches.length || all.length !== initial || 'foo' in all ||
          all.item('foo') !== null || all[initial] !== undefined) return 'removal';
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("document.all queries should use the collection's document");
    assert_eq!(result, "ok");
}

#[test]
fn live_document_named_properties_follow_html_candidate_and_liveness_rules() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        r#"<!doctype html><html><body>
          <img id="imageId" name="imageName">
          <img id="duplicate" name="duplicate">
          <img name="duplicate">
          <img id="idOnly">
          <img name="42">
          <form id="formId" name="formName"></form>
          <object id="objectId"></object>
        </body></html>"#,
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const image = document.getElementById("imageId");
              const duplicate = document.duplicate;
              const duplicateImages = document.querySelectorAll("#duplicate, [name=duplicate]");
              const initial = [
                document.imageId === image,
                document.imageName === image,
                "imageId" in document,
                document.idOnly === undefined,
                !("idOnly" in document),
                document[42] === document.querySelector("[name='42']"),
                document.formName === document.querySelector("form"),
                document.formId === undefined,
                document.objectId === document.querySelector("object"),
                duplicate instanceof HTMLCollection,
                duplicate.length,
                duplicate[0] === duplicateImages[0],
                duplicate[1] === duplicateImages[1],
              ];

              image.removeAttribute("name");
              const removedName = [
                document.imageId === undefined,
                document.imageName === undefined,
              ];

              duplicateImages[1].name = "other";
              const narrowed = [
                duplicate.length,
                duplicate[0] === duplicateImages[0],
                document.duplicate === duplicateImages[0],
                document.other === duplicateImages[1],
              ];

              duplicateImages[0].remove();
              const removed = [
                duplicate.length,
                document.duplicate === undefined,
                !("duplicate" in document),
              ];
              return JSON.stringify({ initial, removedName, narrowed, removed });
            })()
            "##,
        )
        .expect("document named-property probe should evaluate");

    assert_eq!(
        result,
        r#"{"initial":[true,true,true,true,true,true,true,true,true,true,2,true,true],"removedName":[true,true],"narrowed":[1,true,true,true],"removed":[0,true,true]}"#
    );
}

#[test]
fn borrowed_parent_queries_return_static_tree_order_snapshots() {
    let mut vm = new_parsed_test_vm(
        "https://borrowed-parent-queries-return-static-tree.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                for (const root of [document.createDocumentFragment(), document.createElement("main")]) {
                    const proto = root.nodeType === 11 ? child.DocumentFragment.prototype : child.Element.prototype;
                    const first = root.appendChild(document.createElement("section"));
                    const nested = first.appendChild(document.createElement("b"));
                    const last = root.appendChild(document.createElement("span"));
                    const live = root.children;
                    const snapshot = proto.querySelectorAll.call(root, "*");
                    check(snapshot.length === 3 && snapshot[0] === first && snapshot[1] === nested &&
                          snapshot[2] === last, "tree order");
                    check(Object.getPrototypeOf(snapshot) === NodeList.prototype, "result realm");
                    const added = root.appendChild(document.createElement("i"));
                    check(live.length === 3 && live[2] === added, "live children");
                    check(snapshot.length === 3 && proto.querySelectorAll.call(root, "*")[3] === added,
                          "static query");
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn live_document_named_iframe_singletons_return_child_windows() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        r#"<!doctype html><html><body>
          <iframe id="single-frame" name="singleFrame"></iframe>
          <iframe id="duplicate-first" name="duplicateFrame"></iframe>
          <iframe id="duplicate-second" name="duplicateFrame"></iframe>
          <iframe id="numeric-frame" name="42"></iframe>
          <iframe id="id-only-frame"></iframe>
          <iframe id="dynamic-frame"></iframe>
        </body></html>"#,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const single = document.getElementById("single-frame");
              const first = document.getElementById("duplicate-first");
              const second = document.getElementById("duplicate-second");
              const numeric = document.getElementById("numeric-frame");
              const dynamic = document.getElementById("dynamic-frame");
              const duplicate = document.duplicateFrame;
              const initial = {
                singletonIsWindow: document.singleFrame === single.contentWindow,
                singletonClass: Object.prototype.toString.call(document.singleFrame),
                duplicateIsCollection: duplicate instanceof HTMLCollection,
                duplicateMembers:
                  duplicate.length === 2 && duplicate[0] === first && duplicate[1] === second,
                numericIsWindow: document[42] === numeric.contentWindow,
                idOnlyAbsent:
                  document["id-only-frame"] === undefined &&
                  !("id-only-frame" in document),
              };

              dynamic.name = "dynamicBefore";
              const beforeUpdate = document.dynamicBefore === dynamic.contentWindow;
              dynamic.name = "dynamicAfter";
              dynamic.id = "differentId";
              const afterUpdate =
                document.dynamicBefore === undefined &&
                !("dynamicBefore" in document) &&
                document.dynamicAfter === dynamic.contentWindow &&
                document.differentId === undefined;

              single.removeAttribute("name");
              const removedName =
                document.singleFrame === undefined && !("singleFrame" in document);
              dynamic.remove();
              const removedElement =
                document.dynamicAfter === undefined && !("dynamicAfter" in document);

              return JSON.stringify({
                initial,
                beforeUpdate,
                afterUpdate,
                removedName,
                removedElement,
              });
            })()
            "#,
        )
        .expect("document iframe named-property probe should evaluate");

    assert_eq!(
        result,
        r#"{"initial":{"singletonIsWindow":true,"singletonClass":"[object Window]","duplicateIsCollection":true,"duplicateMembers":true,"numericIsWindow":true,"idOnlyAbsent":true},"beforeUpdate":true,"afterUpdate":true,"removedName":true,"removedElement":true}"#
    );
}

#[test]
fn live_document_enumerates_supported_property_names_in_document_order() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        r#"<!doctype html><html><body>
          <embed name="embedName">
          <form id="formId" name="formName"></form>
          <iframe id="frameId" name="frameName"></iframe>
          <img name="42">
          <img name="imageName">
          <object id="objectId" name="objectName">
            <object id="nestedObjectId" name="nestedObjectName"></object>
          </object>
          <img id="imageId" name="imageWithIdName">
          <img id="imageIdOnly">
          <img name="duplicateName">
          <form name="duplicateName"></form>
          <img name="0">
          <template id="templateId"><img name="templateImage"></template>
        </body></html>"#,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const supported = [
                "embedName", "formName", "frameName", "42", "imageName",
                "objectId", "objectName", "nestedObjectId", "nestedObjectName",
                "imageId", "imageWithIdName", "duplicateName", "0"
              ];
              const ownNames = Object.getOwnPropertyNames(document);
              const supportedNames = keys => keys.filter(name => supported.includes(name));
              const initial = {
                order: supportedNames(ownNames),
                reflectOrder: supportedNames(Reflect.ownKeys(document)).join("|") === supported.join("|"),
                enumerableOrder: supportedNames(Object.keys(document)).join("|") === supported.join("|"),
                duplicateCount: ownNames.filter(name => name === "duplicateName").length,
                numericNamesResolve:
                  document[42] === document.querySelector('[name="42"]') &&
                  document[0] === document.querySelector('[name="0"]') &&
                  Object.getOwnPropertyDescriptor(document, "42").value === document[42],
                excludedNamesAbsent: [
                  "formId", "frameId", "imageIdOnly", "templateId", "templateImage"
                ].every(name => !ownNames.includes(name))
              };

              const image = document.querySelector('[name="imageName"]');
              image.id = "dynamicImageId";
              image.name = "dynamicImageName";
              const changedNames = Object.getOwnPropertyNames(document);
              const changed = [
                !changedNames.includes("imageName"),
                changedNames.includes("dynamicImageId"),
                changedNames.includes("dynamicImageName")
              ];
              image.remove();
              const removedNames = Object.getOwnPropertyNames(document);
              const removed = [
                !removedNames.includes("dynamicImageId"),
                !removedNames.includes("dynamicImageName")
              ];
              const numericImage = document[42];
              document.body.append(numericImage);
              const reordered = supportedNames(Object.getOwnPropertyNames(document)).at(-1) === "42"
                && document[42] === numericImage;
              return JSON.stringify({ initial, changed, removed, reordered });
            })()
            "#,
        )
        .expect("Document supported-property-name enumeration should evaluate");

    assert_eq!(
        result,
        r#"{"initial":{"order":["embedName","formName","frameName","42","imageName","objectId","objectName","nestedObjectId","nestedObjectName","imageId","imageWithIdName","duplicateName","0"],"reflectOrder":true,"enumerableOrder":true,"duplicateCount":1,"numericNamesResolve":true,"excludedNamesAbsent":true},"changed":[true,true,true],"removed":[true,true],"reordered":true}"#
    );
}

#[test]
fn legacy_named_access_filters_name_candidates_by_consumer() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        r#"<!doctype html><html><body>
            <applet id="appletId" name="appletOnly"></applet>
            <applet name="shared"></applet>
            <form id="form" name="shared"></form>
            <div id="divId" name="divOnly"></div>
            <a id="anchor" name="allOnly"></a>
            <img id="image" name="windowAllowed">
            <svg><a id="svgId" name="svgOnly"></a></svg>
        </body></html>"#,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const detached = new DOMParser().parseFromString(
                '<html><body><applet id="detachedAppletId" name="detachedApplet"></applet>' +
                '<form id="detachedFormId" name="detachedForm"></form></body></html>',
                'text/html'
              );
              return JSON.stringify({
                windowAppletNameAbsent: window.appletOnly === undefined,
                allAppletNameAbsent: document.all.appletOnly === undefined,
                windowSharedUsesEligibleForm: window.shared === document.getElementById("form"),
                allSharedUsesEligibleForm: document.all.shared === document.getElementById("form"),
                windowAnchorNameAbsent: window.allOnly === undefined,
                allAnchorNamePresent: document.all.allOnly === document.getElementById("anchor"),
                windowImageNamePresent:
                  window.windowAllowed === document.getElementById("image"),
                allImageNamePresent:
                  document.all.windowAllowed === document.getElementById("image"),
                windowDivNameAbsent: window.divOnly === undefined,
                allDivNameAbsent: document.all.divOnly === undefined,
                windowSvgNameAbsent: window.svgOnly === undefined,
                allSvgNameAbsent: document.all.svgOnly === undefined,
                windowAppletIdPresent: window.appletId === document.getElementById("appletId"),
                allAppletIdPresent: document.all.appletId === document.getElementById("appletId"),
                windowSvgIdPresent: window.svgId === document.getElementById("svgId"),
                allSvgIdPresent: document.all.svgId === document.getElementById("svgId"),
                detachedAppletNameAbsent: detached.all.detachedApplet === undefined,
                detachedAppletIdPresent:
                  detached.all.detachedAppletId === detached.getElementById("detachedAppletId"),
                detachedFormNamePresent:
                  detached.all.detachedForm === detached.getElementById("detachedFormId")
              });
            })()
            "#,
        )
        .expect("legacy named access candidate filtering should evaluate");

    assert_eq!(
        result,
        r#"{"windowAppletNameAbsent":true,"allAppletNameAbsent":true,"windowSharedUsesEligibleForm":true,"allSharedUsesEligibleForm":true,"windowAnchorNameAbsent":true,"allAnchorNamePresent":true,"windowImageNamePresent":true,"allImageNamePresent":true,"windowDivNameAbsent":true,"allDivNameAbsent":true,"windowSvgNameAbsent":true,"allSvgNameAbsent":true,"windowAppletIdPresent":true,"allAppletIdPresent":true,"windowSvgIdPresent":true,"allSvgIdPresent":true,"detachedAppletNameAbsent":true,"detachedAppletIdPresent":true,"detachedFormNamePresent":true}"#
    );
}

#[test]
fn window_named_access_returns_a_live_deduplicated_collection_for_multiple_matches() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const first = document.createElement("img");
              first.name = "multi";
              const duplicate = document.createElement("form");
              duplicate.id = "multi";
              duplicate.name = "multi";
              const rejected = document.createElement("span");
              rejected.setAttribute("name", "multi");
              const idOnly = document.createElement("div");
              idOnly.id = "multi";
              document.body.append(first, duplicate, rejected, idOnly);

              const collection = window.multi;
              const initial = {
                isCollection: collection instanceof HTMLCollection,
                cachedIdentity: window.multi === collection,
                deduplicatedAndFiltered:
                  collection.length === 3 &&
                  collection[0] === first &&
                  collection[1] === duplicate &&
                  collection[2] === idOnly
              };

              const inserted = document.createElement("object");
              inserted.name = "multi";
              document.body.insertBefore(inserted, first);
              const liveAfterInsert =
                collection.length === 4 &&
                collection[0] === inserted &&
                collection[1] === first &&
                collection[2] === duplicate &&
                collection[3] === idOnly;

              first.remove();
              idOnly.id = "";
              inserted.name = "";
              return JSON.stringify({
                ...initial,
                liveAfterInsert,
                liveAfterRemoval:
                  collection.length === 1 && collection[0] === duplicate,
                getterCollapsesToElement: window.multi === duplicate
              });
            })()
            "#,
        )
        .expect("window named multi-match collection should evaluate");

    assert_eq!(
        result,
        r#"{"isCollection":true,"cachedIdentity":true,"deduplicatedAndFiltered":true,"liveAfterInsert":true,"liveAfterRemoval":true,"getterCollapsesToElement":true}"#
    );
}

#[test]
fn live_html_collection_enforces_brand_and_legacy_named_property_semantics() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body><p id=\"named\"></p></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const collection = document.getElementsByTagName("p");
              const element = document.getElementById("named");
              const derived = Object.create(collection);
              const detachedCollection = new DOMParser()
                .parseFromString("<html><body><span></span></body></html>", "text/html")
                .getElementsByTagName("span");
              const lengthGetter = Object.getOwnPropertyDescriptor(
                HTMLCollection.prototype,
                "length"
              ).get;
              let derivedLengthError = null;
              try {
                lengthGetter.call(derived);
              } catch (error) {
                derivedLengthError = error.name;
              }
              derived.named = "derived expando";
              collection.named = "ignored";
              let strictSetError = null;
              try {
                (() => {
                  "use strict";
                  collection.named = "ignored";
                })();
              } catch (error) {
                strictSetError = error.name;
              }
              collection.unsupported = "collection expando";
              const namedDescriptor = Object.getOwnPropertyDescriptor(collection, "named");
              return JSON.stringify({
                inheritedNamed: Object.getPrototypeOf(derived).named === element,
                derivedOwnNamed: Object.hasOwn(derived, "named"),
                derivedNamed: derived.named,
                collectionNamedPreserved: collection.named === element,
                strictSetError,
                unsupportedExpando: collection.unsupported,
                namedDescriptor: {
                  writable: namedDescriptor.writable,
                  enumerable: namedDescriptor.enumerable,
                  configurable: namedDescriptor.configurable
                },
                collectionLength: lengthGetter.call(collection),
                detachedCollectionLength: lengthGetter.call(detachedCollection),
                derivedLengthError
              });
            })()
            "#,
        )
        .expect("HTMLCollection legacy platform object semantics should evaluate");

    assert_eq!(
        result,
        r#"{"inheritedNamed":true,"derivedOwnNamed":true,"derivedNamed":"derived expando","collectionNamedPreserved":true,"strictSetError":"TypeError","unsupportedExpando":"collection expando","namedDescriptor":{"writable":false,"enumerable":false,"configurable":true},"collectionLength":1,"detachedCollectionLength":1,"derivedLengthError":"TypeError"}"#
    );
}

#[test]
fn html_collection_prototype_members_follow_webidl_enumeration() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><body><form id=\"first\"></form><form id=\"second\"></form></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const forms = document.forms;
              const descriptorEnumerability = ["length", "item", "namedItem"].map(
                name => Object.getOwnPropertyDescriptor(
                  HTMLCollection.prototype,
                  name
                ).enumerable
              );
              const iteratorEnumerable = Object.getOwnPropertyDescriptor(
                HTMLCollection.prototype,
                Symbol.iterator
              ).enumerable;
              const enumerated = [];
              for (const name in forms) {
                enumerated.push(name);
              }
              return JSON.stringify({
                descriptorEnumerability,
                iteratorEnumerable,
                indices: enumerated.splice(0, 2),
                prototypeMembers: enumerated.sort()
              });
            })()
            "#,
        )
        .expect("HTMLCollection enumeration checks should evaluate");

    assert_eq!(
        result,
        r#"{"descriptorEnumerability":[true,true,true],"iteratorEnumerable":false,"indices":["0","1"],"prototypeMembers":["item","length","namedItem"]}"#
    );
}

#[test]
fn child_collections_keep_identity_and_text_after_other_queries_and_replacement() {
    let mut vm = new_storage_test_vm("https://children.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const root = document.createElement('div');
            root.innerHTML = '<i>first</i>text<b>last</b>';
            const children = root.children;
            const nodes = root.childNodes;
            const tags = root.getElementsByTagName('i');
            const first = children[0];
            const text = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent').get;
            if (text.call(first) !== 'first' || nodes[1].textContent !== 'text') return false;
            for (let i = 0; i < 128; i++) {
                const other = document.createElement('div');
                other.innerHTML = '<i>other</i>';
                if (other.children === children || other.childNodes === nodes ||
                    other.getElementsByTagName('i') === tags) return false;
            }
            root.innerHTML = '<i>new</i>';
            return root.children === children && root.childNodes === nodes &&
                root.getElementsByTagName('i') === tags && children[0] === nodes[0] &&
                tags[0] === children[0] && text.call(tags[0]) === 'new' &&
                text.call(first) === 'first' && children.length === 1 && nodes.length === 1;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn indexed_children_follow_sibling_order_and_invalidate_on_mutation() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><div id='host'>text<i></i><!--note--><b></b><u></u></div>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const host = document.getElementById("host");
            const children = host.children, nodes = host.childNodes;
            const b = host.querySelector("b");
            const checks = [
                children[1] === b,
                children.item(1) === b,
                Object.getOwnPropertyDescriptor(children, "1").value === b,
                children[2].localName === "u",
                !(3 in children) && children.item(3) === null,
                children[0].localName === "i",
                nodes[0].nodeType === 3 && nodes[2].nodeType === 8 && nodes[3] === b,
                nodes[5] === undefined
            ];
            host.prepend(b);
            checks.push(children[0] === b, nodes.item(0) === b, children[1].localName === "i");
            b.remove();
            checks.push(children[1].localName === "u", children.length === 2);
            host.append(b);
            checks.push(children.item(2) === b, nodes[4] === b, children === host.children);
            return checks.every(Boolean);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn live_child_collections_traverse_backwards_after_length_and_named_reads() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><main>lead<i id=a></i><!--gap--><i id=b></i>text<i id=c></i><i id=d></i>tail</main>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const root = document.querySelector("main");
            const els = root.children, nodes = root.childNodes;
            function reverse(list) {
                const out = [];
                for (let i = list.length - 1; i >= 0; --i) {
                    const node = list.item(i);
                    out.push(node.id || node.data);
                }
                return out.join(",");
            }
            const before = [els.namedItem("b") === els[1], els.d === els[3],
                Object.keys(els).join(","), reverse(els), reverse(nodes)];
            root.replaceChildren("left", els[2], "right");
            const after = [reverse(els), reverse(nodes), els[1] === undefined,
                els.namedItem("d") === null, els.c === nodes[1]];
            root.replaceChildren();
            return JSON.stringify([before, after, els.length, nodes.length, els.item(0)]);
        })()
        "#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[[true,true,"0,1,2,3","d,c,b,a","tail,d,c,text,b,gap,a,lead"],["c","right,c,left",true,true,true],0,0,null]"#
    );
}

#[test]
fn live_html_collection_iterator_observes_mutations_between_steps() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><body><div id=\"host\"><span id=\"initial\"></span></div></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const host = document.getElementById("host");
              const collection = host.getElementsByTagName("span");
              const iterator = collection[Symbol.iterator]();

              const replacement = document.createElement("span");
              replacement.id = "replacement";
              document.getElementById("initial").replaceWith(replacement);
              const first = iterator.next();

              const appended = document.createElement("span");
              appended.id = "appended";
              host.appendChild(appended);
              const second = iterator.next();

              appended.remove();
              const third = iterator.next();

              return JSON.stringify({
                first: [first.done, first.value && first.value.id],
                second: [second.done, second.value && second.value.id],
                thirdDone: third.done,
                finalIds: Array.from(collection, element => element.id)
              });
            })()
            "#,
        )
        .expect("live HTMLCollection iterator mutation checks should evaluate");

    assert_eq!(
        result,
        r#"{"first":[false,"replacement"],"second":[false,"appended"],"thirdDone":true,"finalIds":["replacement"]}"#
    );
}

#[test]
fn live_document_all_declared_members_ignore_public_data_spoofing() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body><div id=\"probe\"></div></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const all = document.all;
              const probe = document.getElementById("probe");
              const summarize = name => {
                const descriptor = Object.getOwnPropertyDescriptor(HTMLAllCollection.prototype, name);
                return [
                  Object.hasOwn(all, name),
                  descriptor.enumerable,
                  descriptor.configurable,
                  name === "length"
                    ? typeof descriptor.get === "function" && descriptor.set === undefined
                    : descriptor.writable && typeof descriptor.value === "function"
                ].join(":");
              };
              const beforeNames = Object.getOwnPropertyNames(all).includes("data");
              all.data = {
                items: [],
                named: { probe: null }
              };
              return [
                summarize("length"),
                summarize("item"),
                summarize("namedItem"),
                summarize(Symbol.iterator),
                beforeNames,
                Object.prototype.hasOwnProperty.call(all, "data"),
                all.data && Array.isArray(all.data.items),
                all.item(0) && all.item(0).tagName,
                all.namedItem("probe") === probe,
                typeof all[Symbol.iterator]
              ].join("|");
            })()
            "#,
        )
        .expect("document.all declared surface spoofing probe should evaluate");

    assert_eq!(
        result,
        "false:true:true:true|false:true:true:true|false:true:true:true|false:false:true:true|false|true|true|HTML|true|function"
    );
}

#[test]
fn document_write_parses_variadic_webidl_strings() {
    let mut vm = new_storage_test_vm("https://document-write-webidl.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const probe = callback => {
                try {
                  callback();
                  return "no-throw";
                } catch (error) {
                  return error && error.name;
                }
              };
              document.write(
                "<main id='",
                { toString() { return "written"; } },
                "'>value:",
                null,
                "</main>"
              );
              document.close();
              return [
                document.getElementById("written")?.textContent,
                probe(() => document.write(Symbol("chunk"))),
                document.getElementById("written")?.textContent
              ].join("|");
            })()
            "#,
        )
        .expect("Document.write WebIDL variadic argument probe should evaluate");

    assert_eq!(result, "value:null|TypeError|value:null");
}

#[test]
fn class_name_collections_follow_the_owner_document_quirks_mode() {
    for (doctype, mode, lowercase_matches) in [
        ("", "BackCompat", 2),
        ("<!doctype html>", "CSS1Compat", 1),
        (
            r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd">"#,
            "CSS1Compat",
            1,
        ),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://class-name-queries.test/",
            &format!(
                "{doctype}<main id='root'><i class='FOO BAR'></i><i class='foo bar'></i><i class='É'></i></main>"
            ),
        );
        assert_eq!(vm.eval(r#"(() => {
            const root = document.getElementById('root');
            const live = root.getElementsByClassName('foo bar');
            const before = live.length;
            root.firstElementChild.setAttribute('class', 'other');
            const xml = new DOMParser().parseFromString('<root><item class="FOO BAR"/></root>', 'application/xml');
            return [document.compatMode, document.getElementsByClassName('foo bar').length,
                before, live.length, root.getElementsByClassName('é').length,
                xml.getElementsByClassName('foo bar').length,
                xml.getElementsByClassName('FOO BAR').length].join('|');
        })()"#).unwrap(), format!("{mode}|1|{lowercase_matches}|1|0|0|1"), "doctype {doctype}");
    }
}

#[test]
fn dom_token_list_content_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-dom-token-list-content-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.createElement('div');
  const list = element.classList;
  element.setAttributeNS('urn:custom', 'class', 'foreign');
  if (list.value !== '' || list.length !== 0 || list.contains('foreign')) return false;
  element.setAttributeNS(null, 'class', 'one two one');
  return list.value === 'one two one' && list.length === 2 &&
    list.contains('two') && !list.contains('foreign');
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}
