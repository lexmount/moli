use super::*;

fn assert_compatibility_mouse_targets(in_child: bool) {
    for mode in ["target", "parent", "shadow-child", "shadow-host"] {
        let mut vm = new_storage_html_test_vm("https://compat-mouse-target.test/audit.html");
        vm.eval(&format!(
            "{}; globalThis.compatibilityMouseEvents = observeCompatibilityMouseTarget({mode:?}, {in_child});",
            include_str!("compat_mouse_targets.js"),
        ))
        .unwrap();
        vm.publish_layout_for_test().unwrap();
        for (event, button, buttons, click_count, pressure) in
            [("mousemove", -1, 0, 0, 0.0), ("mousedown", 0, 1, 1, 0.5)]
        {
            vm.dispatch_mouse_event_at_point_with_pointer(
                80.0,
                80.0,
                event,
                button,
                Some(buttons),
                click_count,
                0.0,
                0.0,
                crate::runtime::RendererPointerEventProperties {
                    pointer_id: 17,
                    pointer_type: "mouse".to_owned(),
                    pressure,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|error| panic!("{mode}, child {in_child}, {event}: {error}"));
        }
        assert_eq!(
            vm.eval("JSON.stringify(compatibilityMouseEvents())")
                .unwrap(),
            r#"[["pointerdown",true,true],["mousedown",true,true,true,true,true,0,1,80,80]]"#,
            "{mode}, child {in_child}"
        );
    }
}

#[test]
fn compatibility_mouse_targets_follow_the_preceding_pointer_path_after_removal() {
    assert_compatibility_mouse_targets(false);
}

#[test]
fn compatibility_mouse_targets_preserve_child_document_identity_and_realm() {
    assert_compatibility_mouse_targets(true);
}
