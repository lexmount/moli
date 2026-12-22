use super::*;
use crate::RendererInputDispatchOutcome;

fn mouse(
    vm: &mut StandaloneScriptVmHarness,
    event: &str,
) -> anyhow::Result<RendererInputDispatchOutcome> {
    vm.dispatch_mouse_event_at_point(
        60.0,
        60.0,
        event,
        0,
        Some(i32::from(event == "mousedown")),
        0.0,
        0.0,
    )
}

fn click_at(vm: &mut StandaloneScriptVmHarness, x: f64) {
    for event in ["mousedown", "mouseup"] {
        vm.dispatch_mouse_event_at_point(
            x,
            60.0,
            event,
            0,
            Some(i32::from(event == "mousedown")),
            0.0,
            0.0,
        )
        .unwrap();
    }
}

#[test]
fn mouse_focus_on_a_tall_pane_keeps_the_viewport_in_place() {
    for policy in [
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_parsed_test_vm(
            "https://mouse-focus.test/",
            r#"<!doctype html><body style="margin:0">
            <header style="height:40px"></header>
            <main id=pane tabindex=0 style="height:4000px">
                <div style="width:400px;height:100%">Content</div>
            </main>"#,
        );
        vm.set_layout_policy(policy);
        vm.eval("pane.addEventListener('click', () => window.clickedAt = scrollY)")
            .unwrap();
        refresh_layout_for_test(&mut vm);

        // The right gutter hits the pane directly. The left side hits its child.
        for x in [740.0, 60.0] {
            vm.eval("pane.blur(); window.clickedAt = null").unwrap();
            click_at(&mut vm, x);
            assert_eq!(
                vm.eval("JSON.stringify([document.activeElement === pane, clickedAt, scrollY])")
                    .unwrap(),
                "[true,0,0]",
                "{policy:?} at {x}"
            );
        }
    }
}

#[test]
fn mouse_focus_still_reveals_a_shadow_delegate_outside_the_viewport() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-focus.test/",
        r#"<!doctype html><div id=host></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        r#"
        const root = host.attachShadow({ mode: "open", delegatesFocus: true });
        root.innerHTML = '<div style="height:3000px"></div><button>Go</button>';
        "#,
    )
    .unwrap();
    refresh_layout_for_test(&mut vm);
    mouse(&mut vm, "mousedown").unwrap();
    assert_eq!(
        vm.eval("root.activeElement === root.querySelector('button') && scrollY > 0")
            .unwrap(),
        "true"
    );
}

fn check_tab_from_mouse_hit(setup: &str, after_click: &str, expected: [&str; 3]) {
    let [focused, forward, backward] = expected;
    for (reverse, target) in [(false, forward), (true, backward)] {
        let mut vm = new_parsed_test_vm(
            "https://mouse-tab.test/",
            r#"<!doctype html>
            <style>#mark { position:absolute; left:20px; top:40px; width:100px; height:40px }</style>
            <button id=prev>previous</button>
            <div id=box tabindex=0>
                <button id=first>first</button>
                <span id=mark>between</span>
                <button id=second>second</button>
            </div>
            <button id=next>next</button>
            <button id=end>end</button>"#,
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval("document.addEventListener('mousedown', e => window.pressed = e.target.id)")
            .unwrap();
        vm.eval(setup).unwrap();
        refresh_layout_for_test(&mut vm);
        click_at(&mut vm, 60.0);
        assert_eq!(vm.eval("pressed").unwrap(), "mark");
        vm.eval(after_click).unwrap();
        assert_eq!(
            vm.eval("document.activeElement.id").unwrap(),
            focused,
            "{setup}"
        );
        vm.dispatch_key_event(
            "keydown",
            "Tab",
            "Tab",
            "",
            if reverse { 8 } else { 0 },
            false,
            false,
        )
        .unwrap();
        assert_eq!(
            vm.eval("document.activeElement.id").unwrap(),
            target,
            "{setup} / {after_click}, reverse={reverse}"
        );
    }
}

#[test]
fn mouse_tab_starts_at_a_descendant_of_the_focused_element() {
    let inside = ["box", "second", "first"];
    check_tab_from_mouse_hit("box.focus()", "", inside);
    check_tab_from_mouse_hit("prev.focus()", "", inside);
    check_tab_from_mouse_hit("box.focus()", "mark.remove()", inside);
    check_tab_from_mouse_hit("box.tabIndex = -1; box.focus()", "", inside);
    check_tab_from_mouse_hit(
        "box.removeAttribute('tabindex'); prev.focus()",
        "",
        ["", "second", "first"],
    );
}

#[test]
fn mouse_tab_leaves_the_focused_element_in_tabindex_order() {
    check_tab_from_mouse_hit("first.remove(); box.focus()", "", ["box", "second", "prev"]);
    check_tab_from_mouse_hit("second.remove(); box.focus()", "", ["box", "next", "first"]);
    check_tab_from_mouse_hit(
        r#"
        first.remove();
        second.remove();
        prev.tabIndex = box.tabIndex = next.tabIndex = 1;
        box.insertAdjacentHTML('beforebegin', '<button tabindex=2 id=earlier>earlier</button>');
        box.insertAdjacentHTML('afterend', '<button tabindex=2 id=later>later</button>');
        "#,
        "",
        ["box", "next", "prev"],
    );
}

#[test]
fn mouse_tab_respects_canceled_presses_and_subsequent_focus() {
    check_tab_from_mouse_hit(
        "box.focus(); mark.onmousedown = e => e.preventDefault()",
        "",
        ["box", "first", "prev"],
    );
    check_tab_from_mouse_hit("box.focus()", "next.focus()", ["next", "end", "second"]);
    check_tab_from_mouse_hit(
        "box.onfocus = () => next.focus()",
        "",
        ["next", "end", "second"],
    );
}

fn document_mouse_selection_fixture() -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://mouse-selection.test/",
        r#"<!doctype html><body style="margin:0;font:20px/40px monospace">
        <div id=first>one</div><div id=middle><span id=words>two</span></div><div id=last>three</div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        r#"
        const selection = getSelection();
        const starts = [];
        document.addEventListener('selectstart', e => {
            starts.push([e.target === words.firstChild, e.isTrusted, e.cancelable]);
        });
        "#,
    )
    .unwrap();
    vm
}

