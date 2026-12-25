use super::*;

#[test]
fn window_identifier_in_domcontentloaded_listener_still_resolves_to_global_this() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        if (!document.documentElement) {
            const html = document.createElement("html");
            document.appendChild(html);
        }
        if (!document.body) {
            const body = document.createElement("body");
            document.documentElement.appendChild(body);
        }
        for (const id of ["window", "self", "top", "parent", "frames"]) {
            const node = document.createElement("div");
            node.id = id;
            document.body.appendChild(node);
        }
        document.addEventListener("DOMContentLoaded", function onReady() {
            window.__domcontentloadedWindowProbe = [
                window === globalThis,
                self === globalThis,
                top === globalThis,
                parent === globalThis,
                frames === globalThis,
                typeof window.addEventListener,
                typeof window.removeEventListener,
                typeof window.dispatchEvent
            ].join("|");
            window.removeEventListener("error", onReady);
        });
        "#,
        None,
    )
    .expect("listener registration should succeed");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded dispatch should succeed");

    let result = vm
        .eval("window.__domcontentloadedWindowProbe")
        .expect("DOMContentLoaded listener probe should be readable");

    assert_eq!(
        result,
        "true|true|true|true|true|function|function|function"
    );
}
#[test]
fn assigning_window_does_not_replace_legacy_unforgeable_window_alias() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        window = { hacked: true };
        "#,
        None,
    )
    .expect("assigning window should not throw");

    let result = vm
        .eval(
            r##"
            [
                window === globalThis,
                typeof window.addEventListener,
                typeof window.removeEventListener,
                window.hacked === true
            ].join("|")
            "##,
        )
        .expect("window alias probe should evaluate");

    assert_eq!(result, "true|function|function|false");
}
#[test]
fn assigning_replaceable_window_aliases_shadows_self_parent_and_frames_only() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        self = { hacked: true };
        parent = { hacked: true };
        frames = { hacked: true };
        "#,
        None,
    )
    .expect("assigning replaceable aliases should not throw");

    let result = vm
        .eval(
            r#"
            [
                self === globalThis,
                parent === globalThis,
                frames === globalThis,
                self.hacked === true,
                parent.hacked === true,
                frames.hacked === true,
                Object.getOwnPropertyDescriptor(globalThis, "self")?.configurable === true,
                Object.getOwnPropertyDescriptor(globalThis, "parent")?.configurable === true,
                Object.getOwnPropertyDescriptor(globalThis, "frames")?.configurable === true
            ].join("|")
            "#,
        )
        .expect("replaceable alias reassignment probe should evaluate");

    assert_eq!(result, "false|false|false|true|true|true|true|true|true");
}
#[test]
fn zhihu_window_own_surface_descriptors_match_browser_shape() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const summarize = (name) => {
                const d = Object.getOwnPropertyDescriptor(window, name);
                return {
                  present: !!d,
                  enumerable: !!d?.enumerable,
                  configurable: !!d?.configurable,
                  hasGetter: typeof d?.get === "function",
                  hasSetter: typeof d?.set === "function"
                };
              };
              return JSON.stringify({
                location: summarize("location"),
                history: summarize("history"),
                navigation: summarize("navigation"),
                navigator: summarize("navigator"),
                screen: summarize("screen"),
                customElements: summarize("customElements"),
                crypto: summarize("crypto"),
                performance: summarize("performance"),
                visualViewport: summarize("visualViewport"),
                localStorage: summarize("localStorage"),
                sessionStorage: summarize("sessionStorage"),
                indexedDB: summarize("indexedDB"),
                name: summarize("name"),
                keysInclude: [
                  Object.keys(window).includes("location"),
                  Object.keys(window).includes("history"),
                  Object.keys(window).includes("navigator"),
                  Object.keys(window).includes("screen"),
                  Object.keys(window).includes("customElements"),
                  Object.keys(window).includes("crypto"),
                  Object.keys(window).includes("name")
                ],
                helperLeak: [
                  Object.keys(window).includes("__moliHostWrite"),
                  Object.keys(window).includes("__moliNativeBridge"),
                  Object.keys(window).includes("__moliModuleEvaluationSettled"),
                  Object.keys(window).includes("__moliDOMImplementationSingleton"),
                  Object.keys(window).includes("XPathResult"),
                  Object.keys(window).includes("NodeFilter")
                ]
              });
            })()
            "#,
        )
        .expect("window own surface descriptor probe should evaluate");

    assert_eq!(
        result,
        r#"{"location":{"present":true,"enumerable":true,"configurable":false,"hasGetter":true,"hasSetter":true},"history":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"navigation":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"navigator":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"screen":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"customElements":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"crypto":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"performance":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"visualViewport":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"localStorage":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"sessionStorage":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"indexedDB":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":false},"name":{"present":true,"enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true},"keysInclude":[true,true,true,true,true,true,true],"helperLeak":[false,false,false,false,false,false]}"#
    );
}
#[test]
fn window_navigator_screen_viewport_caches_ignore_reflection_and_spoofing() {
    let mut vm = new_storage_html_test_vm("https://window-subobject-private-cache.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const slots = [
                "__moliWindowNavigator",
                "__moliWindowScreen",
                "__moliWindowCrypto",
                "__moliWindowVisualViewport",
                "__moliWindowScrollX",
                "__moliWindowScrollY"
              ];
              const internalNames = () => Object.getOwnPropertyNames(window)
                .filter(name => slots.includes(name))
                .sort()
                .join(",");
              const beforeAccess = internalNames();
              const firstNavigator = window.navigator;
              const firstScreen = window.screen;
              const firstCrypto = window.crypto;
              const firstViewport = window.visualViewport;
              document.body.style.height = "200vh";
              window.scrollTo(0, 30);
              const afterAccess = internalNames();
              Object.defineProperty(window, "__moliWindowNavigator", {
                value: { spoof: "navigator" },
                configurable: true,
                writable: true
              });
              Object.defineProperty(window, "__moliWindowScreen", {
                value: { spoof: "screen" },
                configurable: true,
                writable: true
              });
              Object.defineProperty(window, "__moliWindowCrypto", {
                value: { spoof: "crypto" },
                configurable: true,
                writable: true
              });
              Object.defineProperty(window, "__moliWindowVisualViewport", {
                value: { spoof: "viewport" },
                configurable: true,
                writable: true
              });
              Object.defineProperty(window, "__moliWindowScrollX", {
                value: 999,
                configurable: true,
                writable: true
              });
              Object.defineProperty(window, "__moliWindowScrollY", {
                value: 999,
                configurable: true,
                writable: true
              });
              try {
                const afterSpoof = internalNames();
                const secondNavigator = window.navigator;
                const secondScreen = window.screen;
                const secondCrypto = window.crypto;
                const secondViewport = window.visualViewport;
                return JSON.stringify({
                  beforeAccess,
                  afterAccess,
                  afterSpoof,
                  publicSpoof: [
                    window.__moliWindowNavigator.spoof,
                    window.__moliWindowScreen.spoof,
                    window.__moliWindowCrypto.spoof,
                    window.__moliWindowVisualViewport.spoof,
                    window.__moliWindowScrollX,
                    window.__moliWindowScrollY
                  ].join(","),
                  sameObjects: [
                    firstNavigator === secondNavigator,
                    firstScreen === secondScreen,
                    firstCrypto === secondCrypto,
                    firstViewport === secondViewport
                  ].join(","),
                  values: [
                    typeof secondNavigator.userAgent,
                    secondScreen.width,
                    typeof secondCrypto.getRandomValues,
                    secondViewport.width,
                    window.scrollX,
                    window.pageYOffset
                  ].join(",")
                });
              } finally {
                delete window.__moliWindowNavigator;
                delete window.__moliWindowScreen;
                delete window.__moliWindowCrypto;
                delete window.__moliWindowVisualViewport;
                delete window.__moliWindowScrollX;
                delete window.__moliWindowScrollY;
              }
            })()
            "#,
        )
        .expect("window subobject private cache probe should evaluate");

    assert_eq!(
        result,
        r#"{"beforeAccess":"","afterAccess":"","afterSpoof":"__moliWindowCrypto,__moliWindowNavigator,__moliWindowScreen,__moliWindowScrollX,__moliWindowScrollY,__moliWindowVisualViewport","publicSpoof":"navigator,screen,crypto,viewport,999,999","sameObjects":"true,true,true,true","values":"string,1920,function,1920,0,30"}"#
    );
}
#[test]
fn window_global_event_handler_accessors_match_declared_surface() {
    let mut vm = new_storage_test_vm("https://window-event-handler-accessors.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const describe = name => {
                const descriptor = Object.getOwnPropertyDescriptor(window, name);
                return [
                  name,
                  Object.hasOwn(window, name),
                  typeof descriptor?.get,
                  descriptor?.get?.name,
                  descriptor?.get?.length,
                  typeof descriptor?.set,
                  descriptor?.set?.name,
                  descriptor?.set?.length,
                  descriptor?.enumerable,
                  descriptor?.configurable
                ].join(":");
              };
              function onerrorHandler() {}
              function unhandledHandler() {}
              function rejectionHandler() {}
              window.onerror = onerrorHandler;
              window.onunhandledrejection = unhandledHandler;
              window.onrejectionhandled = rejectionHandler;
              const assigned = [
                window.onerror === onerrorHandler,
                window.onunhandledrejection === unhandledHandler,
                window.onrejectionhandled === rejectionHandler
              ].join(":");
              const handlerObject = {};
              window.onerror = handlerObject;
              window.onunhandledrejection = handlerObject;
              window.onrejectionhandled = handlerObject;
              const retained = [
                window.onerror === handlerObject,
                window.onunhandledrejection === handlerObject,
                window.onrejectionhandled === handlerObject
              ].join(":");
              window.onerror = false;
              window.onunhandledrejection = 1;
              window.onrejectionhandled = undefined;
              const cleared = [
                window.onerror,
                window.onunhandledrejection,
                window.onrejectionhandled
              ].map(value => value === null ? "null" : typeof value).join(":");
              return JSON.stringify({
                descriptors: [
                  describe("onerror"),
                  describe("onunhandledrejection"),
                  describe("onrejectionhandled")
                ],
                keys: [
                  Object.keys(window).includes("onerror"),
                  Object.keys(window).includes("onunhandledrejection"),
                  Object.keys(window).includes("onrejectionhandled")
                ],
                assigned,
                retained,
                cleared
              });
            })()
            "#,
        )
        .expect("window global event handler accessor probe should evaluate");

    assert_eq!(
        result,
        r#"{"descriptors":["onerror:true:function:get onerror:0:function:set onerror:1:true:true","onunhandledrejection:true:function:get onunhandledrejection:0:function:set onunhandledrejection:1:true:true","onrejectionhandled:true:function:get onrejectionhandled:0:function:set onrejectionhandled:1:true:true"],"keys":[true,true,true],"assigned":"true:true:true","retained":"true:true:true","cleared":"null:null:null"}"#
    );
}
#[test]
fn window_viewport_surface_exposes_outer_dimensions() {
    let mut vm = new_storage_test_vm("https://window-viewport-surface.test/");

    let result = vm
        .eval(
            r#"
            (() => JSON.stringify({
              innerWidth,
              innerHeight,
              outerWidth,
              outerHeight,
              screenX,
              screenY,
              hasOuterWidth: "outerWidth" in window,
              hasOuterHeight: "outerHeight" in window,
              outerWidthType: typeof outerWidth,
              outerHeightType: typeof outerHeight
            }))()
            "#,
        )
        .expect("window viewport surface probe should evaluate");

    assert_eq!(
        result,
        r#"{"innerWidth":1920,"innerHeight":1080,"outerWidth":1920,"outerHeight":1080,"screenX":0,"screenY":0,"hasOuterWidth":true,"hasOuterHeight":true,"outerWidthType":"number","outerHeightType":"number"}"#
    );
}
#[test]
fn viewport_segments_snapshot_the_native_popup_size() {
    let mut vm = new_storage_test_vm("https://viewport.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const p = open('', '', 'popup,width=415,height=327,left=51,top=73');
            const owner = p.viewport;
            const first = owner.segments;
            const bounds = r => [r.x, r.y, r.width, r.height];
            const facts = [
                owner === p.viewport && owner !== window.viewport,
                Object.getPrototypeOf(owner) === p.Viewport.prototype,
                first instanceof p.Array && Object.isFrozen(first) && first.length === 1,
                first[0] instanceof p.DOMRect,
            ];
            p.innerWidth = 1;
            p.resizeTo(250, 180);
            const second = owner.segments;
            facts.push(bounds(first[0]), bounds(second[0]));
            second[0].width = 42;
            facts.push(second[0].width, owner.segments[0].width);
            p.close();
            return JSON.stringify(facts);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[true,true,true,true,[0,0,415,327],[0,0,250,180],42,250]"
    );
}

