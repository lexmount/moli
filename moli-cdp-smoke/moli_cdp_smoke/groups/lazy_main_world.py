"""Raw CDP activation contracts; the same cases run against Chromium.

Do not enable Runtime or use Playwright to set up the scriptless document:
those operations themselves demand a Window realm.
"""
from __future__ import annotations

import asyncio
from dataclasses import dataclass, field
from html import escape
from typing import Any
from urllib.parse import quote

from ..assertions import SmokeError, assert_equal, record
from ..raw_cdp import RawCdpClient, connect_raw_cdp


@dataclass
class _Wire:
    client: RawCdpClient
    messages: list[dict[str, Any]] = field(default_factory=list)

    async def call(self, method: str, params: dict[str, Any] | None = None,
                   session: str | None = None) -> dict[str, Any]:
        request = await self.client.send(method, params, session_id=session)
        response, messages = await self.client.recv_until_id(request)
        self.messages.extend(messages)
        result = response.get("result")
        if "error" in response or not isinstance(result, dict):
            raise SmokeError(f"{method}: expected a CDP result object: {response!r}")
        if "exceptionDetails" in result:
            raise SmokeError(f"{method}: {result}")
        return result

    async def load(self, session: str, html: str) -> str:
        return await self.load_url(session, "data:text/html," + quote(html))

    async def load_url(self, session: str, url: str) -> str:
        await self.call("Page.setLifecycleEventsEnabled", {"enabled": True}, session)
        first = len(self.messages)
        navigation = await self.call("Page.navigate", {"url": url}, session)
        if navigation.get("errorText") or not navigation.get("loaderId"):
            raise SmokeError(f"navigation failed: {navigation}")
        async with asyncio.timeout(15):
            while not any(
                m.get("sessionId") == session and m.get("method") == "Page.lifecycleEvent"
                and m.get("params", {}).get("name") == "load"
                and m["params"].get("frameId") == navigation["frameId"]
                and m["params"].get("loaderId") == navigation["loaderId"]
                for m in self.messages[first:]
            ):
                self.messages.append(await self.client.recv())
        return navigation["frameId"]

    async def evaluate(self, session: str, expression: str, **params: Any) -> Any:
        result = await self.call("Runtime.evaluate", {
            "expression": expression, "returnByValue": True, **params,
        }, session)
        return result.get("result", {}).get("value")


