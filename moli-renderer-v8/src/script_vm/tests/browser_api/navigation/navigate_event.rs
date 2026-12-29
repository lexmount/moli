use super::*;

#[tokio::test]
async fn automatic_focus_fixup_preserves_navigation_reset_and_author_focus() {
    for (change, before, on_blur, expected) in [
        ("a.disabled=true", "", "", "b"),
        ("group.disabled=true", "", "", "b"),
        ("a.hidden=true", "", "", "b"),
        ("group.inert=true", "", "", "b"),
        ("a.disabled=true", "", "c.focus()", "c"),
        ("a.disabled=true", "", "c.focus();c.blur()", "BODY"),
        ("a.disabled=true", "c.focus()", "", "c"),
    ] {
        let loader = static_http_loader([]);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://navigation-focus-fixup.test/",
            &loader,
        );
        vm.eval(r#"
          const root=document.documentElement||document.appendChild(document.createElement('html'));
          const body=document.body||root.appendChild(document.createElement('body'));
          body.innerHTML='<fieldset id=group><button id=a autofocus></button></fieldset><button id=b autofocus></button><button id=c></button>';
          const a=document.getElementById('a'),b=document.getElementById('b'),c=document.getElementById('c'),group=document.getElementById('group');
          a.focus();
          globalThis.fixupSetupReady=false;
          requestAnimationFrame(()=>requestAnimationFrame(()=>{fixupSetupReady=true}));
        "#).unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(fixupSetupReady)",
            "true",
            "consume ordinary autofocus while author focus is retained",
        )
        .await;
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), "a");
        vm.eval(&format!(r##"
          let release;
          const held=new Promise(resolve=>{{release=resolve}});
          navigation.addEventListener('navigate',event=>event.intercept({{handler:()=>held}}),{{once:true}});
          globalThis.fixupNavigationDone=false;
          globalThis.fixupNavigationResult='pending';
          globalThis.fixupBlurCount=0;
          navigation.navigate('#next').finished.then(()=>{{
            fixupNavigationResult=document.activeElement.id||document.activeElement.tagName;
            fixupNavigationDone=true;
          }});
          a.addEventListener('blur',()=>{{
            fixupBlurCount++;
            {on_blur};
            setTimeout(release,0);
          }},{{once:true}});
          {before};
          {change};
        "##)).unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(fixupNavigationDone)",
            "true",
            "finish the intercepted navigation after focus fixup and its blur handlers",
        )
        .await;
        assert_eq!(vm.eval("String(fixupBlurCount)").unwrap(), "1");
        assert_eq!(
            vm.eval("fixupNavigationResult").unwrap(),
            expected,
            "change={change}; before={before}; on_blur={on_blur}",
        );
    }
}

#[tokio::test]
async fn focused_element_removal_allows_navigation_reset_until_author_focus_changes() {
    for (change, before, after, blur_count, expected) in [
        ("a.remove()", "", "", "0", "b"),
        ("group.remove()", "", "", "0", "b"),
        ("a.remove()", "", "c.focus()", "0", "c"),
        ("a.remove()", "", "c.focus();c.blur()", "0", "BODY"),
        ("a.remove()", "c.focus()", "", "1", "c"),
        ("c.remove()", "c.focus()", "", "1", "BODY"),
    ] {
        let loader = static_http_loader([]);
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://navigation-focus-fixup.test/",
            &loader,
        );
        vm.eval(r#"
          const root=document.documentElement||document.appendChild(document.createElement('html'));
          const body=document.body||root.appendChild(document.createElement('body'));
          body.innerHTML='<fieldset id=group><button id=a autofocus></button></fieldset><button id=b autofocus></button><button id=c></button>';
          const a=document.getElementById('a'),b=document.getElementById('b'),c=document.getElementById('c'),group=document.getElementById('group');
          a.focus();
          globalThis.fixupSetupReady=false;
          requestAnimationFrame(()=>requestAnimationFrame(()=>{fixupSetupReady=true}));
        "#).unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(fixupSetupReady)",
            "true",
            "consume ordinary autofocus while author focus is retained",
        )
        .await;
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), "a");
        vm.eval(&format!(r##"
          let release;
          const held=new Promise(resolve=>{{release=resolve}});
          navigation.addEventListener('navigate',event=>event.intercept({{handler:()=>held}}),{{once:true}});
          globalThis.fixupNavigationDone=false;
          globalThis.fixupNavigationResult='pending';
          globalThis.fixupBlurCount=0;
          navigation.navigate('#next').finished.then(()=>{{
            fixupNavigationResult=document.activeElement.id||document.activeElement.tagName;
            fixupNavigationDone=true;
          }});
          a.addEventListener('blur',()=>{{
            fixupBlurCount++;
          }},{{once:true}});
          {before};
          {change};
          {after};
          setTimeout(release,0);
        "##)).unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(fixupNavigationDone)",
            "true",
            &format!("finish intercepted navigation after {change} with before={before} and after={after}"),
        )
        .await;
        assert_eq!(
            vm.eval("String(fixupBlurCount)").unwrap(),
            blur_count,
            "{change}"
        );
        assert_eq!(
            vm.eval("fixupNavigationResult").unwrap(),
            expected,
            "change={change}, before={before}, after={after}",
        );
    }
}

#[tokio::test]
async fn removal_reenables_navigation_focus_reset_until_another_focus_change() {
    for (action, expected) in [
        ("a.remove()", "autofocus"),
        ("destination.append(a)", "autofocus"),
        ("b.focus(); b.remove()", ""),
        ("b.focus(); a.remove()", "b"),
        ("b.focus(); b.remove(); c.focus()", "c"),
        ("destination.moveBefore(a, null)", "autofocus"),
        ("b.focus(); destination.moveBefore(b, null)", "b"),
    ] {
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_test_vm_with_loader("https://navigation-focus-removal.test/", &loader);
        let script = r##"
          const root = document.documentElement || document.appendChild(document.createElement('html'));
          const body = document.body || root.appendChild(document.createElement('body'));
          body.innerHTML = '<button id=a></button><button id=b></button><button id=c></button><button id=autofocus autofocus></button><div id=destination></div>';
          const a = document.getElementById('a'), b = document.getElementById('b');
          const c = document.getElementById('c'), destination = document.getElementById('destination');
          a.focus();
          let release;
          const held = new Promise(resolve => { release = resolve; });
          navigation.addEventListener('navigate', event => event.intercept({handler: () => held}), {once: true});
          globalThis.focusResetResult = 'pending';
          navigation.navigate('#next').finished.then(() => { focusResetResult = document.activeElement.id; });
          /*ACTION*/;
          setTimeout(release, 0);
        "##.replace("/*ACTION*/", action);
        vm.eval(&script).expect("navigation focus removal setup");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .expect("navigation focus removal settlement");
        assert_eq!(vm.eval("focusResetResult").unwrap(), expected, "{action}");
    }
}

#[test]
fn same_document_navigation_fires_navigate_event_before_mutation() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const seen = {};
              let capturedDestination = null;
              const controllerSignal = Object.getOwnPropertyDescriptor(AbortController.prototype, "signal");
              const poison = () => { throw new Error("author initializer read"); };
              navigation.onnavigate = e => {
                delete Object.prototype.hasUAVisualTransition;
                Object.defineProperty(AbortController.prototype, "signal", controllerSignal);
                capturedDestination = e.destination;
                seen.type = e.type;
                seen.navigationType = e.navigationType;
                seen.cancelable = e.cancelable;
                seen.canIntercept = e.canIntercept;
                seen.hashChange = e.hashChange;
                seen.destinationHash = new URL(e.destination.url).hash;
                seen.destinationState = e.destination.getState().ok;
                seen.destinationStateCloned = e.destination.getState() !== e.destination.getState();
                seen.destinationOwnSlots = Object.getOwnPropertyNames(e.destination)
                  .filter(name => name.startsWith("__lmNavigationDestination"))
                  .sort();
                Object.defineProperties(e.destination, {
                  __lmNavigationDestinationState: { value: { ok: 99 }, configurable: true },
                  __lmNavigationDestinationEntry: { value: null, configurable: true }
                });
                seen.destinationStateAfterSpoof = e.destination.getState().ok;
                seen.syntheticIntercept = (() => {
                  try {
                    new NavigateEvent("navigate", {
                      destination: e.destination,
                      signal: new AbortController().signal
                    }).intercept();
                    return "no throw";
                  } catch (error) {
                    return `${error.name}:${error instanceof DOMException}:${error.code}`;
                  }
                })();
                e.preventDefault();
              };
              const startLength = history.length;
              Object.defineProperty(AbortController.prototype, "signal", { configurable: true, get: poison });
              Object.defineProperty(Object.prototype, "hasUAVisualTransition", { configurable: true, get: poison });
              history.pushState({ ok: 7 }, "", "#blocked");
              return JSON.stringify({
                seen,
                hash: location.hash,
                state: history.state,
                lengthUnchanged: history.length === startLength,
                noInitThrows: (() => {
                  try {
                    new NavigateEvent("navigate");
                    return false;
                  } catch (error) {
                    return error.name === "TypeError";
                  }
                })(),
                missingSignalThrows: (() => {
                  try {
                    new NavigateEvent("navigate", { destination: capturedDestination });
                    return false;
                  } catch (error) {
                    return error.name === "TypeError";
                  }
                })()
              });
            })()
            "##,
        )
        .expect("same-document navigate event probe should evaluate");

    assert_eq!(
        result,
        r##"{"seen":{"type":"navigate","navigationType":"push","cancelable":true,"canIntercept":true,"hashChange":false,"destinationHash":"#blocked","destinationState":7,"destinationStateCloned":true,"destinationOwnSlots":[],"destinationStateAfterSpoof":7,"syntheticIntercept":"SecurityError:true:18"},"hash":"","state":null,"lengthUnchanged":true,"noInitThrows":true,"missingSignalThrows":true}"##
    );
}