fn selection_mouse(vm: &mut StandaloneScriptVmHarness, event: &str, x: f64, y: f64) {
    vm.dispatch_mouse_event_at_point(
        x,
        y,
        event,
        if event == "mousemove" { -1 } else { 0 },
        Some(i32::from(event != "mouseup")),
        0.0,
        0.0,
    )
    .unwrap();
}

#[test]
fn realtime_mouse_selection_keeps_its_anchor_when_reversing_across_blocks() {
    let mut vm = document_mouse_selection_fixture();
    selection_mouse(&mut vm, "mousedown", 1.0, 60.0);
    selection_mouse(&mut vm, "mousemove", 250.0, 100.0);
    let state = r#"JSON.stringify([selection.anchorNode === words.firstChild, selection.anchorOffset,
        selection.focusNode.parentNode.id, selection.focusOffset, selection.direction, String(selection)])"#;
    assert_eq!(
        vm.eval(state).unwrap(),
        r#"[true,0,"last",5,"forward","two\nthree"]"#
    );
    selection_mouse(&mut vm, "mousemove", 1.0, 20.0);
    selection_mouse(&mut vm, "mouseup", 1.0, 20.0);
    // The range ends at the start of the next block, including its line break.
    assert_eq!(
        vm.eval(state).unwrap(),
        r#"[true,0,"first",0,"backward","one\n"]"#
    );
    assert_eq!(
        vm.eval("JSON.stringify(starts)").unwrap(),
        "[[true,true,true]]"
    );
    // Click the page background outside the painted text.
    click_at(&mut vm, 250.0);
    assert_eq!(vm.eval("selection.isCollapsed").unwrap(), "true");
}

#[test]
fn realtime_mouse_selection_respects_page_defaults_and_native_drags() {
    for (setup, starts) in [
        ("middle.style.userSelect = 'none'", "0"),
        ("middle.draggable = true", "0"),
        ("middle.onmousedown = e => e.preventDefault()", "0"),
        (
            "document.addEventListener('selectstart', e => e.preventDefault())",
            "1",
        ),
        (
            "document.addEventListener('selectstart', () => words.remove())",
            "1",
        ),
    ] {
        let mut vm = document_mouse_selection_fixture();
        vm.eval(setup).unwrap();
        selection_mouse(&mut vm, "mousedown", 1.0, 60.0);
        selection_mouse(&mut vm, "mousemove", 250.0, 100.0);
        selection_mouse(&mut vm, "mouseup", 250.0, 100.0);
        assert_eq!(vm.eval("starts.length").unwrap(), starts, "{setup}");
        assert_eq!(vm.eval("selection.rangeCount").unwrap(), "0", "{setup}");
    }
}

#[test]
fn realtime_mouse_selection_pauses_over_a_user_select_none_gap() {
    let mut vm = document_mouse_selection_fixture();
    vm.eval(
        r#"
        document.body.style.userSelect = 'none';
        first.style.userSelect = middle.style.userSelect = 'text';
        first.style.marginBottom = '60px';
        "#,
    )
    .unwrap();

    selection_mouse(&mut vm, "mousedown", 1.0, 20.0);
    selection_mouse(&mut vm, "mousemove", 100.0, 55.0);
    assert_eq!(vm.eval("selection.isCollapsed").unwrap(), "true");

    selection_mouse(&mut vm, "mousemove", 100.0, 20.0);
    assert_eq!(vm.eval("String(selection)").unwrap(), "one");
    selection_mouse(&mut vm, "mousemove", 1.0, 55.0);
    assert_eq!(vm.eval("String(selection)").unwrap(), "one");

    selection_mouse(&mut vm, "mousemove", 100.0, 120.0);
    selection_mouse(&mut vm, "mouseup", 100.0, 120.0);
    assert_eq!(vm.eval("String(selection)").unwrap(), "one\ntwo");
}

#[test]
fn realtime_mouse_selection_skips_unselectable_text_in_both_paint_and_copy() {
    let mut vm = document_mouse_selection_fixture();
    vm.eval("middle.style.userSelect = 'none'").unwrap();
    selection_mouse(&mut vm, "mousedown", 1.0, 20.0);
    selection_mouse(&mut vm, "mousemove", 250.0, 100.0);
    selection_mouse(&mut vm, "mouseup", 250.0, 100.0);
    assert_eq!(vm.eval("String(selection)").unwrap(), "one\nthree");

    let snapshot = vm
        .screenshot_layout_snapshot(moli_layout::PaintViewport::new(300, 120, 1.0))
        .unwrap()
        .unwrap();
    let image = moli_paint::raster_snapshot(&snapshot).unwrap();
    let highlighted: Vec<_> = image
        .rgba
        .chunks_exact(40 * image.width as usize * 4)
        .map(|line| line.as_chunks::<4>().0.contains(&[180, 213, 255, 255]))
        .collect();
    assert_eq!(highlighted, [true, false, true]);
}

#[test]
fn realtime_mouse_selection_stops_when_a_handler_replaces_the_range() {
    let mut vm = document_mouse_selection_fixture();
    vm.eval("document.addEventListener('mousemove', () => selection.selectAllChildren(first), {once:true})").unwrap();
    selection_mouse(&mut vm, "mousedown", 1.0, 60.0);
    selection_mouse(&mut vm, "mousemove", 100.0, 60.0);
    selection_mouse(&mut vm, "mousemove", 250.0, 100.0);
    selection_mouse(&mut vm, "mouseup", 250.0, 100.0);
    assert_eq!(vm.eval("String(selection)").unwrap(), "one");
}

