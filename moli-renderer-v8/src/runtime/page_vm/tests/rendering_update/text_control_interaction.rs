use super::*;
use crate::runtime::{
    RendererDevToolsPageCommand, RendererPageCommand, RendererPointerEventProperties,
};
use moli_page_types::LayoutPolicy;

fn editor_page(loader: &crate::network::ResourceRequestClient) -> PageVm {
    let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
        loader,
        Url::parse("https://example.com/text-control-interaction").unwrap(),
    );
    page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
    page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 480,
        inner_height: 250,
        device_pixel_ratio: 1.0,
        ..Default::default()
    }))
    .unwrap();
    page.vm_mut()
        .eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0}
input,textarea{display:block;margin:0;position:absolute;left:16px;top:16px;
  width:260px;height:24px;box-sizing:border-box;border:0;padding:0;
  font-family:monospace;font-size:20px;line-height:24px;resize:none}
textarea{top:64px;height:100px}
#secret{top:180px}
</style>`;
document.body.innerHTML = '<input id="field" value="alpha beta gamma"><textarea id="area">short\n\nlonger words</textarea><input id="secret" type="password" value="A😀éZ">';
"#,
        )
        .unwrap();
    page.vm_mut().sync_live_document_style_sources();
    page
}

fn mouse(page: &mut PageVm, event: &str, point: (f64, f64), count: i32, modifiers: u8) {
    page.dispatch_renderer_page_command(RendererPageCommand::DevTools(
        RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
            x: point.0,
            y: point.1,
            event_name: event.to_owned(),
            button: if event == "mousemove" { -1 } else { 0 },
            buttons: Some(i32::from(event != "mouseup")),
            click_count: count,
            delta_x: 0.0,
            delta_y: 0.0,
            pointer: RendererPointerEventProperties::default(),
            modifiers,
            intercept_drags: false,
        },
    ))
    .unwrap();
}

fn click(page: &mut PageVm, point: (f64, f64), count: i32, modifiers: u8) {
    mouse(page, "mousedown", point, count, modifiers);
    mouse(page, "mouseup", point, count, modifiers);
}

fn selection(page: &mut PageVm, control: &str) -> String {
    page.vm_mut()
        .eval(&format!(
            "[{control}.selectionStart,{control}.selectionEnd,{control}.selectionDirection].join(':')"
        ))
        .unwrap()
}

fn character_point(page: &mut PageVm, control: &str, index: usize) -> (f64, f64) {
    editor_point(page, control, EditorPoint::Character(index, 0.2))
}

enum EditorPoint {
    Character(usize, f32),
    AfterLine(usize),
}

fn editor_point(page: &mut PageVm, control: &str, point: EditorPoint) -> (f64, f64) {
    page.vm_mut()
        .with_default_context_scope_for_test(|_, host| {
            let host = unsafe { &*host };
            host.ensure_observable_layout()?;
            let control = host.dom_host().element_handle_by_id(control).unwrap();
            let point = host
                .with_latest_layout_tree_for_document(host.document_handle(), |tree| {
                    let control_box = tree.source_output(control).unwrap().principal_box.unwrap();
                    let fragment = match point {
                        EditorPoint::Character(index, _) => tree.fragments.iter().filter(|fragment| {
                            let moli_layout::LayoutFragmentKind::Text { box_id, .. } = fragment.kind else {
                                return false;
                            };
                            fragment.rect.width > 0.0
                                && tree.box_geometry(box_id)
                                    .and_then(|text| tree.box_geometry(text.parent?))
                                    .is_some_and(|editor| editor.parent == Some(control_box))
                        }).nth(index),
                        EditorPoint::AfterLine(index) => tree.fragments.iter().find(|fragment| {
                            matches!(fragment.kind, moli_layout::LayoutFragmentKind::Line {
                                owner, line_index, ..
                            } if line_index == index && tree.box_geometry(owner).is_some_and(|editor|
                                editor.parent == Some(control_box)))
                        }),
                    }.unwrap();
                    let x = match point {
                        EditorPoint::Character(_, fraction) => fragment.rect.x + fragment.rect.width * fraction,
                        EditorPoint::AfterLine(_) => fragment.rect.right() + 10.0,
                    };
                    let local = moli_layout::LayoutPoint::new(x, fragment.rect.y + fragment.rect.height * 0.5);
                    tree.coordinate_space(fragment.coordinate_space)
                        .unwrap()
                        .local_to_viewport
                        .map_point(local)
                })
                .unwrap();
            Ok((f64::from(point.x), f64::from(point.y)))
        })
        .unwrap()
}

#[test]
fn text_control_pointer_places_caret_and_extends_a_selection() {
    run_page_vm_large_stack_async_test("text-control-pointer-selection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        let [two, three, six, nine, ten] =
            [2, 3, 6, 9, 10].map(|index| character_point(&mut page, "field", index));
        page.vm_mut().eval("field.focus(); field.select()").unwrap();
        mouse(&mut page, "mousedown", three, 1, 0);
        assert_eq!(selection(&mut page, "field"), "0:16:none");
        mouse(&mut page, "mouseup", three, 1, 0);
        assert_eq!(selection(&mut page, "field"), "3:3:none");

        mouse(&mut page, "mousedown", six, 1, 0);
        mouse(&mut page, "mousemove", ten, 0, 0);
        let (forward, backward, extended) = if cfg!(target_os = "macos") {
            ("none", "none", "0:9:none")
        } else {
            ("forward", "backward", "6:9:forward")
        };
        assert_eq!(selection(&mut page, "field"), format!("6:10:{forward}"));
        mouse(&mut page, "mousemove", (4.0, six.1), 0, 0);
        mouse(&mut page, "mouseup", (4.0, six.1), 1, 0);
        assert_eq!(selection(&mut page, "field"), format!("0:6:{backward}"));

        click(&mut page, nine, 1, 8);
        assert_eq!(selection(&mut page, "field"), extended);
        page.vm_mut()
            .eval(
                "field.addEventListener('mousedown', event => event.preventDefault(), {once:true})",
            )
            .unwrap();
        click(&mut page, two, 1, 0);
        assert_eq!(selection(&mut page, "field"), extended);

        page.vm_mut().eval("field.readOnly = true").unwrap();
        click(&mut page, two, 1, 0);
        assert_eq!(selection(&mut page, "field"), "2:2:none");
    });
}

#[test]
fn text_control_release_respects_selection_changes_even_when_endpoints_match() {
    run_page_vm_large_stack_async_test("text-control-release-selection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        for control in ["field", "area"] {
            for (handler, range, typed) in [
                (
                    "this.setSelectionRange(0,0); this.setSelectionRange(0,3,'forward')",
                    "0:3:forward",
                    "Xdef",
                ),
                ("this.selectionDirection='backward'", "0:3:backward", "Xdef"),
                (
                    "this.selectionDirection='backward'; this.selectionDirection='forward'",
                    "0:3:forward",
                    "Xdef",
                ),
                (
                    "this.setSelectionRange(0,3,'forward')",
                    "1:1:none",
                    "aXbcdef",
                ),
            ] {
                page.vm_mut().eval(&format!(
                    "{control}.value='abcdef'; {control}.focus(); {control}.setSelectionRange(0,3,'forward');
                     {control}.onmouseup = function() {{ {handler} }}"
                )).unwrap();
                let point = character_point(&mut page, control, 1);
                click(&mut page, point, 1, 0);
                assert_eq!(selection(&mut page, control), range, "{control} {handler}");
                assert!(page.vm_mut().insert_text_into_active_control("X").unwrap());
                assert_eq!(
                    page.vm_mut().eval(&format!("{control}.value")).unwrap(),
                    typed
                );
            }
        }
    });
}

#[test]
fn text_control_mouse_preserves_focus_ranges_until_the_next_click() {
    run_page_vm_large_stack_async_test("text-control-focus-selection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for (control, event, inside, preselected) in [
            ("field", "focus", false, false),
            ("area", "focusin", false, false),
            ("field", "focus", true, false),
            ("field", "focus", false, true),
            ("area", "focusin", true, true),
        ] {
            let mut page = editor_page(&loader);
            page.vm_mut().eval(&format!(
                "{control}.value='abcdef'; {control}.addEventListener('{event}', () => {control}.setSelectionRange(0,1))"
            )).unwrap();
            if preselected {
                page.vm_mut()
                    .eval(&format!("{control}.setSelectionRange(0,1)"))
                    .unwrap();
            }
            let end = editor_point(&mut page, control, EditorPoint::Character(5, 0.8));
            let first = if inside {
                character_point(&mut page, control, 0)
            } else {
                end
            };
            let case = format!("{control} {event}, inside={inside}, preselected={preselected}");
            for action in ["mousedown", "mouseup"] {
                mouse(&mut page, action, first, 1, 0);
                assert_eq!(selected_value(&mut page, control), "a", "{case} {action}");
            }
            assert!(page.vm_mut().insert_text_into_active_control("X").unwrap());
            assert_eq!(
                page.vm_mut().eval(&format!("{control}.value")).unwrap(),
                "Xbcdef",
                "{case}"
            );

            page.vm_mut()
                .eval(&format!("{control}.setSelectionRange(0,1)"))
                .unwrap();
            click(&mut page, end, 1, 0);
            assert_eq!(selection(&mut page, control), "6:6:none");
        }
    });
}

#[test]
fn text_control_mouse_distinguishes_focus_range_writes_from_cached_selection() {
    run_page_vm_large_stack_async_test("text-control-focus-scope", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let append = ("6:6:none", "abcdefX");
        let replace = ("0:1:none", "Xbcdef");
        for (setup, (range, expected)) in [
            ("", append),
            (
                "field.onmousedown = () => field.setSelectionRange(0, 1)",
                append,
            ),
            ("field.onfocus = () => area.setSelectionRange(0, 1)", append),
            (
                "field.onfocus = () => field.setSelectionRange(0, 0)",
                append,
            ),
            ("field.onfocus = () => field.selectionStart = 0", append),
            ("field.onfocus = () => field.selectionEnd = 1", replace),
            (
                "field.onfocus = () => { field.selectionStart = 0; field.selectionEnd = 1 }",
                replace,
            ),
            (
                "field.onfocus = () => { field.setSelectionRange(0, 1); area.setSelectionRange(0, 1) }",
                replace,
            ),
        ] {
            let mut page = editor_page(&loader);
            page.vm_mut()
                .eval(&format!(
                    "field.value = 'abcdef'; field.setSelectionRange(0, 1); {setup}"
                ))
                .unwrap();
            let end = editor_point(&mut page, "field", EditorPoint::Character(5, 0.8));
            for action in ["mousedown", "mouseup"] {
                mouse(&mut page, action, end, 1, 0);
                assert_eq!(selection(&mut page, "field"), range, "{setup} {action}");
            }
            assert!(page.vm_mut().insert_text_into_active_control("X").unwrap());
            assert_eq!(
                page.vm_mut().eval("field.value").unwrap(),
                expected,
                "{setup}"
            );
        }
    });
}

#[test]
fn text_control_drag_revalidates_anchor_after_value_change() {
    run_page_vm_large_stack_async_test("text-control-drag-value", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        for value in ["😀", "e\u{301}"] {
            page.vm_mut().eval(&format!(
                "field.value='ab'; field.addEventListener('mousemove', () => field.value='{value}', {{once:true}})"
            )).unwrap();
            let start = character_point(&mut page, "field", 1);
            let end = (240.0, start.1);
            mouse(&mut page, "mousedown", start, 1, 0);
            assert_eq!(selection(&mut page, "field"), "1:1:none");
            mouse(&mut page, "mousemove", end, 0, 0);
            mouse(&mut page, "mouseup", end, 1, 0);
            let range = selection(&mut page, "field");
            assert!(page.vm_mut().insert_text_into_active_control("X").unwrap());
            assert_eq!(
                page.vm_mut().eval("field.value").unwrap(),
                format!("{value}X")
            );
            assert_eq!(range, "2:2:none");
        }
    });
}

#[test]
fn text_control_release_uses_live_layout_and_preserves_a_script_selection() {
    run_page_vm_large_stack_async_test("text-control-release", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        let point = character_point(&mut page, "field", 6);
        page.vm_mut()
            .eval("field.focus(); field.select(); field.onmouseup = () => field.style.fontSize = '32px'")
            .unwrap();
        mouse(&mut page, "mousedown", point, 1, 0);
        assert_eq!(selection(&mut page, "field"), "0:16:none");
        mouse(&mut page, "mouseup", point, 1, 0);
        let released = selection(&mut page, "field");
        page.vm_mut()
            .eval("field.onmouseup = null; field.setSelectionRange(0,0)")
            .unwrap();
        click(&mut page, point, 1, 0);
        let fresh = selection(&mut page, "field");
        assert_ne!(fresh, "6:6:none");
        assert_eq!(released, fresh);

        page.vm_mut()
            .eval("field.select(); field.onmouseup = () => field.setSelectionRange(1,3)")
            .unwrap();
        click(&mut page, point, 1, 0);
        assert_eq!(selection(&mut page, "field"), "1:3:none");
    });
}

#[test]
fn text_control_nested_in_an_editing_host_owns_the_mouse_gesture() {
    run_page_vm_large_stack_async_test("text-control-inside-editor", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        page.vm_mut()
            .eval(
                r#"
            const editor = document.createElement('div');
            editor.contentEditable = 'true';
            editor.textContent = 'outer';
            document.body.append(editor);
            editor.append(field);
            editor.focus();
            getSelection().collapse(editor.firstChild, 0);
        "#,
            )
            .unwrap();
        let point = character_point(&mut page, "field", 3);
        click(&mut page, point, 1, 0);
        assert_eq!(selection(&mut page, "field"), "3:3:none");
        assert!(page.vm_mut().insert_text_into_active_control("!").unwrap());
        assert_eq!(
            page.vm_mut()
                .eval("field.value + ':' + editor.textContent")
                .unwrap(),
            "alp!ha beta gamma:outer"
        );
    });
}

#[test]
fn text_control_pointer_uses_editor_lines_and_password_value_offsets() {
    run_page_vm_large_stack_async_test("text-control-pointer-geometry", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        let longer = character_point(&mut page, "area", 9);
        let bullet = character_point(&mut page, "secret", 2);
        let short_line = editor_point(&mut page, "area", EditorPoint::AfterLine(0));
        let blank_line = editor_point(&mut page, "area", EditorPoint::AfterLine(1));
        click(&mut page, short_line, 1, 0);
        assert_eq!(selection(&mut page, "area"), "5:5:none");
        click(&mut page, blank_line, 1, 0);
        assert_eq!(selection(&mut page, "area"), "6:6:none");
        click(&mut page, longer, 1, 0);
        assert_eq!(selection(&mut page, "area"), "11:11:none");

        click(&mut page, bullet, 1, 0);
        assert_eq!(selection(&mut page, "secret"), "3:3:none");

        page.vm_mut()
            .eval("secret.value = 'Aß👩‍💻e\u{0301}Z'; secret.style.textTransform = 'uppercase'")
            .unwrap();
        let start = character_point(&mut page, "secret", 3);
        let end = editor_point(&mut page, "secret", EditorPoint::Character(3, 0.8));
        click(&mut page, start, 1, 0);
        assert_eq!(selection(&mut page, "secret"), "2:2:none");
        click(&mut page, end, 1, 0);
        assert_eq!(selection(&mut page, "secret"), "7:7:none");
    });
}

#[test]
fn text_control_pointer_caret_stays_outside_graphemes() {
    run_page_vm_large_stack_async_test("text-control-pointer-graphemes", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        for (grapheme, offset) in [("e\u{0301}", 2), ("👩‍💻", 5)] {
            let value = serde_json::to_string(&format!("{grapheme}X")).unwrap();
            page.vm_mut().eval(&format!("field.value={value}")).unwrap();
            let start = character_point(&mut page, "field", 0);
            let end = editor_point(&mut page, "field", EditorPoint::Character(0, 0.8));
            click(&mut page, start, 1, 0);
            assert_eq!(selection(&mut page, "field"), "0:0:none");
            click(&mut page, end, 1, 0);
            assert_eq!(
                selection(&mut page, "field"),
                format!("{offset}:{offset}:none")
            );
            assert!(page.vm_mut().insert_text_into_active_control("!").unwrap());
            assert_eq!(
                page.vm_mut().eval("field.value").unwrap(),
                format!("{grapheme}!X"),
            );
        }
    });
}

#[test]
fn text_control_multiclick_selects_words_and_paragraphs() {
    run_page_vm_large_stack_async_test("text-control-multiclick", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        let beta = character_point(&mut page, "field", 7);
        let gamma = character_point(&mut page, "field", 13);
        page.vm_mut()
            .eval("window.doubleClicks=[];field.addEventListener('dblclick', e => doubleClicks.push(e.detail))")
            .unwrap();
        click(&mut page, beta, 1, 0);
        click(&mut page, beta, 2, 0);
        assert_eq!(selected_value(&mut page, "field"), "beta");
        click(&mut page, beta, 3, 0);
        assert_eq!(selected_value(&mut page, "field"), "alpha beta gamma");
        assert_eq!(page.vm_mut().eval("doubleClicks.join(':')").unwrap(), "2");

        click(&mut page, beta, 1, 0);
        mouse(&mut page, "mousedown", beta, 2, 0);
        mouse(&mut page, "mousemove", gamma, 0, 0);
        mouse(&mut page, "mouseup", gamma, 2, 0);
        assert_eq!(selected_value(&mut page, "field"), "beta gamma");

        let short = character_point(&mut page, "area", 2);
        click(&mut page, short, 3, 0);
        assert_eq!(selected_value(&mut page, "area"), "short\n");
        let longer = character_point(&mut page, "area", 9);
        click(&mut page, longer, 3, 0);
        assert_eq!(selected_value(&mut page, "area"), "longer words");
    });
}

fn selected_value(page: &mut PageVm, control: &str) -> String {
    page.vm_mut()
        .eval(&format!(
            "{control}.value.slice({control}.selectionStart, {control}.selectionEnd)"
        ))
        .unwrap()
}

fn key(page: &mut PageVm, key: &str, modifiers: moli_input::InputModifiers) {
    page.vm_mut()
        .dispatch_key_event("keydown", key, key, "", modifiers.bits(), false, false)
        .unwrap();
}

#[test]
fn textarea_vertical_arrows_keep_the_column_and_extend_without_editing() {
    use moli_input::InputModifiers as Modifiers;
    run_page_vm_large_stack_async_test("textarea-vertical-arrows", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        page.vm_mut()
            .eval(
                r#"
            area.readOnly = true;
            area.value = "abcde\nx\nabcde";
            area.focus();
            area.setSelectionRange(4, 4);
            let edits = 0;
            area.onbeforeinput = area.oninput = () => edits++;
        "#,
            )
            .unwrap();
        for (arrow, expected) in [
            ("ArrowDown", "7:7:none"),
            ("ArrowDown", "12:12:none"),
            ("ArrowUp", "7:7:none"),
            ("ArrowUp", "4:4:none"),
        ] {
            key(&mut page, arrow, Modifiers::NONE);
            assert_eq!(selection(&mut page, "area"), expected);
        }
        key(&mut page, "ArrowDown", Modifiers::SHIFT);
        assert_eq!(selection(&mut page, "area"), "4:7:forward");
        key(&mut page, "ArrowUp", Modifiers::SHIFT);
        assert_eq!(selection(&mut page, "area"), "4:4:none");
        assert_eq!(page.vm_mut().eval("edits").unwrap(), "0");

        page.vm_mut()
            .eval(
                r#"
            area.readOnly = false;
            area.value = "ab\n\ne\u0301😀z";
            area.setSelectionRange(2, 2);
        "#,
            )
            .unwrap();
        key(&mut page, "ArrowDown", Modifiers::NONE);
        assert_eq!(selection(&mut page, "area"), "3:3:none");
        key(&mut page, "ArrowDown", Modifiers::NONE);
        assert_eq!(selection(&mut page, "area"), "8:8:none");
        key(&mut page, "ArrowLeft", Modifiers::NONE);
        key(&mut page, "ArrowUp", Modifiers::SHIFT);
        key(&mut page, "ArrowUp", Modifiers::SHIFT);
        assert_eq!(selection(&mut page, "area"), "1:6:backward");
    });
}

#[test]
fn text_control_keyboard_moves_by_grapheme_word_and_line() {
    use moli_input::InputModifiers as Modifiers;
    run_page_vm_large_stack_async_test("text-control-keyboard-selection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        page.vm_mut()
            .eval("field.focus();field.setSelectionRange(0,0)")
            .unwrap();
        let word_modifier = if cfg!(target_os = "macos") {
            Modifiers::ALT
        } else {
            Modifiers::CONTROL
        };
        key(&mut page, "ArrowRight", word_modifier);
        let first_word_edge = if cfg!(target_os = "windows") {
            "6:6:none"
        } else {
            "5:5:none"
        };
        assert_eq!(selection(&mut page, "field"), first_word_edge);
        key(&mut page, "ArrowRight", word_modifier | Modifiers::SHIFT);
        let extended_word = if cfg!(target_os = "windows") {
            "beta "
        } else {
            " beta"
        };
        assert_eq!(selected_value(&mut page, "field"), extended_word);

        page.vm_mut()
            .eval("field.value='é😀Z';field.setSelectionRange(0,0)")
            .unwrap();
        key(&mut page, "ArrowRight", Modifiers::NONE);
        assert_eq!(selection(&mut page, "field"), "2:2:none");
        key(&mut page, "ArrowRight", Modifiers::SHIFT);
        assert_eq!(selected_value(&mut page, "field"), "😀");

        page.vm_mut()
            .eval("area.focus();area.setSelectionRange(11,11)")
            .unwrap();
        let (key_name, mods) = if cfg!(target_os = "macos") {
            ("ArrowLeft", Modifiers::META)
        } else {
            ("Home", Modifiers::NONE)
        };
        key(&mut page, key_name, mods);
        assert_eq!(selection(&mut page, "area"), "7:7:none");
        key(&mut page, "End", Modifiers::SHIFT);
        assert_eq!(selected_value(&mut page, "area"), "longer words");
    });
}

#[test]
#[cfg(target_os = "windows")]
fn text_control_word_extension_stops_before_a_line_break() {
    use moli_input::InputModifiers as Modifiers;
    run_page_vm_large_stack_async_test("text-control-word-newline", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        page.vm_mut()
            .eval("area.value='foo\\nbar';area.focus();area.setSelectionRange(1,1)")
            .unwrap();
        key(
            &mut page,
            "ArrowRight",
            Modifiers::CONTROL | Modifiers::SHIFT,
        );
        assert_eq!(selected_value(&mut page, "area"), "oo");
        assert!(page.vm_mut().insert_text_into_active_control("X").unwrap());
        assert_eq!(page.vm_mut().eval("area.value").unwrap(), "fX\nbar");
    });
}

#[test]
fn text_control_word_movement_stops_at_emoji_and_punctuation_runs() {
    use moli_input::InputModifiers as Modifiers;
    run_page_vm_large_stack_async_test("text-control-word-symbols", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        let word = if cfg!(target_os = "macos") {
            Modifiers::ALT
        } else {
            Modifiers::CONTROL
        };
        page.vm_mut().eval("field.focus()").unwrap();
        for symbols in ["😂", "👨‍👩‍👧‍👦", "...!?", "😂!?"] {
            let end = 4 + symbols.encode_utf16().count();
            let next = end + usize::from(cfg!(target_os = "windows"));
            page.vm_mut()
                .eval(&format!(
                    "field.value='abc {symbols} def';field.setSelectionRange(4,4)"
                ))
                .unwrap();
            key(&mut page, "ArrowRight", word);
            assert_eq!(
                selection(&mut page, "field"),
                format!("{next}:{next}:none"),
                "{symbols}"
            );
            key(&mut page, "ArrowLeft", word);
            assert_eq!(selection(&mut page, "field"), "4:4:none", "{symbols}");
            key(&mut page, "ArrowRight", word | Modifiers::SHIFT);
            assert_eq!(
                selection(&mut page, "field"),
                format!("4:{next}:forward"),
                "{symbols}"
            );
            assert!(page.vm_mut().insert_text_into_active_control("X").unwrap());
            let expected = if cfg!(target_os = "windows") {
                "abc Xdef"
            } else {
                "abc X def"
            };
            assert_eq!(
                page.vm_mut().eval("field.value").unwrap(),
                expected,
                "{symbols}"
            );
        }
        for (value, selected) in [
            ("abc,def", ","),
            ("abc.def", "."),
            ("abc:def", ":"),
            ("1.25", "1.25"),
        ] {
            page.vm_mut()
                .eval(&format!(
                    "field.value='{value}';field.setSelectionRange(4,4)"
                ))
                .unwrap();
            key(&mut page, "ArrowLeft", word | Modifiers::SHIFT);
            assert_eq!(selected_value(&mut page, "field"), selected, "{value}");
        }
    });
}

#[cfg(target_os = "macos")]
#[test]
fn text_control_reversing_word_selection_returns_to_the_anchor() {
    use moli_input::InputModifiers as Modifiers;
    run_page_vm_large_stack_async_test("text-control-word-selection-anchor", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = editor_page(&loader);
        page.vm_mut()
            .eval("field.focus();field.value='alpha';field.setSelectionRange(2,2)")
            .unwrap();
        let modifiers = Modifiers::ALT | Modifiers::SHIFT;
        key(&mut page, "ArrowLeft", modifiers);
        assert_eq!(selection(&mut page, "field"), "0:2:backward");
        key(&mut page, "ArrowRight", modifiers);
        assert_eq!(selection(&mut page, "field"), "2:2:none");
        key(&mut page, "ArrowRight", modifiers);
        assert_eq!(selection(&mut page, "field"), "2:5:forward");
        key(&mut page, "ArrowLeft", modifiers);
        assert_eq!(selection(&mut page, "field"), "2:2:none");
    });
}
