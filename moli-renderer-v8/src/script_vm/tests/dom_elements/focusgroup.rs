use super::*;

fn press(vm: &mut ScriptVm, key: &str, expected: &str) {
    let (key, modifiers) = if key == "Shift+Tab" {
        ("Tab", 8)
    } else {
        (key, 0)
    };
    vm.dispatch_key_event("keydown", key, key, "", modifiers, false, false)
        .unwrap();
    let focused = vm
        .eval(
            r#"(() => {
        let node = document.activeElement;
        while (node.shadowRoot?.activeElement) node = node.shadowRoot.activeElement;
        return node.id;
    })()"#,
        )
        .unwrap();
    assert_eq!(focused, expected, "after {key}");
}

#[test]
fn linear_groups_honor_behavior_defaults_overrides_and_live_tokens() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-keys.test/",
        r#"<!doctype html><div id="group">
          <button id="a" tabindex="1">A</button><button id="b">B</button>
          <button id="c" tabindex="2">C</button>
        </div>"#,
    );
    for (tokens, right, down, left, up) in [
        ("toolbar", "b", "a", "a", "a"),
        ("tablist", "b", "a", "c", "a"),
        ("menubar", "b", "a", "c", "a"),
        ("menu", "a", "b", "a", "c"),
        ("listbox", "a", "b", "a", "a"),
        ("feed", "a", "b", "a", "a"),
        ("radiogroup", "b", "b", "c", "c"),
        ("tablist block nowrap", "a", "b", "a", "a"),
        ("invalid WRAP ToolBar block inline", "b", "b", "c", "c"),
        ("toolbar none", "a", "a", "a", "a"),
        ("inline wrap", "a", "a", "a", "a"),
    ] {
        vm.eval(&format!("group.setAttribute('focusgroup', '{tokens}')"))
            .unwrap();
        for (key, expected) in [
            ("ArrowRight", right),
            ("ArrowDown", down),
            ("ArrowLeft", left),
            ("ArrowUp", up),
        ] {
            vm.eval("a.focus()").unwrap();
            press(&mut vm, key, expected);
        }
    }
}

#[test]
fn native_menu_keys_skip_disabled_items_and_follow_live_fieldsets() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-keys.test/",
        r#"<!doctype html><menulist id="list">
          <menuitem id="start">Start</menuitem>
          <fieldset id="fs" disabled>
            <legend><menuitem id="first">First</menuitem></legend>
            <legend><menuitem id="second">Second</menuitem></legend>
            <menuitemradio id="radio">Radio</menuitemradio>
          </fieldset>
          <menuitem disabled>Disabled</menuitem>
          <menuitem inert>Inert</menuitem>
          <menuitemcheckbox id="check">Check</menuitemcheckbox>
        </menulist>"#,
    );
    vm.eval("list.showPopover(); start.focus()").unwrap();
    press(&mut vm, "ArrowRight", "start");
    press(&mut vm, "ArrowDown", "first");
    press(&mut vm, "ArrowDown", "check");
    press(&mut vm, "ArrowDown", "start");
    press(&mut vm, "ArrowUp", "check");
    vm.eval("fs.disabled = false").unwrap();
    press(&mut vm, "ArrowUp", "radio");
    press(&mut vm, "ArrowUp", "second");
    press(&mut vm, "Home", "start");
    press(&mut vm, "End", "check");
}

#[test]
fn menu_tab_uses_one_entry_and_leaves_the_open_branch_in_either_direction() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-tab.test/",
        r#"<!doctype html><button id="before">Before</button>
        <menubar>
          <menuitem disabled>Skip</menuitem>
          <menuitem tabindex="-1">Skip</menuitem>
          <menuitem id="first">First</menuitem>
          <submenu><menuitem id="openList">More</menuitem>
            <menulist id="list">
              <submenu><menuitem id="more">More</menuitem>
                <menulist id="inner"><menuitem id="leaf">Leaf</menuitem></menulist>
              </submenu>
              <menuitem>Another</menuitem>
            </menulist>
          </submenu>
          <menuitem>Last</menuitem>
        </menubar>
        <button id="after">After</button>"#,
    );
    vm.eval("before.focus()").unwrap();
    press(&mut vm, "Tab", "first");
    press(&mut vm, "Tab", "after");
    press(&mut vm, "Shift+Tab", "first");
    press(&mut vm, "ArrowRight", "openList");
    press(&mut vm, "Enter", "more");
    press(&mut vm, "ArrowRight", "leaf");
    vm.eval("let restored = false; openList.onfocus = more.onfocus = () => restored = true")
        .unwrap();
    press(&mut vm, "Tab", "after");
    assert_eq!(
        vm.eval("!restored && !document.querySelector(':popover-open')")
            .unwrap(),
        "true"
    );

    vm.eval("openList.focus(); openList.click()").unwrap();
    press(&mut vm, "Shift+Tab", "before");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "false");
    vm.eval("openList.focus()").unwrap();
    press(&mut vm, "ArrowDown", "more");
    press(&mut vm, "Shift+Tab", "before");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "false");
}