#[test]
fn viewport_segments_follow_the_receiver_and_retire_with_its_document() {
    let mut vm = new_parsed_test_vm(
        "https://viewport.test/",
        "<!doctype html><iframe width=321 height=123></iframe>",
    );
    let result = vm.eval(r#"
        (() => {
            const f = document.querySelector('iframe');
            const child = f.contentWindow;
            const saved = child.viewport;
            const d = Object.getOwnPropertyDescriptor(Viewport.prototype, 'segments');
            const getChild = Object.getOwnPropertyDescriptor(child.Viewport.prototype, 'segments').get;
            const snapshot = d.get.call(saved);
            const rect = snapshot[0];
            const facts = [
                !d.set && d.enumerable && d.configurable,
                saved === child.viewport && saved instanceof child.Viewport,
                rect instanceof child.DOMRect && snapshot instanceof child.Array,
                rect.width === child.innerWidth && rect.height === child.innerHeight,
                getChild.call(viewport)[0].width === innerWidth,
            ];
            for (const invoke of [() => new Viewport(), () => d.get.call({}),
                    () => d.get.call(Object.create(Viewport.prototype))]) {
                try { invoke(); throw Error('unexpected success'); }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
            f.remove();
            facts.push(child.viewport === saved, saved.segments === null,
                d.get.call(saved) === null, snapshot[0] === rect);
            const other = document.body.appendChild(document.createElement('iframe'));
            const retained = other.contentWindow;
            other.remove();
            const late = retained.viewport;
            facts.push(late === retained.viewport, late.segments === null);
            return JSON.stringify(facts);
        })()
    "#).unwrap();
    assert_eq!(
        result,
        "[true,true,true,true,true,true,true,true,true,true,true]"
    );
}

#[test]
fn window_and_visual_viewport_follow_renderer_viewport_surface_changes() {
    let mut vm = new_storage_test_vm("https://window-live-viewport-surface.test/");
    let surface = |inner_width, inner_height| crate::protocol_types::ViewportSurface {
        inner_width,
        inner_height,
        outer_width: inner_width,
        outer_height: inner_height,
        device_pixel_ratio: 1.0,
        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1040,

        ..Default::default()
    };

    vm.set_viewport_surface(Some(surface(800, 600)))
        .expect("initial viewport surface should update");
    let initial = vm
        .eval(
            r#"
            (() => {
              globalThis.__cachedVisualViewport = window.visualViewport;
              return JSON.stringify({
                innerWidth,
                innerHeight,
                visualWidth: __cachedVisualViewport.width,
                visualHeight: __cachedVisualViewport.height
              });
            })()
            "#,
        )
        .expect("initial viewport dimensions should evaluate");
    assert_eq!(
        initial,
        r#"{"innerWidth":800,"innerHeight":600,"visualWidth":800,"visualHeight":600}"#
    );

    vm.set_viewport_surface(Some(surface(1024, 768)))
        .expect("replacement viewport surface should update");
    let updated = vm
        .eval(
            r#"
            JSON.stringify({
              innerWidth,
              innerHeight,
              sameVisualViewport: visualViewport === __cachedVisualViewport,
              visualWidth: visualViewport.width,
              visualHeight: visualViewport.height
            })
            "#,
        )
        .expect("updated viewport dimensions should evaluate");
    assert_eq!(
        updated,
        r#"{"innerWidth":1024,"innerHeight":768,"sameVisualViewport":true,"visualWidth":1024,"visualHeight":768}"#
    );

    vm.set_viewport_surface(None)
        .expect("cleared viewport surface should update");
    let restored = vm
        .eval(
            r#"
            JSON.stringify({
              innerWidth,
              innerHeight,
              sameVisualViewport: visualViewport === __cachedVisualViewport,
              visualWidth: visualViewport.width,
              visualHeight: visualViewport.height
            })
            "#,
        )
        .expect("restored viewport dimensions should evaluate");
    assert_eq!(
        restored,
        r#"{"innerWidth":1920,"innerHeight":1080,"sameVisualViewport":true,"visualWidth":1920,"visualHeight":1080}"#
    );
}
#[test]
fn visual_viewport_private_slots_ignore_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://visual-viewport-private-slots.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const viewport = window.visualViewport;
              const internalNames = object => Object.getOwnPropertyNames(object)
                .filter(name => name.startsWith("__moliVisualViewport"))
                .sort()
                .join(",");

              const initialOwnSlots = internalNames(viewport);
              const descriptorSummary = name => {
                const descriptor = Object.getOwnPropertyDescriptor(
                  VisualViewport.prototype,
                  name
                );
                return `${name}:${typeof descriptor?.get}:${descriptor?.get?.name}:${descriptor?.get?.length}:${typeof descriptor?.set}:${descriptor?.enumerable}:${descriptor?.configurable}:${Object.hasOwn(viewport, name)}`;
              };
              const attributeNames = [
                "offsetLeft",
                "offsetTop",
                "pageLeft",
                "pageTop",
                "width",
                "height",
                "scale"
              ];
              const slots = [
                "__moliVisualViewportOffsetLeft",
                "__moliVisualViewportOffsetTop",
                "__moliVisualViewportPageLeft",
                "__moliVisualViewportPageTop",
                "__moliVisualViewportWidth",
                "__moliVisualViewportHeight",
                "__moliVisualViewportScale"
              ];
              for (const name of slots) {
                VisualViewport.prototype[name] = -100;
                viewport[name] = -200;
              }
              viewport.__moliVisualViewportBrand = true;

              const values = [
                viewport.offsetLeft,
                viewport.offsetTop,
                viewport.pageLeft,
                viewport.pageTop,
                viewport.width,
                viewport.height,
                viewport.scale
              ].join(",");

              const widthGetter = Object.getOwnPropertyDescriptor(
                VisualViewport.prototype,
                "width"
              ).get;
              const fake = {};
              fake.__moliVisualViewportBrand = true;
              const fakeWidth = (() => {
                try {
                  return String(widthGetter.call(fake));
                } catch (error) {
                  return `throw:${error && error.name}`;
                }
              })();

              return [
                initialOwnSlots,
                values,
                attributeNames.map(descriptorSummary).join(","),
                fakeWidth,
                internalNames(fake),
                viewport instanceof VisualViewport,
                String(viewport)
              ].join("|");
            })()
            "#,
        )
        .expect("VisualViewport backing slots should resist reflection and spoofing");

    assert_eq!(
        result,
        "|0,0,0,0,1920,1080,1|offsetLeft:function:get offsetLeft:0:undefined:true:true:false,offsetTop:function:get offsetTop:0:undefined:true:true:false,pageLeft:function:get pageLeft:0:undefined:true:true:false,pageTop:function:get pageTop:0:undefined:true:true:false,width:function:get width:0:undefined:true:true:false,height:function:get height:0:undefined:true:true:false,scale:function:get scale:0:undefined:true:true:false|throw:TypeError|__moliVisualViewportBrand|true|[object VisualViewport]"
    );
}
#[test]
fn window_agent_rejects_blocking_atomics_wait() {
    let mut vm = new_storage_test_vm("https://window-atomics-wait.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              try {
                const shared = new WebAssembly.Memory({shared:true, initial:1, maximum:1}).buffer;
                Atomics.wait(new Int32Array(shared), 0, 0, 1);
                return "unexpected-success";
              } catch (error) {
                return `${error.name}:${error.message}`;
              }
            })()
            "#,
        )
        .expect("Window Atomics.wait probe should evaluate");

    assert_eq!(
        result,
        "TypeError:Atomics.wait cannot be called in this context"
    );
}
#[test]
fn window_name_default_and_assignment_match_browser_expectation() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const before = window.name;
              window.name = 42;
              const after = window.name;
              const descriptor = Object.getOwnPropertyDescriptor(window, "name");
              return JSON.stringify({
                before,
                after,
                enumerable: !!descriptor?.enumerable,
                configurable: !!descriptor?.configurable,
                hasGetter: typeof descriptor?.get === "function",
                hasSetter: typeof descriptor?.set === "function"
              });
            })()
            "#,
        )
        .expect("window.name probe should evaluate");

    assert_eq!(
        result,
        r#"{"before":"","after":"42","enumerable":true,"configurable":true,"hasGetter":true,"hasSetter":true}"#
    );
}
#[test]
fn zhihu_probe_window_capabilities_exist_on_global_scope() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            JSON.stringify({
              stopType: typeof stop,
              printType: typeof print,
              openType: typeof open,
              mediaSourceType: typeof MediaSource,
              mediaSourceProbe: MediaSource.isTypeSupported('video/mp4; codecs="avc1.42E01E"'),
              mediaSourceNope: MediaSource.isTypeSupported('video/webm; codecs="vp09.00.10.08"'),
              availLeft: screen.availLeft,
              availTop: screen.availTop
            })
            "#,
        )
        .expect("zhihu window capability probe should evaluate");

    assert_eq!(
        result,
        r#"{"stopType":"function","printType":"function","openType":"function","mediaSourceType":"function","mediaSourceProbe":true,"mediaSourceNope":false,"availLeft":0,"availTop":0}"#
    );
}
#[test]
fn window_is_secure_context_reflects_document_trustworthiness() {
    for (url, expected) in [
        ("http://insecure-context.test/", "boolean|false"),
        ("https://secure-context.test/", "boolean|true"),
        ("http://localhost/", "boolean|true"),
    ] {
        let mut vm = new_storage_test_vm(url);
        assert_eq!(
            vm.eval("`${typeof isSecureContext}|${isSecureContext}`")
                .expect("isSecureContext probe should evaluate"),
            expected,
            "unexpected secure-context signal for {url}"
        );
    }
}
#[test]
fn window_event_source_constructor_exposes_connecting_instance() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.eval(
        r#"
            (() => {
              const describe = (name, construct) => {
                let errorName = "";
                let errorCode = 0;
                let errorMessage = "";
                try {
                  construct();
                } catch (error) {
                  errorName = error && error.name;
                  errorCode = error && error.code;
                  errorMessage = error && error.message;
                }
                const ctor = globalThis[name];
                return [
                  typeof ctor,
                  ctor && ctor.name,
                  ctor && ctor.length,
                  Object.getPrototypeOf(ctor.prototype) === EventTarget.prototype,
                  errorName,
                  errorCode,
                  errorMessage
                ].join("|");
              };
              const description = describe(
                "EventSource",
                () => new EventSource("/events")
              );
              const source = new EventSource("/events", { withCredentials: true });
              const handlerObject = { handleEvent() {} };
              source.onerror = handlerObject;
              const state = [
                source.url,
                source.withCredentials,
                source.readyState,
                source.onerror === handlerObject,
                Object.hasOwn(source, "addEventListener"),
                source.addEventListener.length,
                source.removeEventListener.length,
                source.dispatchEvent.length
              ];
              source.close();
              globalThis.__eventSourceConstructor = [
                description,
                ...state,
                source.readyState,
              ].join("|");
            })()
            "#,
    )
    .expect("EventSource constructor probe should evaluate");

    let result = vm
        .eval("JSON.stringify(globalThis.__eventSourceConstructor)")
        .expect("EventSource constructor probe should serialize");

    assert_eq!(
        result,
        r#""function|EventSource|1|true||0||https://example.com/events|true|0|true|false|2|2|1|2""#
    );
}
#[test]
fn window_get_computed_style_is_an_own_global_method_only() {
    let mut vm = new_storage_test_vm("https://computed-style-surface.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const summarize = descriptor => [
                typeof descriptor.value,
                descriptor.value.name,
                descriptor.value.length,
                descriptor.enumerable,
                descriptor.configurable,
                descriptor.writable,
                /^function getComputedStyle\(/.test(String(descriptor.value)),
                /\[native code\]/.test(String(descriptor.value))
              ].join(":");

              const globalDescriptor =
                Object.getOwnPropertyDescriptor(window, "getComputedStyle");
              const prototypeDescriptor =
                Object.getOwnPropertyDescriptor(Window.prototype, "getComputedStyle");
              const target = document.createElement("div");
              (document.body || document.documentElement || document).appendChild(target);
              const style = getComputedStyle(target);

              return [
                summarize(globalDescriptor),
                prototypeDescriptor === undefined,
                typeof style.getPropertyValue
              ].join("|");
            })()
            "#,
        )
        .expect("declared getComputedStyle descriptors should evaluate");

    assert_eq!(
        result,
        "function:getComputedStyle:1:true:true:true:true:true|true|function"
    );
}
#[test]
fn zhihu_probe_window_blur_and_find_match_browser_shape() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const shape = name => {
                const descriptor = Object.getOwnPropertyDescriptor(window, name);
                const value = descriptor && descriptor.value;
                return [
                  typeof value,
                  value && value.name,
                  value && value.length,
                  descriptor && descriptor.enumerable,
                  descriptor && descriptor.configurable,
                  descriptor && descriptor.writable,
                  /\[native code\]/.test(String(value))
                ].join(":");
              };
              return JSON.stringify({
                blur: shape("blur"),
                find: shape("find"),
                stop: shape("stop"),
                print: shape("print"),
                open: shape("open"),
                bareBlurType: typeof blur,
                bareFindType: typeof find,
                blurResult: String(window.blur()),
                findResult: window.find("needle"),
                bareFindResult: find("needle")
              });
            })()
            "#,
        )
        .expect("window blur/find probe should evaluate");

    assert_eq!(
        result,
        r#"{"blur":"function:blur:0:true:true:true:true","find":"function:find:0:true:true:true:true","stop":"function:stop:0:true:true:true:true","print":"function:print:0:true:true:true:true","open":"function:open:0:true:true:true:true","bareBlurType":"function","bareFindType":"function","blurResult":"undefined","findResult":false,"bareFindResult":false}"#
    );
}
#[test]
fn window_find_selects_rendered_text_with_native_boundaries() {
    let mut vm = new_storage_test_vm("https://find.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const html = document.documentElement ?? document.appendChild(document.createElement("html"));
              const body = document.body ?? html.appendChild(document.createElement("body"));
              body.innerHTML = '<p><span id="first">🙂Ne</span><b>Ed</b><span id="firstEnd">Le </span>'
                + '<span>needlessly </span><i inert>needle</i><span hidden>needle</span>'
                + '<span id="last"> needle</span></p>'
                + '<p>Left<span>   </span><span id="right">right</span></p>'
                + '<section id="hidden" hidden="until-found"><span id="revealed">uncovered</span></section>'
                + '<details id="details"><summary>Summary</summary><span id="folded">folded</span></details>';
              const selection = getSelection();
              const point = (node, offset) => [node.parentElement.id, offset];
              const findAt = (...args) => find(...args)
                ? [point(selection.anchorNode, selection.anchorOffset), point(selection.focusNode, selection.focusOffset)]
                : false;
              const text = "needle";
              const matches = [
                findAt(text, false, false, false, true),
                findAt(text, false, false, false, true),
                findAt(text, false, false, false, true),
                findAt(text, false, false, true, true),
                findAt(text, false, true, false, true),
              ];
              selection.collapse(body, body.childNodes.length);
              matches.push(findAt(text, false, true, false, true));
              selection.removeAllRanges();
              matches.push(findAt(text, true, false, false, true));
              selection.removeAllRanges();
              const phrase = findAt("left right");
              let beforematch = 0;
              const hidden = document.getElementById("hidden");
              hidden.addEventListener("beforematch", () => beforematch++);
              const revealed = findAt("uncovered");
              const opened = findAt("folded");
              const frame = body.appendChild(document.createElement("iframe"));
              const child = frame.contentWindow;
              child.document.body.textContent = "child match";
              const borrowed = find.call(child, "child match");
              const childMatch = child.getSelection().toString();
              const retired = find.call(child, { toString() {
                frame.remove();
                return "child match";
              }});
              return JSON.stringify({
                matches, phrase, revealed, opened, beforematch,
                hidden: hidden.hasAttribute("hidden"), detailsOpen: document.getElementById("details").open,
                borrowed, childMatch, retired
              });
            })()
            "#,
        )
        .expect("native Window.find probe should evaluate");

    assert_eq!(
        result,
        r#"{"matches":[[["first",2],["firstEnd",2]],[["last",1],["last",7]],false,[["first",2],["firstEnd",2]],false,[["last",1],["last",7]],[["last",1],["last",7]]],"phrase":[["",0],["right",5]],"revealed":[["revealed",0],["revealed",9]],"opened":[["folded",0],["folded",6]],"beforematch":1,"hidden":false,"detailsOpen":true,"borrowed":true,"childMatch":"child match","retired":false}"#,
    );
}