#[tokio::test]
async fn canceled_post_form_navigation_aborts_signal_in_dom_task_without_synthetic_timer() {
    let loader = static_http_loader([]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://example.com/form-page",
        &loader,
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 100)
        .await
        .unwrap();

    let setup = vm
        .eval(
            r##"
            (() => {
              const root = document.body || document.documentElement || document.appendChild(document.createElement("html"));
              if (!document.body && root === document.documentElement) {
                root.appendChild(document.createElement("body"));
              }
              const host = document.body || root;
              const form = document.createElement("form");
              form.action = "/submitted";
              form.method = "post";
              const input = document.createElement("input");
              input.name = "q";
              input.value = "value";
              form.appendChild(input);
              host.appendChild(form);
              globalThis.__lmCanceledFormNavigationLog = [];
              navigation.onnavigate = event => {
                __lmCanceledFormNavigationLog.push([
                  "navigate",
                  event.navigationType,
                  event.cancelable,
                  event.signal.aborted,
                  location.href
                ].join(":"));
                event.signal.addEventListener("abort", () => {
                  __lmCanceledFormNavigationLog.push([
                    "abort",
                    event.signal.reason.name,
                    location.href
                  ].join(":"));
                });
                event.preventDefault();
              };
              navigation.onnavigateerror = event => {
                __lmCanceledFormNavigationLog.push([
                  "error",
                  event.error.name,
                  location.href
                ].join(":"));
              };
              form.requestSubmit();
              form.requestSubmit();
              return __lmCanceledFormNavigationLog.join("|");
            })()
            "##,
        )
        .expect("canceled form navigation setup should evaluate");

    assert_eq!(
        setup, "",
        "form navigation waits for its DOM-manipulation task"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
            &loader,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval("__lmCanceledFormNavigationLog.join('|')").unwrap(),
        "navigate:replace:true:false:https://example.com/form-page|abort:AbortError:https://example.com/form-page|error:AbortError:https://example.com/form-page"
    );
    assert!(
        !vm.has_ready_timeout(),
        "canceling a POST form navigation on the current event loop must not create a timer task"
    );
}

#[test]
fn cross_document_navigation_dispatches_pagehide_without_unload_or_timer() {
    let mut vm = new_unload_lifecycle_test_vm("https://example.com/base");

    let lifecycle = vm
        .eval(
            r##"
            (() => {
              const log = globalThis.unloadLifecycleLog = [];
              addEventListener("beforeunload", event => {
                const initial = event.returnValue;
                event.returnValue = "message";
                log.push(["beforeunload", event instanceof BeforeUnloadEvent,
                  event.isTrusted, event.bubbles, event.cancelable,
                  initial === "", event.returnValue].join(":"));
              });
              addEventListener("pagehide", event => log.push([
                "pagehide",
                event instanceof PageTransitionEvent,
                event.persisted,
                event.bubbles,
                event.cancelable,
                event.isTrusted
              ].join(":")));
              addEventListener("unload", event => log.push(`unload:${event.isTrusted}`));
              navigation.navigate("/next-document");
              return log.join("|");
            })()
            "##,
        )
        .expect("cross-document unload lifecycle should evaluate");

    assert_eq!(lifecycle, "beforeunload:true:true:false:true:true:message");
    vm.unload_main_document_for_navigation_commit().unwrap();
    assert_eq!(
        vm.eval("unloadLifecycleLog.join('|')").unwrap(),
        "beforeunload:true:true:false:true:true:message|pagehide:true:false:true:true:true"
    );
    assert!(
        !vm.has_ready_timeout(),
        "pagehide is part of the unload step and must not create an independent timer task"
    );
}

#[test]
fn main_document_stream_operations_are_suppressed_only_during_unload() {
    for event in ["beforeunload", "pagehide"] {
        for operation in ["open", "write", "writeln"] {
            let mut vm = new_unload_lifecycle_test_vm("https://document-open-unload.test/source");
            vm
                .eval(&format!(
                    r#"(() => {{
                      const doc = document;
                      if (!doc.documentElement) doc.appendChild(doc.createElement('html'));
                      const root = doc.documentElement;
                      root.appendChild(doc.createElement('p'));
                      let retained = false;
                      let nestedRetained = false;
                      let listenerCount = 0;
                      let converted = 0;
                      doc.addEventListener('retained-listener', () => listenerCount++);
                      addEventListener('nested-open', () => {{
                        doc.open();
                        nestedRetained = doc.documentElement === root;
                      }});
                      addEventListener({event:?}, () => {{
                        if ({operation:?} === 'open') doc.open();
                        else doc[{operation:?}]({{toString() {{ converted++; return 'changed'; }}}});
                        retained = doc.documentElement === root;
                        dispatchEvent(new Event('nested-open'));
                        doc.dispatchEvent(new Event('retained-listener'));
                      }});
                      globalThis.finishUnloadProbe = () => {{
                        doc.open();
                        return [retained, nestedRetained, listenerCount, converted,
                          doc.documentElement !== root].join('|');
                      }};
                      navigation.navigate('/destination');
                    }})()"#
                ))
                .expect("main document unload stream operations should evaluate");
            vm.unload_main_document_for_navigation_commit().unwrap();
            let result = vm.eval("finishUnloadProbe()").unwrap();
            assert_eq!(
                result,
                format!("true|true|1|{}|true", usize::from(operation != "open")),
                "{event}/{operation}"
            );
        }
    }
}

#[test]
fn main_document_unload_is_once_only_and_cancels_retired_window_timers() {
    for visible in [true, false] {
        let mut vm = new_unload_lifecycle_test_vm("https://unload-once.test/source");
        vm.set_document_activity(moli_page_types::DocumentActivity::new(visible, visible))
            .unwrap();
        vm.eval(r#"(() => {
        globalThis.unloadLog = [];
        addEventListener('pagehide', e => unloadLog.push('pagehide:' + e.isTrusted));
        document.addEventListener('visibilitychange', e => unloadLog.push('visibility:' + document.hidden + ':' + e.isTrusted));
        addEventListener('visibilitychange', e => unloadLog.push('window-visibility:' + (e.target === document) + ':' + e.bubbles));
        addEventListener('unload', e => unloadLog.push('unload:' + document.hidden + ':' + e.isTrusted));
        setTimeout(() => unloadLog.push('timer'), 0);
        globalThis.Event = function() { throw new Error('author Event constructor'); };
    })()"#).unwrap();
        vm.unload_main_document_for_navigation_commit().unwrap();
        vm.unload_main_document_for_navigation_commit().unwrap();
        assert_eq!(
            vm.eval("unloadLog.join('|')").unwrap(),
            if visible {
                "pagehide:true|visibility:true:true|window-visibility:true:true"
            } else {
                "pagehide:true"
            }
        );
        assert!(
            !vm.has_ready_timeout(),
            "the unloaded Window must not retain ready timers"
        );
    }
}

#[test]
fn before_unload_handler_coerces_its_result_while_window_event_is_current() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              let customCurrent = false;
              onbeforeunload = event => ({
                toString() {
                  customCurrent = window.event === event;
                  return "custom";
                }
              });
              const custom = new CustomEvent("beforeunload", { cancelable: true });
              const customDispatchResult = dispatchEvent(custom);

              let realEvent;
              const realSteps = [];
              onbeforeunload = event => {
                realEvent = event;
                realSteps.push([
                  event instanceof BeforeUnloadEvent,
                  event.cancelable,
                  event.returnValue,
                  window.event === event
                ]);
                return {
                  toString() {
                    realSteps.push(["coerce", window.event === event]);
                    return "leave";
                  }
                };
              };
              navigation.navigate("/next-document");

              return JSON.stringify({
                custom: [customCurrent, custom.defaultPrevented, customDispatchResult],
                realSteps,
                real: [realEvent.defaultPrevented, realEvent.returnValue]
              });
            })()
            "##,
        )
        .expect("beforeunload handler return processing should evaluate");

    assert_eq!(
        result,
        r#"{"custom":[true,false,true],"realSteps":[[true,true,"",true],["coerce",true]],"real":[true,"leave"]}"#
    );
}

#[test]
fn navigate_event_intercept_option_stringification_preserves_thrown_exception() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const seen = [];
              navigation.onnavigate = e => {
                for (const key of ["focusReset", "scroll"]) {
                  try {
                    e.intercept({
                      [key]: {
                        toString() {
                          throw new RangeError(`${key}:sentinel`);
                        }
                      }
                    });
                    seen.push(`${key}:no throw`);
                  } catch (error) {
                    seen.push(`${key}:${error.name}:${error.message}`);
                  }
                }
                e.preventDefault();
              };
              history.pushState(null, "", "#stringify-options");
              return seen.join("|");
            })()
            "##,
        )
        .expect("NavigateEvent intercept option probe should evaluate");

    assert_eq!(
        result,
        "focusReset:RangeError:focusReset:sentinel|scroll:RangeError:scroll:sentinel"
    );
}