def _native_event_fixture(activation: str, html: str) -> str:
    if activation in ("native-click", "getter-click"):
        source = "globalThis.inlineHits=(globalThis.inlineHits||0)+1;globalThis.inlineThis=this===event.currentTarget;globalThis.inlineTrusted=event.isTrusted"
        html = html.replace("<p id=", f'<p onclick="{escape(source, quote=True)}" id=')
        if activation == "getter-click":
            html += "<script>globalThis.getterCalls=0;Object.defineProperty(document.querySelector('#target'),'onclick',{get(){getterCalls++;return null}})</script>"
    elif activation == "getter-load":
        html = html.replace("<p id=", '<body onload="globalThis.inlineHits=(globalThis.inlineHits||0)+1"><p id=')
        html += "<script>globalThis.getterCalls=0;Object.defineProperty(document.body,'onload',{get(){getterCalls++;return null}})</script>"
    elif activation == "inline-pageshow":
        load = "globalThis.inlineHits=(globalThis.inlineHits||0)+1;globalThis.loadCorrect=this===window&&event.target===document&&event.currentTarget===window;globalThis.loadTiming=performance.getEntriesByType('navigation')[0];globalThis.timeAtLoad=performance.timeOrigin;globalThis.loadStarted=loadTiming.loadEventStart>0&&loadTiming.loadEventEnd===0;Promise.resolve().then(()=>globalThis.endAtMicrotask=loadTiming.loadEventEnd===0)"
        pageshow = "globalThis.pageshowHits=(globalThis.pageshowHits||0)+1;globalThis.pageshowCorrect=this===window&&event instanceof PageTransitionEvent&&!event.persisted;globalThis.loadEnded=loadTiming.loadEventEnd>0&&timeAtLoad===performance.timeOrigin"
        html = html.replace("<p id=", f'<body onload="{escape(load, quote=True)}" onpageshow="{escape(pageshow, quote=True)}"><p id=')
    elif activation == "cached-timing":
        html += """<script>
        globalThis.timingChecks=[];
        globalThis.timingOrder=[];
        globalThis.cachedNavigation=performance.getEntriesByType('navigation')[0];
        globalThis.cachedLegacy=performance.timing;
        addEventListener('DOMContentLoaded',()=>{
          timingOrder.push('dcl');
          timingChecks.push(cachedNavigation.domContentLoadedEventStart>0,
                            cachedNavigation.domContentLoadedEventEnd===0,
                            cachedLegacy.domContentLoadedEventStart>0);
        });
        addEventListener('load',()=>{
          timingOrder.push('load');
          timingChecks.push(cachedNavigation.domContentLoadedEventEnd>0,
                            cachedNavigation.loadEventStart>0,cachedNavigation.loadEventEnd===0,
                            cachedLegacy.loadEventEnd===0);
          Promise.resolve().then(()=>timingChecks.push(cachedNavigation.loadEventEnd===0));
        });
        addEventListener('pageshow',()=>{
          timingOrder.push('pageshow');
          timingChecks.push(cachedNavigation.loadEventEnd>0,cachedLegacy.loadEventEnd>0);
        });
        </script>"""
    elif activation == "deferred-invalid-handler":
        html = html.replace("<p id=", '<p onclick="function (" id=')
    elif activation in ("native-details", "details-activation"):
        final_state = "closed" if activation == "details-activation" else "open"
        source = f"globalThis.toggleHits=(globalThis.toggleHits||0)+1;globalThis.toggleCorrect=this===event.currentTarget&&event.oldState==='closed'&&event.newState==='{final_state}'&&event instanceof ToggleEvent&&!event.bubbles"
        html += f'<details open ontoggle="{escape(source, quote=True)}"><summary>Native details</summary>Content</details>'
        if activation == "details-activation":
            html += "<script>document.querySelector('details').open=false</script>"
    elif activation in ("named-details-native", "named-details-scripted",
                        "empty-name-details", "whitespace-name-details"):
        name = "" if activation == "empty-name-details" else " " if activation == "whitespace-name-details" else "group"
        if activation == "named-details-scripted":
            html += "<script>void 0</script>"
        html += (f'<details id="a" name="{name}" open><summary>A</summary>A content</details>'
                 f'<details id="b" name="{name}" open><summary>B</summary>B content</details>')
    return html


async def _click_native_node(wire: _Wire, session: str, node: int) -> None:
    box = (await wire.call("DOM.getBoxModel", {"nodeId": node}, session))["model"]["border"]
    x, y = (box[0] + box[4]) / 2, (box[1] + box[5]) / 2
    for kind in ("mouseMoved", "mousePressed", "mouseReleased"):
        await wire.call("Input.dispatchMouseEvent", {
            "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1,
        }, session)