#[test]
fn realtime_mouse_places_the_caret_in_a_revealed_editing_host() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-editing.test/",
        r#"<!doctype html><section id=panel style="display:none">
        <div id=editor contenteditable style="position:absolute;left:20px;top:40px;width:300px;font:16px/40px monospace"><div><span id=leaf>ab</span></div></div>
        </section>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    assert_eq!(vm.eval("editor.getClientRects().length").unwrap(), "0");
    vm.eval(
        r#"
        panel.style.display = 'block';
        window.reads = 0;
        for (const key of ['nodeType', 'ownerDocument']) {
            Object.defineProperty(leaf.firstChild, key, {
                get() { ++reads; throw new Error('author getter'); }
            });
        }
        "#,
    )
    .unwrap();
    let selection = "JSON.stringify([document.activeElement === editor, getSelection().anchorNode === leaf.firstChild, getSelection().anchorOffset])";

    // Click the blank part of the line after the text, then its start.
    for event in ["mousedown", "mouseup"] {
        mouse(&mut vm, event).unwrap();
    }
    assert_eq!(vm.eval(selection).unwrap(), "[true,true,2]");
    assert_eq!(vm.eval("reads").unwrap(), "0");
    click_at(&mut vm, 21.0);
    assert_eq!(vm.eval(selection).unwrap(), "[true,true,0]");
    vm.eval("editor.onmousedown = e => e.preventDefault()")
        .unwrap();
    for event in ["mousedown", "mouseup"] {
        mouse(&mut vm, event).unwrap();
    }
    assert_eq!(vm.eval(selection).unwrap(), "[true,true,0]");
}

fn unfocused_mouse_editor() -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://mouse-editing.test/",
        r#"<!doctype html><div id=editor contenteditable style="position:absolute;left:20px;top:40px;width:300px;font:16px/40px monospace">ab</div>
        <div id=other contenteditable>other</div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        r#"
        window.starts = [];
        document.addEventListener('selectstart', e => {
            starts.push([e.target === editor, e.bubbles, e.cancelable, e.composed, e.isTrusted]);
        });
        "#,
    )
    .unwrap();
    vm
}

fn focused_mouse_editor() -> StandaloneScriptVmHarness {
    let mut vm = unfocused_mouse_editor();
    vm.eval("editor.focus(); getSelection().collapse(editor.firstChild, 0)")
        .unwrap();
    vm
}

#[test]
fn realtime_mouse_preserves_only_ranges_created_during_focus() {
    for (event, x, starts, selected, typed) in [
        ("focus", 160.0, "1", "a", "Xbcdef"),
        ("focusin", 160.0, "1", "a", "Xbcdef"),
        // A press on the new selection must not schedule collapse on release.
        ("focus", 23.0, "0", "a", "Xbcdef"),
        // A mousedown listener runs before the focus phase.
        ("mousedown", 160.0, "1", "", "abcdefX"),
    ] {
        let mut vm = unfocused_mouse_editor();
        vm.eval(&format!(
            r#"
            const text = editor.firstChild;
            text.data = 'abcdef';
            editor.addEventListener('{event}', () => getSelection().setBaseAndExtent(text, 0, text, 1));
            "#
        )).unwrap();
        click_at(&mut vm, x);
        assert_eq!(vm.eval("starts.length").unwrap(), starts, "{event} at {x}");
        assert_eq!(
            vm.eval("String(getSelection())").unwrap(),
            selected,
            "{event} at {x}"
        );
        assert!(vm.insert_text_into_active_control("X").unwrap());
        assert_eq!(
            vm.eval("editor.textContent").unwrap(),
            typed,
            "{event} at {x}"
        );
    }
}