#[test]
fn window_find_opens_only_details_containing_a_match_outside_the_summary() {
    let mut vm = new_parsed_test_vm(
        "https://find.test/",
        r#"<!doctype html>
        <details id="other"><summary>Heading</summary><span hidden>target</span></details>
        <details id="outer"><summary>Outer</summary>
          <details id="inner"><summary>Inner</summary>target</details>
        </details>"#,
    );
    let result = vm
        .eval(
            r#"
            (() => {
              const details = Array.from(document.querySelectorAll("details"));
              const opened = () => details.filter(d => d.open).map(d => d.id);
              return JSON.stringify([find("Heading"), opened(), find("target"), opened(),
                                     getSelection().anchorNode.parentElement.id]);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, r#"[true,[],true,["outer","inner"],"inner"]"#);
}

#[test]
fn window_dialog_and_open_arguments_use_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const probe = (callback) => {
                try {
                  const value = callback();
                  return value === null ? "null" : String(value);
                } catch (error) {
                  return error && error.name;
                }
              };
              return [
                probe(() => alert(undefined)),
                probe(() => alert(Symbol("message"))),
                probe(() => confirm()),
                probe(() => confirm({
                  toString() {
                    throw new RangeError("confirm");
                  }
                })),
                probe(() => prompt(undefined, undefined)),
                probe(() => prompt("message", Symbol("default"))),
                probe(() => open()),
                probe(() => open(Symbol("url"))),
                probe(() => open("/popup", Symbol("target"))),
                probe(() => open("/popup", "_blank", {
                  toString() {
                    throw new RangeError("features");
                  }
                }))
              ].join("|");
            })()
            "#,
        )
        .expect("window dialog/open WebIDL argument probe should evaluate");

    assert_eq!(
        result,
        "undefined|TypeError|false|RangeError|null|TypeError|[object Window]|TypeError|TypeError|RangeError"
    );
}