#[test]
fn menu_tab_rechecks_sibling_content_and_respects_close_listeners() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-tab-state.test/",
        r#"<!doctype html><button id="before">Before</button>
          <menubar id="bar">
            <submenu><menuitem id="a">A</menuitem>
              <menulist id="list"><menuitem id="one">One</menuitem><menuitem id="two">Two</menuitem></menulist>
            </submenu>
            <submenu><menuitem id="b">B</menuitem>
              <menulist><button id="invalid">Button</button></menulist>
            </submenu>
          </menubar>
          <button id="after">After</button>"#,
    );
    vm.eval("a.focus()").unwrap();
    press(&mut vm, "Tab", "b");
    vm.eval("a.focus()").unwrap();
    press(&mut vm, "Enter", "one");
    press(&mut vm, "Tab", "two");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "true");
    vm.eval(
        "invalid.remove(); list.addEventListener('keydown', e => e.preventDefault(), {once:true})",
    )
    .unwrap();
    press(&mut vm, "Tab", "two");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "true");
    vm.eval("list.addEventListener('beforetoggle', () => before.focus(), {once:true})")
        .unwrap();
    press(&mut vm, "Tab", "before");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "false");
    press(&mut vm, "Tab", "a");
    press(&mut vm, "Tab", "after");

    vm.eval("bar.setAttribute('focusgroup', 'none'); a.focus()")
        .unwrap();
    press(&mut vm, "Tab", "b");
}

#[test]
fn menu_type_ahead_cycles_and_extends_within_the_current_menu() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-type-ahead.test/",
        r#"<!doctype html><menubar id="bar">
          <menuitem id="one">One</menuitem>
          <menuitem disabled>Ten</menuitem>
          <menuitem inert>Twenty</menuitem>
          <menuitem tabindex="-1">Thirty</menuitem>
          <submenu><menuitem>More</menuitem>
            <menulist id="list">
              <menuitem id="nested">Twelve</menuitem>
              <menuitem id="thirteen">Thirteen</menuitem>
            </menulist>
          </submenu>
          <menuitemcheckbox id="two"> <span>Two</span></menuitemcheckbox>
          <div><menuitem id="three">Three</menuitem></div>
          <menuitem id="accent">Éclair</menuitem>
        </menubar>"#,
    );
    vm.eval("list.showPopover(); one.focus(); bar.addEventListener('keypress', e => e.preventDefault(), {once:true})").unwrap();
    for (key, expected) in [
        ("t", "one"),
        ("T", "two"),
        ("t", "three"),
        ("t", "two"),
        ("h", "three"),
    ] {
        vm.dispatch_key_event("keydown", key, "", key, 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("document.activeElement.id").unwrap(),
            expected,
            "after {key}"
        );
    }
    assert_eq!(vm.eval("two.checked").unwrap(), "false");
    vm.eval("nested.focus()").unwrap();
    vm.dispatch_key_event("keydown", "t", "", "t", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "thirteen");
    vm.eval("one.focus()").unwrap();
    vm.dispatch_key_event("keydown", "e", "", "e", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "accent");
}

#[test]
fn menu_type_ahead_respects_redirected_focus_and_live_labels() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-search-focus.test/",
        r#"<!doctype html><menulist id="list">
            <menuitem id="start">Start</menuitem>
            <menuitem id="two">Two</menuitem>
            <menuitem id="three">Three</menuitem>
            <menuitem id="hat">Hat</menuitem>
        </menulist>"#,
    );
    vm.eval("list.showPopover(); start.focus(); two.onfocus = () => start.focus()")
        .unwrap();
    for (key, expected) in [("t", "start"), ("h", "hat")] {
        vm.dispatch_key_event("keydown", key, "", key, 0, false, true)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), expected);
    }
    vm.eval("start.focus(); two.onfocus = null; two.textContent = 'Changed'")
        .unwrap();
    vm.dispatch_key_event("keydown", "t", "", "t", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "three");
}