#[test]
fn navigate_event_constructor_reflects_required_members_and_defaults() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const probeThrow = callback => {
                try {
                  callback();
                  return "no throw";
                } catch (error) {
                  return error.name;
                }
              };
              let destination = null;
              navigation.onnavigate = e => destination = e.destination;
              history.pushState({ statevar: "state" }, "", "#destination");
              const signal = new AbortController().signal;
              const info = { some: "object" };
              const formData = new FormData();
              const sourceElement = document.createElement("a");
              const methodNames = ["intercept", "deferPageSwap", "scroll"];
              const methodShape = (event, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(event, name);
                const value = descriptor && descriptor.value;
                return [
                  name,
                  typeof value,
                  value && value.name,
                  value && value.length,
                  descriptor && descriptor.enumerable,
                  descriptor && descriptor.writable,
                  descriptor && descriptor.configurable,
                  Object.prototype.hasOwnProperty.call(event, name)
                ].join(":");
              };
              const full = new NavigateEvent("navigate", {
                navigationType: "replace",
                destination,
                canIntercept: true,
                userInitiated: true,
                hashChange: true,
                signal,
                formData,
                downloadRequest: "download",
                info,
                hasUAVisualTransition: true,
                sourceElement
              });
              const defaults = new NavigateEvent("navigate", { destination, signal });
              return JSON.stringify({
                noDictionary: probeThrow(() => new NavigateEvent("navigate")),
                noDestination: probeThrow(() => new NavigateEvent("navigate", {
                  signal,
                  canIntercept: false,
                  userInitiated: false,
                  hashChange: false
                })),
                noSignal: probeThrow(() => new NavigateEvent("navigate", { destination })),
                full: [
                  full.navigationType,
                  full.destination === destination,
                  full.canIntercept,
                  full.userInitiated,
                  full.hashChange,
                  full.signal === signal,
                  full.formData === formData,
                  full.downloadRequest,
                  full.info === info,
                  full.hasUAVisualTransition,
                  full.sourceElement === sourceElement
                ].join("|"),
                defaults: [
                  defaults.navigationType,
                  defaults.canIntercept,
                  defaults.userInitiated,
                  defaults.hashChange,
                  defaults.formData === null,
                  defaults.downloadRequest === null,
                  defaults.info === undefined,
                  defaults.sourceElement === null,
                  defaults.hasUAVisualTransition
                ].join("|"),
                methodKeys: Object.keys(full)
                  .filter(name => methodNames.includes(name))
                  .join(","),
                methods: methodNames.map(name => methodShape(full, name)).join("|")
              });
            })()
            "##,
        )
        .expect("NavigateEvent constructor probe should evaluate");

    assert_eq!(
        result,
        r#"{"noDictionary":"TypeError","noDestination":"TypeError","noSignal":"TypeError","full":"replace|true|true|true|true|true|true|download|true|true|true","defaults":"push|false|false|false|true|true|true|true|false","methodKeys":"intercept,deferPageSwap,scroll","methods":"intercept:function:intercept:0:true:true:true:true|deferPageSwap:function:deferPageSwap:0:true:true:true:true|scroll:function:scroll:0:true:true:true:true"}"#
    );
}

#[test]
fn navigation_transition_constructor_surface_is_present_but_illegal() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r#"
            (() => {
              const probeThrow = callback => {
                try {
                  callback();
                  return "no throw";
                } catch (error) {
                  return error.name;
                }
              };
              return JSON.stringify({
                type: typeof NavigationTransition,
                prototypeObject: typeof NavigationTransition.prototype,
                hasCommittedPrototypeMember: "committed" in NavigationTransition.prototype,
                initialTransition: navigation.transition,
                construct: probeThrow(() => new NavigationTransition())
              });
            })()
            "#,
        )
        .expect("NavigationTransition constructor surface should evaluate");

    assert_eq!(
        result,
        r#"{"type":"function","prototypeObject":"object","hasCommittedPrototypeMember":true,"initialTransition":null,"construct":"TypeError"}"#
    );
}

#[test]
fn intercepted_same_document_navigation_exposes_transition() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const from = navigation.currentEntry;
              globalThis.__lmInterceptTransitionLog = [];
              const record = name => globalThis.__lmInterceptTransitionLog.push({
                name,
                transitionObject: navigation.transition !== null,
                transitionBrand: navigation.transition instanceof NavigationTransition,
                fromMatches: navigation.transition?.from === from,
                navigationType: navigation.transition?.navigationType ?? null
              });
              navigation.addEventListener("navigate", () => record("navigate"));
              navigation.addEventListener("currententrychange", () => record("currententrychange"));
              navigation.addEventListener("navigatesuccess", () => record("navigatesuccess"));
              navigation.onnavigate = event => event.intercept({
                handler() { record("handler"); }
              });
              const result = navigation.navigate("#one");
              return JSON.stringify({
                log: globalThis.__lmInterceptTransitionLog,
                transitionAfterNavigate: navigation.transition !== null,
                committedPromise: typeof result.committed.then === "function",
                finishedPromise: typeof result.finished.then === "function"
              });
            })()
            "##,
        )
        .expect("intercepted transition probe should evaluate");

    assert_eq!(
        result,
        r##"{"log":[{"name":"navigate","transitionObject":false,"transitionBrand":false,"fromMatches":false,"navigationType":null},{"name":"currententrychange","transitionObject":true,"transitionBrand":true,"fromMatches":true,"navigationType":"push"},{"name":"handler","transitionObject":true,"transitionBrand":true,"fromMatches":true,"navigationType":"push"}],"transitionAfterNavigate":true,"committedPromise":true,"finishedPromise":true}"##
    );
    let after_microtask = vm
        .eval(
            r##"JSON.stringify({
              log: globalThis.__lmInterceptTransitionLog,
              transitionAfterNavigate: navigation.transition
            })"##,
        )
        .expect("intercepted transition microtask probe should evaluate");
    assert_eq!(
        after_microtask,
        r##"{"log":[{"name":"navigate","transitionObject":false,"transitionBrand":false,"fromMatches":false,"navigationType":null},{"name":"currententrychange","transitionObject":true,"transitionBrand":true,"fromMatches":true,"navigationType":"push"},{"name":"handler","transitionObject":true,"transitionBrand":true,"fromMatches":true,"navigationType":"push"},{"name":"navigatesuccess","transitionObject":true,"transitionBrand":true,"fromMatches":true,"navigationType":"push"}],"transitionAfterNavigate":null}"##
    );
}

#[test]
fn navigation_transition_object_keeps_declared_brand_and_members() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const from = navigation.currentEntry;
              let observed = "";
              navigation.onnavigate = event => event.intercept({
                handler() {
                  const transition = navigation.transition;
                  observed = [
                    transition instanceof NavigationTransition,
                    Object.prototype.toString.call(transition),
                    Object.keys(transition).join(","),
                    Object.getOwnPropertyNames(transition)
                      .filter(name => name.startsWith("__lmNavigationTransition"))
                      .join(","),
                    Object.hasOwn(transition, "from"),
                    Object.getOwnPropertyDescriptor(NavigationTransition.prototype, "from").enumerable,
                    Object.getOwnPropertyDescriptor(NavigationTransition.prototype, Symbol.toStringTag).writable,
                    transition.from === from,
                    transition.to !== null && typeof transition.to === "object",
                    transition.navigationType,
                    transition.committed instanceof Promise,
                    transition.finished instanceof Promise
                  ].join("|");
                }
              });
              navigation.navigate("#one");
              return observed;
            })()
            "##,
        )
        .expect("declared NavigationTransition probe should evaluate");

    assert_eq!(
        result,
        "true|[object NavigationTransition]|||false|true|false|true|true|push|true|true"
    );
}

#[test]
fn precommit_transition_seed_is_not_script_writable() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const from = navigation.currentEntry;
              let observed = "";
              navigation.onnavigate = event => {
                event.__lmNavigateEventPrecommitTransitionFrom = {};
                event.__lmNavigateEventPrecommitTransitionDestination = null;
                event.__lmNavigateEventPrecommitTransitionType = "reload";
                event.intercept({
                  precommitHandler() {
                    observed = [
                      navigation.transition?.from === from,
                      navigation.transition?.navigationType,
                      navigation.transition?.finished instanceof Promise
                    ].join("|");
                  }
                });
              };
              navigation.navigate("#one");
              return observed;
            })()
            "##,
        )
        .expect("precommit transition private seed probe should evaluate");

    assert_eq!(result, "true|push|true");
}

#[test]
fn precommit_controller_methods_are_declared_and_slots_private() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const log = globalThis.__lmPrecommitControllerLog = [];
              let observed = "";
              navigation.onnavigate = event => {
                event.intercept({
                  precommitHandler(controller) {
                    const initialNames = Object.getOwnPropertyNames(controller).sort();
                    Object.defineProperties(controller, {
                      __lmPrecommitControllerEvent: { value: null, configurable: true },
                      __lmPrecommitControllerActive: { value: false, configurable: true }
                    });
                    const addHandler = controller.addHandler;
                    const redirect = controller.redirect;
                    const addDescriptor = Object.getOwnPropertyDescriptor(controller, "addHandler");
                    const redirectDescriptor = Object.getOwnPropertyDescriptor(controller, "redirect");
                    controller.addHandler(() => log.push("added"));
                    controller.redirect("#declared");
                    const ownNames = Object.getOwnPropertyNames(controller).sort();
                    observed = JSON.stringify({
                      initialNames,
                      initialInternalNames: initialNames.filter(name => name.startsWith("__lm")),
                      ownNames,
                      keys: Object.keys(controller).sort(),
                      spoofedInternalNames: ownNames.filter(name => name.startsWith("__lm")),
                      addHandlerName: addHandler.name,
                      addHandlerLength: addHandler.length,
                      addHandlerEnumerable: addDescriptor.enumerable,
                      redirectName: redirect.name,
                      redirectLength: redirect.length,
                      redirectEnumerable: redirectDescriptor.enumerable,
                      destinationHash: new URL(event.destination.url).hash
                    });
                  },
                  handler() {
                    log.push(`handler:${location.hash}`);
                  }
                });
              };
              navigation.navigate("#one");
              return `${observed}|${log.join(",")}|${location.hash}`;
            })()
            "##,
        )
        .expect("precommit controller declared method probe should evaluate");

    assert_eq!(
        result,
        r##"{"initialNames":["addHandler","redirect"],"initialInternalNames":[],"ownNames":["__lmPrecommitControllerActive","__lmPrecommitControllerEvent","addHandler","redirect"],"keys":["addHandler","redirect"],"spoofedInternalNames":["__lmPrecommitControllerActive","__lmPrecommitControllerEvent"],"addHandlerName":"addHandler","addHandlerLength":1,"addHandlerEnumerable":true,"redirectName":"redirect","redirectLength":1,"redirectEnumerable":true,"destinationHash":"#declared"}||"##
    );
    assert_eq!(
        vm.eval("`${__lmPrecommitControllerLog.join(',')}|${location.hash}`")
            .expect("precommit controller handlers should settle"),
        "handler:#declared,added|#declared"
    );
}