#[test]
fn window_interface_registration_preserves_public_order_and_alias_identity() {
    let mut vm = new_storage_test_vm("https://window-interface-order.test/");
    let result = vm
        .eval(
            r#"(() => {
              const names = Object.getOwnPropertyNames(window);
              const html = ['HTMLVideoElement', 'HTMLUnknownElement', 'HTMLUListElement',
                'HTMLTableElement', 'HTMLElement', 'HTMLAudioElement', 'HTMLAnchorElement'];
              const positions = html.map(name => names.indexOf(name));
              const windowPosition = names.indexOf('Window');
              const windowProperty = Object.getOwnPropertyDescriptor(window, 'Window');
              return [
                positions.every((index, i) => index >= 0 && (i === 0 || index > positions[i - 1])),
                names.indexOf('WritableStream') >= 0 && names.indexOf('WritableStream') < windowPosition &&
                  windowPosition < names.indexOf('WheelEvent'),
                windowProperty.value === Window && windowProperty.writable &&
                  windowProperty.configurable && !windowProperty.enumerable &&
                  Window.prototype === Object.getPrototypeOf(window) && window instanceof Window,
                !('clearImmediate' in window),
                Object.getOwnPropertyNames(Navigator.prototype).slice(0, 5).join(','),
                WebKitMutationObserver === MutationObserver,
                webkitRTCPeerConnection === RTCPeerConnection,
                names.join('|') === Object.getOwnPropertyNames(window).join('|')
              ].join(';');
            })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "true;true;true;true;vendorSub,productSub,vendor,maxTouchPoints,userActivation;true;true;true"
    );
}