#[test]
fn registered_caret_positions_retain_hit_test_coordinates() {
    let mut vm = focused_mouse_editor();
    vm.eval(
        r###"
        globalThis.position = document.caretPositionFromPoint(60, 60);
        globalThis.positionView = new Proxy(position, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["positionView"]);
    let result = vm.eval(r###"(() => {
        if (position.offsetNode !== editor.firstChild || positionView.offsetNode !== position.offsetNode ||
            positionView.offset !== position.offset) return 'boundary';
        const a = position.getClientRect();
        const b = positionView.getClientRect();
        if (a === b || a.x !== b.x || a.y !== b.y || a.width !== b.width || a.height !== b.height) return 'rect';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn realtime_mouse_selectstart_scrolling_keeps_the_original_text_boundary() {
    let mut vm = focused_mouse_editor();
    vm.eval(
        r#"
        Object.assign(editor.style, { width: '120px', height: '60px', whiteSpace: 'nowrap', overflow: 'auto' });
        editor.innerHTML = '<div>abcdefghijklmnopqrstuvwxyz0123456789</div>';
        const text = editor.firstChild.firstChild;
        const original = text.data;
        getSelection().collapse(text, 0);
        const before = document.caretPositionFromPoint(60, 60).offset;
        editor.addEventListener('selectstart', () => {
            editor.scrollLeft = 80;
            window.afterScroll = document.caretPositionFromPoint(60, 60).offset;
        });
        "#,
    ).unwrap();
    click_at(&mut vm, 60.0);
    assert_eq!(vm.eval("afterScroll > before").unwrap(), "true");
    assert_eq!(
        vm.eval("getSelection().anchorOffset === before").unwrap(),
        "true"
    );
    assert!(vm.insert_text_into_active_control("X").unwrap());
    assert_eq!(
        vm.eval("editor.textContent").unwrap(),
        vm.eval("original.slice(0, before) + 'X' + original.slice(before)")
            .unwrap()
    );
}

#[test]
fn realtime_mouse_grapheme_edges_follow_the_hit_side() {
    for (fraction, offset, typed) in [(0.2, "0", "!e\u{301}X"), (0.8, "2", "e\u{301}!X")] {
        let mut vm = focused_mouse_editor();
        let x = vm
            .eval(&format!(
                r#"
            editor.firstChild.data = 'e\u0301X';
            const range = document.createRange();
            range.setStart(editor.firstChild, 0);
            range.setEnd(editor.firstChild, 2);
            const rect = range.getBoundingClientRect();
            rect.left + rect.width * {fraction}
        "#
            ))
            .unwrap()
            .parse::<f64>()
            .unwrap();
        let hit = vm
            .eval(&format!("document.caretPositionFromPoint({x},60).offset"))
            .unwrap();
        click_at(&mut vm, x);
        let caret = vm.eval("getSelection().anchorOffset").unwrap();
        assert!(vm.insert_text_into_active_control("!").unwrap());
        assert_eq!(
            vm.eval("editor.textContent").unwrap(),
            typed,
            "click at {fraction}"
        );
        assert_eq!(caret, offset);
        assert_eq!(hit, offset);
    }
}

#[test]
fn realtime_mouse_selectstart_does_not_split_replacement_graphemes() {
    for replacement in ["😀", "e\u{301}", "👩‍👩‍👧‍👦", "🇨🇳"] {
        let mut vm = focused_mouse_editor();
        assert_eq!(
            vm.eval("document.caretPositionFromPoint(30, 60).offset")
                .unwrap(),
            "1"
        );
        vm.eval(&format!(
            "editor.addEventListener('selectstart', () => editor.firstChild.data = '{replacement}')"
        ))
        .unwrap();
        click_at(&mut vm, 30.0);
        assert_eq!(
            vm.eval("getSelection().anchorOffset").unwrap(),
            replacement.encode_utf16().count().to_string()
        );
        assert!(vm.insert_text_into_active_control("X").unwrap());
        assert_eq!(
            vm.eval("editor.textContent").unwrap(),
            format!("{replacement}X")
        );
    }
}

fn empty_mouse_editor(
    policy: moli_page_types::LayoutPolicy,
    markup: &str,
) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://empty-mouse-caret.test/",
        &format!(
            r#"<!doctype html>
            <style>
              #editor {{ position:absolute; left:20px; top:40px; }}
              #editor > :first-child {{ display:inline-block; padding:24px; vertical-align:top; }}
            </style>
            <div id="editor" contenteditable>{markup}</div>"#,
        ),
    );
    vm.set_layout_policy(policy);
    vm.eval(
        r#"
        const box = editor.firstChild;
        const selection = getSelection();
        editor.focus();
        selection.collapse(editor, 0);
        const at = node => selection.isCollapsed && selection.anchorNode === node
          && selection.anchorOffset === 0;
        "#,
    )
    .unwrap();
    vm
}

#[test]
fn mouse_places_the_editing_caret_inside_an_empty_element() {
    use moli_page_types::LayoutPolicy::{Lazy, Realtime};
    for policy in [Lazy, Realtime] {
        for markup in [
            "<strong></strong>",
            "<span><br></span>",
            "<b></b><i>following</i>",
        ] {
            let mut vm = empty_mouse_editor(policy, markup);
            vm.eval(
                "editor.addEventListener('mousedown', e => e.preventDefault(), { once: true })",
            )
            .unwrap();
            click_at(&mut vm, 35.0);
            assert_eq!(
                vm.eval("at(editor)").unwrap(),
                "true",
                "{policy:?} {markup}"
            );
            click_at(&mut vm, 35.0);
            assert_eq!(vm.eval("at(box)").unwrap(), "true", "{policy:?} {markup}");
            assert_eq!(
                vm.eval("document.execCommand('insertText', false, 'x') && box.innerHTML")
                    .unwrap(),
                "x",
                "{policy:?} {markup}"
            );
        }
        for markup in [
            "<img>",
            "<span contenteditable=false></span>",
            "<button></button>",
        ] {
            let mut vm = empty_mouse_editor(policy, markup);
            click_at(&mut vm, 35.0);
            assert_eq!(vm.eval("at(box)").unwrap(), "false", "{policy:?} {markup}");
        }
    }
}

#[test]
fn realtime_mouse_rechecks_empty_elements_after_selectstart() {
    for handler in [
        "e.preventDefault()",
        "box.textContent = 'new'",
        "box.remove()",
    ] {
        let mut vm =
            empty_mouse_editor(moli_page_types::LayoutPolicy::Realtime, "<strong></strong>");
        vm.eval(&format!(
            "const starts = []; editor.addEventListener('selectstart', e => {{ starts.push(e.target === box); {handler} }})"
        )).unwrap();
        click_at(&mut vm, 35.0);
        assert_eq!(
            vm.eval("JSON.stringify(starts)").unwrap(),
            "[true]",
            "{handler}"
        );
        assert_eq!(vm.eval("at(editor)").unwrap(), "true", "{handler}");
    }
}

#[test]
fn realtime_mouse_selectstart_controls_caret_and_insertion() {
    for (cancel, expected, typed) in [(true, "0", "Xab"), (false, "2", "abX")] {
        let mut vm = focused_mouse_editor();
        if cancel {
            vm.eval("editor.addEventListener('selectstart', e => e.preventDefault())")
                .unwrap();
        }
        mouse(&mut vm, "mousedown").unwrap();
        assert_eq!(
            vm.eval("String(getSelection().anchorOffset)").unwrap(),
            expected
        );
        mouse(&mut vm, "mouseup").unwrap();
        assert_eq!(
            vm.eval("JSON.stringify(starts)").unwrap(),
            "[[true,true,true,false,true]]"
        );
        assert!(vm.insert_text_into_active_control("X").unwrap());
        assert_eq!(vm.eval("editor.textContent").unwrap(), typed);
    }
}

#[test]
fn realtime_mouse_selectstart_revalidates_the_focused_editor_and_text() {
    for (handler, check) in [
        (
            "other.focus()",
            "document.activeElement === other && other.contains(getSelection().anchorNode)",
        ),
        (
            "editor.firstChild.data = 'a'",
            "getSelection().anchorOffset === 0",
        ),
        (
            "editor.textContent = 'new'; getSelection().collapse(editor.firstChild, 1)",
            "getSelection().anchorNode === editor.firstChild && getSelection().anchorOffset === 1",
        ),
        (
            "other.append(editor.firstChild); getSelection().collapse(editor, 0)",
            "getSelection().anchorNode === editor && getSelection().anchorOffset === 0",
        ),
    ] {
        let mut vm = focused_mouse_editor();
        vm.eval(&format!(
            "editor.addEventListener('selectstart', () => {{ {handler} }})"
        ))
        .unwrap();
        mouse(&mut vm, "mousedown").unwrap();
        assert_eq!(vm.eval("starts.length").unwrap(), "1");
        assert_eq!(vm.eval(check).unwrap(), "true", "{handler}");
    }
}

#[test]
fn realtime_mouse_selectstart_cannot_place_the_caret_in_hidden_text() {
    for style in ["display:none", "visibility:hidden"] {
        let mut vm = focused_mouse_editor();
        vm.eval(
            r#"
            editor.innerHTML = '<span id=keep>keep</span><span id=leaf>ab</span>';
            getSelection().collapse(keep.firstChild, 1);
            const before = document.caretPositionFromPoint(160, 60);
            "#,
        )
        .unwrap();
        assert_eq!(
            vm.eval("before.offsetNode === leaf.firstChild && before.offset === 2")
                .unwrap(),
            "true"
        );
        vm.eval(&format!(
            "editor.addEventListener('selectstart', () => leaf.setAttribute('style', '{style}'))"
        ))
        .unwrap();
        click_at(&mut vm, 160.0);
        assert_eq!(vm.eval("starts.length").unwrap(), "1");
        assert_eq!(
            vm.eval(
                "getSelection().anchorNode === keep.firstChild && getSelection().anchorOffset === 4"
            )
            .unwrap(),
            "true",
            "{style}"
        );
        assert!(vm.insert_text_into_active_control("X").unwrap());
        assert_eq!(vm.eval("keep.textContent").unwrap(), "keepX");
        assert_eq!(vm.eval("leaf.textContent").unwrap(), "ab");
    }
}

#[test]
fn realtime_mouse_selectstart_keeps_a_still_visible_position_across_reflow() {
    let mut vm = focused_mouse_editor();
    vm.eval(
        r#"
        editor.firstChild.data = 'selected text';
        window.before = document.caretPositionFromPoint(60, 60).offset;
        editor.addEventListener('selectstart', () => { editor.style.fontSize = '32px' });
        "#,
    )
    .unwrap();
    mouse(&mut vm, "mousedown").unwrap();
    assert_eq!(
        vm.eval("document.caretPositionFromPoint(60, 60).offset !== before")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("getSelection().anchorOffset === before").unwrap(),
        "true"
    );
}

#[test]
fn realtime_mouse_down_outside_selection_places_caret_immediately() {
    let mut vm = focused_mouse_editor();
    vm.eval("getSelection().extend(editor.firstChild, 1)")
        .unwrap();
    mouse(&mut vm, "mousedown").unwrap();
    assert_eq!(
        vm.eval("getSelection().isCollapsed && getSelection().anchorOffset === 2")
            .unwrap(),
        "true"
    );
    mouse(&mut vm, "mouseup").unwrap();
    assert_eq!(vm.eval("starts.length").unwrap(), "1");
    assert!(vm.insert_text_into_active_control("X").unwrap());
    assert_eq!(vm.eval("editor.textContent").unwrap(), "abX");

    // A hit on text dispatches to that text node, even when the editor
    // already has a selection elsewhere on the same line.
    let mut vm = focused_mouse_editor();
    vm.eval(
        r#"
        editor.firstChild.data = 'selected text';
        getSelection().setBaseAndExtent(editor.firstChild, 0, editor.firstChild, 1);
        editor.firstChild.addEventListener('selectstart', e => e.preventDefault());
        "#,
    )
    .unwrap();
    mouse(&mut vm, "mousedown").unwrap();
    mouse(&mut vm, "mouseup").unwrap();
    assert_eq!(vm.eval("starts.length").unwrap(), "1");
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "s");
}