async def _check_handler_attribute_mutations(endpoint: str,
                                            results: list[dict[str, Any]]) -> None:
    for tag, event_types in (("body", ("load", "pageshow", "messageerror", "focus")),
                             ("frameset", ("load", "pageshow"))):
        for event_type in event_types:
            client = await connect_raw_cdp(endpoint)
            wire = _Wire(client)
            context = None
            try:
                context = (await wire.call("Target.createBrowserContext"))["browserContextId"]
                target = (await wire.call("Target.createTarget", {
                    "url": "about:blank", "browserContextId": context,
                }))["targetId"]
                session = (await wire.call("Target.attachToTarget", {
                    "targetId": target, "flatten": True,
                }))["sessionId"]
                await wire.call("Page.enable", session=session)
                await wire.load(session, f'<!doctype html><{tag} on{event_type}="globalThis.hits=(globalThis.hits||0)+1"></{tag}>')
                observed = await wire.evaluate(session, """(type => {
                  const element=document.body, attribute='on'+type, counts=[];
                  const dispatch=()=>{
                    if (type==='focus' && element[attribute]!==window[attribute])
                      throw new Error('body and Window must expose the same handler');
                    const event=type==='pageshow' ? new PageTransitionEvent(type) : new Event(type);
                    window.dispatchEvent(event); counts.push(hits);
                  };
                  globalThis.hits=0;
                  dispatch();
                  element.setAttribute(attribute, 'hits+=10'); dispatch();
                  element.getAttributeNode(attribute).value='hits+=100'; dispatch();
                  element.removeAttributeNode(element.getAttributeNode(attribute)); dispatch();
                  element.setAttribute(attribute, 'hits+=1000'); dispatch();
                  element.removeAttribute(attribute); dispatch();
                  window[attribute]=()=>{hits+=10000};
                  element.removeAttribute(attribute); dispatch();
                  window[attribute]=null; dispatch();
                  element.setAttribute(attribute, 'hits+=100000'); dispatch();
                  element.setAttributeNS(null, attribute, 'hits+=1000000'); dispatch();
                  element.removeAttributeNS(null, attribute); dispatch();
                  return counts;
                })(""" + repr(event_type) + ")")
                assert_equal(observed, [1, 11, 111, 111, 1111, 1111, 11111, 11111,
                                        111111, 1111111, 1111111],
                             f"{tag} {event_type} mutations update the same Window handler target")
                record(results, f"handler_attribute_mutations_{tag}_{event_type}", {"counts": observed})
            finally:
                if context is not None:
                    await wire.call("Target.disposeBrowserContext", {"browserContextId": context})
                await client.websocket.close()


async def _check_retained_window_timing(endpoint: str, fixture: str,
                                        results: list[dict[str, Any]]) -> None:
    client = await connect_raw_cdp(endpoint)
    wire = _Wire(client)
    context = None
    try:
        context = (await wire.call("Target.createBrowserContext"))["browserContextId"]
        target = (await wire.call("Target.createTarget", {
            "url": "about:blank", "browserContextId": context,
        }))["targetId"]
        session = (await wire.call("Target.attachToTarget", {
            "targetId": target, "flatten": True,
        }))["sessionId"]
        await wire.call("Page.enable", session=session)
        await wire.load_url(session, fixture + "/plain")
        timing = await wire.evaluate(session, """new Promise(resolve => {
          const popup=open('/retained-window-timing');
          const array=popup.Array, perf=popup.performance, legacy=perf.timing, origin=perf.timeOrigin;
          perf.mark('before-navigation');
          popup.onload=()=>{
            const navigation=popup.performance.getEntriesByType('navigation')[0];
            resolve({now:popup.performance.now(), loadStart:navigation.loadEventStart,
              legacyLoadStart:popup.performance.timing.loadEventStart, origin,
              loadEnd:navigation.loadEventEnd, sameRealm:popup.Array===array,
              samePerformance:popup.performance===perf, sameTiming:popup.performance.timing===legacy,
              sameOrigin:popup.performance.timeOrigin===origin,
              keptMark:popup.performance.getEntriesByName('before-navigation').length===1});
            popup.close();
          };
        })""", awaitPromise=True, userGesture=True)
        for identity in ("sameRealm", "samePerformance", "sameTiming", "sameOrigin", "keptMark"):
            assert_equal(timing[identity], True, f"retained Window {identity}")
        # The fixture holds the response for 400ms. Use a lower bound rather
        # than equating separate clock reads or imposing a scheduling deadline.
        if not (timing["loadStart"] >= 300
                and timing["legacyLoadStart"] - timing["origin"] >= 299
                and timing["now"] + 1 >= timing["loadStart"]):
            raise SmokeError(f"lifecycle timestamps lost the retained Window clock: {timing}")
        assert_equal(timing["loadEnd"], 0, "the new Document load has not ended in its handler")
        record(results, "retained_window_performance_clock", timing)
    finally:
        if context is not None:
            await wire.call("Target.disposeBrowserContext", {"browserContextId": context})
        await client.websocket.close()