#[test]
fn navigation_precommit_runs_after_complete_dispatch_and_before_commit_handlers() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let during_navigation = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmNavigationCallbackOrder = [];
              navigation.addEventListener("navigate", event => {
                __lmNavigationCallbackOrder.push("listener-1-before");
                event.intercept({
                  precommitHandler() {
                    __lmNavigationCallbackOrder.push("precommit");
                  },
                  handler() {
                    __lmNavigationCallbackOrder.push("handler");
                  }
                });
                __lmNavigationCallbackOrder.push("listener-1-after");
              });
              navigation.addEventListener("navigate", () => {
                __lmNavigationCallbackOrder.push("listener-2");
              });
              const result = navigation.navigate("#callback-order");
              result.committed.then(() => {
                __lmNavigationCallbackOrder.push("committed");
              });
              result.finished.then(() => {
                __lmNavigationCallbackOrder.push("finished");
              });
              return __lmNavigationCallbackOrder.join("|");
            })()
            "##,
        )
        .expect("Navigation callback ordering probe should evaluate");

    assert_eq!(
        during_navigation,
        "listener-1-before|listener-1-after|listener-2|precommit"
    );
    assert_eq!(
        vm.eval("__lmNavigationCallbackOrder.join('|')")
            .expect("Navigation callback Promise boundaries should settle"),
        "listener-1-before|listener-1-after|listener-2|precommit|handler|committed|finished"
    );
}

#[test]
fn navigation_handlers_use_webidl_callback_realms_proxies_and_promise_errors() {
    let mut vm = new_storage_test_vm("https://example.com/base");
    vm.eval(
        r#"
        (() => {
          const root =
            document.documentElement ||
            document.appendChild(document.createElement("html"));
          const body =
            document.body ||
            root.appendChild(document.createElement("body"));
          const frame = document.createElement("iframe");
          frame.id = "navigation-callback-frame";
          body.appendChild(frame);
          return "created";
        })()
        "#,
    )
    .expect("Navigation callback child Realm should be created");
    materialize_single_child_default_realm_for_test(
        &mut vm,
        "Navigation callback child Realm should materialize",
    );

    let during_navigation = vm
        .eval(
            r##"
            (() => {
              const frame = document.getElementById("navigation-callback-frame");
              const child = frame.contentWindow;
              globalThis.__lmNavigationCallbackFrame = frame;
              globalThis.__lmNavigationCallbackFacts = [];
              globalThis.__lmNavigationCallbackProxyCalls = [];
              globalThis.__lmNavigationCallbackError = null;

              const added = child.Function(`
                return new Proxy(
                  function() {
                    "use strict";
                    parent.__lmNavigationCallbackFacts.push({
                      name: "added",
                      callbackRealm:
                        globalThis === parent.__lmNavigationCallbackFrame.contentWindow,
                      receiver: this === parent.__lmNavigationCallbackEvent,
                      argumentCount: arguments.length
                    });
                  },
                  {
                    apply(target, receiver, args) {
                      parent.__lmNavigationCallbackProxyCalls.push("added");
                      return Reflect.apply(target, receiver, args);
                    }
                  }
                );
              `)();
              const precommit = child.Function("added", `
                return new Proxy(
                  function(controller) {
                    "use strict";
                    parent.__lmNavigationCallbackFacts.push({
                      name: "precommit",
                      callbackRealm:
                        globalThis === parent.__lmNavigationCallbackFrame.contentWindow,
                      receiver: this === parent.__lmNavigationCallbackEvent,
                      argumentCount: arguments.length
                    });
                    controller.addHandler(added);
                  },
                  {
                    apply(target, receiver, args) {
                      parent.__lmNavigationCallbackProxyCalls.push("precommit");
                      return Reflect.apply(target, receiver, args);
                    }
                  }
                );
              `)(added);
              const handler = child.Function(`
                return new Proxy(
                  function() {
                    "use strict";
                    parent.__lmNavigationCallbackFacts.push({
                      name: "handler",
                      callbackRealm:
                        globalThis === parent.__lmNavigationCallbackFrame.contentWindow,
                      receiver: this === parent.__lmNavigationCallbackEvent,
                      argumentCount: arguments.length
                    });
                    throw new Error("navigation-callback-realm-error");
                  },
                  {
                    apply(target, receiver, args) {
                      parent.__lmNavigationCallbackProxyCalls.push("handler");
                      return Reflect.apply(target, receiver, args);
                    }
                  }
                );
              `)();

              navigation.onnavigate = event => {
                globalThis.__lmNavigationCallbackEvent = event;
                event.intercept({
                  precommitHandler: precommit,
                  handler
                });
              };
              navigation.navigate("#callback-realm").finished.catch(error => {
                globalThis.__lmNavigationCallbackError = {
                  callbackRealm:
                    error instanceof child.Error && !(error instanceof Error),
                  message: error.message
                };
              });
              return JSON.stringify({
                facts: __lmNavigationCallbackFacts,
                proxyCalls: __lmNavigationCallbackProxyCalls,
                error: __lmNavigationCallbackError
              });
            })()
            "##,
        )
        .expect("Navigation callback-function semantics should queue");

    assert_eq!(
        during_navigation,
        r#"{"facts":[{"name":"precommit","callbackRealm":true,"receiver":true,"argumentCount":1}],"proxyCalls":["precommit"],"error":null}"#
    );
    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
              facts: __lmNavigationCallbackFacts,
              proxyCalls: __lmNavigationCallbackProxyCalls,
              error: __lmNavigationCallbackError
            })"#
        )
        .expect("Navigation callback-function Promise rejection should settle"),
        r#"{"facts":[{"name":"precommit","callbackRealm":true,"receiver":true,"argumentCount":1},{"name":"handler","callbackRealm":true,"receiver":true,"argumentCount":0},{"name":"added","callbackRealm":true,"receiver":true,"argumentCount":0}],"proxyCalls":["precommit","handler","added"],"error":{"callbackRealm":true,"message":"navigation-callback-realm-error"}}"#
    );
}

#[test]
fn navigation_handlers_reject_in_the_navigation_realm_when_the_callback_window_retires() {
    for phase in ["precommit", "handler", "added"] {
        let mut vm = new_storage_test_vm("https://example.com/base");
        vm.eval(
            r#"
            const root = document.documentElement || document.appendChild(document.createElement("html"));
            const body = document.body || root.appendChild(document.createElement("body"));
            const frame = body.appendChild(document.createElement("iframe"));
            "#,
        )
        .unwrap();
        materialize_single_child_default_realm_for_test(&mut vm, "Navigation handler child Realm");
        vm.eval(&format!("const phase = '{phase}';")).unwrap();
        let during_navigation = vm.eval(
            r##"
            const child = frame.contentWindow;
            const DetachedError = child.Error;
            const calls = [];
            child.recordCall = () => calls.push("retired");
            const handler = child.Function("recordCall()");
            let signal, reported, settlement;
            navigation.addEventListener("navigateerror", e => { reported = e.error; });
            navigation.addEventListener("navigate", e => {
              signal = e.signal;
              if (phase === "precommit") {
                e.intercept({precommitHandler: handler, handler: () => calls.push("late")});
              } else if (phase === "added") {
                e.intercept({precommitHandler: controller => controller.addHandler(handler)});
              } else {
                e.intercept({handler});
                e.intercept({handler: () => calls.push("live")});
              }
            }, {once: true});
            if (phase === "precommit") {
              navigation.addEventListener("navigate", () => frame.remove(), {once: true});
            } else {
              frame.remove();
            }
            const result = navigation.navigate("#destination");
            Promise.allSettled([result.committed, result.finished]).then(([committed, finished]) => {
              const error = finished.reason;
              const precommit = phase === "precommit";
              settlement = {
                committed: committed.status,
                finished: finished.status,
                hash: location.hash,
                calls,
                correctEntryOrReason: precommit
                  ? committed.reason === error
                  : committed.value === navigation.currentEntry,
                error: error?.name,
                local: error instanceof DOMException && !(error instanceof DetachedError),
                reported: reported === error,
                aborted: signal.aborted && signal.reason === error
              };
            });
            settlement === undefined && reported === undefined
            "##,
        ).unwrap();
        assert_eq!(during_navigation, "true", "{phase}");
        let actual = vm.eval("JSON.stringify(settlement)").unwrap();
        let precommit = phase == "precommit";
        let calls = if phase == "handler" {
            vec!["live"]
        } else {
            vec![]
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&actual).unwrap(),
            serde_json::json!({
                "committed": if precommit { "rejected" } else { "fulfilled" },
                "finished": "rejected",
                "hash": if precommit { "" } else { "#destination" },
                "calls": calls,
                "correctEntryOrReason": true,
                "error": "AbortError",
                "local": true,
                "reported": true,
                "aborted": true
            }),
            "{phase}"
        );
    }
}