fn press_inside_selection() -> StandaloneScriptVmHarness {
    let mut vm = focused_mouse_editor();
    vm.eval(
        r#"
        editor.textContent = 'selected text';
        getSelection().setBaseAndExtent(editor.firstChild, 8, editor.firstChild, 0);
        window.offset = document.caretPositionFromPoint(60, 60).offset;
        "#,
    )
    .unwrap();
    mouse(&mut vm, "mousedown").unwrap();
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "selected");
    vm
}

#[test]
fn realtime_mouse_preserves_selection_restored_during_focus() {
    check_restored_selection("focus", 160.0);
    check_restored_selection("focusin", 23.0);
}

#[test]
fn realtime_mouse_preserves_selection_restored_during_release() {
    check_restored_selection("mouseup", 32.0);
}

fn check_restored_selection(event: &str, x: f64) {
    let mut vm = focused_mouse_editor();
    vm.eval(&format!(
        r#"
        const text = editor.firstChild;
        text.data = 'abcdef';
        const selection = getSelection();
        selection.setBaseAndExtent(text, 0, text, 3);
        if ('{event}' !== 'mouseup') editor.blur();
        editor.addEventListener('{event}', () => {{
            const saved = selection.getRangeAt(0).cloneRange();
            selection.removeAllRanges();
            selection.addRange(saved);
        }}, {{ once: true }});
        "#
    ))
    .unwrap();
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "abc");
    click_at(&mut vm, x);
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "abc", "{event}");
    assert!(vm.insert_text_into_active_control("X").unwrap());
    assert_eq!(vm.eval("editor.textContent").unwrap(), "Xdef", "{event}");
}