async def _check_preload_worlds(wire: _Wire, session: str, fixture: str,
                                results: list[dict[str, Any]]) -> None:
    await wire.call("Page.addScriptToEvaluateOnNewDocument", {
        "source": "globalThis.__defaultPreload = location.pathname",
    }, session)
    await wire.call("Page.addScriptToEvaluateOnNewDocument", {
        "worldName": "", "source": "globalThis.__emptyPreload = location.pathname",
    }, session)
    before = await wire.evaluate(session, "[typeof __defaultPreload, typeof __emptyPreload]")
    assert_equal(before, ["undefined", "undefined"], "preloads leave the current document alone")

    await wire.load_url(session, f"{fixture}/iframe")
    markers = await wire.evaluate(session, """[__defaultPreload, __emptyPreload,
        frames[0].__defaultPreload, frames[0].__emptyPreload]""")
    assert_equal(markers, ["/iframe", "/iframe", "/child", "/child"], "default world preloads")

    tree = (await wire.call("Page.getFrameTree", session=session))["frameTree"]
    child, = tree["childFrames"]
    counts = {}
    for path, frame in (("/iframe", tree), ("/child", child)):
        frame_id = frame["frame"]["id"]
        contexts = set()
        for options in ({}, {}, {"worldName": ""}, {"worldName": ""}):
            world = await wire.call("Page.createIsolatedWorld", {"frameId": frame_id, **options}, session)
            context_id = world["executionContextId"]
            contexts.add(context_id)
            # Check both global identity and per-world DOM wrapper identity.
            observed = await wire.evaluate(session, """(() => {
                const before = [location.pathname, typeof __defaultPreload, typeof __emptyPreload,
                                typeof globalThis.expando, typeof document.body.expando];
                globalThis.expando = document.body.expando = 1;
                return before;
            })()""", contextId=context_id)
            assert_equal(observed, [path] + ["undefined"] * 4,
                         f"{path} anonymous world {len(contexts)} with {options}")
        counts[path] = len(contexts)
        named = {"frameId": frame_id, "worldName": "preload-control"}
        first = await wire.call("Page.createIsolatedWorld", named, session)
        second = await wire.call("Page.createIsolatedWorld", named, session)
        assert_equal(second["executionContextId"], first["executionContextId"], f"{path} named world reuse")
    assert_equal(counts, {"/iframe": 4, "/child": 4}, "distinct anonymous contexts per frame")
    record(results, "default_preloads_and_anonymous_worlds",
           {"preloads": markers, "anonymousContexts": counts})