#[test]
fn keyboard_menu_entry_uses_the_live_first_or_last_available_item() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-entry.test/",
        r#"<!doctype html><menubar><submenu>
          <menuitem id="trigger">File</menuitem>
          <menulist id="list">
            <menuitem disabled>Disabled</menuitem>
            <menuitem tabindex="-1">Skip</menuitem>
            <menuitem id="first">First</menuitem>
            <menuitemcheckbox id="last">Last</menuitemcheckbox>
            <menuitem inert>Inert</menuitem>
          </menulist>
        </submenu></menubar><button id="elsewhere">Other</button>"#,
    );
    vm.eval("trigger.focus(); trigger.click()").unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "trigger");
    press(&mut vm, "ArrowDown", "first");
    press(&mut vm, "ArrowUp", "last");
    press(&mut vm, "Escape", "trigger");
    press(&mut vm, "ArrowUp", "last");
    press(&mut vm, "Escape", "trigger");
    vm.eval("list.addEventListener('beforetoggle', e => e.preventDefault(), {once:true})")
        .unwrap();
    press(&mut vm, "ArrowDown", "trigger");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "false");
    vm.eval("trigger.onclick = e => e.preventDefault()")
        .unwrap();
    press(&mut vm, "Enter", "trigger");
    assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "false");
    vm.eval("trigger.onclick = null; first.setAttribute('disabled','')")
        .unwrap();
    press(&mut vm, "Enter", "last");
    press(&mut vm, "Escape", "trigger");
    vm.eval("list.addEventListener('beforetoggle', () => elsewhere.focus(), {once:true})")
        .unwrap();
    press(&mut vm, "ArrowDown", "elsewhere");
}

#[test]
fn menu_keys_follow_open_branches_and_leave_plain_items_closed() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-branches.test/",
        r#"<!doctype html><menubar>
          <submenu><menuitem id="a">A</menuitem>
            <menulist id="one">
              <submenu><menuitem id="more">More</menuitem>
                <menulist id="inner"><menuitem id="leaf">Leaf</menuitem></menulist>
              </submenu>
            </menulist>
          </submenu>
          <menuitem disabled>Skip</menuitem>
          <submenu><menuitem id="b">B</menuitem>
            <menulist id="two"><menuitem id="second">Second</menuitem></menulist>
          </submenu>
          <menuitem id="plain">Plain</menuitem>
        </menubar>"#,
    );
    let open = |vm: &mut ScriptVm| {
        vm.eval("[...document.querySelectorAll(':popover-open')].map(node=>node.id).join(',')")
            .unwrap()
    };
    vm.eval("a.focus()").unwrap();
    press(&mut vm, "Enter", "more");
    press(&mut vm, "ArrowRight", "leaf");
    assert_eq!(open(&mut vm), "one,inner");
    press(&mut vm, "ArrowLeft", "more");
    assert_eq!(open(&mut vm), "one");
    press(&mut vm, "ArrowRight", "leaf");
    press(&mut vm, "ArrowRight", "b");
    assert_eq!(open(&mut vm), "two");
    press(&mut vm, "ArrowLeft", "a");
    assert_eq!(open(&mut vm), "one");
    press(&mut vm, "ArrowLeft", "plain");
    assert_eq!(open(&mut vm), "");
    press(&mut vm, "ArrowLeft", "b");
    assert_eq!(open(&mut vm), "");
    press(&mut vm, "ArrowDown", "second");
    press(&mut vm, "Escape", "b");

    vm.eval("document.querySelector('menubar').dir = 'rtl'; a.focus()")
        .unwrap();
    press(&mut vm, "ArrowDown", "more");
    press(&mut vm, "ArrowLeft", "leaf");
    press(&mut vm, "Escape", "more");
    assert_eq!(open(&mut vm), "one");
    vm.eval("one.addEventListener('beforetoggle', () => b.focus(), {once:true})")
        .unwrap();
    press(&mut vm, "ArrowRight", "b");
    assert_eq!(open(&mut vm), "");
}