#[test]
fn realtime_mouse_up_inside_selection_collapses_only_on_uncanceled_click() {
    let mut vm = press_inside_selection();
    mouse(&mut vm, "mouseup").unwrap();
    assert_eq!(
        vm.eval(
            r#"
            getSelection().isCollapsed &&
            getSelection().anchorNode === editor.firstChild &&
            getSelection().anchorOffset === offset
        "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(vm.eval("starts.length").unwrap(), "0");

    for (handler, expected) in [
        ("e.preventDefault()", "selected"),
        // Repeating the same endpoints and direction is not a change.
        (
            "getSelection().setBaseAndExtent(editor.firstChild, 8, editor.firstChild, 0)",
            "",
        ),
        // Reversing the selection changes the anchor even with identical paint.
        (
            "getSelection().setBaseAndExtent(editor.firstChild, 0, editor.firstChild, 8)",
            "selected",
        ),
        (
            "{ const r = getSelection().getRangeAt(0);
               r.setStart(editor.firstChild, 2); r.setStart(editor.firstChild, 0); }",
            "selected",
        ),
        (
            "getSelection().setBaseAndExtent(editor.firstChild, 0, editor.firstChild, 3)",
            "sel",
        ),
    ] {
        let mut vm = press_inside_selection();
        vm.eval(&format!("editor.onmouseup = e => {handler}"))
            .unwrap();
        mouse(&mut vm, "mouseup").unwrap();
        assert_eq!(vm.eval("String(getSelection())").unwrap(), expected);
    }
}

#[test]
fn realtime_mouse_selection_waits_for_primary_release_during_a_chord() {
    let mut vm = press_inside_selection();
    for (event, buttons) in [("mousedown", 5), ("mouseup", 1)] {
        vm.dispatch_mouse_event_at_point(60.0, 60.0, event, 1, Some(buttons), 0.0, 0.0)
            .unwrap();
        assert_eq!(vm.eval("String(getSelection())").unwrap(), "selected");
    }
    mouse(&mut vm, "mouseup").unwrap();
    assert_eq!(
        vm.eval("getSelection().isCollapsed && getSelection().anchorOffset === offset")
            .unwrap(),
        "true"
    );
}

#[test]
fn realtime_mouse_up_uses_the_caret_after_the_release_handler_changes_layout() {
    let mut vm = press_inside_selection();
    vm.eval("editor.onmouseup = () => { editor.style.fontSize = '32px' }")
        .unwrap();
    mouse(&mut vm, "mouseup").unwrap();
    // The default action must refresh layout even if the listener never reads it.
    vm.eval("window.expected = document.caretPositionFromPoint(60, 60).offset")
        .unwrap();
    assert_eq!(vm.eval("expected !== offset").unwrap(), "true");
    assert_eq!(
        vm.eval("getSelection().anchorOffset").unwrap(),
        vm.eval("expected").unwrap()
    );
    assert!(vm.insert_text_into_active_control("X").unwrap());
    assert_eq!(
        vm.eval("editor.textContent").unwrap(),
        vm.eval("'selected text'.slice(0, expected) + 'X' + 'selected text'.slice(expected)")
            .unwrap()
    );
}

#[test]
fn realtime_mouse_down_preserves_selected_editable_text_for_dragging() {
    let mut vm = press_inside_selection();
    vm.eval(
        r#"
        editor.ondragstart = e => {
            window.dragged = e.dataTransfer.getData('text/plain');
            e.preventDefault();
        }
        "#,
    )
    .unwrap();
    vm.dispatch_mouse_event_at_point(80.0, 60.0, "mousemove", 0, Some(1), 0.0, 0.0)
        .unwrap();
    mouse(&mut vm, "mouseup").unwrap();
    assert_eq!(vm.eval("window.dragged").unwrap(), "selected");
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "selected");
}

#[test]
fn realtime_mouse_caret_respects_noneditable_placeholders_and_focus_changes() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-editing.test/",
        r#"<!doctype html>
        <div id=editor contenteditable style="position:absolute;left:20px;top:40px;width:300px;font:16px/40px monospace"><span id=placeholder contenteditable=false style="position:absolute;pointer-events:none">placeholder</span><span>x</span></div>
        <div id=other contenteditable>other</div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    for event in ["mousedown", "mouseup"] {
        mouse(&mut vm, event).unwrap();
    }
    assert_eq!(
        vm.eval("editor.contains(getSelection().anchorNode) && !placeholder.contains(getSelection().anchorNode)").unwrap(),
        "true"
    );
    vm.eval("editor.blur(); placeholder.remove(); editor.onfocus = () => other.focus()")
        .unwrap();
    mouse(&mut vm, "mousedown").unwrap();
    assert_eq!(
        vm.eval("document.activeElement === other && other.contains(getSelection().anchorNode)")
            .unwrap(),
        "true"
    );
}

#[test]
fn mouse_input_initializes_layout_once_and_shares_it_with_geometry() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-snapshot.test/",
        "<!doctype html><button id=target style='position:absolute;left:20px;top:20px;width:100px;height:100px'>go</button>",
    );
    vm.eval("window.events=[];for(const type of ['mousemove','mousedown','mouseup','click','wheel'])document.addEventListener(type,e=>events.push(type))").unwrap();
    let before = vm.layout_pass_observability_for_test().1;
    for event in ["mousemove", "mousedown", "mouseup", "wheel"] {
        mouse(&mut vm, event).unwrap();
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    }
    assert_eq!(vm.pressed_mouse_buttons, 0);
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"["mousemove","mousedown","mouseup","click","wheel"]"#
    );
    assert_eq!(
        vm.eval("String(target.getBoundingClientRect().width)")
            .unwrap(),
        "100"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
}

#[test]
fn mouse_input_initializes_a_replaced_document_without_reusing_old_geometry() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-snapshot.test/",
        "<!doctype html><button>old</button>",
    );
    refresh_layout_for_test(&mut vm);
    vm.eval("document.open();document.write('<button id=new style=\"position:absolute;left:20px;top:20px;width:100px;height:100px\">new</button>');document.close();document.onmousedown=e=>window.hit=e.target.id")
        .unwrap();
    let before = vm.layout_pass_observability_for_test().1;
    mouse(&mut vm, "mousedown").unwrap();
    assert_eq!(vm.eval("window.hit").unwrap(), "new");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
}

#[test]
fn mouse_click_consumes_snapshot_through_hover_focus_and_dom_mutation() {
    for markup in [
        "<button id=target>go</button>",
        "<input id=target>",
        "<div id=target style='overflow:auto'><div style='height:1000px;pointer-events:none'>scroll</div></div>",
        "<form onsubmit='event.preventDefault()'><input id=target type=image></form>",
        "<a id=target href='#destination'>go</a><div id=destination style='position:absolute;top:2000px'>destination</div>",
    ] {
        let mut vm = new_parsed_test_vm(
            "https://mouse-snapshot.test/",
            &format!(
                "<!doctype html><style>#target{{position:absolute;left:20px;top:20px;width:100px;height:100px}}#target:hover{{left:300px}}</style>{markup}"
            ),
        );
        vm.eval(
            r#"window.events=[];
            for(const type of ['mousemove','mousedown','mouseup','click'])
                document.addEventListener(type,e=>events.push([type,e.target.id]));
            target.addEventListener('mousedown',()=>{
                const veil=document.createElement('div');
                veil.style.cssText='position:fixed;inset:0;z-index:999';
                document.body.appendChild(veil);
            });
            "#,
        )
        .unwrap();
        refresh_layout_for_test(&mut vm);
        let before = vm.layout_pass_observability_for_test().1;
        for event in ["mousemove", "mousedown", "mouseup"] {
            mouse(&mut vm, event).unwrap();
            assert_eq!(
                vm.layout_pass_observability_for_test().1,
                before,
                "{markup}: {event}"
            );
        }
        assert_eq!(
            vm.eval("JSON.stringify(events)").unwrap(),
            r#"[["mousemove","target"],["mousedown","target"],["mouseup","target"],["click","target"]]"#,
            "{markup}"
        );
        assert!(
            vm.layout_snapshot_cache_observability_for_test()
                .3
                .is_some()
        );
    }
}

