use super::*;

fn clipboard_input_vm(tag: &str) -> StandaloneScriptVmHarness {
    let mut vm = new_storage_test_vm("https://clipboard-input.test/");
    grant_test_clipboard_permissions(&mut vm);
    vm.eval(
        &r#"
if (!document.documentElement) document.appendChild(document.createElement('html'));
if (!document.body) document.documentElement.appendChild(document.createElement('body'));
globalThis.control = document.createElement('$TAG');
document.body.appendChild(control);
control.value = 'A🦊BC';
control.focus();
control.setSelectionRange(1, 3);
globalThis.events = [];
globalThis.savedTransfer = null;
for (const type of ['copy', 'cut', 'paste', 'beforeinput', 'input']) {
  control.addEventListener(type, event => {
    const transfer = event.clipboardData;
    if (transfer) savedTransfer = transfer;
    events.push([type, event.constructor.name, event.isTrusted,
      event.bubbles, event.cancelable, event.composed,
      event.inputType ?? null, event.data ?? null,
      transfer ? Array.from(transfer.types) : null,
      transfer ? transfer.getData('text/plain') : null, control.value]);
  });
}
navigator.clipboard.writeText('seed');
'ready'
"#
        .replace("$TAG", tag),
    )
    .expect("clipboard input fixture");
    vm
}

fn clipboard_key(vm: &mut ScriptVm, key: &str) {
    let modifier = if cfg!(target_os = "macos") { 4 } else { 2 };
    vm.dispatch_key_event(
        "keydown",
        key,
        &format!("Key{}", key.to_ascii_uppercase()),
        "",
        modifier,
        false,
        false,
    )
    .expect("native clipboard shortcut");
}

fn clipboard_input_state(vm: &mut ScriptVm) -> serde_json::Value {
    vm.eval("navigator.clipboard.readText().then(text => globalThis.clipboardText = text); 'read'")
        .expect("read native clipboard");
    serde_json::from_str(&vm.eval(r#"JSON.stringify({
      value:control.value, selection:[control.selectionStart, control.selectionEnd],
      clipboard:clipboardText, events,
      saved:savedTransfer ? [savedTransfer.types.length, savedTransfer.items.length, savedTransfer.getData('text/plain')] : null,
    })"#).expect("clipboard input state")).expect("JSON clipboard state")
}

#[test]
fn clipboard_shortcuts_replace_style_only_when_writing_new_contents() {
    for (key, listener, text, style) in [
        ("c", "", "🦊", "unspecified"),
        ("x", "", "🦊", "unspecified"),
        ("v", "", "seed", "attachment"),
        (
            "c",
            "control.addEventListener('copy', e => {e.clipboardData.setData('text/plain', 'author');e.preventDefault()})",
            "author",
            "unspecified",
        ),
        (
            "x",
            "control.addEventListener('cut', e => {e.clipboardData.setData('text/plain', 'author');e.preventDefault()})",
            "author",
            "unspecified",
        ),
        (
            "c",
            "control.addEventListener('copy', e => e.preventDefault())",
            "seed",
            "attachment",
        ),
    ] {
        let mut vm = clipboard_input_vm("input");
        vm.eval("navigator.clipboard.write([new ClipboardItem({'text/plain': 'seed'}, {presentationStyle: 'attachment'})])")
            .unwrap();
        vm.eval(listener).unwrap();
        clipboard_key(&mut vm, key);
        assert_eq!(
            clipboard_input_state(&mut vm)["clipboard"],
            text,
            "{key}: {listener}"
        );
        vm.eval("navigator.clipboard.read().then(([item]) => globalThis.clipboardStyle = item.presentationStyle)")
            .unwrap();
        assert_eq!(
            vm.eval("clipboardStyle").unwrap(),
            style,
            "{key}: {listener}"
        );
        if key == "v" {
            assert_eq!(vm.eval("control.value").unwrap(), "AseedBC");
        }
    }
}

