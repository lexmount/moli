use super::*;

const FIXTURE: &str = "<!doctype html><style>body{margin:0;min-height:200px}#target{position:absolute;left:20px;top:20px;width:100px;height:100px;margin:0}</style><input id=target type=checkbox>";

fn tap(vm: &mut StandaloneScriptVmHarness, x: f64) {
    vm.dispatch_touch_event_at_point(x, 60.0, "touchstart", false)
        .unwrap();
    vm.dispatch_touch_event_at_points(&[], "touchend", false)
        .unwrap();
}

#[test]
fn touch_input_initializes_layout_once_through_hover_and_focus() {
    let mut vm = new_parsed_test_vm("https://touch-snapshot.test/", FIXTURE);
    vm.eval("window.events=[];for(const type of ['mousemove','mousedown','mouseup','click'])document.addEventListener(type,e=>events.push([type,e.target.id]));window.tapNode=document.getElementById('target')").unwrap();
    let passes = vm.layout_pass_observability_for_test().1;
    let publishes = vm.layout_snapshot_cache_observability_for_test().2;
    tap(&mut vm, 60.0);
    assert_eq!(vm.layout_pass_observability_for_test().1, passes + 1);
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publishes + 1,
        "hover and focus must not republish the cold-start layout"
    );
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["mousemove","target"],["mousedown","target"],["mouseup","target"],["click","target"]]"#
    );
    assert_eq!(vm.eval("String(tapNode.checked)").unwrap(), "true");
    tap(&mut vm, 60.0);
    assert_eq!(vm.layout_pass_observability_for_test().1, passes + 1);
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publishes + 1
    );
    assert_eq!(vm.eval("String(tapNode.checked)").unwrap(), "false");
}

#[test]
fn touch_callbacks_reuse_geometry_until_an_explicit_paint() {
    for event in ["touchend", "mousemove", "mousedown", "focus"] {
        let mut vm = new_parsed_test_vm("https://touch-snapshot.test/", FIXTURE);
        vm.eval(&format!(
            "window.tapNode=document.getElementById('target');window.clicks=0;tapNode.onclick=()=>clicks++;tapNode.addEventListener('{event}',()=>{{tapNode.style.left='300px';window.callbackLeft=tapNode.getBoundingClientRect().left}},{{once:true}})"
        )).unwrap();
        refresh_layout_for_test(&mut vm);
        let passes = vm.layout_pass_observability_for_test().1;
        let publishes = vm.layout_snapshot_cache_observability_for_test().2;
        tap(&mut vm, 60.0);
        assert_eq!(vm.layout_pass_observability_for_test().1, passes, "{event}");
        assert_eq!(
            vm.layout_snapshot_cache_observability_for_test().2,
            publishes,
            "{event}"
        );
        assert_eq!(vm.eval("String(callbackLeft)").unwrap(), "20", "{event}");
        assert_eq!(
            vm.eval(
                "JSON.stringify([clicks,tapNode.style.left,tapNode.getBoundingClientRect().left])"
            )
            .unwrap(),
            r#"[1,"300px",20]"#,
            "{event}"
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, passes);

        vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(800, 600, 1.0))
            .unwrap()
            .unwrap();
        assert_eq!(
            vm.layout_snapshot_cache_observability_for_test().2,
            publishes + 1
        );
        assert_eq!(
            vm.eval("String(tapNode.getBoundingClientRect().left)")
                .unwrap(),
            "300"
        );
        tap(&mut vm, 60.0);
        assert_eq!(vm.eval("String(clicks)").unwrap(), "1", "{event}");
        tap(&mut vm, 340.0);
        assert_eq!(vm.eval("String(clicks)").unwrap(), "2", "{event}");
        assert_eq!(vm.layout_pass_observability_for_test().1, passes + 1);
        assert_eq!(
            vm.layout_snapshot_cache_observability_for_test().2,
            publishes + 1
        );
    }
}