#[test]
fn mouse_and_geometry_reuse_the_snapshot_until_fresh_paint() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-snapshot.test/",
        r#"<!doctype html><style>body{min-height:100px}</style>
        <button id=target style='position:absolute;left:20px;top:20px;width:100px;height:100px'>go</button>"#,
    );
    refresh_layout_for_test(&mut vm);
    vm.eval(
        "window.hits=[];document.onmousemove=e=>hits.push(e.target.id);target.style.left='300px'",
    )
    .unwrap();
    let before = vm.layout_pass_observability_for_test().1;
    mouse(&mut vm, "mousemove").unwrap();
    assert_eq!(vm.eval("JSON.stringify(hits)").unwrap(), r#"["target"]"#);
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
    // DOM and hover changes do not invalidate ordinary geometry reads.
    assert_eq!(
        vm.eval("String(target.getBoundingClientRect().left)")
            .unwrap(),
        "20"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
    vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(1920, 1080, 1.0))
        .unwrap()
        .unwrap();
    assert_eq!(
        vm.eval("String(target.getBoundingClientRect().left)")
            .unwrap(),
        "300"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    mouse(&mut vm, "mousemove").unwrap();
    assert_eq!(vm.eval("JSON.stringify(hits)").unwrap(), r#"["target",""]"#);
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
}

#[test]
fn mouse_handler_geometry_reads_reuse_the_published_snapshot() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-snapshot.test/",
        r#"<!doctype html>
        <button id=target style='position:absolute;left:20px;top:20px;width:100px;height:100px'>go</button>"#,
    );
    refresh_layout_for_test(&mut vm);
    vm.eval("target.onmousemove=()=>{target.style.left='300px';window.observedLeft=target.getBoundingClientRect().left}").unwrap();
    let before = vm.layout_pass_observability_for_test().1;
    mouse(&mut vm, "mousemove").unwrap();
    assert_eq!(vm.eval("String(observedLeft)").unwrap(), "20");
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
}

#[test]
fn mouse_wheel_updates_scroll_without_refreshing_the_rendered_world() {
    let mut vm = new_parsed_test_vm(
        "https://mouse-snapshot.test/",
        r#"<!doctype html>
        <div id=target style='position:absolute;left:20px;top:20px;width:100px;height:100px;overflow:auto'>
            <div id=content style='width:1000px;height:1000px'>
                <div id=marker style='width:80px;height:80px'></div>
            </div>
        </div>"#,
    );
    vm.eval("window.hits=[];document.onmousemove=e=>hits.push(e.target.id)")
        .unwrap();
    refresh_layout_for_test(&mut vm);
    let before = vm.layout_pass_observability_for_test().1;
    for step in 1..=3 {
        vm.dispatch_mouse_event_at_point(60.0, 60.0, "wheel", -1, Some(0), 30.0, 50.0)
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([target.scrollLeft,target.scrollTop])")
                .unwrap(),
            format!("[{},{}]", step * 30, step * 50)
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, before);
    }
    // Live scroll readback must not move the published geometry or hit targets.
    let marker_position =
        "JSON.stringify([marker.getBoundingClientRect().left,marker.getBoundingClientRect().top])";
    assert_eq!(vm.eval(marker_position).unwrap(), "[20,20]");
    mouse(&mut vm, "mousemove").unwrap();
    assert_eq!(vm.eval("JSON.stringify(hits)").unwrap(), r#"["marker"]"#);
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
    vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(800, 600, 1.0))
        .unwrap()
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([target.scrollLeft,target.scrollTop])")
            .unwrap(),
        "[90,150]"
    );
    assert_eq!(vm.eval(marker_position).unwrap(), "[-70,-130]");
    mouse(&mut vm, "mousemove").unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(hits)").unwrap(),
        r#"["marker","content"]"#
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
}

#[test]
fn element_scroll_readback_accumulates_live_offsets_with_frozen_bounds() {
    for in_frame in [false, true] {
        let mut vm = new_parsed_test_vm(
            "https://scroll-readback.test/",
            r#"<!doctype html>
            <div id=scroller style='width:100px;height:100px;overflow:auto'>
                <div style='width:400px;height:500px'></div>
            </div><iframe id=frame></iframe>"#,
        );
        vm.eval(if in_frame {
            "frame.contentDocument.body.innerHTML=scroller.outerHTML;window.subject=frame.contentDocument.getElementById('scroller')"
        } else {
            "window.subject=scroller"
        })
        .unwrap();
        let offsets = "JSON.stringify([subject.scrollLeft,subject.scrollTop])";
        let cold = vm.layout_pass_observability_for_test().1;
        assert_eq!(vm.eval(offsets).unwrap(), "[0,0]");
        assert_eq!(vm.layout_pass_observability_for_test().1, cold);
        // A screenshot publishes the iframe projection as well as the root.
        publish_layout_for_test(&mut vm);
        let before = vm.layout_pass_observability_for_test().1;
        let geometry = "JSON.stringify([subject.firstElementChild.getBoundingClientRect().left,subject.firstElementChild.getBoundingClientRect().top,subject.clientWidth,subject.clientHeight,subject.scrollWidth,subject.scrollHeight])";
        let frozen = vm.eval(geometry).unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([subject.scrollWidth,subject.scrollHeight])")
                .unwrap(),
            "[400,500]"
        );
        assert_eq!(
            vm.eval(
                r#"subject.scrollLeft += 10; subject.scrollTop += 10;
                subject.scrollLeft += 10; subject.scrollTop += 10;
                JSON.stringify([subject.scrollLeft,subject.scrollTop])"#,
            )
            .unwrap(),
            "[20,20]",
            "in_frame={in_frame}, frozen={frozen}"
        );
        vm.eval("subject.scrollBy({left:5,top:7});subject.scrollTo({top:40})")
            .unwrap();
        assert_eq!(vm.eval(offsets).unwrap(), "[25,40]");
        vm.eval("subject.scrollLeft=10.25;subject.scrollTop=20.5")
            .unwrap();
        assert_eq!(vm.eval(offsets).unwrap(), "[10.25,20.5]");
        // New content size cannot enlarge the range until a new publication.
        assert_eq!(
            vm.eval(
                r#"subject.firstElementChild.style.cssText='width:1000px;height:1000px';
                subject.scrollLeft=1e6;subject.scrollTop=1e6;
                JSON.stringify([subject.scrollLeft===subject.scrollWidth-subject.clientWidth,
                    subject.scrollTop===subject.scrollHeight-subject.clientHeight])"#,
            )
            .unwrap(),
            "[true,true]"
        );
        assert_eq!(vm.eval(geometry).unwrap(), frozen);
        vm.eval("subject.remove()").unwrap();
        assert_eq!(vm.eval(offsets).unwrap(), "[0,0]");
        assert_eq!(vm.layout_pass_observability_for_test().1, before);
    }
}

