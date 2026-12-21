use super::*;

fn assert_slotted_compatibility_mouse_targets(in_child: bool) {
    for pointer_type in ["mouse", "pen"] {
        for captured in [false, true] {
            for trigger in ["down", "move", "up"] {
                for mode in [
                    "slotted-target",
                    "slotted-target-closed",
                    "slotted-slot",
                    "slotted-slot-closed",
                    "slotted-slot-parent",
                ] {
                    let mut vm =
                        new_storage_html_test_vm("https://compat-mouse-target.test/audit.html");
                    vm.eval(&format!(
                        "{}; globalThis.__compatResult=__installCompatMouseTargetProbe('{mode}','{trigger}',{captured},{in_child}); 'ready'",
                        include_str!("slotted_mouse_targets.js")
                    )).unwrap();
                    vm.publish_layout_for_test().unwrap();
                    for (event, phase, x, buttons) in [
                        ("mousemove", "hover", 80.0, 0),
                        ("mousedown", "down", 80.0, 1),
                        ("mousemove", "move", 85.0, 1),
                        ("mouseup", "up", 85.0, 0),
                    ] {
                        vm.eval(&format!("__compatResult.prepare('{phase}'); 'ready'"))
                            .unwrap();
                        vm.dispatch_mouse_input(
                            x,
                            80.0,
                            event,
                            if event == "mousemove" { -1 } else { 0 },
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
                        .unwrap_or_else(|error| {
                            panic!("{mode}, {trigger}, {pointer_type}, capture {captured}, child {in_child}, phase {phase}: {error}")
                        });
                        // This case verifies the single mapped event. Later
                        // input would require a new render after tree removal.
                        if phase == trigger {
                            break;
                        }
                    }
                    assert_eq!(
                        vm.eval(&format!(
                            "globalThis.__compatFinished=__compatResult.finish('{pointer_type}'); __compatFinished.complete"
                        ))
                        .unwrap(),
                        "true",
                        "{mode}, {trigger}, {pointer_type}, capture {captured}, child {in_child}: {}",
                        vm.eval("JSON.stringify(__compatFinished.checks.filter(c=>!c.pass))")
                            .unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn slotted_compatibility_mouse_targets_follow_the_preceding_pointer_path_after_removal() {
    assert_slotted_compatibility_mouse_targets(false);
}

#[test]
fn slotted_compatibility_mouse_targets_preserve_child_document_identity_and_realm() {
    assert_slotted_compatibility_mouse_targets(true);
}
