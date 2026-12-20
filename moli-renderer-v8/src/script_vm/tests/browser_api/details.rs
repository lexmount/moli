use super::*;

#[test]
fn details_toggle_controls_paint_and_hit_testing_of_positioned_content() {
    use moli_page_types::LayoutPolicy;

    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut vm = new_parsed_test_vm(
            "https://details-menu.test/",
            r#"<!doctype html>
            <style>
              body { margin: 0 }
              details { position: relative; font-size: 0 }
              summary { display: inline-flex; width: 40px; height: 32px }
              section { position: absolute; display: flex; top: 40px; left: 0;
                        width: 100px; height: 48px; background: red; z-index: 1 }
              #under { width: 120px; height: 80px; background: blue }
            </style>
            <details><summary id=toggle></summary><section id=panel></section></details>
            <div id=under></div>"#,
        );
        vm.set_layout_policy(policy);
        for (action, hit, color) in [
            ("", "under", [0, 0, 255, 255]),
            ("toggle.click()", "panel", [255, 0, 0, 255]),
            ("toggle.click()", "under", [0, 0, 255, 255]),
        ] {
            if !action.is_empty() {
                vm.eval(action).unwrap();
            }
            // Screenshots also publish the updated geometry for Lazy.
            let snapshot = vm
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(120, 120, 1.0))
                .unwrap()
                .unwrap();
            let image = moli_paint::raster_snapshot(&snapshot).unwrap();
            let offset = ((60 * image.width + 20) * 4) as usize;
            assert_eq!(&image.rgba[offset..offset + 4], &color, "{policy:?}");
            // A collapsed content slot clips its children, which can still be measured.
            assert_eq!(vm.eval("panel.offsetWidth").unwrap(), "100");
            assert_eq!(
                vm.eval("document.elementFromPoint(10, 10).id").unwrap(),
                "toggle"
            );
            assert_eq!(
                vm.eval("document.elementFromPoint(20, 60).id").unwrap(),
                hit
            );
        }
    }
}

#[test]
fn details_content_style_controls_all_children_except_the_first_summary() {
    let mut vm = new_parsed_test_vm(
        "https://details-slots.test/",
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          summary { display: block; height: 24px }
          section { height: 40px }
          .show::details-content { content-visibility: visible }
          .hide::details-content { content-visibility: hidden }
          .none::details-content { display: none }
        </style>
        <details id=menu><section id=panel></section><summary id=first></summary>
          <summary id=second></summary></details>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let snapshot = r#"[menu.offsetHeight, document.elementFromPoint(5, 5).id,
                       panel.checkVisibility(), second.checkVisibility()].join()"#;
    let closed = "24,first,false,false";
    let visible = "88,first,true,true";
    assert_eq!(vm.eval(snapshot).unwrap(), closed);
    for (mutation, expected) in [
        ("menu.className = 'show'", visible),
        ("menu.open = true; menu.className = 'hide'", closed),
        ("menu.className = 'none'", closed),
        ("menu.className = ''", visible),
        ("menu.open = false", closed),
    ] {
        vm.eval(mutation).unwrap();
        assert_eq!(vm.eval(snapshot).unwrap(), expected, "{mutation}");
    }
}

#[tokio::test]
async fn parsed_details_queue_toggles_across_fragment_roots() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://details-fragment.test/");
    vm.eval(
        r#"
        const container = document.createElement('div');
        container.innerHTML = '<section><div><details open id="first"></details></div></section>' +
            '<details id="closed"></details><details open id="last"></details>';
        const toggles = [];
        for (const node of container.querySelectorAll('details')) {
            node.addEventListener('toggle', () => toggles.push(node.id));
        }
        "#,
    )
    .expect("parser should create the detached fragment");
    for expected in ["first", "first,last"] {
        assert!(
            vm.run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::ElementToggle,
                &loader,
            )
            .await
            .expect("toggle task")
        );
        assert_eq!(vm.eval("toggles.join(',')").unwrap(), expected);
    }
    assert!(
        !vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("only open details should queue toggles")
    );
}