#[test]
fn document_scroll_readback_matches_live_window_offsets() {
    let mut vm = new_parsed_test_vm(
        "https://scroll-readback.test/",
        r#"<!doctype html><body style='width:2000px;height:2000px'>
        <iframe id=frame></iframe>"#,
    );
    vm.eval("frame.contentDocument.body.style.cssText='width:1000px;height:1000px'")
        .unwrap();
    publish_layout_for_test(&mut vm);
    let before = vm.layout_pass_observability_for_test().1;
    let geometry = "JSON.stringify([frame.getBoundingClientRect().top,frame.contentDocument.body.getBoundingClientRect().top])";
    let frozen = vm.eval(geometry).unwrap();
    vm.eval("scrollTo(30,50);frame.contentWindow.scrollTo(7,9)")
        .unwrap();
    let offsets = r#"JSON.stringify([window,frame.contentWindow].map(w=>[
        w.scrollX,w.scrollY,w.pageXOffset,w.pageYOffset,
        w.document.scrollingElement.scrollLeft,w.document.scrollingElement.scrollTop]))"#;
    assert_eq!(
        vm.eval(offsets).unwrap(),
        "[[30,50,30,50,30,50],[7,9,7,9,7,9]]"
    );
    vm.eval(
        "for(const w of [window,frame.contentWindow]){w.document.scrollingElement.scrollLeft+=10;w.document.scrollingElement.scrollTop+=20}",
    )
    .unwrap();
    assert_eq!(
        vm.eval(offsets).unwrap(),
        "[[40,70,40,70,40,70],[17,29,17,29,17,29]]"
    );
    vm.eval("frame.contentDocument.scrollingElement.scrollBy(3,4);frame.contentDocument.scrollingElement.scrollTo({top:35})")
        .unwrap();
    assert_eq!(
        vm.eval(offsets).unwrap(),
        "[[40,70,40,70,40,70],[20,35,20,35,20,35]]"
    );
    assert_eq!(vm.eval(geometry).unwrap(), frozen);
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
}

#[test]
fn dom_mutations_preserve_scroll_without_refreshing_layout() {
    // Cover nodes above, crossing, and spanning the viewport. Their removal
    // must not estimate a scroll adjustment from the old frozen rectangle.
    for (top, height) in [(300, 200), (800, 200), (800, 2000)] {
        for (mutation, remaining_height) in [
            ("target.remove()", 0),
            ("target.replaceWith(replacement)", 1500),
            ("document.body.replaceChild(replacement,target)", 1500),
            ("document.createDocumentFragment().appendChild(target)", 0),
            (
                "const detached=document.createElement('div'); detached.appendChild(document.createElement('span')); detached.insertBefore(target,detached.firstChild)",
                0,
            ),
        ] {
            let mut vm = new_parsed_test_vm(
                "https://scroll-preservation.test/",
                &format!(
                    r#"<!doctype html><body style="margin:0;width:3000px">
                    <div style="height:{top}px">before</div>
                    <div id="target" style="height:{height}px">replace</div>
                    <div id="marker" style="height:5000px">kept</div>"#
                ),
            );
            refresh_layout_for_test(&mut vm);
            vm.eval(
                r#"scrollTo(120,900);
                window.replacement=document.createDocumentFragment();
                const added=document.createElement('div'); added.style.height='1500px';
                replacement.appendChild(added);"#,
            )
            .unwrap();
            refresh_layout_for_test(&mut vm);
            let layouts = vm.layout_pass_observability_for_test().1;
            let offsets = "JSON.stringify([scrollX,scrollY,document.scrollingElement.scrollLeft,document.scrollingElement.scrollTop])";
            let marker_top = "String(marker.getBoundingClientRect().top)";
            let frozen_top = (top + height - 900).to_string();
            assert_eq!(vm.eval(offsets).unwrap(), "[120,900,120,900]");
            assert_eq!(vm.eval(marker_top).unwrap(), frozen_top);

            vm.eval(mutation).unwrap();
            assert_eq!(
                vm.eval(offsets).unwrap(),
                "[120,900,120,900]",
                "top={top}, height={height}, mutation={mutation}"
            );
            assert_eq!(vm.eval(marker_top).unwrap(), frozen_top);
            assert_eq!(vm.layout_pass_observability_for_test().1, layouts);

            // Publishing the new layout changes geometry without introducing
            // automatic scroll anchoring at publication time either.
            refresh_layout_for_test(&mut vm);
            assert_eq!(vm.eval(offsets).unwrap(), "[120,900,120,900]");
            assert_eq!(
                vm.eval(marker_top).unwrap(),
                (top + remaining_height - 900).to_string()
            );
        }
    }
}