#[test]
fn navigate_event_internal_flags_are_not_script_writable() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              let destination;
              navigation.addEventListener("navigate", event => {
                destination = event.destination;
                event.preventDefault();
              }, {once: true});
              history.pushState(null, "", "#synthetic-event-destination");
              const event = new NavigateEvent("navigate", {
                destination,
                signal: new AbortController().signal,
                canIntercept: true
              });
              const exposedBefore = "__lmNavigateEventSynthetic" in event;
              event.__lmNavigateEventSynthetic = false;
              try {
                event.intercept({ handler() {} });
                return "allowed";
              } catch (error) {
                return `${error.name}:${exposedBefore}`;
              }
            })()
            "##,
        )
        .expect("NavigateEvent private flag tamper probe should evaluate");

    assert_eq!(result, "SecurityError:false");
}

#[test]
fn navigate_event_dispatching_flag_is_not_script_writable_after_dispatch() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              let captured;
              navigation.onnavigate = event => { captured = event; };
              navigation.navigate("#one");
              const exposed = "__lmDispatching" in captured;
              captured.__lmDispatching = true;
              try {
                captured.intercept({ handler() {} });
                return "allowed";
              } catch (error) {
                return `${error.name}:${exposed}`;
              }
            })()
            "##,
        )
        .expect("NavigateEvent dispatching flag tamper probe should evaluate");

    assert_eq!(result, "InvalidStateError:false");
}

#[test]
fn navigation_scroll_and_focus_slots_are_not_script_writable() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const html = document.documentElement || document.appendChild(document.createElement("html"));
              const body = document.body || html.appendChild(document.createElement("body"));
              body.innerHTML = "<button id='before'>before</button><input id='after'><div id='target'></div>";
              before.focus();
              const log = [];
              navigation.onnavigate = event => {
                event.intercept({
                  handler() {
                    const exposed = [
                      "__lmNavigationFocusResetEpoch" in navigation,
                      "__lmNavigationActiveScrollEvent" in navigation,
                      "__lmNavigationScrollTargetHref" in navigation
                    ].join(",");
                    const forgedEpoch = navigation.__lmNavigationFocusResetEpoch;
                    after.focus();
                    navigation.__lmNavigationFocusResetEpoch = forgedEpoch;
                    navigation.__lmNavigationActiveScrollEvent = {};
                    navigation.__lmNavigationScrollTargetHref = "https://example.com/forged";
                    log.push(`${exposed}:${document.activeElement.id}`);
                  }
                });
              };
              navigation.navigate("#target");
              log.push(`after:${document.activeElement.id}`);
              return log.join("|");
            })()
            "##,
        )
        .expect("navigation private slot tamper probe should evaluate");

    assert_eq!(result, "false,false,false:after|after:after");
}

#[test]
fn same_document_replace_dispatches_currententrychange_before_dispose() {
    let mut vm = new_storage_test_vm("https://example.com/base");

    let result = vm
        .eval(
            r##"
            (() => {
              const log = [];
              const original = navigation.currentEntry;
              original.ondispose = () => {
                log.push(`dispose:${log.includes("currententrychange")}:${original.index}`);
              };
              navigation.oncurrententrychange = event => {
                log.push("currententrychange");
                log.push(`from:${event.from === original}:${event.from.index}:${event.navigationType}`);
              };
              navigation.navigate("#replace", { history: "replace" });
              return log.join("|");
            })()
            "##,
        )
        .expect("replace dispose ordering probe should evaluate");

    assert_eq!(
        result,
        "currententrychange|from:true:-1:replace|dispose:true:-1"
    );
}

#[tokio::test]
async fn reentrant_same_document_navigation_aborts_active_navigate_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base", &loader);

    let setup = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmReentrantNavigationLog = [];
              let first = true;
              navigation.addEventListener("navigate", event => {
                globalThis.__lmReentrantNavigationLog.push(`navigate:${location.hash}`);
                event.signal.addEventListener("abort", () => {
                  globalThis.__lmReentrantNavigationLog.push(`abort:${event.signal.reason.name}:${location.hash}`);
                });
                event.intercept({
                  handler: () => new Promise(resolve => {
                    setTimeout(() => {
                      globalThis.__lmReentrantNavigationLog.push(`handler:${location.hash}`);
                      resolve();
                    }, 0);
                  })
                });
                if (first) {
                  first = false;
                  const second = navigation.navigate("#two");
                  second.committed.then(
                    () => globalThis.__lmReentrantNavigationLog.push(`secondCommitted:${location.hash}`),
                    error => globalThis.__lmReentrantNavigationLog.push(`secondCommittedRejected:${error.name}`)
                  );
                  second.finished.then(
                    () => globalThis.__lmReentrantNavigationLog.push(`secondFinished:${location.hash}`),
                    error => globalThis.__lmReentrantNavigationLog.push(`secondFinishedRejected:${error.name}`)
                  );
                }
              });
              const firstResult = navigation.navigate("#one");
              firstResult.committed.then(
                () => globalThis.__lmReentrantNavigationLog.push("firstCommitted"),
                error => globalThis.__lmReentrantNavigationLog.push(`firstCommittedRejected:${error.name}`)
              );
              firstResult.finished.then(
                () => globalThis.__lmReentrantNavigationLog.push("firstFinished"),
                error => globalThis.__lmReentrantNavigationLog.push(`firstFinishedRejected:${error.name}`)
              );
              return `${location.hash}:${globalThis.__lmReentrantNavigationLog.join("|")}`;
            })()
            "##,
        )
        .expect("reentrant navigation setup should evaluate");

    assert_eq!(setup, "#two:navigate:|abort:AbortError:|navigate:");

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("reentrant navigation handler should drain");
    let settled = vm
        .eval("globalThis.__lmReentrantNavigationLog.join('|')")
        .expect("reentrant navigation log should evaluate");

    assert_eq!(
        settled,
        "navigate:|abort:AbortError:|navigate:|secondCommitted:#two|firstCommittedRejected:AbortError|firstFinishedRejected:AbortError|handler:#two|secondFinished:#two"
    );
}

#[tokio::test]
async fn active_navigate_event_slot_is_not_script_writable() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base", &loader);

    let setup = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmActiveNavigateSlotLog = [];
              Object.defineProperty(Object.prototype, "__lmActiveNavigateEventEvent", {
                configurable: true,
                value: { cancelable: false }
              });
              Object.defineProperty(Object.prototype, "__lmActiveNavigateEventSignal", {
                configurable: true,
                value: { addEventListener() {
                  globalThis.__lmActiveNavigateSlotLog.push("prototype-signal");
                } }
              });
              Object.defineProperty(Object.prototype, "__lmActiveNavigateEventHref", {
                configurable: true,
                value: "#spoofed"
              });
              globalThis.__lmActiveNavigateSlotLog.push([
                Object.prototype.__lmActiveNavigateEventEvent.cancelable === false,
                typeof Object.prototype.__lmActiveNavigateEventSignal.addEventListener,
                Object.prototype.__lmActiveNavigateEventHref
              ].join(":"));
              let first = true;
              navigation.addEventListener("navigate", event => {
                globalThis.__lmActiveNavigateSlotLog.push(`navigate:${location.hash}`);
                event.signal.addEventListener("abort", () => {
                  globalThis.__lmActiveNavigateSlotLog.push(`abort:${event.signal.reason.name}:${location.hash}`);
                });
                event.intercept({
                  handler: () => new Promise(resolve => {
                    setTimeout(() => {
                      globalThis.__lmActiveNavigateSlotLog.push(`handler:${location.hash}`);
                      resolve();
                    }, 0);
                  })
                });
                if (first) {
                  first = false;
                  globalThis.__lmActiveNavigateSlotLog.push(
                    `exposed:${"__lmNavigationActiveNavigateEvent" in navigation}`
                  );
                  navigation.__lmNavigationActiveNavigateEvent = null;
                  const second = navigation.navigate("#two");
                  second.committed.then(
                    () => globalThis.__lmActiveNavigateSlotLog.push(`secondCommitted:${location.hash}`),
                    error => globalThis.__lmActiveNavigateSlotLog.push(`secondCommittedRejected:${error.name}`)
                  );
                  second.finished.then(
                    () => globalThis.__lmActiveNavigateSlotLog.push(`secondFinished:${location.hash}`),
                    error => globalThis.__lmActiveNavigateSlotLog.push(`secondFinishedRejected:${error.name}`)
                  );
                }
              });
              const firstResult = navigation.navigate("#one");
              firstResult.committed.then(
                () => globalThis.__lmActiveNavigateSlotLog.push("firstCommitted"),
                error => globalThis.__lmActiveNavigateSlotLog.push(`firstCommittedRejected:${error.name}`)
              );
              firstResult.finished.then(
                () => globalThis.__lmActiveNavigateSlotLog.push("firstFinished"),
                error => globalThis.__lmActiveNavigateSlotLog.push(`firstFinishedRejected:${error.name}`)
              );
              return `${location.hash}:${globalThis.__lmActiveNavigateSlotLog.join("|")}`;
            })()
            "##,
        )
        .expect("active navigate event private slot probe should evaluate");

    assert_eq!(
        setup,
        "#two:true:function:#spoofed|navigate:|exposed:false|abort:AbortError:|navigate:"
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("active navigate event private slot timers should drain");
    let settled = vm
        .eval("globalThis.__lmActiveNavigateSlotLog.join('|')")
        .expect("active navigate event private slot log should evaluate");

    assert_eq!(
        settled,
        "true:function:#spoofed|navigate:|exposed:false|abort:AbortError:|navigate:|secondCommitted:#two|firstCommittedRejected:AbortError|firstFinishedRejected:AbortError|handler:#two|secondFinished:#two"
    );
}