#[test]
fn space_enters_invoked_menulists_on_keyup_but_only_submenus_link_to_the_bar() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menu-space.test/",
        r#"<!doctype html><menubar>
          <menuitem id="show" commandfor="list" command="show-popover">Show</menuitem>
          <menuitem id="next">Next</menuitem>
        </menubar>
        <button id="btn" popovertarget="list">Options</button>
        <menulist id="list"><menuitem id="opt">Option</menuitem></menulist>"#,
    );
    for id in ["show", "btn"] {
        vm.eval(&format!("document.getElementById('{id}').focus()"))
            .unwrap();
        vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("list.matches(':popover-open')").unwrap(), "false");
        vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), "opt");
        press(&mut vm, "ArrowRight", "opt");
        press(&mut vm, "Escape", id);
    }
}

#[test]
fn native_menu_keys_respect_direction_and_explicit_focus_groups() {
    let mut vm = new_streamed_parser_test_vm(
        "https://menubar-keys.test/",
        r#"<!doctype html><menubar id="bar" dir="rtl">
          <menuitem id="a">A</menuitem>
          <menubar><menuitem id="nested">Nested</menuitem></menubar>
          <button>Other control</button>
          <menuitemcheckbox id="b">B</menuitemcheckbox>
          <menuitemradio id="c">C</menuitemradio>
        </menubar>"#,
    );
    vm.eval("a.focus()").unwrap();
    press(&mut vm, "ArrowDown", "a");
    press(&mut vm, "ArrowLeft", "b");
    press(&mut vm, "ArrowRight", "a");
    press(&mut vm, "ArrowRight", "c");
    vm.eval("bar.setAttribute('focusgroup', 'none')").unwrap();
    press(&mut vm, "ArrowRight", "c");
    vm.eval("bar.setAttribute('focusgroup', 'menu')").unwrap();
    press(&mut vm, "ArrowLeft", "c");
    press(&mut vm, "ArrowDown", "a");
}

#[test]
fn directional_keys_are_uncanceled_defaults_for_the_original_focused_item() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-default.test/",
        r#"<!doctype html><div id="group" focusgroup="toolbar wrap">
          <button id="a">A</button><button id="b">B</button><button id="c">C</button>
        </div>"#,
    );
    vm.eval(
        r#"
        a.focus();
        a.dispatchEvent(new KeyboardEvent('keydown', {key:'ArrowRight', bubbles:true}));
        group.addEventListener('keydown', e => e.preventDefault(), {once:true});
    "#,
    )
    .unwrap();
    press(&mut vm, "ArrowRight", "a");
    for modifiers in [1, 2, 4, 8] {
        vm.dispatch_key_event(
            "keydown",
            "ArrowRight",
            "ArrowRight",
            "",
            modifiers,
            false,
            false,
        )
        .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), "a");
    }
    vm.eval("a.onkeydown = () => b.focus()").unwrap();
    press(&mut vm, "ArrowRight", "b");
    vm.eval("b.onkeydown = () => { c.disabled = true }")
        .unwrap();
    press(&mut vm, "ArrowRight", "a");
}

#[test]
fn directional_order_is_flat_and_skips_opt_out_nested_and_top_layer_contents() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-scope.test/",
        r#"<!doctype html><div id="group" focusgroup="toolbar wrap">
          <button id="a">A</button><div id="host"><button id="slotted">Slot</button></div>
          <button hidden>Hidden</button><button inert>Inert</button>
          <div focusgroup="none"><button>Opt out</button></div>
          <div popover="manual" id="pop" focusgroup="toolbar" tabindex="0">
            <button id="p">P</button><button id="q">Q</button>
          </div>
          <div id="nested" focusgroup="menu" tabindex="0">
            <button id="x">X</button><button id="y">Y</button>
          </div>
          <button id="last">Last</button>
        </div>"#,
    );
    vm.eval(r#"
        host.attachShadow({mode:'open'}).innerHTML = '<button id="shadow">Shadow</button><slot></slot>';
        pop.showPopover();
        a.focus();
    "#).unwrap();
    press(&mut vm, "ArrowRight", "shadow");
    press(&mut vm, "ArrowRight", "slotted");
    press(&mut vm, "ArrowRight", "nested");
    press(&mut vm, "ArrowRight", "last");
    press(&mut vm, "ArrowRight", "a");
    vm.eval("p.focus()").unwrap();
    press(&mut vm, "ArrowRight", "q");
    vm.eval("x.focus()").unwrap();
    press(&mut vm, "ArrowLeft", "x");
    press(&mut vm, "ArrowUp", "y");
}

