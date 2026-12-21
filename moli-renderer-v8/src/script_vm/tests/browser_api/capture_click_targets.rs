use super::*;

fn assert_native_click_targets(in_child: bool) {
    for pointer_type in ["mouse", "pen"] {
        for (button, mask) in [(0, 1), (1, 4)] {
            for mode in [
                "same",
                "siblings",
                "nested-common",
                "down-child-up-parent",
                "down-parent-up-child",
                "root-common",
                "capture-source",
                "capture-sibling",
                "capture-parent",
                "release-before-up",
                "release-on-up",
                "switch-on-up",
                "cancel-pointerdown",
                "cancel-mousedown",
                "mouseup-reparent-up",
                "mouseup-reparent-down",
                "mouseup-reparent-both",
                "same-up-reparent",
                "poison-parent-getters",
                "common-label",
            ] {
                let mut vm = new_storage_html_test_vm("https://click-target.test/audit.html");
                let points = vm
                    .eval(&format!(
                        "{}; globalThis.__clickResult=__installClickTargetProbe('{mode}',{button},{in_child}); JSON.stringify({{down:__clickResult.down,up:__clickResult.up}})",
                        include_str!("capture_click_targets.js")
                    ))
                    .unwrap();
                let points: serde_json::Value = serde_json::from_str(&points).unwrap();
                vm.publish_layout_for_test().unwrap();
                for (event, position, buttons) in [
                    ("mousemove", &points["down"], 0),
                    ("mousedown", &points["down"], mask),
                    ("mousemove", &points["up"], mask),
                    ("mouseup", &points["up"], 0),
                ] {
                    if event == "mouseup" {
                        vm.eval("__clickResult.prepareUp(); 'ready'").unwrap();
                    }
                    vm.dispatch_mouse_input(
                        position[0].as_f64().unwrap(),
                        position[1].as_f64().unwrap(),
                        event,
                        if event == "mousemove" { -1 } else { button },
                        Some(buttons),
                        i32::from(event != "mousemove"),
                        0.0,
                        0.0,
                        crate::runtime::RendererPointerEventProperties {
                            pointer_id: 17,
                            pointer_type: pointer_type.to_owned(),
                            pressure: if buttons == 0 { 0.0 } else { 0.5 },
                            ..Default::default()
                        },
                        0,
                        false,
                        crate::script_vm::MouseDispatchCompletion::FinishTurn,
                    )
                    .unwrap();
                }
                assert_eq!(
                    vm.eval(&format!(
                        "globalThis.__clickFinished=__clickResult.finish('{pointer_type}'); __clickFinished.complete"
                    ))
                    .unwrap(),
                    "true",
                    "{mode}, {pointer_type}, button {button}, child {in_child}: {}",
                    vm.eval("JSON.stringify(__clickFinished.checks.filter(c=>!c.pass))")
                        .unwrap()
                );
            }
        }
    }
}

#[test]
fn native_click_targets_use_release_capture_or_current_common_ancestor() {
    assert_native_click_targets(false);
}

#[test]
fn native_click_targets_use_the_child_document_tree_and_realm() {
    assert_native_click_targets(true);
}