/// Web Share as on desktop Chrome: present only in secure contexts;
/// `canShare` runs "validate share data"; `share` without a user gesture
/// rejects with a "NotAllowedError" DOMException.
#[test]
fn navigator_web_share_validates_data_and_requires_activation() {
    let mut vm = new_storage_test_vm("https://share.test/page");
    vm.exec(
        r#"
        (() => {
          const can = [
            navigator.canShare(),
            navigator.canShare({}),
            navigator.canShare({ title: "t" }),
            navigator.canShare({ url: "/relative" }),
            navigator.canShare({ url: "file:///etc/passwd" }),
            navigator.canShare({ url: "ws://share.test/" }),
            navigator.canShare({ url: "http://[" }),
            navigator.canShare({ files: [] }),
            navigator.canShare({ text: "t", files: [] }),
          ];
          return navigator.share({ title: "t" }).then(
            () => "resolved",
            (error) => `${error instanceof DOMException}:${error.name}`
          ).then((share) => {
            globalThis.__shareProbe = JSON.stringify({
              can,
              share,
              lengths: [navigator.share.length, navigator.canShare.length],
            });
          });
        })()
        "#,
        None,
    )
    .expect("share probe should schedule");
    let result = vm
        .eval("String(globalThis.__shareProbe)")
        .expect("share probe should evaluate");
    assert_eq!(
        result,
        r#"{"can":[false,false,true,true,false,false,false,false,true],"share":"true:NotAllowedError","lengths":[0,0]}"#
    );

    let mut insecure = new_storage_test_vm("http://share.test/page");
    let exposed = insecure
        .eval("JSON.stringify(['share' in navigator, 'canShare' in navigator, typeof navigator.getUserMedia])")
        .expect("insecure probe should evaluate");
    assert_eq!(exposed, r#"[false,false,"function"]"#);
}