#[test]
fn negative_tabindex_is_a_start_only_and_native_controls_keep_their_keys() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-controls.test/",
        r#"<!doctype html><div focusgroup="toolbar wrap">
          <button id="a">A</button><button id="middle" tabindex="-1">Middle</button>
          <input value="abc" id="editor">
          <input type="radio" name="choice" id="one" checked>
          <input type="radio" name="choice" id="two">
          <button id="last">Last</button>
        </div>"#,
    );
    vm.eval("middle.focus()").unwrap();
    press(&mut vm, "ArrowLeft", "a");
    press(&mut vm, "ArrowRight", "editor");
    press(&mut vm, "End", "editor");
    press(&mut vm, "ArrowLeft", "editor");
    assert_eq!(vm.eval("String(editor.selectionStart)").unwrap(), "2");
    vm.eval("one.focus()").unwrap();
    press(&mut vm, "ArrowRight", "two");
    assert_eq!(vm.eval("two.checked").unwrap(), "true");
    vm.eval("a.focus()").unwrap();
    press(&mut vm, "End", "last");
    press(&mut vm, "Home", "a");
}

#[test]
fn logical_arrows_use_item_direction_and_live_reading_order() {
    let mut vm = new_rendered_test_vm(
        "https://focusgroup-reading-order.test/",
        r#"<!doctype html><div id="group" dir="rtl" focusgroup="toolbar"
            style="display:flex; reading-flow:flex-visual">
          <button id="a" style="order:2">A</button>
          <button id="b" style="order:1" dir="ltr">B</button>
          <button id="c" style="order:3">C</button>
        </div>"#,
    );
    vm.eval("b.focus()").unwrap();
    // LTR b moves forward on Right, while RTL a moves forward on Left.
    press(&mut vm, "ArrowRight", "a");
    press(&mut vm, "ArrowLeft", "c");
    vm.eval("a.focus(); c.style.order = '0'").unwrap();
    press(&mut vm, "Home", "c");
    vm.eval("group.dir = 'ltr'; group.style.writingMode = 'vertical-rl'")
        .unwrap();
    press(&mut vm, "ArrowDown", "b");
    press(&mut vm, "ArrowLeft", "b");
}

#[test]
fn single_axis_scrollers_keep_only_arrows_on_their_own_axis() {
    let mut vm = new_rendered_test_vm(
        "https://focusgroup-scroll-keys.test/",
        r#"<!doctype html><div focusgroup="toolbar inline block">
          <button id="before">Before</button>
          <div id="scroller" tabindex="0" style="overflow:scroll hidden;width:100px;height:60px">
            <div style="width:300px;height:300px"></div>
          </div>
          <button id="after">After</button>
        </div>"#,
    );
    vm.publish_layout_for_test().unwrap();
    vm.eval("scroller.focus()").unwrap();
    press(&mut vm, "ArrowRight", "scroller");
    press(&mut vm, "ArrowDown", "after");
    vm.eval("scroller.style.overflow = 'hidden scroll'; scroller.focus()")
        .unwrap();
    vm.publish_layout_for_test().unwrap();
    press(&mut vm, "ArrowUp", "scroller");
    press(&mut vm, "ArrowLeft", "before");
}

#[test]
fn tab_entry_uses_live_priority_and_forgets_invalidated_memory() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-entry.test/",
        r#"<!doctype html><button id="before">Before</button>
        <div id="group" focusgroup="toolbar">
          <button id="a">A</button><button id="b" focusgroupstart>B</button>
          <button id="c" focusgroupstart>C</button>
        </div><button id="after">After</button>"#,
    );
    vm.eval("before.focus()").unwrap();
    press(&mut vm, "Tab", "b");
    press(&mut vm, "ArrowRight", "c");
    press(&mut vm, "Tab", "after");
    press(&mut vm, "Shift+Tab", "c");
    press(&mut vm, "Shift+Tab", "before");
    vm.eval("c.disabled = true; c.disabled = false").unwrap();
    press(&mut vm, "Tab", "b");
    vm.eval("a.focus(); after.focus(); group.hidden = true; group.hidden = false")
        .unwrap();
    press(&mut vm, "Shift+Tab", "b");
    vm.eval("a.focus(); after.focus()").unwrap();
    press(&mut vm, "Shift+Tab", "a");
    vm.eval("before.focus(); const saved = a; a.remove(); group.prepend(saved)")
        .unwrap();
    press(&mut vm, "Tab", "b");
    vm.eval("group.setAttribute('focusgroup', 'toolbar NOMEMORY'); c.focus(); after.focus()")
        .unwrap();
    press(&mut vm, "Shift+Tab", "b");
    vm.eval("b.removeAttribute('focusgroupstart'); before.focus()")
        .unwrap();
    press(&mut vm, "Tab", "c");
    vm.eval("after.focus(); group.setAttribute('focusgroup', 'toolbar')")
        .unwrap();
    press(&mut vm, "Shift+Tab", "c");
}