#[tokio::test]
async fn details_toggle_events_are_queued_coalesced_and_include_parser_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://details-toggle-events.test/");

    let before = vm
        .eval(
            r#"
            (() => {
              const details = document.createElement("details");
              const parsed = new DOMParser().parseFromString(
                "<details open></details>",
                "text/html"
              ).querySelector("details");
              globalThis.__lmDetailsToggleEvents = [];
              const record = prefix => event => {
                globalThis.__lmDetailsToggleEvents.push([
                  prefix,
                  `${event.oldState}->${event.newState}`,
                  event.isTrusted,
                  event.bubbles,
                  event.cancelable,
                  event.source === null,
                  Object.getPrototypeOf(event) === ToggleEvent.prototype
                ].join(":"));
              };
              details.addEventListener("toggle", record("live"));
              parsed.addEventListener("toggle", record("parser"));
              details.open = true;
              details.removeAttribute("open");
              details.setAttribute("open", "");
              details.open = true;
              const orderFirst = document.createElement("details");
              const orderSecond = document.createElement("details");
              orderFirst.addEventListener("toggle", record("order-first"));
              orderSecond.addEventListener("toggle", record("order-second"));
              orderFirst.open = true;
              orderSecond.open = true;
              orderFirst.open = false;
              return [details.open, parsed.open, __lmDetailsToggleEvents.length].join("|");
            })()
            "#,
        )
        .expect("details toggle event setup should evaluate");

    assert_eq!(before, "true|true|0");
    assert!(
        !vm.has_ready_timeout(),
        "details toggle events must not acquire PageTimer descriptors"
    );
    for expected in 1..=4 {
        assert!(
            vm.run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::ElementToggle,
                &loader,
            )
            .await
            .expect("queued details toggle task should run"),
            "details toggle task {expected} should remain in the production DOM source"
        );
        assert_eq!(
            vm.eval("String(__lmDetailsToggleEvents.length)")
                .expect("details toggle count should evaluate"),
            expected.to_string(),
            "one selected source task must dispatch exactly one toggle event"
        );
    }
    assert!(
        !vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("drained details toggle source should be observable")
    );

    let after = vm
        .eval("__lmDetailsToggleEvents.join('|')")
        .expect("details toggle events should be observable");
    assert_eq!(
        after,
        "parser:closed->open:true:false:false:true:true|live:closed->open:true:false:false:true:true|order-second:closed->open:true:false:false:true:true|order-first:closed->closed:true:false:false:true:true"
    );
}

#[test]
fn details_commands_use_the_state_after_the_command_event() {
    let mut vm = new_parsed_test_vm(
        "https://details-commands.test/",
        r#"<!doctype html><button commandfor="panel"></button>
           <details id="panel"></details><dialog></dialog>"#,
    );
    vm.eval(
        r#"
        const source = document.querySelector("button");
        const panel = document.querySelector("details");
        const dialog = document.querySelector("dialog");
        const commands = [];
        document.addEventListener("command", e => {
          if (e.source === source && e.cancelable) commands.push(e.command);
        }, true);
        function invoke(command) {
          source.command = command;
          source.click();
          return [source.command, commands.splice(0).join(","), panel.open].join("|");
        }
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("invoke('OpEn')").unwrap(), "open|open|true");
    assert_eq!(
        vm.eval("panel.setAttribute('open', 'kept'); invoke('open'); panel.getAttribute('open')")
            .unwrap(),
        "kept"
    );
    assert_eq!(vm.eval("invoke('CLOSE')").unwrap(), "close|close|false");
    assert_eq!(
        vm.eval("panel.oncommand = e => e.preventDefault(); invoke('toggle')")
            .unwrap(),
        "toggle|toggle|false"
    );
    assert_eq!(
        vm.eval("panel.oncommand = () => { panel.open = true; }; invoke('ToGgLe')")
            .unwrap(),
        "toggle|toggle|false"
    );
    assert_eq!(
        vm.eval("invoke('show-modal')").unwrap(),
        "show-modal||false"
    );
    assert_eq!(
        vm.eval("source.commandForElement = dialog; invoke('open')")
            .unwrap(),
        "open||false"
    );
    assert_eq!(
        vm.eval("source.commandForElement = panel; panel.oncommand = () => panel.remove(); invoke('open')")
            .unwrap(),
        "open|open|false"
    );
}