#[tokio::test]
async fn pending_precommit_navigation_slot_is_not_script_writable() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base", &loader);

    let setup = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmPendingPrecommitSlotLog = [];
              Object.defineProperties(Object.prototype, {
                __lmPrecommitCommitActive: { configurable: true, value: false },
                __lmPrecommitCommitCurrentHref: { configurable: true, value: "https://spoofed.invalid/current" },
                __lmPrecommitCommitEffectiveHref: { configurable: true, value: "https://spoofed.invalid/effective" },
                __lmPrecommitCommitKind: { configurable: true, value: "reload" },
                __lmPrecommitCommitSignal: {
                  configurable: true,
                  value: { addEventListener() {
                    globalThis.__lmPendingPrecommitSlotLog.push("prototype-signal");
                  } }
                }
              });
              globalThis.__lmPendingPrecommitSlotLog.push(
                `precommitSpoof:${Object.prototype.__lmPrecommitCommitActive}:${Object.prototype.__lmPrecommitCommitKind}`
              );
              let first = true;
              navigation.onnavigate = event => {
                globalThis.__lmPendingPrecommitSlotLog.push(`navigate:${location.hash}`);
                event.signal.addEventListener("abort", () => {
                  globalThis.__lmPendingPrecommitSlotLog.push(`abort:${event.signal.reason.name}:${location.hash}`);
                });
                event.intercept({
                  precommitHandler: () => {
                    globalThis.__lmPendingPrecommitSlotLog.push(`precommit:${location.hash}`);
                    if (first) {
                      return new Promise(resolve => {
                        setTimeout(() => {
                          globalThis.__lmPendingPrecommitSlotLog.push(`first-precommit-timeout:${location.hash}`);
                          resolve();
                        }, 0);
                      });
                    }
                    return undefined;
                  },
                  handler: () => {
                    globalThis.__lmPendingPrecommitSlotLog.push(`handler:${location.hash}`);
                  }
                });
                if (first) {
                  first = false;
                }
              };
              const firstResult = navigation.navigate("#one");
              globalThis.__lmPendingPrecommitSlotLog.push(
                `exposed:${"__lmNavigationPendingPrecommitCommit" in navigation}`
              );
              navigation.__lmNavigationPendingPrecommitCommit = null;
              const second = navigation.navigate("#two");
              second.committed.then(
                () => globalThis.__lmPendingPrecommitSlotLog.push(`secondCommitted:${location.hash}`),
                error => globalThis.__lmPendingPrecommitSlotLog.push(`secondCommittedRejected:${error.name}`)
              );
              second.finished.then(
                () => globalThis.__lmPendingPrecommitSlotLog.push(`secondFinished:${location.hash}`),
                error => globalThis.__lmPendingPrecommitSlotLog.push(`secondFinishedRejected:${error.name}`)
              );
              firstResult.committed.then(
                () => globalThis.__lmPendingPrecommitSlotLog.push("firstCommitted"),
                error => globalThis.__lmPendingPrecommitSlotLog.push(`firstCommittedRejected:${error.name}`)
              );
              firstResult.finished.then(
                () => globalThis.__lmPendingPrecommitSlotLog.push("firstFinished"),
                error => globalThis.__lmPendingPrecommitSlotLog.push(`firstFinishedRejected:${error.name}`)
              );
              return `${location.hash}:${globalThis.__lmPendingPrecommitSlotLog.join("|")}`;
            })()
            "##,
        )
        .expect("pending precommit private slot probe should evaluate");

    assert_eq!(
        setup,
        ":precommitSpoof:false:reload|navigate:|precommit:|exposed:false|abort:AbortError:|navigate:|precommit:"
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("pending precommit private slot timers should drain");
    let settled = vm
        .eval("`${location.hash}:${globalThis.__lmPendingPrecommitSlotLog.join('|')}`")
        .expect("pending precommit private slot log should evaluate");

    assert_eq!(
        settled,
        "#two:precommitSpoof:false:reload|navigate:|precommit:|exposed:false|abort:AbortError:|navigate:|precommit:|handler:#two|firstCommittedRejected:AbortError|firstFinishedRejected:AbortError|secondCommitted:#two|secondFinished:#two"
    );
}

#[tokio::test]
async fn navigation_cancellation_uses_dispatch_state_instead_of_author_cancelability() {
    for (kind, cause, phase) in [
        ("traverse", "detach", "dispatch"),
        ("traverse", "stop", "dispatch"),
        ("traverse", "nested", "dispatch"),
        ("traverse", "preventDefault", "dispatch"),
        ("navigate", "detach", "dispatch"),
        ("navigate", "stop", "dispatch"),
        ("navigate", "nested", "dispatch"),
        ("navigate", "detach", "precommit"),
        ("navigate", "stop", "precommit"),
        ("navigate", "nested", "precommit"),
    ] {
        let server = StaticHttpServer::spawn(1).await;
        let parent_url = server.base_url().join("parent").unwrap();
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
        let script = include_str!("../../../../../tests/fixtures/navigation-cancellation.js");
        vm.eval(&format!(
            "{script}\n\
             globalThis.cancellationResult = 'pending';\n\
             navigationCancellationProbe({kind:?}, {cause:?}, {phase:?}).then(\n\
               value => cancellationResult = value,\n\
               error => cancellationResult = String(error));"
        ))
        .unwrap();
        let context = format!("{kind}/{cause}/{phase}");
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(cancellationResult !== 'pending')",
            "true",
            &context,
        )
        .await;
        let result: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(cancellationResult)").unwrap()).unwrap();
        let aborted = cause != "preventDefault";
        let canceled = aborted && phase == "dispatch";
        let cancelable = kind == "navigate";
        let abort_states = if aborted {
            serde_json::json!([[cancelable, canceled]])
        } else {
            serde_json::json!([])
        };
        let settlement = if aborted { "AbortError" } else { "fulfilled" };
        assert_eq!(
            result,
            serde_json::json!({
                "cancelable": cancelable,
                "defaultPrevented": canceled,
                "afterPreventDefault": if kind == "traverse" { Some(false) } else { None },
                "aborted": aborted,
                "abortStates": abort_states,
                "promises": [settlement, settlement],
                "sameReason": true,
                "calleeRealm": true
            }),
            "{context}"
        );
        assert_eq!(server.finish_targets().await, ["/child"], "{context}");
    }
}

#[tokio::test]
async fn move_before_rechecks_the_tree_after_child_navigation_cancellation() {
    for (change, expected) in [
        ("none", "first,moved,ok|true|false|true"),
        (
            "detach",
            "first,moved,HierarchyRequestError|false|false|true",
        ),
        ("reference", "first,moved,NotFoundError|false|true|false"),
    ] {
        let server = StaticHttpServer::spawn(2).await;
        let parent_url = server.base_url().join("parent").unwrap();
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
        vm.eval(&format!("globalThis.change = {change:?};"))
            .unwrap();
        vm.eval(
            r#"
            const container = document.body || document.documentElement ||
                document.appendChild(document.createElement('html'));
            const outer = document.createElement('div');
            const holder = document.createElement('div');
            const wrapper = document.createElement('div');
            const target = document.createElement('div');
            const reference = document.createElement('span');
            container.append(outer, holder, wrapper);
            outer.attachShadow({mode:'open'}).append(target);
            target.append(reference);
            let loaded = 0;
            function makeFrame(parent, path) {
                const frame = document.createElement('iframe');
                frame.src = new URL(path, location.href).href;
                frame.onload = () => ++loaded;
                parent.append(frame);
                return frame;
            }
            const first = makeFrame(outer, '/first');
            const moved = makeFrame(wrapper, '/moved');
            "#,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(loaded)",
            "2",
            "child frame loads",
        )
        .await;
        let result = vm
            .eval(
                r##"(() => {
                const events = [];
                function intercept(frame, onerror) {
                    const nav = frame.contentWindow.navigation;
                    nav.addEventListener('navigate', e => {
                        e.intercept({handler: () => new Promise(() => {})});
                    }, {once: true});
                    nav.addEventListener('navigateerror', onerror);
                    nav.navigate('#pending').finished.catch(() => {});
                }
                const oldWindow = moved.contentWindow;
                intercept(moved, () => {
                    events.push('moved');
                    if (change === 'detach') wrapper.remove();
                    if (change === 'reference') reference.remove();
                });
                holder.moveBefore(wrapper, null);
                if (events.length || oldWindow !== moved.contentWindow) return 'ordinary move';
                intercept(first, () => {
                    events.push('first');
                    try {
                        target.moveBefore(wrapper, reference);
                        events.push('ok');
                    } catch (e) {
                        events.push(e.name);
                    }
                });
                outer.remove();
                return [events, wrapper.parentNode === target, moved.isConnected,
                        moved.contentWindow === null].join('|');
            })()"##,
            )
            .unwrap();
        assert_eq!(result, expected, "{change}");
        assert_eq!(server.finish_targets().await.len(), 2);
    }
}