#[test]
fn only_occupied_boundaries_split_a_group_and_negative_items_can_exit() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-segments.test/",
        r#"<!doctype html><button id="before">Before</button>
        <div focusgroup="toolbar nomemory">
          <button id="a">A</button><button id="neg" tabindex="-1">Negative</button>
          <div focusgroup="none"><button id="barrier" tabindex="-1">Barrier</button></div>
          <button id="b" focusgroupstart>B</button>
          <div focusgroup="menu"><button id="x">X</button><button id="y" focusgroupstart>Y</button></div>
          <button id="c">C</button><button id="d">D</button>
          <div id="pop" popover><button id="inside">Inside</button></div>
          <button id="e">E</button>
        </div><button id="after">After</button>"#,
    );
    vm.eval("pop.showPopover(); before.focus()").unwrap();
    for stop in ["b", "y", "c", "inside", "e", "after"] {
        press(&mut vm, "Tab", stop);
    }
    vm.eval("neg.focus()").unwrap();
    press(&mut vm, "Tab", "y");
    vm.eval("neg.focus()").unwrap();
    press(&mut vm, "Shift+Tab", "before");
    vm.eval("barrier.focus()").unwrap();
    press(&mut vm, "Shift+Tab", "a");
    vm.eval("barrier.focus()").unwrap();
    press(&mut vm, "Tab", "b");
    vm.eval("pop.hidePopover(); after.focus()").unwrap();
    press(&mut vm, "Shift+Tab", "c");
}

#[test]
fn native_controls_keep_adjacent_tab_stops_only_while_focused() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-escape.test/",
        r#"<!doctype html><button id="before">Before</button>
        <div focusgroup="toolbar">
          <button id="a">A</button><button id="b">B</button>
          <input id="editor" focusgroupstart><button id="c">C</button>
          <button id="d">D</button>
        </div><button id="after">After</button>"#,
    );
    vm.eval("before.focus()").unwrap();
    press(&mut vm, "Tab", "editor");
    press(&mut vm, "Tab", "c");
    press(&mut vm, "Tab", "after");
    press(&mut vm, "Shift+Tab", "c");
    press(&mut vm, "ArrowLeft", "editor");
    press(&mut vm, "Shift+Tab", "b");
    press(&mut vm, "Shift+Tab", "before");
}

#[test]
fn negative_shadow_hosts_only_expose_items_in_the_enclosing_group() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-slots.test/",
        r#"<!doctype html><button id="before">Before</button>
        <div id="group" focusgroup="toolbar">
          <button id="a">A</button>
          <div id="host" tabindex="-1"><button id="slotted" focusgroupstart>Slotted</button></div>
        </div><button id="after">After</button>"#,
    );
    vm.eval(r#"
        host.attachShadow({mode:'open'}).innerHTML =
          '<button id="inner">Inner</button><slot></slot><button focusgroup="none">Excluded</button>';
        before.focus();
    "#).unwrap();
    press(&mut vm, "Tab", "slotted");
    press(&mut vm, "ArrowLeft", "inner");
    press(&mut vm, "Tab", "after");
    press(&mut vm, "Shift+Tab", "inner");
    vm.eval("group.removeAttribute('focusgroup'); after.focus()")
        .unwrap();
    press(&mut vm, "Shift+Tab", "a");
}

#[test]
fn popover_scope_keeps_its_position_when_its_trigger_is_skipped() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusgroup-popover.test/",
        r#"<!doctype html><div focusgroup="toolbar nomemory">
          <button id="a" focusgroupstart>A</button>
          <button id="invoker">Open</button><button id="b">B</button>
        </div><div popover="manual" id="pop"><button id="inside">Inside</button></div>
        <button id="after">After</button>"#,
    );
    vm.eval("pop.showPopover({source: invoker}); invoker.focus()")
        .unwrap();
    press(&mut vm, "Tab", "inside");
    press(&mut vm, "Shift+Tab", "a");
    press(&mut vm, "Tab", "inside");
    press(&mut vm, "Tab", "after");
}