#[tokio::test]
async fn details_command_toggle_events_keep_the_last_source_only_on_the_command_target() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://details-command-source.test/");
    let initial = vm
        .eval(
            r#"
        const root = document.createElement('div');
        (document.body || document.documentElement || document).appendChild(root);
        root.innerHTML = '<button id=first command=open commandfor=panel></button>' +
          '<button id=last command=toggle commandfor=panel></button>' +
          '<details name=group id=other></details><details name=group id=panel></details>';
        const [first, last, other, panel] = root.children;
        const log = [];
        root.addEventListener('toggle', e => log.push(
          [e.target.id, e.oldState, e.newState, e.source?.id ?? 'none'].join(':')
        ), true);
        other.open = true;
        first.click();
        last.click();
        [other.open, panel.open, log.length].join('|')
        "#,
        )
        .unwrap();
    assert_eq!(initial, "false|false|0");
    for _ in 0..2 {
        assert!(
            vm.run_one_dom_manipulation_task_executor_turn(
                PageDomManipulationTestFamily::ElementToggle,
                &loader,
            )
            .await
            .unwrap()
        );
    }
    assert_eq!(
        vm.eval("log.splice(0).join('|')").unwrap(),
        "other:closed:closed:none|panel:closed:closed:last"
    );
    vm.eval("first.click(); panel.open = false").unwrap();
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval("log.join('|')").unwrap(),
        "panel:closed:closed:none"
    );
}

#[test]
fn details_group_membership_ignores_foreign_name_and_open() {
    let mut vm = new_parsed_test_vm(
        "https://details-exclusive-groups.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const one = document.createElement('details');
          const two = document.createElement('details');
          one.setAttribute('name', 'group');
          two.setAttributeNS('urn:other', 'name', 'group');
          document.body.append(one, two);
          one.open = true;
          two.open = true;
          if (!one.open || !two.open) return false;
          two.setAttributeNS(null, 'name', 'group');
          if (!one.open || two.open) return false;
          one.open = false;
          one.setAttributeNS('urn:other', 'open', '');
          two.open = true;
          return two.open && one.hasAttributeNS('urn:other', 'open');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn details_name_groups_enforce_exclusivity_within_each_tree_root() {
    let mut vm = new_storage_test_vm("https://details-name-groups.test/");

    let result = vm
        .eval(
            r##"
            (() => {
              const states = elements => elements.map(element => Number(element.open));
              const root = document.createElement("div");
              root.innerHTML = `
                <details id="first" name="a" open></details>
                <details id="second" name="a" open></details>
              `;
              const first = root.querySelector("#first");
              const second = root.querySelector("#second");
              const parserStates = states([first, second]);

              second.open = true;
              const directOpenStates = states([first, second]);

              const inserted = document.createElement("details");
              inserted.name = "a";
              inserted.open = true;
              root.insertBefore(inserted, first);
              const insertionStates = states([inserted, first, second]);

              const renamed = document.createElement("details");
              renamed.name = "b";
              renamed.open = true;
              root.appendChild(renamed);
              renamed.name = "a";
              const renameStates = states([second, renamed]);

              const nestedContainer = document.createElement("section");
              const nested = document.createElement("details");
              nested.name = "a";
              nested.open = true;
              nestedContainer.append(nested);
              root.append(nestedContainer);
              const nestedInsertionStates = states([second, nested]);

              const host = document.createElement("div");
              const shadow = host.attachShadow({mode: "open"});
              shadow.innerHTML = `
                <details name="a" open></details>
                <details name="a" open></details>
              `;
              const shadowDetails = Array.from(shadow.querySelectorAll("details"));
              shadowDetails[1].open = true;
              const treeScopeStates = states([second, ...shadowDetails]);

              const emptyNameA = document.createElement("details");
              const emptyNameB = document.createElement("details");
              root.append(emptyNameA, emptyNameB);
              emptyNameA.open = true;
              emptyNameB.open = true;
              const emptyNameStates = states([emptyNameA, emptyNameB]);

              const parsed = new DOMParser().parseFromString(
                `<details name="a" open></details><details name="a" open></details>`,
                "text/html"
              );
              const detachedParserStates = states(Array.from(parsed.querySelectorAll("details")));

              return JSON.stringify({
                parserStates,
                directOpenStates,
                insertionStates,
                renameStates,
                nestedInsertionStates,
                treeScopeStates,
                emptyNameStates,
                detachedParserStates
              });
            })()
            "##,
        )
        .expect("details name group probe should evaluate");

    assert_eq!(
        result,
        r#"{"parserStates":[1,0],"directOpenStates":[0,1],"insertionStates":[0,0,1],"renameStates":[1,0],"nestedInsertionStates":[1,0],"treeScopeStates":[1,0,1],"emptyNameStates":[1,1],"detachedParserStates":[1,0]}"#
    );
}

#[test]
fn fragment_navigation_reveals_closed_details_ancestors_but_not_their_summary() {
    let mut vm = new_parsed_test_vm(
        "https://details-fragment-reveal.test/",
        r##"
        <!doctype html>
        <html>
          <body>
            <a id="reveal-link" href="#target"></a>
            <details id="outer">
              <summary>Outer summary</summary>
              <details id="inner">
                <summary id="inner-summary">Inner summary</summary>
                <div id="target">Target</div>
              </details>
            </details>
          </body>
        </html>
        "##,
    );

    let result = vm
        .eval(
            r##"
(() => {
  const outer = document.getElementById("outer");
  const inner = document.getElementById("inner");
  document.getElementById("reveal-link").click();
  const targetState = [outer.open, inner.open, location.hash];

  outer.open = false;
  inner.open = false;
  location.hash = "";
  const summaryLink = document.createElement("a");
  summaryLink.href = "#inner-summary";
  document.body.appendChild(summaryLink);
  summaryLink.click();

  return JSON.stringify({
    targetState,
    summaryState: [outer.open, inner.open, location.hash]
  });
})()
"##,
        )
        .expect("details fragment ancestor reveal should evaluate");

    assert_eq!(
        result,
        r##"{"targetState":[true,true,"#target"],"summaryState":[true,false,"#inner-summary"]}"##
    );
}

#[test]
fn fragment_reveal_keeps_the_original_flat_tree_ancestor_list() {
    let mut vm = new_parsed_test_vm(
        "https://fragment-reveal.test/",
        r#"<!doctype html><div id="host"><span id="target"></span></div>
        <div id="outer" hidden="until-found"></div>"#,
    );
    let result = vm
        .eval(
            r##"(() => {
                const host = document.getElementById("host");
                const outer = document.getElementById("outer");
                const shadow = host.attachShadow({mode: "open"});
                shadow.innerHTML = '<div hidden="UnTiL-FoUnD"><slot></slot></div>';
                const ancestor = shadow.firstElementChild;
                const events = [];
                ancestor.addEventListener("beforematch", event => {
                    events.push([
                        event.target === ancestor, event.bubbles, event.cancelable,
                        event.composed, event.isTrusted, location.hash, ancestor.hidden
                    ]);
                    outer.append(host);
                });
                outer.addEventListener("beforematch", () => events.push("outer"));
                location.hash = "target";
                return JSON.stringify([events, ancestor.hidden, outer.hidden]);
            })()"##,
        )
        .expect("fragment navigation through a slot");
    assert_eq!(
        result,
        r##"[[[true,true,false,false,true,"#target","until-found"]],false,"until-found"]"##
    );
    assert_eq!(
        vm.eval("document.getElementById('outer').hidden").unwrap(),
        "until-found"
    );
}