#[test]
fn clipboard_shortcuts_copy_cut_and_paste_utf16_text_control_selections() {
    for tag in ["input", "textarea"] {
        let mut vm = clipboard_input_vm(tag);
        clipboard_key(&mut vm, "c");
        let copied = clipboard_input_state(&mut vm);
        assert_eq!(copied["value"], "A🦊BC");
        assert_eq!(copied["clipboard"], "🦊");
        assert_eq!(copied["selection"], serde_json::json!([1, 3]));
        assert_eq!(
            copied["events"],
            serde_json::json!([[
                "copy",
                "ClipboardEvent",
                true,
                true,
                true,
                true,
                null,
                null,
                [],
                "",
                "A🦊BC"
            ]])
        );
        assert_eq!(copied["saved"], serde_json::json!([0, 0, ""]));

        vm.eval("events.length = 0").unwrap();
        clipboard_key(&mut vm, "x");
        let cut = clipboard_input_state(&mut vm);
        assert_eq!(cut["value"], "ABC");
        assert_eq!(cut["clipboard"], "🦊");
        assert_eq!(cut["selection"], serde_json::json!([1, 1]));
        assert_eq!(
            cut["events"],
            serde_json::json!([
                [
                    "cut",
                    "ClipboardEvent",
                    true,
                    true,
                    true,
                    true,
                    null,
                    null,
                    [],
                    "",
                    "A🦊BC"
                ],
                [
                    "beforeinput",
                    "InputEvent",
                    true,
                    true,
                    true,
                    true,
                    "deleteByCut",
                    null,
                    null,
                    null,
                    "A🦊BC"
                ],
                [
                    "input",
                    "InputEvent",
                    true,
                    true,
                    false,
                    true,
                    "deleteByCut",
                    null,
                    null,
                    null,
                    "ABC"
                ],
            ])
        );

        vm.eval("events.length = 0").unwrap();
        clipboard_key(&mut vm, "v");
        let pasted = clipboard_input_state(&mut vm);
        assert_eq!(pasted["value"], "A🦊BC");
        assert_eq!(pasted["selection"], serde_json::json!([3, 3]));
        assert_eq!(
            pasted["events"],
            serde_json::json!([
                [
                    "paste",
                    "ClipboardEvent",
                    true,
                    true,
                    true,
                    true,
                    null,
                    null,
                    ["text/plain"],
                    "🦊",
                    "ABC"
                ],
                [
                    "beforeinput",
                    "InputEvent",
                    true,
                    true,
                    true,
                    true,
                    "insertFromPaste",
                    "🦊",
                    null,
                    null,
                    "ABC"
                ],
                [
                    "input",
                    "InputEvent",
                    true,
                    true,
                    false,
                    true,
                    "insertFromPaste",
                    "🦊",
                    null,
                    null,
                    "A🦊BC"
                ],
            ])
        );
        assert_eq!(pasted["saved"], serde_json::json!([0, 0, ""]));
    }
}