#[tokio::test]
async fn navigation_retirement_reentry_preserves_successor_window() {
    for pending_sibling in [false, true] {
        let server = StaticHttpServer::spawn(if pending_sibling { 2 } else { 1 }).await;
        let parent_url = server.base_url().join("parent").unwrap();
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
        vm.eval(&format!("globalThis.pendingSibling = {pending_sibling};"))
            .unwrap();
        vm.eval(
            r##"
        globalThis.frame = document.createElement('iframe');
        frame.src = new URL('/child', location.href).href;
        globalThis.loaded = 0;
        frame.onload = () => loaded++;
        const container = document.body || document.documentElement || document;
        globalThis.group = document.createElement('div');
        globalThis.survivor = document.createElement('iframe');
        if (globalThis.pendingSibling) {
            survivor.src = new URL('/survivor', location.href).href;
            survivor.onload = () => loaded++;
        }
        group.appendChild(frame); group.appendChild(survivor);
        container.appendChild(group);
    "##,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(loaded === (pendingSibling ? 2 : 1))",
            "true",
            "retirement child load",
        )
        .await;
        vm.eval(
        r##"
        const oldChild = frame.contentWindow;
        const oldNavigation = oldChild.navigation;
        globalThis.log = [];
        globalThis.settled = [];
        const oldSurvivor = survivor.contentWindow;
        globalThis.siblingSettled = [];
        globalThis.siblingErrors = 0;
        if (globalThis.pendingSibling) {
            oldSurvivor.navigation.addEventListener('navigateerror', () => siblingErrors++);
            oldSurvivor.navigation.addEventListener('navigate', event => {
                event.intercept({handler: () => new Promise(resolve => globalThis.releaseSibling = resolve)});
            }, {once: true});
            const pending = oldSurvivor.navigation.navigate(oldSurvivor.location.href + '#waiting');
            pending.committed.then(() => siblingSettled.push('committed'), e => siblingSettled.push(e.name));
            pending.finished.then(() => siblingSettled.push('finished'), e => siblingSettled.push(e.name));
        }
        oldNavigation.addEventListener('navigateerror', event => {
            log.push('error:' + event.error.name);
            survivor.remove();
            survivor.removeAttribute('src');
            container.appendChild(survivor);
            survivor.contentWindow.history.replaceState('successor', '');
            log.push('new-window:' + (survivor.contentWindow !== oldSurvivor));
        }, {once: true});
        oldNavigation.addEventListener('navigate', event => {
            event.signal.addEventListener('abort', () => log.push('abort'));
            event.intercept({handler() {
                log.push('handler');
                group.remove();
                log.push('after-remove');
            }});
        }, {once: true});
        const result = oldNavigation.navigate(oldChild.location.href + '#pending');
        result.committed.then(() => settled.push('committed'), e => settled.push(e.name));
        result.finished.then(() => settled.push('finished'), e => settled.push(e.name));
        log.push('after-navigate');
    "##,
    )
    .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify(log)").unwrap(),
            r#"["handler","abort","error:AbortError","new-window:true","after-remove","after-navigate"]"#
        );
        assert_eq!(
        vm.eval(
            "JSON.stringify([survivor.isConnected, survivor.contentWindow.history.state, settled])"
        )
        .unwrap(),
        r#"[true,"successor",["committed","AbortError"]]"#
    );
        assert!(
            vm._context_host
                .borrow()
                .pending_history_traversal_admissions
                .is_empty()
        );
        if pending_sibling {
            assert_eq!(
                vm.eval("JSON.stringify([siblingSettled, siblingErrors])")
                    .unwrap(),
                r#"[["committed","AbortError"],1]"#
            );
            vm.eval("releaseSibling();").unwrap();
            assert_eq!(
                vm.eval("survivor.contentWindow.history.state").unwrap(),
                "successor"
            );
            assert_eq!(vm.eval("String(siblingErrors)").unwrap(), "1");
        }
    }
}

#[tokio::test]
async fn navigation_intercept_handlers_preserve_cancellation_and_committed_entry() {
    for api in [
        "location-fragment",
        "location-cross-document",
        "location-replace",
        "location-reload",
        "navigate-fragment",
        "navigate-cross-document",
        "reload",
        "precommit",
    ] {
        for cause in ["none", "stop", "detach", "throw"] {
            let server = StaticHttpServer::spawn(1).await;
            let parent_url = server.base_url().join("parent").unwrap();
            let loader = static_http_loader([]);
            let mut vm =
                new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
            let script = include_str!("../../../../../tests/fixtures/navigation-interception.js");
            vm.eval(&format!(
                "{script}\n\
                 globalThis.interceptionResult = 'pending';\n\
                 navigationInterceptionProbe({api:?}, {cause:?}).then(\n\
                   value => interceptionResult = value,\n\
                   error => interceptionResult = String(error));"
            ))
            .unwrap();
            let context = format!("{api}/{cause}");
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(interceptionResult !== 'pending')",
                "true",
                &context,
            )
            .await;
            let result: serde_json::Value =
                serde_json::from_str(&vm.eval("JSON.stringify(interceptionResult)").unwrap())
                    .unwrap();
            let (log, settlement) = match cause {
                "none" => (
                    vec!["navigate", "first", "first-after", "second", "success"],
                    "fulfilled",
                ),
                "throw" => (
                    vec!["navigate", "first", "second", "abort", "error:Error"],
                    "Error",
                ),
                _ => (
                    vec![
                        "navigate",
                        "first",
                        "abort",
                        "error:AbortError",
                        "first-after",
                        "second",
                    ],
                    "AbortError",
                ),
            };
            let promises = if api.starts_with("location-") {
                serde_json::json!([])
            } else {
                serde_json::json!(["fulfilled", settlement])
            };
            assert_eq!(
                result,
                serde_json::json!({
                    "log": log,
                    "entryChanges": 1,
                    "defaultPrevented": false,
                    "aborted": cause != "none",
                    "transition": ["fulfilled", settlement],
                    "promises": promises,
                    "committedEntry": true,
                    "sameReason": true,
                    "errorKind": true,
                    "transitionCleared": true
                }),
                "{context}"
            );
            assert_eq!(server.finish_targets().await, ["/child"], "{context}");
        }
    }
}

#[tokio::test]
async fn navigation_intercept_reentrant_handlers_preserve_replacement_navigation() {
    for throws_after_replacement in [false, true] {
        let server = StaticHttpServer::spawn(1).await;
        let parent_url = server.base_url().join("parent").unwrap();
        let loader = static_http_loader([]);
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader(parent_url.as_str(), &loader);
        let script = include_str!("../../../../../tests/fixtures/navigation-interception.js");
        vm.eval(&format!(
            "{script}\n\
             globalThis.interceptionResult = 'pending';\n\
             navigationReentrantInterceptionProbe({throws_after_replacement}).then(\n\
               value => interceptionResult = value,\n\
               error => interceptionResult = String(error));"
        ))
        .unwrap();
        let context = format!("throws after replacement: {throws_after_replacement}");
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(interceptionResult !== 'pending')",
            "true",
            &context,
        )
        .await;
        let result: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(interceptionResult)").unwrap()).unwrap();
        let mut log = vec!["first", "abort", "replacement-handler"];
        if !throws_after_replacement {
            log.push("first-after");
        }
        log.push("second");
        assert_eq!(
            result,
            serde_json::json!({
                "before": {
                    "activeTransition": true,
                    "promises": ["fulfilled", "AbortError"],
                    "transition": ["fulfilled", "AbortError"],
                    "committedEntry": true,
                    "sameReason": true,
                    "errors": 1,
                    "successes": 0
                },
                "log": log,
                "replacementEntry": true,
                "transitionCleared": true,
                "errors": 1,
                "successes": 1
            }),
            "{context}"
        );
        assert_eq!(server.finish_targets().await, ["/child"], "{context}");
    }
}

#[tokio::test]
async fn nested_same_document_navigation_marks_outer_event_canceled() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base", &loader);

    let setup = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmNestedNavigationCancelLog = [];
              let secondResult;
              navigation.onnavigate = event => {
                globalThis.__lmNestedNavigationCancelLog.push(`navigate:${event.info}:${event.defaultPrevented}:${location.hash}`);
                if (event.info === 1) {
                  secondResult = navigation.navigate("#two", { info: 2, history: "push" });
                  globalThis.__lmNestedNavigationCancelLog.push(`outerCanceled:${event.defaultPrevented}`);
                }
              };
              const firstResult = navigation.navigate("#one", { info: 1, history: "push" });
              firstResult.committed.then(
                () => globalThis.__lmNestedNavigationCancelLog.push("firstCommitted"),
                error => globalThis.__lmNestedNavigationCancelLog.push(`firstCommittedRejected:${error.name}`)
              );
              firstResult.finished.then(
                () => globalThis.__lmNestedNavigationCancelLog.push("firstFinished"),
                error => globalThis.__lmNestedNavigationCancelLog.push(`firstFinishedRejected:${error.name}`)
              );
              secondResult.committed.then(
                entry => globalThis.__lmNestedNavigationCancelLog.push(`secondCommitted:${new URL(entry.url).hash}`),
                error => globalThis.__lmNestedNavigationCancelLog.push(`secondCommittedRejected:${error.name}`)
              );
              secondResult.finished.then(
                entry => globalThis.__lmNestedNavigationCancelLog.push(`secondFinished:${new URL(entry.url).hash}`),
                error => globalThis.__lmNestedNavigationCancelLog.push(`secondFinishedRejected:${error.name}`)
              );
              return `${location.hash}:${navigation.entries().map(entry => new URL(entry.url).hash).join(",")}:${globalThis.__lmNestedNavigationCancelLog.join("|")}`;
            })()
            "##,
        )
        .expect("nested navigation cancellation setup should evaluate");
    assert_eq!(
        setup,
        "#two:,#two:navigate:1:false:|navigate:2:false:|outerCanceled:true"
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("nested navigation cancellation should drain");
    let settled = vm
        .eval("globalThis.__lmNestedNavigationCancelLog.join('|')")
        .expect("nested navigation cancellation log should evaluate");
    assert_eq!(
        settled,
        "navigate:1:false:|navigate:2:false:|outerCanceled:true|firstCommittedRejected:AbortError|firstFinishedRejected:AbortError|secondCommitted:#two|secondFinished:#two"
    );
}