#[test]
fn canceled_fragment_hyperlink_does_not_reveal_closed_details() {
    let mut vm = new_parsed_test_vm(
        "https://details-canceled-fragment.test/",
        r##"<!doctype html><a id="link" href="#target">Go</a>
        <details id="closed"><summary>Summary</summary><div id="target">Target</div></details>"##,
    );
    let result = vm
        .eval(
            r#"(() => {
        navigation.onnavigate = event => event.preventDefault();
        document.getElementById('link').click();
        return JSON.stringify([document.getElementById('closed').open, location.hash]);
    })()"#,
        )
        .expect("canceled fragment activation");
    assert_eq!(result, r#"[false,""]"#);
}

#[tokio::test]
async fn parsed_details_coalesce_with_close_then_reopen_in_separate_turns() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://details-parser.test/");
    let count = vm.eval(r#"
        globalThis.log = [];
        globalThis.node = new DOMParser().parseFromString("<details open></details>", "text/html").querySelector("details");
        node.addEventListener("toggle", e => log.push([e.oldState, e.newState, e.source === null].join("/")));
        node.open = false;
        String(log.length)
    "#).unwrap();
    assert_eq!(count, "0");
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader
        )
        .await
        .unwrap()
    );
    assert_eq!(vm.eval("log.join()").unwrap(), "closed/closed/true");
    vm.eval("node.open = true; node.setAttribute('open', 'changed')")
        .unwrap();
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval("log.join()").unwrap(),
        "closed/closed/true,closed/open/true"
    );
    assert!(
        !vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader
        )
        .await
        .unwrap()
    );
}