async def run_lazy_main_world_group(endpoint: str, fixture: str,
                                    results: list[dict[str, Any]]) -> None:
    for activation in ("evaluate", "runtime-enable", "isolated-world", "preload", "preload-worlds",
                       "deferred-script", "inline-load", "native-io", "navigate-close",
                       "native-click", "getter-click", "getter-load", "inline-pageshow",
                       "cached-timing", "deferred-invalid-handler", "native-details",
                       "isolated-listener", "details-activation",
                       "named-details-native", "named-details-scripted",
                       "empty-name-details", "whitespace-name-details"):
        client = await connect_raw_cdp(endpoint)
        wire = _Wire(client)
        context = None
        try:
            context = (await wire.call("Target.createBrowserContext"))["browserContextId"]
            target = (await wire.call("Target.createTarget", {
                "url": "about:blank", "browserContextId": context,
            }))["targetId"]
            session = (await wire.call("Target.attachToTarget", {
                "targetId": target, "flatten": True,
            }))["sessionId"]
            await wire.call("Page.enable", session=session)
            if activation == "preload-worlds":
                await _check_preload_worlds(wire, session, fixture, results)
                continue
            html = "<!doctype html><title>Lazy activation</title><style>p{color:blue}</style><p id='target'>Native content</p>"
            if activation == "preload":
                await wire.call("Page.addScriptToEvaluateOnNewDocument", {
                    "source": "globalThis.activationCount = (globalThis.activationCount || 0) + 1",
                }, session)
            elif activation == "deferred-script":
                html += "<script defer src='data:text/javascript,globalThis.activationCount=1'></script>"
            elif activation == "inline-load":
                html = html.replace("<p id=", "<body onload='globalThis.activationCount=1'><p id=")
            html = _native_event_fixture(activation, html)
            frame = await wire.load(session, html)
            # DOM and Page queries must work before any explicit script request.
            root = (await wire.call("DOM.getDocument", {"depth": 1}, session))["root"]["nodeId"]
            node = (await wire.call("DOM.querySelector", {"nodeId": root, "selector": "#target"}, session))["nodeId"]
            outer = (await wire.call("DOM.getOuterHTML", {"nodeId": node}, session))["outerHTML"]
            if "Native content" not in outer:
                raise SmokeError(f"native DOM query returned {outer!r}")
            details_expected = None
            if activation in ("named-details-native", "named-details-scripted",
                              "empty-name-details", "whitespace-name-details"):
                details_expected = [True, activation == "empty-name-details"]
                native_open = []
                for selector in ("#a", "#b"):
                    details_node = (await wire.call("DOM.querySelector", {
                        "nodeId": root, "selector": selector,
                    }, session))["nodeId"]
                    attributes = (await wire.call("DOM.getAttributes", {
                        "nodeId": details_node,
                    }, session))["attributes"]
                    native_open.append("open" in attributes[::2])
                assert_equal(native_open, details_expected,
                             "parser details exclusivity is visible before Runtime activation")
            if activation in ("native-click", "getter-click"):
                await _click_native_node(wire, session, node)
            if activation == "native-io":
                await wire.call("Emulation.setTouchEmulationEnabled", {
                    "enabled": True, "maxTouchPoints": 7,
                }, session)
                await wire.call("Emulation.setEmulatedMedia", {
                    "media": "print",
                    "features": [{"name": "prefers-color-scheme", "value": "dark"}],
                }, session)
                await wire.call("Performance.enable", session=session)
                metrics = {m["name"]: m["value"] for m in
                           (await wire.call("Performance.getMetrics", session=session))["metrics"]}
                if metrics.get("Documents", 0) < 1 or metrics.get("Nodes", 0) < 4:
                    raise SmokeError(f"native Document metrics disappeared before Runtime: {metrics}")
                await wire.call("Emulation.setScriptExecutionDisabled", {"value": True}, session)
                await wire.call("Emulation.setScriptExecutionDisabled", {"value": False}, session)
                assert_equal(await wire.call("Runtime.terminateExecution", session=session), {},
                             "terminating a scriptless idle page completes")
            if activation == "navigate-close":
                await wire.load(session, html.replace("Native content", "Replacement"))
                assert_equal((await wire.call("Target.closeTarget", {"targetId": target}))["success"], True,
                             "scriptless target closes after navigation")
            else:
                if activation == "runtime-enable":
                    await wire.call("Runtime.enable", session=session)
                elif activation == "isolated-world":
                    world = await wire.call("Page.createIsolatedWorld", {
                        "frameId": frame, "worldName": "lazy-activation-world",
                    }, session)
                    assert_equal(await wire.evaluate(session, "globalThis.isolatedMarker = 7; document.title",
                                                     contextId=world["executionContextId"]), "Lazy activation",
                                 "isolated world can read the current native Document")
                    assert_equal(await wire.evaluate(session, "typeof isolatedMarker"), "undefined",
                                 "main and isolated globals remain separate")
                observed = await wire.evaluate(session, "({title:document.title, state:document.readyState, text:document.querySelector('#target').textContent, color:getComputedStyle(document.querySelector('#target')).color})")
                assert_equal(observed, {"title": "Lazy activation", "state": "complete",
                                        "text": "Native content", "color": "rgb(0, 0, 255)"},
                             "first main-world evaluation sees completed native Document")
                if details_expected is not None:
                    assert_equal(await wire.evaluate(session, "[document.querySelector('#a').open, document.querySelector('#b').open]"),
                                 details_expected,
                                 "first evaluation preserves the parser's details group state")
                if activation == "native-io":
                    assert_equal(await wire.evaluate(session, "({touch:navigator.maxTouchPoints, print:matchMedia('print').matches, dark:matchMedia('(prefers-color-scheme: dark)').matches})"),
                                 {"touch": 7, "print": True, "dark": True},
                                 "native emulation survives the first main-world activation")
                if activation in ("native-click", "getter-click"):
                    assert_equal(await wire.evaluate(session, "({hits:inlineHits, receiver:inlineThis, trusted:inlineTrusted})"),
                                 {"hits": 1, "receiver": True, "trusted": True},
                                 "native input invokes the inline listener in its own realm")
                if activation in ("getter-click", "getter-load"):
                    assert_equal(await wire.evaluate(session, "({hits:inlineHits,getters:getterCalls})"),
                                 {"hits": 1, "getters": 0},
                                 "native dispatch does not read overridden handler getters")
                if activation == "inline-pageshow":
                    assert_equal(await wire.evaluate(session, "({load:inlineHits,pageshow:pageshowHits,loadCorrect,loadStarted,endAtMicrotask,pageshowCorrect,loadEnded})"),
                                 {"load": 1, "pageshow": 1, "loadCorrect": True, "loadStarted": True,
                                  "endAtMicrotask": True, "pageshowCorrect": True, "loadEnded": True},
                                 "late inline activation preserves native timing and event identity")
                if activation == "cached-timing":
                    assert_equal(await wire.evaluate(session, "({order:timingOrder,checks:timingChecks.length,valid:timingChecks.every(Boolean),same:cachedNavigation===performance.getEntriesByType('navigation')[0]&&cachedLegacy===performance.timing})"),
                                 {"order": ["dcl", "load", "pageshow"], "checks": 10, "valid": True, "same": True},
                                 "cached timing projections update at the lifecycle boundary")
                if activation == "deferred-invalid-handler":
                    assert_equal(await wire.evaluate(session, "(()=>{globalThis.handlerErrors=0;addEventListener('error',e=>{handlerErrors++;e.preventDefault()});const target=document.querySelector('#target');const first=target.onclick;const second=target.onclick;return {errors:handlerErrors,first:first===null,second:second===null}})()"),
                                 {"errors": 1, "first": True, "second": True},
                                 "unobserved malformed inline source compiles only when requested")
                if activation in ("native-details", "details-activation"):
                    assert_equal(await wire.evaluate(session, "new Promise(resolve=>{const done=()=>resolve({hits:toggleHits,correct:toggleCorrect});if(globalThis.toggleHits)done();else document.querySelector('details').addEventListener('toggle',done,{once:true})})", awaitPromise=True),
                                 {"hits": 1, "correct": True},
                                 "native parser toggle tasks preserve their initial transition")
                if activation == "isolated-listener":
                    world = await wire.call("Page.createIsolatedWorld", {
                        "frameId": frame, "worldName": "native-event-listener",
                    }, session)
                    await wire.evaluate(session, "globalThis.listenerRealm='isolated';document.querySelector('#target').addEventListener('click',function(e){this.setAttribute('data-realm',listenerRealm);this.setAttribute('data-native-event',String(e instanceof Event))},{once:true});true", contextId=world["executionContextId"])
                    await _click_native_node(wire, session, node)
                    assert_equal(await wire.evaluate(session, "({realm:document.querySelector('#target').getAttribute('data-realm'),event:document.querySelector('#target').getAttribute('data-native-event'),main:typeof listenerRealm})"),
                                 {"realm": "isolated", "event": "true", "main": "undefined"},
                                 "native callback IDs retain the listener's exact realm")
                if activation in ("preload", "deferred-script", "inline-load"):
                    assert_equal(await wire.evaluate(session, "activationCount"), 1,
                                 "initial script runs exactly once")
                if activation in ("evaluate", "runtime-enable"):
                    await wire.call("Runtime.enable", session=session)
                    contexts = [m["params"]["context"] for m in wire.messages
                                if m.get("sessionId") == session and m.get("method") == "Runtime.executionContextCreated"]
                    defaults = [c for c in contexts if c.get("auxData", {}).get("isDefault")]
                    assert_equal(len(defaults), 1, "main execution context is published once")
                    assert_equal(await wire.evaluate(session, "new Promise((resolve, reject) => { const s=document.createElement('script'); s.src='data:text/javascript,globalThis.delayedMarker=9'; s.onload=()=>resolve(delayedMarker); s.onerror=reject; document.body.append(s); })", awaitPromise=True),
                                 9, "late external script executes in the same initialized main world")
            record(results, f"lazy_main_world_{activation}", {"nativeDomBeforeRuntime": True})
        finally:
            if context is not None:
                await wire.call("Target.disposeBrowserContext", {"browserContextId": context})
            await client.websocket.close()

    await _check_handler_attribute_mutations(endpoint, results)
    await _check_retained_window_timing(endpoint, fixture, results)