#[test]
fn clipboard_cut_uses_the_selection_at_each_event_boundary() {
    for (listener, value, clipboard, event_types) in [
        (
            "control.addEventListener('cut', e => {e.clipboardData.setData('text/plain', 'author');e.preventDefault()})",
            "A🦊BC",
            "author",
            vec!["cut"],
        ),
        (
            "control.addEventListener('beforeinput', e => e.preventDefault())",
            "A🦊BC",
            "🦊",
            vec!["cut", "beforeinput"],
        ),
        (
            "control.addEventListener('cut', () => control.setSelectionRange(3, 5))",
            "A🦊",
            "BC",
            vec!["cut", "beforeinput", "input"],
        ),
        (
            "control.addEventListener('beforeinput', () => control.setSelectionRange(3, 5))",
            "A🦊",
            "🦊",
            vec!["cut", "beforeinput", "input"],
        ),
        (
            "control.addEventListener('beforeinput', () => control.readOnly = true)",
            "A🦊BC",
            "🦊",
            vec!["cut", "beforeinput"],
        ),
    ] {
        let mut vm = clipboard_input_vm("input");
        vm.eval(listener).expect("cut listener");
        clipboard_key(&mut vm, "x");
        let state = clipboard_input_state(&mut vm);
        assert_eq!(state["value"], value, "{listener}");
        assert_eq!(state["clipboard"], clipboard, "{listener}");
        assert_eq!(
            state["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event[0].as_str().unwrap())
                .collect::<Vec<_>>(),
            event_types
        );
    }
}

#[test]
fn clipboard_cut_serializes_rich_content_before_deleting_it_as_one_edit() {
    let mut vm = clipboard_input_vm("textarea");
    vm.eval(
        r#"
globalThis.host = document.body.appendChild(document.createElement('div'));
host.contentEditable = 'true';
host.innerHTML = '<b>rich</b>';
host.focus();
getSelection().selectAllChildren(host);
host.addEventListener('cut', e => events.push([e.type, e.clipboardData.types.length]));
function logInput(e) {
  const ranges = e.getTargetRanges();
  events.push([e.type, e.inputType, e.cancelable, e.data, e.dataTransfer,
    ranges.length, host.textContent]);
}
host.addEventListener('beforeinput', logInput);
host.addEventListener('input', logInput);
'ready'
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    clipboard_key(&mut vm, "x");
    let state = clipboard_input_state(&mut vm);
    assert_eq!(state["clipboard"], "rich");
    assert_eq!(
        state["events"],
        serde_json::json!([
            ["cut", 0],
            ["beforeinput", "deleteByCut", true, null, null, 1, "rich"],
            ["input", "deleteByCut", false, null, null, 0, ""]
        ])
    );
    assert_eq!(vm.eval("host.innerHTML").unwrap(), "<br>");
    vm.eval(
        r#"
host.addEventListener('paste', e => {
  globalThis.html = e.clipboardData.getData('text/html');
  e.preventDefault();
});
"#,
    )
    .unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(vm.eval("html").unwrap(), "<b>rich</b>");
    assert_eq!(
        vm.eval("document.execCommand('undo') && host.innerHTML")
            .unwrap(),
        "<b>rich</b>"
    );
}

#[test]
fn clipboard_cut_observes_live_editor_ranges_and_beforeinput_cancellation() {
    for (listener, text, clipboard, expected) in [
        ("cut", "abcd", "seed", "cut"),
        ("beforeinput", "abcd", "bc", "cut,beforeinput"),
        ("move-on-cut", "abc", "d", "cut,beforeinput,input"),
        ("move-on-input", "abc", "bc", "cut,beforeinput,input"),
        ("collapse", "abcd", "bc", "cut,beforeinput"),
        ("detach", "abcd", "bc", "cut,beforeinput"),
        ("empty", "abcd", "seed", "cut"),
    ] {
        let mut vm = clipboard_input_vm("input");
        vm.eval(
            &r#"
globalThis.host = document.body.appendChild(document.createElement('div'));
host.contentEditable = 'plaintext-only';
host.textContent = 'abcd';
host.focus();
const s = getSelection(), node = host.firstChild;
s.setBaseAndExtent(node, 3, node, '$ACTION' === 'empty' ? 3 : 1);
for (const type of ['cut', 'beforeinput', 'input']) {
  host.addEventListener(type, e => {
    events.push(type);
    if (type === '$ACTION') e.preventDefault();
    if ((type === 'cut' && '$ACTION' === 'move-on-cut') ||
        (type === 'beforeinput' && '$ACTION' === 'move-on-input')) {
      s.setBaseAndExtent(node, 3, node, 4);
    }
    if (type !== 'beforeinput') return;
    if ('$ACTION' === 'collapse') s.collapse(node, 2);
    if ('$ACTION' === 'detach') host.remove();
  });
}
'ready'
"#
            .replace("$ACTION", listener),
        )
        .unwrap();
        vm.publish_layout_for_test().unwrap();
        clipboard_key(&mut vm, "x");
        assert_eq!(
            clipboard_input_state(&mut vm)["clipboard"],
            clipboard,
            "{listener}"
        );
        assert_eq!(vm.eval("host.textContent").unwrap(), text, "{listener}");
        assert_eq!(vm.eval("events.join(',')").unwrap(), expected, "{listener}");
    }
}

#[test]
fn clipboard_paste_data_is_read_only_and_items_are_disabled_after_dispatch() {
    let mut vm = clipboard_input_vm("input");
    vm.eval(
        r#"
control.addEventListener('paste', event => {
  const data = event.clipboardData;
  globalThis.savedItem = data.items[0];
  data.setData('text/plain', 'spoof');
  data.clearData();
  globalThis.added = data.items.add('spoof', 'text/plain');
  try {data.items.remove(0)} catch(error) {globalThis.removeError = error.name}
  data.items.clear();
  data.dropEffect = 'copy'; data.effectAllowed = 'all';
  globalThis.clipboardEffects = [data.dropEffect, data.effectAllowed];
  globalThis.duringPaste = data.getData('text/plain');
});
'installed'
"#,
    )
    .unwrap();
    clipboard_key(&mut vm, "v");
    let state = clipboard_input_state(&mut vm);
    assert_eq!(state["value"], "AseedBC");
    assert_eq!(state["clipboard"], "seed");
    assert_eq!(state["saved"], serde_json::json!([0, 0, ""]));
    assert_eq!(
        vm.eval("JSON.stringify(clipboardEffects)").unwrap(),
        r#"["none","uninitialized"]"#
    );
    assert_eq!(vm.eval("JSON.stringify([duringPaste, added, removeError, savedItem.kind, savedItem.type, savedItem.getAsFile()])").unwrap(),
        r#"["seed",null,"InvalidStateError","","",null]"#);
}

#[test]
fn clipboard_shortcuts_copy_the_document_selection_even_when_a_control_has_focus() {
    let mut vm = clipboard_input_vm("textarea");
    vm.eval(
        r#"
const block = document.createElement("div");
block.innerHTML = "<p>one</p><p>two<!--end--></p><p>three<br>four</p>";
document.body.appendChild(block);
const copied = [];
for (const type of ["beforecopy", "copy"]) {
  block.addEventListener(type, event => {
    copied.push([type, event.target === block, event.isTrusted]);
  });
}
getSelection().selectAllChildren(block);
Selection.prototype.toString = Range.prototype.toString = () => "author text";
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    clipboard_key(&mut vm, "c");
    assert_eq!(
        vm.eval("JSON.stringify(copied)").unwrap(),
        r#"[["beforecopy",true,true],["copy",true,true]]"#
    );
    vm.eval("control.focus();control.select()").unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(
        vm.eval("control.value").unwrap(),
        "one\n\ntwo\n\nthree\nfour"
    );
}

#[test]
fn clipboard_shortcuts_resolve_the_live_document_selection_after_copy_listeners() {
    for (listener, expected) in [
        ("getSelection().selectAllChildren(other)", "after"),
        ("getSelection().removeAllRanges()", "seed"),
        ("event.preventDefault()", "seed"),
        (
            "event.clipboardData.setData('text/plain', 'custom');event.preventDefault()",
            "custom",
        ),
    ] {
        let mut vm = clipboard_input_vm("input");
        vm.eval(&format!(
            r#"
const editor = document.body.appendChild(document.createElement("div"));
editor.contentEditable = "true";
editor.innerHTML = "<span>before</span><span>after</span>";
editor.focus();
const other = editor.lastChild;
getSelection().selectAllChildren(editor.firstChild);
editor.addEventListener("copy", event => {{ {listener} }});
"#,
        ))
        .unwrap();
        clipboard_key(&mut vm, "c");
        assert_eq!(
            clipboard_input_state(&mut vm)["clipboard"],
            expected,
            "{listener}"
        );
    }
}

#[test]
fn clipboard_shortcuts_respect_password_readonly_and_keyboard_cancellation() {
    for (setup, key, events, clipboard) in [
        ("control.type='password'", "c", 0, "seed"),
        ("control.type='password'", "x", 0, "seed"),
        ("control.readOnly=true", "x", 1, "seed"),
        ("control.readOnly=true", "v", 1, "seed"),
        ("control.readOnly=true", "c", 1, "🦊"),
        ("control.setSelectionRange(1,1)", "x", 1, "seed"),
        (
            "control.addEventListener('keydown', e=>e.preventDefault())",
            "v",
            0,
            "seed",
        ),
    ] {
        let mut vm = clipboard_input_vm("input");
        vm.eval(setup).unwrap();
        clipboard_key(&mut vm, key);
        let state = clipboard_input_state(&mut vm);
        assert_eq!(state["value"], "A🦊BC", "{setup}");
        assert_eq!(state["clipboard"], clipboard, "{setup}");
        assert_eq!(state["events"].as_array().unwrap().len(), events, "{setup}");
    }
}

#[test]
fn clipboard_shortcuts_follow_keydown_focus_and_ignore_author_event_constructors() {
    let mut vm = clipboard_input_vm("input");
    vm.eval(r#"
globalThis.second = document.createElement('input');
second.value = 'destination';document.body.appendChild(second);
control.addEventListener('keydown', () => {second.focus();second.select()});
globalThis.originalInputEvent = InputEvent;
globalThis.originalClipboardEvent = ClipboardEvent;
second.addEventListener('paste', e => {globalThis.nativePaste = e instanceof originalClipboardEvent && e.isTrusted});
second.addEventListener('input', e => {globalThis.nativeInput = e instanceof originalInputEvent && e.isTrusted});
globalThis.ClipboardEvent = function() {throw Error('author ClipboardEvent')};
globalThis.InputEvent = function() {throw Error('author InputEvent')};
'installed'
"#).unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(
        vm.eval("JSON.stringify([control.value, second.value, nativePaste, nativeInput])")
            .unwrap(),
        r#"["A🦊BC","seed",true,true]"#
    );
}

#[test]
fn clipboard_edits_follow_focus_and_reject_detached_targets_after_beforeinput() {
    let mut vm = clipboard_input_vm("input");
    vm.eval(
        r#"
globalThis.second = document.createElement('input');
second.value = 'other';document.body.appendChild(second);
control.addEventListener('beforeinput', () => {second.focus();second.select()});
'installed'
"#,
    )
    .unwrap();
    clipboard_key(&mut vm, "x");
    let state = clipboard_input_state(&mut vm);
    assert_eq!(state["value"], "A🦊BC");
    assert_eq!(state["clipboard"], "🦊");
    assert_eq!(state["events"].as_array().unwrap().len(), 2);
    assert_eq!(vm.eval("second.value").unwrap(), "");

    for (key, clipboard) in [("x", "🦊"), ("v", "seed")] {
        let mut vm = clipboard_input_vm("input");
        vm.eval("control.addEventListener('beforeinput', () => control.remove())")
            .unwrap();
        clipboard_key(&mut vm, key);
        let state = clipboard_input_state(&mut vm);
        assert_eq!(state["value"], "A🦊BC");
        assert_eq!(state["clipboard"], clipboard);
        assert_eq!(state["events"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn clipboard_paste_reports_text_after_maxlength_and_single_line_normalization() {
    let mut vm = clipboard_input_vm("input");
    vm.eval("control.maxLength = 4").unwrap();
    clipboard_key(&mut vm, "v");
    let state = clipboard_input_state(&mut vm);
    assert_eq!(state["value"], "AsBC");
    assert_eq!(state["events"][1][7], "seed");
    assert_eq!(state["events"][2][7], "s");

    let mut vm = clipboard_input_vm("input");
    vm.eval("navigator.clipboard.writeText('a\\nb\\r\\nc')")
        .unwrap();
    clipboard_key(&mut vm, "v");
    let state = clipboard_input_state(&mut vm);
    assert_eq!(state["value"], "Aa b cBC");
    assert_eq!(state["events"][2][7], "a b c");
}

#[test]
fn clipboard_paste_keeps_selected_table_cells_and_shares_read_only_input_data() {
    let mut vm = clipboard_input_vm("textarea");
    vm.eval(
        r#"
document.body.insertAdjacentHTML('beforeend',
  '<table><tbody><tr><td>AX</td><td><b>BY</b></td></tr><tr><td>CZ</td></tr></tbody></table>' +
  '<div contenteditable>old</div>');
globalThis.host = document.querySelector('div');
const tbody = document.querySelector('tbody');
getSelection().setBaseAndExtent(tbody.rows[0].cells[0].firstChild, 1, tbody, 1);
'ready'
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    clipboard_key(&mut vm, "c");
    vm.eval(
        r#"
getSelection().selectAllChildren(host);
events.length = 0;
for (const type of ['paste', 'beforeinput', 'input']) {
  host.addEventListener(type, e => {
    const dt = e.clipboardData || e.dataTransfer;
    dt.setData('text/html', 'ignored');
    if (type === 'paste') savedTransfer = dt;
    if (type === 'beforeinput') globalThis.beforeTransfer = dt;
    if (type === 'input' && dt !== beforeTransfer) events.push('new transfer');
    events.push([type, e.isTrusted, e.cancelable, e.inputType, e.data,
      dt.getData('text/html').includes('<b>BY</b>'), e.getTargetRanges?.().length]);
  });
}
'ready'
"#,
    )
    .unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["paste",true,true,null,null,true,null],["beforeinput",true,true,"insertFromPaste",null,true,1],["input",true,false,"insertFromPaste",null,true,0]]"#
    );
    assert_eq!(vm.eval("host.querySelectorAll('tr').length + ':' + host.textContent + ':' + host.querySelector('b').textContent").unwrap(), "1:XBY:BY");
    assert_eq!(vm.eval("getSelection().isCollapsed && !savedTransfer.types.length && beforeTransfer.getData('text/html').includes('BY')").unwrap(), "true");
}

#[test]
fn clipboard_paste_respects_cancellation_and_uses_the_live_editing_selection() {
    for (listener, expected) in [
        ("paste", "abc:paste"),
        ("beforeinput", "abc:paste,beforeinput"),
        ("move", "abseedc:paste,beforeinput,input"),
        ("detach", "abc:paste,beforeinput"),
        ("clear", "abc:paste,beforeinput"),
    ] {
        let mut vm = clipboard_input_vm("input");
        vm.eval(
            &r#"
globalThis.host = document.body.appendChild(document.createElement('div'));
host.contentEditable = 'true';
host.textContent = 'abc';
host.focus();
getSelection().selectAllChildren(host);
for (const type of ['paste','beforeinput','input']) {
  host.addEventListener(type, e => {
    events.push(type);
    if (type === '$ACTION') e.preventDefault();
    if (type !== 'beforeinput') return;
    if ('$ACTION' === 'move') getSelection().collapse(host.firstChild, 2);
    if ('$ACTION' === 'detach') host.remove();
    if ('$ACTION' === 'clear') getSelection().removeAllRanges();
  });
}
'ready'
"#
            .replace("$ACTION", listener),
        )
        .unwrap();
        vm.publish_layout_for_test().unwrap();
        clipboard_key(&mut vm, "v");
        assert_eq!(
            vm.eval("host.textContent + ':' + events.join(',')")
                .unwrap(),
            expected,
            "{listener}"
        );
    }
}

#[test]
fn clipboard_paste_aborts_when_listeners_replace_even_identical_clipboard_contents() {
    for target in ["control", "host"] {
        for listener in ["paste", "beforeinput"] {
            let mut vm = clipboard_input_vm("textarea");
            vm.eval(
                &r#"
globalThis.host = document.body.appendChild(document.createElement('div'));
host.contentEditable = 'true';
const target = $TARGET;
target.focus();
if (target === host) getSelection().collapse(host, 0);
globalThis.trace = [];
for (const type of ['paste','beforeinput','input']) {
  target.addEventListener(type, () => trace.push(type));
}
target.addEventListener('copy', e => {
  e.preventDefault();
  e.clipboardData.setData('text/plain','seed');
});
target.addEventListener('$EVENT', () => document.execCommand('copy'));
'ready'
"#
                .replace("$TARGET", target)
                .replace("$EVENT", listener),
            )
            .unwrap();
            vm.publish_layout_for_test().unwrap();
            clipboard_key(&mut vm, "v");
            assert_eq!(
                vm.eval("trace.join(',') + ':' + host.textContent + ':' + control.value")
                    .unwrap(),
                "paste,beforeinput::A🦊BC",
                "{target} {listener}"
            );
        }
    }
}

#[test]
fn clipboard_paste_as_plain_text_filters_markup_and_preserves_preformatted_lines() {
    for (mode, shift, expected) in [
        ("true", 8, "text/plain:transfer"),
        ("plaintext-only", 0, "text/plain,text/html:text"),
    ] {
        let mut vm = clipboard_input_vm("textarea");
        vm.eval(
            r#"
control.addEventListener('copy', e => {
  e.preventDefault();
  e.clipboardData.setData('text/plain','foo\r\nbar');
  e.clipboardData.setData('text/html','<b>formatted</b>');
});
'ready'
"#,
        )
        .unwrap();
        clipboard_key(&mut vm, "c");
        vm.eval(&r#"
globalThis.host = document.body.appendChild(document.createElement('div'));
host.contentEditable = '$MODE';
host.style.whiteSpace = 'pre-wrap';
host.innerHTML = '<p><br></p>';
host.focus();
getSelection().collapse(host.firstChild,0);
host.addEventListener('paste', e => globalThis.types = Array.from(e.clipboardData.types).join(','));
host.addEventListener('beforeinput', e => {
  globalThis.kind = e.dataTransfer ? (e.data === null && e.dataTransfer.types.length === 1 ? 'transfer' : 'bad') : e.data.replace(/\r\n/g, '\n') === 'foo\nbar' ? 'text' : 'bad';
});
'ready'
"#.replace("$MODE",mode)).unwrap();
        vm.publish_layout_for_test().unwrap();
        let modifier = if cfg!(target_os = "macos") { 4 } else { 2 };
        vm.dispatch_key_event("keydown", "v", "KeyV", "", modifier | shift, false, false)
            .unwrap();
        assert_eq!(vm.eval("types + ':' + kind").unwrap(), expected, "{mode}");
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            "<p>foo\nbar</p>",
            "{mode}"
        );
        assert_eq!(vm.eval("host.firstChild.childNodes.length").unwrap(), "1");
    }
}

#[test]
fn clipboard_paste_preserves_text_and_nested_formatting_in_an_inline_editor() {
    let mut vm = clipboard_input_vm("textarea");
    vm.eval(
        r#"
globalThis.host = document.body.appendChild(document.createElement('span'));
host.contentEditable = 'true';
host.style.fontWeight = 'bold';
host.innerHTML = 'A &amp; B 🦊<em>abc</em>';
host.focus();
globalThis.text = host.firstChild;
getSelection().setBaseAndExtent(text, 5, text, 0);
'ready'
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    clipboard_key(&mut vm, "c");
    vm.eval("getSelection().collapse(text, text.length)")
        .unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(
        vm.eval("host.innerHTML").unwrap(),
        "A &amp; B 🦊A &amp; B<em>abc</em>"
    );
    assert_eq!(vm.eval("host.firstChild === text && getSelection().focusNode === text && getSelection().focusOffset === text.length").unwrap(), "true");

    vm.eval("getSelection().selectAllChildren(host.lastChild)")
        .unwrap();
    clipboard_key(&mut vm, "c");
    vm.eval("getSelection().collapse(host, 0)").unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(
        vm.eval("host.firstChild.outerHTML").unwrap(),
        "<em>abc</em>"
    );
}

#[test]
fn clipboard_paste_into_text_preserves_noneditable_siblings_and_the_caret() {
    let mut vm = clipboard_input_vm("input");
    vm.eval(
        r#"
globalThis.host = document.body.appendChild(document.createElement('div'));
host.contentEditable = 'true';
host.innerHTML = '<p>Select and paste something<span contenteditable="false">keep</span>tail</p>';
host.focus();
globalThis.p = host.firstChild;
globalThis.text = p.firstChild;
globalThis.sibling = p.children[0];
globalThis.tail = p.lastChild;
getSelection().setBaseAndExtent(text, 0, text, 6);
'ready'
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    clipboard_key(&mut vm, "c");
    vm.eval("getSelection().collapse(text, 17)").unwrap();
    clipboard_key(&mut vm, "v");
    assert_eq!(
        vm.eval("text.data").unwrap(),
        "Select and paste Selectsomething"
    );
    assert_eq!(vm.eval("p.childNodes.length === 3 && p.firstChild === text && text.nextSibling === sibling && sibling.nextSibling === tail").unwrap(), "true");
    assert_eq!(vm.eval("getSelection().isCollapsed && getSelection().focusNode === text && getSelection().focusOffset === 23").unwrap(), "true");
}

#[test]
fn clipboard_paste_of_a_single_break_keeps_the_caret_before_the_padding() {
    let mut vm = clipboard_input_vm("textarea");
    vm.eval(
        r#"
globalThis.host = document.body.appendChild(document.createElement("span"));
host.contentEditable = "true";
host.innerHTML = "<br><br>";
host.focus();
getSelection().setBaseAndExtent(host, 0, host, 1);
"ready"
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    clipboard_key(&mut vm, "c");
    for padding in ["<br>", "\n"] {
        vm.eval(&format!(
            r#"
host.style.whiteSpace = "pre";
host.innerHTML = {padding:?};
getSelection().collapse(host, 0);
"ready"
"#
        ))
        .unwrap();
        clipboard_key(&mut vm, "v");
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            "<br><br>",
            "{padding:?}"
        );
        assert_eq!(vm.eval("getSelection().isCollapsed && getSelection().focusNode === host && getSelection().focusOffset === 1").unwrap(), "true");
    }
}