#[tokio::test]
async fn interrupted_intercepted_same_document_navigation_rejects_first_finished() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/base", &loader);

    let setup = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmDoubleInterceptLog = [];
              const record = name => {
                globalThis.__lmDoubleInterceptLog.push(`${name}:${location.hash}:${navigation.transition ? navigation.transition.navigationType : "null"}`);
              };
              Object.defineProperties(Object.prototype, {
                __lmInterceptSettlementActive: { configurable: true, value: false },
                __lmInterceptSettlementFilename: { configurable: true, value: "spoof.js" },
                __lmInterceptSettlementSignal: {
                  configurable: true,
                  value: { addEventListener() { record("prototype-signal"); } }
                },
                __lmInterceptSettlementCommittedResolve: {
                  configurable: true,
                  value() { record("prototype-committed"); }
                },
                __lmInterceptSettlementResolve: {
                  configurable: true,
                  value() { record("prototype-resolve"); }
                },
                __lmInterceptSettlementReject: {
                  configurable: true,
                  value() { record("prototype-reject"); }
                },
                __lmInterceptSettlementValue: { configurable: true, value: "spoofed" }
              });
              record(`interceptSpoof:${Object.prototype.__lmInterceptSettlementActive}:${Object.prototype.__lmInterceptSettlementFilename}`);
              navigation.addEventListener("navigate", event => record("navigate"));
              navigation.addEventListener("currententrychange", event => record("currententrychange"));
              navigation.addEventListener("navigatesuccess", event => record("navigatesuccess"));
              navigation.addEventListener("navigateerror", event => record(`navigateerror:${event.error?.name}`));
              navigation.addEventListener("navigate", event => {
                event.signal.addEventListener("abort", () => record(`abort:${event.signal.reason?.name}`));
                event.intercept({
                  handler: () => new Promise(resolve => {
                    record("handler");
                    setTimeout(() => {
                      record("handler-timeout");
                      resolve();
                    }, 1);
                  })
                });
              });
              const first = navigation.navigate("#one");
              first.committed.then(() => record("committed1"), error => record(`committed1-rejected:${error.name}`));
              first.finished.then(() => record("finished1"), error => record(`finished1-rejected:${error.name}`));
              navigation.transition?.finished.then(() => record("transition1"), error => record(`transition1-rejected:${error.name}`));
              const second = navigation.navigate("#two");
              second.committed.then(() => record("committed2"), error => record(`committed2-rejected:${error.name}`));
              second.finished.then(() => record("finished2"), error => record(`finished2-rejected:${error.name}`));
              navigation.transition?.finished.then(() => record("transition2"), error => record(`transition2-rejected:${error.name}`));
              Promise.resolve().then(() => record("microtask"));
              return globalThis.__lmDoubleInterceptLog.join("|");
            })()
            "##,
        )
        .expect("double intercept setup should evaluate");
    assert_eq!(
        setup,
        "interceptSpoof:false:spoof.js::null|navigate::null|currententrychange:#one:push|handler:#one:push|abort:AbortError:#one:push|navigateerror:AbortError:#one:push|navigate:#one:null|currententrychange:#two:push|handler:#two:push"
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("double intercept timers should drain");
    let settled = vm
        .eval("globalThis.__lmDoubleInterceptLog.join('|')")
        .expect("double intercept log should evaluate");
    assert_eq!(
        settled,
        "interceptSpoof:false:spoof.js::null|navigate::null|currententrychange:#one:push|handler:#one:push|abort:AbortError:#one:push|navigateerror:AbortError:#one:push|navigate:#one:null|currententrychange:#two:push|handler:#two:push|committed1:#two:push|finished1-rejected:AbortError:#two:push|transition1-rejected:AbortError:#two:push|committed2:#two:push|microtask:#two:push|handler-timeout:#two:push|handler-timeout:#two:push|navigatesuccess:#two:push|finished2:#two:null|transition2:#two:null"
    );
}

#[tokio::test]
async fn location_href_double_intercept_cancels_first_settlement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://example.com/start", &loader);

    // Both assignments occur before complete loading, so both intercepted
    // navigations replace the entry while preserving their abort ordering.
    let setup = vm
        .eval(
            r##"
            (() => {
              globalThis.__lmLocationDoubleLog = [];
              const record = name => {
                globalThis.__lmLocationDoubleLog.push(`${name}:${location.href}:${navigation.transition ? navigation.transition.navigationType : "null"}`);
              };
              Object.defineProperties(Object.prototype, {
                __lmLocationInterceptActive: { configurable: true, value: false },
                __lmLocationInterceptFilename: { configurable: true, value: "spoof-location.js" },
                __lmLocationInterceptSignal: {
                  configurable: true,
                  value: { addEventListener() { record("prototype-signal"); } }
                }
              });
              record(`locationInterceptSpoof:${Object.prototype.__lmLocationInterceptActive}:${Object.prototype.__lmLocationInterceptFilename}`);
              navigation.addEventListener("navigate", event => {
                record("navigate");
                event.signal.addEventListener("abort", () => record(`abort:${event.signal.reason?.name}`));
                event.intercept({ handler() {
                  record("handler");
                  return new Promise(resolve => setTimeout(() => {
                    record("handler-timeout");
                    resolve();
                  }, 1));
                }});
              });
              navigation.addEventListener("currententrychange", () => record("currententrychange"));
              navigation.addEventListener("navigateerror", event => {
                record(`navigateerror:${event.error?.name}`);
                navigation.transition?.finished.then(
                  () => record("transition-finished"),
                  error => record(`transition-rejected:${error.name}`)
                );
              });
              navigation.addEventListener("navigatesuccess", () => {
                record("navigatesuccess");
                navigation.transition?.finished.then(
                  () => record("transition-finished"),
                  error => record(`transition-rejected:${error.name}`)
                );
              });
              location.href = "/common/blank.html#1";
              location.href = "/common/blank.html#2";
              Promise.resolve().then(() => record("microtask"));
              return globalThis.__lmLocationDoubleLog.join("|");
            })()
            "##,
        )
        .expect("location double setup should evaluate");
    assert_eq!(
        setup,
        "locationInterceptSpoof:false:spoof-location.js:https://example.com/start:null|navigate:https://example.com/start:null|currententrychange:https://example.com/common/blank.html#1:replace|handler:https://example.com/common/blank.html#1:replace|abort:AbortError:https://example.com/common/blank.html#1:replace|navigateerror:AbortError:https://example.com/common/blank.html#1:replace|navigate:https://example.com/common/blank.html#1:null|currententrychange:https://example.com/common/blank.html#2:replace|handler:https://example.com/common/blank.html#2:replace"
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("location double timers should drain");
    let settled = vm
        .eval("globalThis.__lmLocationDoubleLog.join('|')")
        .expect("location double log should evaluate");
    assert_eq!(
        settled,
        "locationInterceptSpoof:false:spoof-location.js:https://example.com/start:null|navigate:https://example.com/start:null|currententrychange:https://example.com/common/blank.html#1:replace|handler:https://example.com/common/blank.html#1:replace|abort:AbortError:https://example.com/common/blank.html#1:replace|navigateerror:AbortError:https://example.com/common/blank.html#1:replace|navigate:https://example.com/common/blank.html#1:null|currententrychange:https://example.com/common/blank.html#2:replace|handler:https://example.com/common/blank.html#2:replace|transition-rejected:AbortError:https://example.com/common/blank.html#2:replace|microtask:https://example.com/common/blank.html#2:replace|handler-timeout:https://example.com/common/blank.html#2:replace|handler-timeout:https://example.com/common/blank.html#2:replace|navigatesuccess:https://example.com/common/blank.html#2:replace|transition-finished:https://example.com/common/blank.html#2:null"
    );
}

#[test]
fn isolated_transition_views_ignore_owner_shadows_and_keep_promise_realms() {
    let mut vm = new_storage_html_test_vm("https://navigation-private-world.test/");
    vm.eval(r##"
      globalThis.nativeReads=0;
      navigation.addEventListener('navigate',e=>e.intercept({handler(){return new Promise(resolve=>globalThis.finishTransition=resolve);}}),{once:true});
      globalThis.navigationResult=navigation.navigate('#private');
      globalThis.ownerTransition=navigation.transition;
      globalThis.ownerFrom=ownerTransition.from;
      globalThis.ownerFinished=ownerTransition.finished;
      for(const name of ['from','to','navigationType','committed','finished']) {
        Object.defineProperty(ownerTransition,name,{configurable:true,get(){nativeReads++;throw Error('owner public '+name);}});
      }
    "##).unwrap();
    let world = vm
        .create_isolated_world("native-transition-state", false)
        .unwrap();
    vm.exec_in_execution_context(world, r#"
      globalThis.transition=navigation.transition;
      if(!transition || transition!==navigation.transition || Object.getPrototypeOf(transition)!==NavigationTransition.prototype)throw Error('world identity');
      if(Object.getOwnPropertyNames(transition).length!==0 || Object.hasOwn(transition,Symbol.toStringTag))throw Error('own fields');
      if(!(transition.from instanceof NavigationHistoryEntry) || !(transition.to instanceof NavigationDestination))throw Error('projected platform objects');
      if(!(transition.committed instanceof Promise) || !(transition.finished instanceof Promise))throw Error('promise realm');
      if(transition.navigationType!=='push')throw Error('native type');
      globalThis.worldFinished=transition.finished;
      globalThis.worldSettled=false;
      worldFinished.then(()=>worldSettled=true);
    "#).unwrap();
    vm.eval("finishTransition()").unwrap();
    assert_eq!(
        vm.eval("String(navigation.transition===null && nativeReads===0)")
            .unwrap(),
        "true"
    );
    vm.exec_in_execution_context(world, r#"
      if(!worldSettled || navigation.transition!==null || transition.finished!==worldFinished)throw Error('world settlement');
    "#).unwrap();
    vm.destroy_isolated_world_context(world);
}