#[test]
fn touch_tap_dismissing_a_modal_does_not_click_the_control_underneath() {
    let mut vm = new_rendered_test_vm(
        "https://touch-dialog.test/",
        r#"<!doctype html>
<input type="checkbox" style="position:absolute;left:0;top:0;width:100px;height:100px">
<dialog closedby="any" style="position:absolute;left:150px;top:150px;margin:0">Dialog</dialog>"#,
    );
    vm.eval(
        r#"
const dialog = document.querySelector('dialog');
const box = document.querySelector('input');
const events = [];
document.addEventListener('click', e => events.push(e.target.localName));
dialog.addEventListener('cancel', e => e.preventDefault(), {once: true});
dialog.showModal();
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    let state = "[dialog.open, box.checked, events.join(',')].join('|')";
    tap(&mut vm, 60.0);
    assert_eq!(vm.eval(state).unwrap(), "true|false|dialog");
    tap(&mut vm, 60.0);
    assert_eq!(vm.eval(state).unwrap(), "false|false|dialog");
    vm.publish_layout_for_test().unwrap();
    tap(&mut vm, 60.0);
    assert_eq!(vm.eval(state).unwrap(), "false|true|dialog,input");
}

#[test]
fn touch_frozen_geometry_revalidates_live_activation_targets() {
    for event in ["touchend", "mousemove", "mousedown", "focus", "mouseup"] {
        for mutation in ["remove", "adopt", "disable", "replace-root"] {
            let mut vm = new_parsed_test_vm("https://touch-snapshot.test/", FIXTURE);
            let change = match mutation {
                "remove" => "tapNode.remove()",
                "adopt" => "destination.contentDocument.body.appendChild(tapNode)",
                "disable" => "tapNode.disabled=true",
                _ => "document.documentElement.replaceWith(document.createElement('html'))",
            };
            vm.eval(&format!(
                "window.tapNode=document.getElementById('target');window.clicks=0;tapNode.onclick=()=>clicks++;const destination=document.createElement('iframe');destination.style.cssText='position:absolute;left:400px;top:0';document.body.appendChild(destination);tapNode.addEventListener('{event}',()=>{{{change}}},{{once:true}})"
            )).unwrap();
            refresh_layout_for_test(&mut vm);
            let passes = vm.layout_pass_observability_for_test().1;
            let publishes = vm.layout_snapshot_cache_observability_for_test().2;
            tap(&mut vm, 60.0);
            assert_eq!(
                vm.eval("JSON.stringify([clicks,tapNode.checked])").unwrap(),
                "[0,false]",
                "{event}: {mutation}"
            );
            assert_eq!(
                vm.layout_pass_observability_for_test().1,
                passes,
                "{event}: {mutation}"
            );
            assert_eq!(
                vm.layout_snapshot_cache_observability_for_test().2,
                publishes,
                "{event}: {mutation}"
            );
        }
    }
}

#[test]
fn touch_release_closing_a_modal_does_not_activate_the_underlying_page() {
    let mut vm = new_rendered_test_vm(
        "https://touch-modal-change.test/",
        r#"<!doctype html>
        <style>
          input, dialog { position:absolute; inset:0 auto auto 0; width:120px; height:120px;
                          margin:0; border:0; padding:0 }
        </style>
        <input type=checkbox><dialog>Close</dialog>"#,
    );
    vm.eval(
        r#"
        const dialog = document.querySelector('dialog');
        const box = document.querySelector('input');
        const events = [];
        document.addEventListener('click', e => events.push(e.target.localName));
        dialog.addEventListener('pointerup', () => { events.push('up'); dialog.close(); });
        dialog.showModal();
    "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    let state = "[dialog.open, box.checked, events.join(',')].join('|')";
    tap(&mut vm, 60.0);
    assert_eq!(vm.eval(state).unwrap(), "false|false|up");
    vm.publish_layout_for_test().unwrap();
    tap(&mut vm, 60.0);
    assert_eq!(vm.eval(state).unwrap(), "false|true|up,input");
}

#[test]
fn touch_lists_retain_their_snapshot_after_a_shadow_target_is_removed() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm.eval(
        r#"
(() => {
  const host = document.body.appendChild(document.createElement('div'));
  const root = host.attachShadow({mode: 'open'});
  const target = root.appendChild(document.createElement('span'));
  const first = new Touch({identifier: 1, target});
  const second = new Touch({identifier: 2, target});
  const all = [first, second], changed = [second];
  const event = new TouchEvent('touchstart', {touches: all, changedTouches: changed, targetTouches: [first]});
  all.reverse();
  changed.length = 0;
  target.dispatchEvent(event);
  target.remove();
  return [event.targetTouches[0].target === target, event.touches[0] === first, event.targetTouches.length, event.changedTouches.length,
    event.changedTouches.item(0).identifier, event.touches.item(2) === null,
    event.touches !== event.targetTouches].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "true|true|1|1|2|true|true");
}
